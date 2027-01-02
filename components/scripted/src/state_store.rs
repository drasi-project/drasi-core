// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A state store for logged graphs that does what a script says.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    future::Future,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering::SeqCst},
        Arc, Mutex, MutexGuard, Weak,
    },
};

use async_trait::async_trait;
use drasi_contracts::sync::MutexExt;
use drasi_core::{
    graph::{IndexBundle, StateStore},
    interface::{
        GraphLog, GraphLogError, GraphLogStore, GraphWrite, IndexError, IndexSet, LogPart,
        SessionControl, StorageDurability,
    },
    ComponentId,
};
use tokio::{
    select,
    sync::{watch, RwLock, RwLockReadGuard},
    task::unconstrained,
};

use self::{
    indexes::ScriptedIndexes,
    journal::{Graph, IndexChange},
};
use crate::{Gate, Script};

mod indexes;
mod journal;

/// Why nothing goes on after a crash.
const ENDED: &str = "the process has ended";

/// A store for the logs of logged graphs that a test controls:
/// `test.state-store/scripted`.
///
/// It keeps the logs in memory, beside its [`Script`]. So the end of an instance
/// takes nothing away, and a store that is made again from the same script has the
/// same logs. Its promise is to survive the end of the process that the script
/// plays, and not of the real one: a crash ([`Script::crash_at_write`]) and a
/// [`Script::restart`] keep every write that the store has called stored, and lose
/// every later one ([`Script::hold_stored`]).
///
/// Without a line in the script it has each write as soon as it is applied, and
/// nothing fails.
///
/// DrasiLib takes it as a [`StateStore`], and gets the logs from it. It keeps nothing else:
/// a component of a memory graph cannot have its indexes here.
///
/// ```
/// use drasi_core::interface::{GraphLogStore, GraphWrite};
/// use drasi_scripted_components::{ScriptedStateStore, Scripts};
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let disk = Scripts::new().script("disk");
/// let store = ScriptedStateStore::new(&disk);
/// let step = |number| GraphWrite { number, session: None, changes: vec![] };
///
/// disk.crash_at_write(2);
/// let log = store.open_log("shop").await?;
/// log.write(step(1)).await?;
/// assert!(log.write(step(2)).await.is_err());
/// assert!(disk.crashed());
///
/// disk.restart();
/// assert_eq!(store.open_log("shop").await?.stored_through(), 1);
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct ScriptedStateStore {
    disk: Arc<Disk>,
}

impl ScriptedStateStore {
    /// The kind of the store in a definition.
    pub const KIND: &'static str = "test.state-store/scripted";

    /// The store that follows this script. Each one that is made from the script is
    /// the same store.
    pub fn new(script: &Script) -> Self {
        Self {
            disk: script.disk(),
        }
    }
}

#[async_trait]
impl GraphLogStore for ScriptedStateStore {
    async fn open_log(&self, graph_id: &str) -> Result<Arc<dyn GraphLog>, GraphLogError> {
        let disk = &self.disk;
        let process = disk.plan().process.clone();
        process.goes_on()?;
        // A call of a process that has ended can still hold the log of that process.
        let _no_call = disk.calls.write().await;
        let opening = disk.plan().graph(graph_id).opening();
        let (store, log) = unconstrained(opening.open(graph_id)).await?;
        let open = Arc::new(OpenLog {
            disk: disk.clone(),
            graph_id: graph_id.to_owned(),
            process,
            stored: log.stored_through().into(),
            refuses: Mutex::default(),
            real: Mutex::new(Some(Real {
                log,
                sessions: HashMap::new(),
            })),
        });
        let mut plan = disk.plan();
        open.process.add(&open)?;
        plan.graph(graph_id).opened_in(store);
        drop(plan);
        Ok(Arc::new(ScriptedLog(open)))
    }
}

#[async_trait]
impl StateStore for ScriptedStateStore {
    async fn create_indexes(&self, _: &str, _: &ComponentId) -> Result<IndexBundle, IndexError> {
        Err(IndexError::NotSupported)
    }

    fn durability(&self) -> StorageDurability {
        StorageDurability::LOCAL_PROCESS_RESTART
    }

    fn has_archive(&self) -> bool {
        true
    }

    fn graph_log_store(&self) -> Option<&dyn GraphLogStore> {
        Some(self)
    }
}

/// What the store has, and what its script says. The store takes one write at a time.
#[derive(Default)]
pub(crate) struct Disk {
    plan: Mutex<Plan>,
    /// Each call holds it while it uses the real log, and never at a gate.
    calls: RwLock<()>,
}

#[derive(Default)]
struct Plan {
    process: Arc<Process>,
    graphs: HashMap<String, Graph>,
    /// How many writes are decided: applied, failed or cut by a crash.
    decided: u64,
    applied: u64,
    /// The gate and the end of a write, by its number among the decided ones.
    held: BTreeMap<u64, Gate>,
    ends: BTreeMap<u64, End>,
    /// The gates of the next answers that a write is stored.
    behind: Vec<Gate>,
    /// How many changes of an index are done or failed.
    index_changes: u64,
    /// The changes of an index that fail, by their numbers among these.
    failing_changes: BTreeSet<u64>,
}

/// How a write ends that does not succeed.
#[derive(Clone, Copy)]
enum End {
    Fails,
    CrashAt,
    CrashAfter,
}

/// What the lines of a script do.
impl Disk {
    pub fn fail_write(&self, n: u64) {
        self.end_write(n, End::Fails);
    }

    pub fn crash_at_write(&self, n: u64) {
        self.end_write(n, End::CrashAt);
    }

    pub fn crash_after_write(&self, n: u64) {
        self.end_write(n, End::CrashAfter);
    }

    pub fn fail_index_change(&self, n: u64) {
        let mut plan = self.plan();
        let number = plan.index_changes + n.max(1);
        plan.failing_changes.insert(number);
    }

    /// Counts a change of an index, which happens now or fails.
    fn changes_an_index(&self) -> Result<(), IndexError> {
        let mut plan = self.plan();
        plan.index_changes += 1;
        let number = plan.index_changes;
        match plan.failing_changes.remove(&number) {
            true => Err(IndexError::Other(
                "the script lets this change of an index fail".into(),
            )),
            false => Ok(()),
        }
    }

    fn end_write(&self, n: u64, end: End) {
        let mut plan = self.plan();
        let number = plan.next_write() + n.saturating_sub(1);
        plan.ends.insert(number, end);
    }

    pub fn hold_write(&self, gate: Gate) {
        let mut plan = self.plan();
        let mut number = plan.next_write();
        while plan.held.contains_key(&number) {
            number += 1;
        }
        plan.held.insert(number, gate);
    }

    pub fn hold_stored(&self, gate: Gate) {
        self.plan().behind.push(gate);
    }

    pub fn writes(&self) -> u64 {
        self.plan().applied
    }

    pub fn crashed(&self) -> bool {
        self.plan().process.has_ended()
    }

    pub async fn wait_crash(&self) {
        let process = self.plan().process.clone();
        process.has_come_to_its_end().await;
    }

    pub fn restart(&self) {
        let mut plan = self.plan();
        plan.end_the_process();
        let ended = std::mem::take(&mut plan.process);
        // The end of the process decided the write that waited at a gate.
        plan.decide(&ended);
        plan.held.retain(|_, gate| !gate.is_entered());
        plan.behind.retain(|gate| !gate.is_entered());
    }

    /// The data is whole after each change, so a panic elsewhere does no harm.
    fn plan(&self) -> MutexGuard<'_, Plan> {
        self.plan.lock_recover()
    }
}

impl Plan {
    fn graph(&mut self, graph_id: &str) -> &mut Graph {
        self.graphs.entry(graph_id.to_owned()).or_default()
    }

    /// The end can come twice: a crash, and the restart after it.
    fn end_the_process(&mut self) {
        self.process.end();
        self.graphs.values_mut().for_each(Graph::lose_the_rest);
    }

    /// The number of the first write that has not begun.
    fn next_write(&self) -> u64 {
        self.decided + 1 + u64::from(self.process.is_writing.load(SeqCst))
    }

    /// Counts the write of this process, once, and forgets its lines.
    fn decide(&mut self, process: &Process) {
        if process.is_writing.swap(false, SeqCst) {
            self.decided += 1;
            self.held.remove(&self.decided);
            self.ends.remove(&self.decided);
        }
    }
}

/// The process that the script plays, from one restart to the next.
#[derive(Default)]
struct Process {
    ended: watch::Sender<bool>,
    /// One write at a time.
    turn: tokio::sync::Mutex<()>,
    /// A write has its turn and is not decided.
    is_writing: AtomicBool,
    logs: Mutex<Vec<Weak<OpenLog>>>,
}

impl Process {
    fn has_ended(&self) -> bool {
        *self.ended.borrow()
    }

    async fn has_come_to_its_end(&self) {
        let mut ended = self.ended.subscribe();
        // The sender is here, so there is no error.
        let _ = ended.wait_for(|ended| *ended).await;
    }

    fn goes_on(&self) -> Result<(), GraphLogError> {
        if self.has_ended() {
            return Err(GraphLogError::Closed(ENDED.to_owned()));
        }
        Ok(())
    }

    /// The process ends with this log, also when it ends just now.
    fn add(&self, log: &Arc<OpenLog>) -> Result<(), GraphLogError> {
        let mut logs = self.logs.lock_recover();
        self.goes_on()?;
        logs.push(Arc::downgrade(log));
        Ok(())
    }

    /// Ends every call, rolls every session back and forgets the owner of each log.
    fn end(&self) {
        self.ended.send_replace(true);
        let logs = std::mem::take(&mut *self.logs.lock_recover());
        for log in logs.iter().filter_map(Weak::upgrade) {
            let real = log.real.lock_recover().take();
            drop(real);
        }
    }

    /// Does this work, or drops it when the process ends.
    async fn unless_it_ends<T>(&self, work: impl Future<Output = T>) -> Result<T, GraphLogError> {
        select! {
            biased;
            () = self.has_come_to_its_end() => Err(GraphLogError::Closed(ENDED.to_owned())),
            done = work => Ok(done),
        }
    }
}

/// The turn of a write. A write that is dropped before it is decided is not counted:
/// the next one has its number.
struct Writing<'a>(&'a Process);

impl Drop for Writing<'_> {
    fn drop(&mut self) {
        self.0.is_writing.store(false, SeqCst);
    }
}

/// A log that a process has open. Its [`ScriptedLog`] and all of its indexes share it.
struct OpenLog {
    disk: Arc<Disk>,
    graph_id: String,
    process: Arc<Process>,
    /// The last write of which the process knows that the store has it.
    stored: AtomicU64,
    /// Why the log takes no more writes, after one that failed or after `close`.
    refuses: Mutex<Option<String>>,
    /// Nothing after the end of the process.
    real: Mutex<Option<Real>>,
}

/// The log in memory, with its sessions.
struct Real {
    log: Arc<dyn GraphLog>,
    sessions: HashMap<ComponentId, Session>,
}

struct Session {
    control: Arc<dyn SessionControl>,
    /// What the open session changed so far.
    changes: Option<Vec<IndexChange>>,
}

/// A call that uses the real log. The log goes before the permit.
struct InCall<'a> {
    log: Arc<dyn GraphLog>,
    process: &'a Process,
    _permit: RwLockReadGuard<'a, ()>,
}

impl InCall<'_> {
    async fn run<T>(&self, work: impl Future<Output = T>) -> Result<T, GraphLogError> {
        // Without the budget of the runtime, work in memory ends when it is first
        // polled. So a future that nobody polls holds no permit.
        unconstrained(self.process.unless_it_ends(work)).await
    }
}

impl OpenLog {
    fn real<T>(&self, read: impl FnOnce(&mut Real) -> T) -> Result<T, GraphLogError> {
        let mut real = self.real.lock_recover();
        let ended = || GraphLogError::Closed(ENDED.to_owned());
        real.as_mut().map(read).ok_or_else(ended)
    }

    async fn call(&self) -> Result<InCall<'_>, GraphLogError> {
        let permit = self.disk.calls.read().await;
        Ok(InCall {
            log: self.real(|real| real.log.clone())?,
            process: &self.process,
            _permit: permit,
        })
    }

    fn takes_writes(&self) -> Result<(), GraphLogError> {
        match &*self.refuses.lock_recover() {
            Some(why) => Err(GraphLogError::Closed(why.clone())),
            None => Ok(()),
        }
    }

    /// What the session of this component changed, for the write that ended it.
    fn end_session(
        &self,
        component: Option<&ComponentId>,
    ) -> Result<Vec<IndexChange>, GraphLogError> {
        let changes = self.real(|real| real.sessions.get_mut(component?)?.changes.take())?;
        Ok(changes.unwrap_or_default())
    }

    /// Notes a change of an index, for its write.
    fn note(&self, component: &ComponentId, change: IndexChange) -> Result<(), GraphLogError> {
        let without_a_session = self.real(|real| {
            let session = real.sessions.get_mut(component);
            match session.and_then(|session| session.changes.as_mut()) {
                Some(changes) => {
                    changes.push(change);
                    None
                }
                None => Some(change),
            }
        })?;
        // Only the joins change outside a session.
        if let Some(joins) = without_a_session {
            let mut plan = self.disk.plan();
            self.process.goes_on()?;
            plan.graph(&self.graph_id)
                .add_joins(component.clone(), joins);
        }
        Ok(())
    }

    /// The first reason stays.
    fn refuse(&self, why: String) {
        self.refuses.lock_recover().get_or_insert(why);
    }

    fn stored_through(&self) -> u64 {
        self.stored.load(SeqCst)
    }
}

struct ScriptedLog(Arc<OpenLog>);

#[async_trait]
impl GraphLog for ScriptedLog {
    fn durability(&self) -> StorageDurability {
        StorageDurability::LOCAL_PROCESS_RESTART
    }

    fn stored_through(&self) -> u64 {
        self.0.stored_through()
    }

    async fn stored(&self, number: u64) -> Result<u64, GraphLogError> {
        let Self(open) = self;
        // The contract: no error for what the store has said already.
        if number > open.stored_through() {
            // The answer is for what is applied now, however long it takes.
            let applied = open.real(|real| real.log.stored_through())?;
            if number > applied {
                return Err(GraphLogError::NotWritten(number));
            }
            let gate = open.disk.plan().behind.first().cloned();
            if let Some(gate) = gate {
                open.process.unless_it_ends(gate.pass()).await?;
                open.disk.plan().behind.retain(|other| !other.is(&gate));
            }
            let mut plan = open.disk.plan();
            open.process.goes_on()?;
            plan.graph(&open.graph_id).keep(applied);
            open.stored.fetch_max(applied, SeqCst);
        }
        Ok(open.stored_through())
    }

    async fn write(&self, write: GraphWrite) -> Result<(), GraphLogError> {
        let Self(open) = self;
        let OpenLog { disk, process, .. } = &**open;
        let _turn = process.unless_it_ends(process.turn.lock()).await?;
        open.takes_writes()?;
        let given = write.number;
        let next = open.real(|real| real.log.stored_through())? + 1;
        if given != next {
            return Err(GraphLogError::OutOfOrder { given, next });
        }

        let (gate, end) = {
            let plan = disk.plan();
            let number = plan.next_write();
            process.is_writing.store(true, SeqCst);
            let gate = plan.held.get(&number).cloned();
            (gate, plan.ends.get(&number).copied())
        };
        let _writing = Writing(process);
        if let Some(gate) = gate {
            process.unless_it_ends(gate.pass()).await?;
        }
        let call = open.call().await?;
        let is_applied = matches!(end, None | Some(End::CrashAfter));
        if is_applied {
            // A refusal is no write: the lines stay for the next one.
            call.run(call.log.write(write.clone())).await??;
        }

        let mut plan = disk.plan();
        if is_applied {
            plan.applied += 1;
            // A process that ended just now has lost this write.
            if !process.has_ended() {
                let changes = open.end_session(write.session.as_ref())?;
                plan.graph(&open.graph_id).add_write(write, changes);
            }
        }
        plan.decide(process);
        match end {
            None => {
                process.goes_on()?;
                if plan.behind.is_empty() {
                    plan.graph(&open.graph_id).keep(given);
                    open.stored.fetch_max(given, SeqCst);
                }
                Ok(())
            }
            Some(End::Fails) => {
                let why = IndexError::Other("the script lets this write fail".into());
                let error = GraphLogError::NotApplied(why);
                open.refuse(error.to_string());
                Err(error)
            }
            Some(end @ (End::CrashAt | End::CrashAfter)) => {
                // Not when a restart has just ended it.
                if Arc::ptr_eq(process, &plan.process) {
                    if matches!(end, End::CrashAfter) {
                        // A store has no hole in its line, so it has all before it too.
                        plan.graph(&open.graph_id).keep(given);
                    }
                    plan.end_the_process();
                }
                // The same answer for both: a graph cannot know which one it was.
                Err(GraphLogError::Unknown(IndexError::Other(ENDED.into())))
            }
        }
    }

    async fn get(&self, part: &LogPart, key: &[u8]) -> Result<Option<Vec<u8>>, GraphLogError> {
        let call = self.0.call().await?;
        call.run(call.log.get(part, key)).await?
    }

    async fn scan(
        &self,
        part: &LogPart,
        prefix: &[u8],
        after: Option<&[u8]>,
        limit: usize,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>, GraphLogError> {
        let call = self.0.call().await?;
        call.run(call.log.scan(part, prefix, after, limit)).await?
    }

    async fn indexes(&self, component: &ComponentId) -> Result<IndexSet, GraphLogError> {
        let call = self.0.call().await?;
        let indexes = call.run(call.log.indexes(component)).await??;
        self.0.real(|real| {
            let session = real.sessions.entry(component.clone());
            session.or_insert_with(|| Session {
                control: indexes.session_control.clone(),
                changes: None,
            });
        })?;
        Ok(ScriptedIndexes::over(indexes, &self.0, component))
    }

    async fn close(&self) -> Result<(), GraphLogError> {
        let call = self.0.call().await?;
        self.0.refuse("its owner closed it".to_owned());
        call.run(call.log.close()).await?
    }
}
