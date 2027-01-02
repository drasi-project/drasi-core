// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a logged graph begins from: its definition, which the caller has (LG5), and what its
//! log has of the processes before (L4). It is read here, before there is a graph, so nothing
//! holds a lock, and nothing is written.

use std::{
    any::Any,
    collections::BTreeMap,
    error::Error,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::Arc,
    time::Duration,
};

use drasi_contracts::{contract::ComponentId, Role};
use drasi_core_types::interface::{GraphLog, GraphLogError, LogPart};
use futures_util::FutureExt;

use crate::{
    session::text,
    stored_form::{StoredData, StoredGraph},
    ComponentPlan, Input, RunnerError, Start,
};

/// The whole definition of a logged graph, as it is now: what
/// [`Runner::logged`](crate::Runner::logged) begins with.
///
/// The definition is not in the log (LG5). What the log has and this lacks leaves the log with
/// the first write, with all of its data. So a component that has no plan now is named here too
/// ([`Self::without_a_plan`]).
#[derive(Clone, Default)]
pub struct WholeGraph {
    /// Every component that has a plan. A bootstrap provider comes before the component that
    /// names it, as for [`Runner::add`](crate::Runner::add). When the provider has no plan
    /// itself, the component starts with
    /// [`Start::FromMissingProvider`](crate::Start::FromMissingProvider): the log may have
    /// nothing of the provider. A switch is as the user set it last.
    pub components: Vec<ComponentPlan>,
    /// Every other component of the definition: one whose plugin is not installed now, for
    /// example. The runner keeps each one that the log has as a **place holder**. For the flow,
    /// for the store and for every other component, a place holder is a component of the plan
    /// that is at rest and has no object: its data, its buffers and its places stay (LG2), and
    /// its readers go on. The one difference: the runner does not know its plan, so it can get
    /// no object until [`Runner::gets_its_plan`](crate::Runner::gets_its_plan) gives the plan.
    /// Then the result is the same as if the graph had begun with that plan.
    ///
    /// One that the log lacks has nothing to keep, and is not in the graph. It comes with
    /// [`Runner::add`](crate::Runner::add).
    pub without_a_plan: Vec<WithoutAPlan>,
    /// Every connection, also one with a component without a plan at an end. Such a connection
    /// is made only when the log has it. The others are in
    /// [`Runner::inputs_not_connected`](crate::Runner::inputs_not_connected).
    pub inputs: Vec<Input>,
    /// LG3: the components whose erase ([`Runner::leaves`](crate::Runner::leaves)) was open when the
    /// last process ended. It is open until the log has what follows it: the removal of the
    /// component, or its new beginning. The log does not always show that an erase is open. Also
    /// when it has the whole erase, two kinds look as if they had stayed: a source, and a reader
    /// that never had its starting data. Each component that is named here is erased before
    /// anything else of it happens. One that `components` lacks is erased all the same, so it can
    /// be here or not. One that has no plan is erased as one that has a plan: it stays in the
    /// graph, and has nothing.
    ///
    /// A controller that keeps a record with the data ([`Runner::built`](crate::Runner::built)) needs
    /// no list: an erase that is open is one whose record does not fit, or that has none.
    pub open_erases: Vec<ComponentId>,
}

/// What the definition says of a component that has no plan now. Everything here is known
/// without its plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WithoutAPlan {
    /// Its id.
    pub id: ComponentId,
    /// Its name in the definition.
    pub name: String,
    /// Its role. The flow of a logged graph must know each reaction (L3).
    pub role: Role,
    /// Its way to start. The provider of [`Start::FromProvider`] need not be in the graph.
    pub start: Start,
    /// F1: whether its switch is on, as the user set it last.
    pub switched_on: bool,
    /// C5: the window of its join ([`ComponentPlan::reorder_window`]).
    pub reorder_window: Duration,
}

/// How many rows are read from the log at once.
const PAGE: usize = 1_000;

/// All that the log has of a graph.
pub(crate) struct Found {
    pub(crate) graph: StoredGraph,
    pub(crate) components: BTreeMap<ComponentId, StoredData>,
    /// The number of the last write that the log has.
    pub(crate) writes: u64,
}

impl WholeGraph {
    /// The components whose data the runner needs.
    pub(crate) fn ids(&self) -> impl Iterator<Item = ComponentId> + '_ {
        let planned = self.components.iter().map(|plan| plan.id.clone());
        planned.chain(self.without_a_plan.iter().map(|it| it.id.clone()))
    }
}

/// L4: reads the flow, and the data of each of these components.
pub(crate) async fn read(
    log: &dyn GraphLog,
    components: impl IntoIterator<Item = ComponentId>,
) -> Result<Found, RunnerError> {
    let graph = StoredGraph::read(rows(log, LogPart::Flow).await?);
    let graph = graph.map_err(not_read)?;
    let mut found = BTreeMap::new();
    for component in components {
        let rows = rows(log, LogPart::Component(component.clone())).await?;
        found.insert(component, StoredData::read(rows).map_err(not_read)?);
    }
    // The log is code of the host.
    let writes = catch_unwind(AssertUnwindSafe(|| log.stored_through()));
    let writes = writes.map_err(|panic| not_read(a_panic(&*panic)))?;
    Ok(Found {
        graph,
        components: found,
        writes,
    })
}

fn not_read(error: impl Error + Send + Sync + 'static) -> RunnerError {
    RunnerError::LogNotRead(Arc::new(error))
}

fn a_panic(panic: &(dyn Any + Send)) -> GraphLogError {
    GraphLogError::Closed(format!("a panic of the store: {}", text(panic)))
}

async fn rows(log: &dyn GraphLog, part: LogPart) -> Result<Vec<(Vec<u8>, Vec<u8>)>, RunnerError> {
    let mut rows: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    loop {
        let after = rows.last().map(|(key, _)| key.as_slice());
        // The log is code of the host.
        let page = async { log.scan(&part, &[], after, PAGE).await };
        let page = AssertUnwindSafe(page).catch_unwind();
        let page = page.await.unwrap_or_else(|panic| Err(a_panic(&*panic)));
        match page {
            Ok(page) if page.is_empty() => return Ok(rows),
            Ok(mut page) => rows.append(&mut page),
            Err(error) => return Err(not_read(error)),
        }
    }
}
