// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
};

use drasi_contracts::{contract::prelude::*, sync::MutexExt as _};
use drasi_graph_runner::Doing;
use futures::stream::{unfold, BoxStream};
use serde::de::DeserializeOwned;
use tokio::sync::broadcast::{self, error::RecvError, Receiver};

use super::{function::read, only_drasi_lib, Builds, NoSettings, Program, RowChange};
use crate::{lib_core::api::WeakInstance, DrasiError};

/// The rows in the state of a view, by input port and id.
const ROWS: &str = "rows";
/// The number of the last change that is in the rows.
const LAST: &str = "last";
/// The records of changes that a stream of the program can be behind.
const BEHIND: usize = 1000;

/// The program's hand on a results view: a reaction that keeps the rows of its inputs
/// as they are now ([`crate::DrasiLib::add_results_view`] and
/// [`crate::DrasiLib::results_view`]).
///
/// ```no_run
/// use drasi_lib::{contract::prelude::StreamExt, DrasiLib};
///
/// #[derive(Debug, serde::Deserialize)]
/// struct Order { id: String, total: f64 }
///
/// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
/// let big = core.add_results_view("dashboard", ["big-orders"]).await?;
/// let now: Vec<Order> = big.rows().await?;
/// println!("{now:?}");
/// let mut changes = big.changes::<Order>();
/// while let Some(change) = changes.next().await {
///     println!("{:?}", change?);
/// }
/// # Ok(())
/// # }
/// ```
pub struct ResultsView {
    name: String,
    id: ComponentId,
    instance: WeakInstance,
    view: Arc<Shared>,
    /// Where the last [`Self::rows`] ended, for [`Self::changes`] to go on from.
    read: Mutex<Option<Changed>>,
}

impl std::fmt::Debug for ResultsView {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "ResultsView({})", self.name)
    }
}

impl ResultsView {
    pub(crate) fn new(
        name: String,
        id: ComponentId,
        instance: WeakInstance,
        program: &Program,
    ) -> Self {
        Self {
            name,
            view: program.view(&id),
            id,
            instance,
            read: Mutex::default(),
        }
    }

    /// Every row as it is now, in no order that means something. It waits until the view
    /// has what its inputs held when it started, so on an instance that is not started it
    /// waits for the start.
    ///
    /// # Errors
    ///
    /// Returns an error for a row that does not fit `T`, for a view that has stopped or
    /// failed, and for one that left the graph.
    pub async fn rows<T: DeserializeOwned>(&self) -> crate::Result<Vec<T>> {
        // First, so that no change is lost between the rows and the stream.
        let mut changes = self.view.subscribe();
        let state = self.when_loaded().await?;
        let rows = loop {
            let last = last_of(&state).await?;
            let rows = state.map(ROWS).entries::<Item>();
            let rows: Vec<_> = rows.try_collect().await.map_err(refused)?;
            if last_of(&state).await? == last {
                changes.after = last;
                break rows;
            }
        };
        *self.read.lock_recover() = Some(changes);
        let rows = rows.iter().map(|(_, row)| read(row).map_err(refused));
        rows.collect()
    }

    /// Each change of a row, in order: those after the last [`Self::rows`] of this hand,
    /// or, without one, those from now on. The stream ends when the view leaves the
    /// graph and when the instance is shut down.
    ///
    /// The program can be a thousand records behind. When it falls further behind, the
    /// stream gives an error and ends: read the rows again, and go on from there.
    ///
    /// What the view starts with is no change. A view that was stopped and is started
    /// again goes on, and the stream then has what it missed. After a start at which it
    /// began again, read the rows again too.
    pub fn changes<T: DeserializeOwned + Send + 'static>(
        &self,
    ) -> BoxStream<'static, crate::Result<RowChange<T>>> {
        let changes = self.read.lock_recover().take();
        let changes = changes.unwrap_or_else(|| self.view.subscribe());
        let next = |changes: Option<Changed>| async move {
            let mut changes = changes?;
            match changes.next().await? {
                Ok(change) => Some((RowChange::of(&change).map_err(refused), Some(changes))),
                Err(error) => Some((Err(error), None)),
            }
        };
        unfold(Some(changes), next).boxed()
    }

    /// The state of the view, when it has its starting data.
    async fn when_loaded(&self) -> crate::Result<StateView> {
        let mut changes = self.instance.changes()?;
        loop {
            match self.instance.doing(&self.name, &self.id)? {
                Some(Doing::Processes | Doing::Waits) => {
                    if let Some(state) = self.view.state.lock_recover().clone() {
                        return Ok(state);
                    }
                }
                Some(Doing::Stopped | Doing::Failed) if self.view.ran.load(Ordering::Acquire) => {
                    return Err(DrasiError::invalid_state(format!(
                        "the results view `{}` does not run, so it does not have the rows of now",
                        self.name
                    )));
                }
                _ => {}
            }
            // What changes from the look on ends the wait.
            changes.next().await?;
        }
    }
}

async fn last_of(state: &StateView) -> crate::Result<u64> {
    let last = state.get(LAST).await.map_err(refused)?;
    Ok(last.unwrap_or_default())
}

fn refused(error: Error) -> DrasiError {
    DrasiError::invalid_state(format!(
        "the rows of a results view cannot be read: {error}"
    ))
}

/// The changes of one record, with its number.
type Numbered = (u64, Arc<[Change]>);

/// The changes that one stream has still to give.
struct Changed {
    records: Receiver<Numbered>,
    waiting: VecDeque<Change>,
    /// The number of the last record that the program has.
    after: u64,
}

impl Changed {
    /// None when the view has left the graph.
    async fn next(&mut self) -> Option<crate::Result<Change>> {
        loop {
            if let Some(change) = self.waiting.pop_front() {
                return Some(Ok(change));
            }
            match self.records.recv().await {
                Ok((number, changes)) if number > self.after => {
                    self.after = number;
                    self.waiting.extend(changes.iter().cloned());
                }
                Ok(_) => {}
                Err(RecvError::Lagged(records)) => {
                    return Some(Err(DrasiError::invalid_state(format!(
                        "too slow to keep up with the results view: {records} records were \
                         dropped. Read the rows again, and go on from there"
                    ))));
                }
                Err(RecvError::Closed) => return None,
            }
        }
    }
}

/// What a view and the hands on it share. It stays when the component gets a new object.
pub(super) struct Shared {
    state: Mutex<Option<StateView>>,
    /// Its work has begun once, so a view that is stopped now will not run by itself.
    ran: AtomicBool,
    sent: AtomicU64,
    /// None when the view has left the graph.
    changes: Mutex<Option<broadcast::Sender<Numbered>>>,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            ran: AtomicBool::default(),
            sent: AtomicU64::default(),
            changes: Mutex::new(Some(broadcast::Sender::new(BEHIND))),
        }
    }
}

impl Shared {
    fn subscribe(&self) -> Changed {
        let changes = self.changes.lock_recover();
        let ended = || broadcast::Sender::new(1).subscribe();
        Changed {
            records: changes.as_ref().map_or_else(ended, |it| it.subscribe()),
            waiting: VecDeque::new(),
            after: 0,
        }
    }

    pub(super) fn close(&self) {
        *self.changes.lock_recover() = None;
    }
}

/// The reaction that keeps the rows of its inputs: `drasi.reaction/results-view`. The
/// rows are its state, so they go when it begins again.
pub(super) struct View {
    id: ComponentId,
    program: Program,
    shared: Arc<Shared>,
}

#[component("drasi/results-view")]
impl Reaction for View {
    type Settings = NoSettings;

    fn ports(_: &NoSettings, ports: &mut Ports) -> Result<()> {
        ports.inputs();
        Ok(())
    }

    fn build(_: NoSettings, _: &Build) -> Result<Self> {
        only_drasi_lib()
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        let mut rows = step.state().map(ROWS);
        let mut changed = Vec::new();
        for change in record.changes() {
            // No name of a port has `/`.
            let key = format!("{}/{}", record.port(), change.id());
            let mut change = change.clone();
            if change.before().is_none() && !record.is_starting_data() {
                if let Some(before) = rows.get::<Item>(&key).await? {
                    change = change.with_before(before);
                }
            }
            match change.item() {
                Some(row) => rows.put(&key, row).await?,
                // It never had this row.
                None if change.before().is_none() => continue,
                None => rows.remove(&key).await?,
            }
            changed.push(match change.item() {
                Some(row) if change.before().is_none() => Change::insert(row.clone()),
                _ => change,
            });
        }
        if record.is_starting_data() || changed.is_empty() {
            return Ok(());
        }
        let last: Option<u64> = step.state().get(LAST).await?;
        let sent = self.shared.sent.load(Ordering::Acquire);
        let number = sent.max(last.unwrap_or_default()) + 1;
        step.state().put(LAST, number).await?;
        self.shared.sent.store(number, Ordering::Release);
        if let Some(changes) = &*self.shared.changes.lock_recover() {
            // Nobody has to listen.
            let _ = changes.send((number, changed.into()));
        }
        Ok(())
    }

    async fn run(&self) -> Result<()> {
        self.shared.ran.store(true, Ordering::Release);
        Ok(())
    }

    async fn dispose(&mut self, data: Data) -> Result<()> {
        if data == Data::Erase {
            self.shared.close();
            self.program.0.views.lock_recover().remove(&self.id);
        }
        Ok(())
    }
}

/// Builds the results views.
pub(super) struct Views(pub(super) Program);

impl Builds for Views {
    fn build(
        &self,
        _: &serde_json::Value,
        build: &Build,
        state: StateView,
    ) -> Result<drasi_contracts::contract::ComponentObject> {
        let id = build.component_id.clone();
        let shared = self.0.view(&id);
        *shared.state.lock_recover() = Some(state);
        let program = self.0.clone();
        let view = View {
            id,
            program,
            shared,
        };
        Ok(view.into_object())
    }
}
