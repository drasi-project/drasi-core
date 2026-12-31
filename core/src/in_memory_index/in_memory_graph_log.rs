// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The logs of logged graphs, in memory.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    ops::Bound,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard,
    },
};

use async_trait::async_trait;
use drasi_core_types::sync::MutexExt;

use super::{
    in_memory_element_index::InMemoryElementIndex, in_memory_future_queue::InMemoryFutureQueue,
    in_memory_result_index::InMemoryResultIndex, in_memory_session::InMemorySessionControl,
};
use crate::{
    interface::{
        AccumulatorIndex, ElementArchiveIndex, ElementIndex, FutureQueue, GraphLog, GraphLogError,
        GraphLogStore, GraphWrite, IndexError, IndexSet, LogChange, LogPart, ResultSequence,
        ResultSequenceCounter, SessionControl, SessionGuard, StorageDurability,
    },
    ComponentId,
};

/// Keeps the logs of logged graphs in memory, for as long as this value lives.
///
/// Its promise survives nothing: the store has a write as soon as it is applied,
/// and the end of the process takes all of it.
#[derive(Default)]
pub struct InMemoryGraphLogStore {
    archive_enabled: bool,
    graphs: Mutex<HashMap<String, Arc<Graph>>>,
}

impl InMemoryGraphLogStore {
    /// Creates a store that knows no graph. `archive_enabled` keeps the earlier
    /// versions of the elements of every component.
    pub fn new(archive_enabled: bool) -> Self {
        Self {
            archive_enabled,
            graphs: Mutex::default(),
        }
    }
}

#[async_trait]
impl GraphLogStore for InMemoryGraphLogStore {
    async fn open_log(&self, graph_id: &str) -> Result<Arc<dyn GraphLog>, GraphLogError> {
        let mut graphs = self.graphs.lock_recover();
        let graph = graphs.entry(graph_id.to_owned()).or_default().clone();
        if graph.is_open.swap(true, Ordering::AcqRel) {
            return Err(GraphLogError::AlreadyOpen(graph_id.to_owned()));
        }
        Ok(Arc::new(InMemoryGraphLog {
            archive_enabled: self.archive_enabled,
            owner: Arc::new(Owner {
                graph,
                turn: tokio::sync::Mutex::new(()),
                closed: Mutex::new(None),
            }),
            sessions: Mutex::default(),
        }))
    }
}

/// What the store keeps of one graph. No code that can panic runs under its lock.
#[derive(Default)]
struct Graph {
    is_open: AtomicBool,
    data: Mutex<Data>,
}

#[derive(Default)]
struct Data {
    /// The number of the last write.
    last: u64,
    parts: BTreeMap<LogPart, BTreeMap<Vec<u8>, Vec<u8>>>,
    indexes: HashMap<ComponentId, Arc<Indexes>>,
}

impl Data {
    /// The indexes are not touched: their sessions change them.
    fn apply(&mut self, change: LogChange) {
        match change {
            LogChange::Put { part, key, value } => {
                self.parts.entry(part).or_default().insert(key, value);
            }
            LogChange::Delete { part, key } => {
                if let Some(values) = self.parts.get_mut(&part) {
                    values.remove(&key);
                }
            }
            LogChange::DeletePrefix { part, prefix } => {
                if let Some(values) = self.parts.get_mut(&part) {
                    let from = (Bound::Included(&*prefix), Bound::Unbounded);
                    let keys = values.range::<[u8], _>(from).map(|(key, _)| key);
                    let keys = keys.take_while(|key| key.starts_with(&prefix));
                    for key in keys.cloned().collect::<Vec<_>>() {
                        values.remove(&key);
                    }
                }
            }
            LogChange::Erase(component) => {
                self.parts.remove(&LogPart::Component(component));
            }
        }
    }
}

/// The indexes of one component.
struct Indexes {
    elements: Arc<InMemoryElementIndex>,
    results: Arc<InMemoryResultIndex>,
    futures: Arc<InMemoryFutureQueue>,
    session: Arc<InMemorySessionControl>,
}

impl Indexes {
    fn new(archive_enabled: bool) -> Self {
        let mut elements = InMemoryElementIndex::new();
        if archive_enabled {
            elements.enable_archive();
        }
        let elements = Arc::new(elements);
        let results = Arc::new(InMemoryResultIndex::new());
        let futures = Arc::new(InMemoryFutureQueue::new());
        let session =
            InMemorySessionControl::new(elements.clone(), results.clone(), futures.clone());
        session.refuse_writes_outside_a_session();
        Self {
            elements,
            results,
            futures,
            session: Arc::new(session),
        }
    }

    /// Removes everything, as a part of the open session.
    async fn clear(&self) -> Result<(), IndexError> {
        ElementIndex::clear(&*self.elements).await?;
        ElementArchiveIndex::clear(&*self.elements).await?;
        AccumulatorIndex::clear(&*self.results).await?;
        // The sequence is not an accumulator, so `clear` leaves it.
        let first = ResultSequence::default();
        let sequence = self
            .results
            .apply_sequence(first.sequence, &first.source_change_id);
        sequence.await?;
        FutureQueue::clear(&*self.futures).await
    }
}

/// The hold of one open log on its graph. The log and its sessions share it.
struct Owner {
    graph: Arc<Graph>,
    /// One write, one `begin` or the closing at a time.
    turn: tokio::sync::Mutex<()>,
    /// Why the log takes nothing more.
    closed: Mutex<Option<String>>,
}

impl Owner {
    fn is_in_use(&self) -> Result<(), GraphLogError> {
        match &*self.closed.lock_recover() {
            Some(why) => Err(GraphLogError::Closed(why.clone())),
            None => Ok(()),
        }
    }

    fn close(&self, why: String) {
        self.closed.lock_recover().get_or_insert(why);
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        self.graph.is_open.store(false, Ordering::Release);
    }
}

/// The session of one component as the caller has it: only a write commits it.
struct LogSession {
    owner: Arc<Owner>,
    indexes: Arc<Indexes>,
    /// How many `begin` calls of the caller are open. An erasure uses the session
    /// of the indexes without this one.
    depth: Mutex<usize>,
}

#[derive(Debug, thiserror::Error)]
enum SessionError {
    #[error("only a write of the log commits the session of a step")]
    CommitsWithAWrite,
    #[error("commit() called with no open session")]
    NotOpen,
}

impl LogSession {
    fn is_open(&self) -> bool {
        *self.depth.lock_recover() > 0
    }

    /// Ends the session for its write. False: it is not open any more.
    fn commit_for_a_write(&self) -> bool {
        let mut depth = self.depth.lock_recover();
        let is_open = *depth > 0 && self.indexes.session.commit_now().is_ok();
        *depth = 0;
        is_open
    }

    fn roll_back(&self) -> Result<(), IndexError> {
        let mut depth = self.depth.lock_recover();
        if *depth == 0 {
            return Ok(());
        }
        *depth = 0;
        self.indexes.session.rollback()
    }
}

#[async_trait]
impl SessionControl for LogSession {
    async fn begin(&self) -> Result<(), IndexError> {
        let _turn = self.owner.turn.lock().await;
        self.owner.is_in_use().map_err(IndexError::other)?;
        if !self.is_open() {
            self.indexes.session.begin().await?;
        }
        // Nothing suspends after the `begin` of the indexes, so a dropped call
        // leaves no session open.
        *self.depth.lock_recover() += 1;
        Ok(())
    }

    async fn commit(&self) -> Result<(), IndexError> {
        let mut depth = self.depth.lock_recover();
        match *depth {
            0 => Err(IndexError::other(SessionError::NotOpen)),
            1 => Err(IndexError::other(SessionError::CommitsWithAWrite)),
            _ => {
                *depth -= 1;
                Ok(())
            }
        }
    }

    fn rollback(&self) -> Result<(), IndexError> {
        self.roll_back()
    }
}

impl Drop for LogSession {
    fn drop(&mut self) {
        // Before the graph is free for the next owner.
        if let Err(error) = self.roll_back() {
            log::error!("The session of a dropped log was not rolled back: {error}");
        }
    }
}

struct InMemoryGraphLog {
    archive_enabled: bool,
    owner: Arc<Owner>,
    sessions: Mutex<HashMap<ComponentId, Arc<LogSession>>>,
}

impl InMemoryGraphLog {
    fn data(&self) -> MutexGuard<'_, Data> {
        self.owner.graph.data.lock_recover()
    }

    fn open_session(&self, component: &ComponentId) -> Option<Arc<LogSession>> {
        let sessions = self.sessions.lock_recover();
        let session = sessions.get(component);
        session.filter(|session| session.is_open()).cloned()
    }

    /// Clears the indexes of these components, each in a session that the drop of
    /// its guard undoes. The component `own` has a session already.
    async fn clear(
        &self,
        components: BTreeSet<ComponentId>,
        own: Option<&ComponentId>,
    ) -> Result<Vec<(Arc<Indexes>, SessionGuard)>, IndexError> {
        let mut cleared = Vec::new();
        for component in components {
            let indexes = self.data().indexes.get(&component).cloned();
            let Some(indexes) = indexes else {
                continue;
            };
            if own == Some(&component) {
                indexes.clear().await?;
            } else {
                let guard = SessionGuard::begin(indexes.session.clone()).await?;
                indexes.clear().await?;
                cleared.push((indexes, guard));
            }
        }
        Ok(cleared)
    }

    fn failed(&self, error: GraphLogError) -> GraphLogError {
        self.owner.close(error.to_string());
        error
    }
}

#[async_trait]
impl GraphLog for InMemoryGraphLog {
    fn durability(&self) -> StorageDurability {
        StorageDurability::VOLATILE
    }

    fn stored_through(&self) -> u64 {
        self.data().last
    }

    async fn stored(&self, number: u64) -> Result<u64, GraphLogError> {
        let last = self.stored_through();
        if number <= last {
            return Ok(last);
        }
        self.owner.is_in_use()?;
        Err(GraphLogError::NotWritten(number))
    }

    async fn write(&self, write: GraphWrite) -> Result<(), GraphLogError> {
        let _turn = self.owner.turn.lock().await;
        self.owner.is_in_use()?;
        let GraphWrite {
            number,
            session: own,
            changes,
        } = write;
        let next = self.stored_through() + 1;
        if number != next {
            return Err(GraphLogError::OutOfOrder {
                given: number,
                next,
            });
        }
        let no_session = |own: &ComponentId| GraphLogError::NoSession(own.clone());
        let session = match &own {
            Some(own) => Some(self.open_session(own).ok_or_else(|| no_session(own))?),
            None => None,
        };
        let erased = changes.iter().filter_map(|change| match change {
            LogChange::Erase(component) => Some(component.clone()),
            _ => None,
        });
        let erased: BTreeSet<_> = erased.collect();
        let mut others = erased.iter().filter(|erased| Some(*erased) != own.as_ref());
        if let Some(open) = others.find(|other| self.open_session(other).is_some()) {
            return Err(GraphLogError::SessionIsOpen(open.clone()));
        }
        // A drop of this future until here undoes what was cleared.
        let cleared = self.clear(erased, own.as_ref()).await;
        let cleared = cleared.map_err(|error| self.failed(GraphLogError::NotApplied(error)))?;

        // From here on nothing suspends, so the step is applied whole.
        if let (Some(own), Some(session)) = (&own, session) {
            if !session.commit_for_a_write() {
                return Err(no_session(own));
            }
        }
        for (indexes, _guard) in cleared {
            // Its session is open, and only this call has it.
            let committed = indexes.session.commit_now();
            committed.map_err(|error| self.failed(GraphLogError::Unknown(error)))?;
        }
        let mut data = self.data();
        for change in changes {
            data.apply(change);
        }
        data.last = number;
        Ok(())
    }

    async fn get(&self, part: &LogPart, key: &[u8]) -> Result<Option<Vec<u8>>, GraphLogError> {
        self.owner.is_in_use()?;
        let data = self.data();
        Ok(data.parts.get(part).and_then(|part| part.get(key)).cloned())
    }

    async fn scan(
        &self,
        part: &LogPart,
        prefix: &[u8],
        after: Option<&[u8]>,
        limit: usize,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>, GraphLogError> {
        self.owner.is_in_use()?;
        let from = match after {
            Some(after) if after >= prefix => Bound::Excluded(after),
            _ => Bound::Included(prefix),
        };
        let data = self.data();
        let Some(values) = data.parts.get(part) else {
            return Ok(Vec::new());
        };
        let entries = values.range::<[u8], _>((from, Bound::Unbounded));
        let entries = entries.take_while(|(key, _)| key.starts_with(prefix));
        let page = entries.take(limit.max(1));
        Ok(page
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect())
    }

    async fn indexes(&self, component: &ComponentId) -> Result<IndexSet, GraphLogError> {
        self.owner.is_in_use()?;
        let indexes = {
            let mut data = self.data();
            let indexes = data.indexes.entry(component.clone());
            let indexes = indexes.or_insert_with(|| Arc::new(Indexes::new(self.archive_enabled)));
            indexes.clone()
        };
        let mut sessions = self.sessions.lock_recover();
        let session = sessions.entry(component.clone()).or_insert_with(|| {
            Arc::new(LogSession {
                owner: self.owner.clone(),
                indexes: indexes.clone(),
                depth: Mutex::new(0),
            })
        });
        Ok(IndexSet {
            element_index: indexes.elements.clone(),
            archive_index: indexes.elements.clone(),
            result_index: indexes.results.clone(),
            future_queue: indexes.futures.clone(),
            session_control: session.clone(),
        })
    }

    async fn close(&self) -> Result<(), GraphLogError> {
        let _turn = self.owner.turn.lock().await;
        self.owner.close("its owner closed it".to_owned());
        for session in self.sessions.lock_recover().values() {
            session.roll_back()?;
        }
        Ok(())
    }
}
