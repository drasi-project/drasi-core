// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The graph's side of the contract: what only the graph calls, and what stands
//! behind every handle that an author gets.
//!
//! An author needs nothing from here, and his types do not show these calls. The
//! runner of a graph (`drasi-graph-runner`) uses them, and so does the test kit.
//!
//! ```compile_fail,E0599
//! use drasi_contracts::contract::prelude::*;
//! fn step(record: Record) -> Record {
//!     record.late() // only the graph says it, with `graph_side::MarkRecord`
//! }
//! ```
//!
//! ```compile_fail,E0599
//! use drasi_contracts::contract::prelude::*;
//! fn ports(ports: &mut Ports) {
//!     ports.input("in");
//!     ports.in_ports(); // only the graph reads it, with `graph_side::ReadPorts`
//! }
//! ```
//!
//! - [`GraphSide`] is what the graph implements, once for each component.
//! - [`build`], [`outputs`], [`step`] and [`state_view`] make the handles over it,
//!   [`writes_of`] ends a step, and [`parts_of`] opens a present state.
//! - [`record`], [`record_id`] and [`position`] make a record, and [`MarkRecord`]
//!   says what it is.
//! - [`ReadPorts`], [`ReadInPort`] and [`ReadOutPort`] read what a component declares,
//!   and [`SetOutPort`] puts what the definition says in the place of it.

use std::{collections::BTreeMap, sync::Arc};

use drasi_core_types::ComponentId;
use futures_util::{future::BoxFuture, stream::BoxStream};

use super::{
    Build, Change, ChangeStream, Changes, GraphTime, Identity, InPort, IndexHandle, InstanceId,
    Need, OutPortSpec, Outputs, Position, Present, PushError, Reader, Record, RecordId, Result,
    Schema, SourceTime, StateView, Step,
};
use crate::telemetry::ScopedMetricEmitter;

/// What stands behind every handle that an author gets.
///
/// The graph makes one for each component. [`super::Outputs`], [`super::Step`],
/// [`super::StateView`], [`super::OutPort`] and [`super::Build`] are thin types over
/// it.
pub trait GraphSide: Send + Sync + 'static {
    /// Takes one step of a source, all of it or nothing (Rule C6): the records
    /// for its OUT ports, after the check of [`Self::check`], and its state.
    /// It answers when the graph has the step (in a logged graph, when the
    /// store has it, Rule L3), or at once with the refusal (Rule F3).
    ///
    /// A step may name a port with no changes. Nothing is sent there.
    fn push(&self, writes: StepWrites) -> BoxFuture<'static, Result<(), PushError>>;

    /// Runs the transforms of an OUT port and checks the result against its
    /// schema (Rule C3). It returns the changes as every reader gets them.
    ///
    /// # Errors
    ///
    /// Returns the refusal, which the author gets at once.
    fn check(&self, port: &str, changes: Changes) -> Result<Changes, PushError>;

    /// Returns whether the component declares this port for its notices.
    fn has_notice_port(&self, port: &str) -> bool;

    /// Checks that the component declares this OUT port. A handle of a port
    /// ([`super::Outputs::port`], [`super::Step::port`]) is made only when it does, so
    /// the calls below with a port get no other name.
    ///
    /// # Errors
    ///
    /// Returns [`PushError::NoSuchPort`], and [`PushError::NotRunning`] for a component
    /// that has left the graph.
    fn check_port(&self, port: &str) -> Result<(), PushError>;

    /// Returns whether the next push to this OUT port would make a reader lose
    /// its place (Rule S9).
    fn would_lose_a_reader(&self, port: &str) -> bool;

    /// The readers of an OUT port (Rule S7).
    fn readers(&self, port: &str) -> Vec<Reader>;

    /// The most records that the buffer of an OUT port holds (Rule S8).
    fn size(&self, port: &str) -> usize;

    /// Changes the size of the buffer of an OUT port (Rule S8).
    fn resize(&self, port: &str, records: usize) -> BoxFuture<'static, Result<()>>;

    /// The Graph Time now (Rule C8).
    fn graph_time(&self) -> GraphTime;

    /// Reads one value of the state of the component. `map` is empty for the
    /// values that are in no map.
    fn read(&self, map: &str, key: &str) -> BoxFuture<'static, Result<Option<Vec<u8>>>>;

    /// Reads every value of one map of the state, in the order of the keys.
    fn entries(&self, map: &str) -> BoxStream<'static, Result<(String, Vec<u8>)>>;

    /// The index store that the component declared (Rule C7).
    ///
    /// # Errors
    ///
    /// Returns an error when the component has none.
    fn index(&self) -> Result<IndexHandle>;
}

/// What one step of a component writes. The graph takes all of it or nothing
/// (Rule C6), so a step that ends with an error is undone by dropping it.
/// The writes to an index store are not here: they are in the open transaction
/// of that store.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StepWrites {
    /// The record for each OUT port, at most one for each, in the order of the
    /// pushes.
    pub records: Vec<(String, Changes)>,
    /// The new values of the state, by map and key. `None` removes the value.
    pub state: BTreeMap<(String, String), Option<Vec<u8>>>,
    /// The notices, by port and key. `None` withdraws the notice (Rule C10).
    pub notices: BTreeMap<(String, String), Option<GraphTime>>,
    /// Where the records stand in the log of the outside system, when a source
    /// said it with [`super::Push::as_of`]. A step has none.
    pub log_position: Option<u64>,
}

/// What the graph builds a component with. Its metrics are those of the telemetry scope in
/// which this is called. Outside of one they count nothing.
pub fn build(
    component_id: ComponentId,
    instance_id: InstanceId,
    name: impl Into<String>,
    identity: Option<Identity>,
    graph: Arc<dyn GraphSide>,
) -> Build {
    let metrics = ScopedMetricEmitter::current();
    let metrics = metrics.unwrap_or_else(|_| ScopedMetricEmitter::disabled());
    Build::new(
        component_id,
        instance_id,
        name.into(),
        identity,
        graph,
        metrics,
    )
}

/// The outputs of the source that `graph` stands behind.
pub fn outputs(graph: Arc<dyn GraphSide>) -> Outputs {
    Outputs::new(graph)
}

/// The state that `graph` reads. For `present_state` that is the state at the
/// moment of the call.
pub fn state_view(graph: Arc<dyn GraphSide>) -> StateView {
    StateView::new(graph)
}

/// A step of the component that `graph` stands behind.
pub fn step(graph: &Arc<dyn GraphSide>) -> Step<'_> {
    Step::new(graph)
}

/// What a step wrote, for the graph to take. A step that failed is dropped
/// instead.
pub fn writes_of(step: Step<'_>) -> StepWrites {
    step.into_writes()
}

/// The position in the log of the outside system, when the author named it with
/// [`Present::as_of`], and the changes that make the state.
pub fn parts_of(present: Present) -> (Option<u64>, ChangeStream) {
    present.into_parts()
}

/// The place `number` of the epoch `epoch` in the numbers of an OUT port.
pub const fn position(epoch: u64, number: u64) -> Position {
    Position { epoch, number }
}

/// The id of a record: the OUT port that it was pushed to, its place there, and
/// the record that caused it (Rule C9).
pub fn record_id(
    component: ComponentId,
    port: impl Into<String>,
    position: Position,
    cause: Option<RecordId>,
) -> RecordId {
    RecordId::new(component, port.into(), position, cause)
}

/// The live record that a component gets through its IN port `port`.
pub fn record(
    id: RecordId,
    port: impl Into<Arc<str>>,
    changes: impl Into<Arc<[Change]>>,
    source_time: SourceTime,
) -> Record {
    Record {
        id,
        port: port.into(),
        changes: changes.into(),
        source_time,
        schema: None,
        late: false,
        starting_data: false,
        notice: false,
    }
}

/// What only the graph says of a record.
pub trait MarkRecord: Sized {
    /// Gives the record the schema of the OUT port that the IN port reads. The
    /// graph does it for live records and for starting data, whoever gives that. It
    /// copies nothing: every record of the port shares the one schema.
    #[must_use]
    fn with_schema(self, sender: &OutPortSpec) -> Self;

    /// Gives the record these changes, which the transforms of an IN port made of its own
    /// (Rule C4). What the sender said of the form of its records holds no more, but for
    /// the label of its rows: no transform changes that.
    #[must_use]
    fn with_changes(self, changes: Changes) -> Self;

    /// Marks the record as late (Rule C5).
    #[must_use]
    fn late(self) -> Self;

    /// Marks the record as starting data (Rules B2, B3).
    #[must_use]
    fn starting_data(self) -> Self;

    /// Marks the record as a notice (Rule C10).
    #[must_use]
    fn notice(self) -> Self;
}

impl MarkRecord for Record {
    fn with_schema(mut self, sender: &OutPortSpec) -> Self {
        self.schema = Some(sender.shared_schemas());
        self
    }

    fn with_changes(mut self, changes: Changes) -> Self {
        let rows = self.row_label().map(Schema::row);
        self.schema = rows.map(|rows| Arc::new(vec![rows]));
        self.changes = changes.into();
        self
    }

    fn late(mut self) -> Self {
        self.late = true;
        self
    }

    fn starting_data(mut self) -> Self {
        self.starting_data = true;
        self
    }

    fn notice(mut self) -> Self {
        self.notice = true;
        self
    }
}

/// What the graph reads of the ports and the needs that a component declares.
pub trait ReadPorts {
    /// The IN ports of a component to which the definition gives `inputs`, the
    /// names of its IN ports there. With [`super::Ports::inputs`] that is one port for
    /// each of them, in their order. Without it, the ports are those that the
    /// component declares.
    ///
    /// # Errors
    ///
    /// Returns a permanent error with every fault: `inputs.<name>` for an input that has
    /// no IN port, and `ports.<name>` (or the place of [`InPort::named_at`]) for a port
    /// that the component names and the definition does not give.
    fn in_ports_for(&self, inputs: &[&str]) -> Result<Vec<InPort>>;

    /// The IN ports that the component names. Beside [`super::Ports::inputs`] each is one
    /// of the inputs of the definition: [`ReadPorts::in_ports_for`] puts them together.
    fn in_ports(&self) -> &[InPort];

    /// Returns whether each input of the definition has an IN port of its own.
    fn has_inputs_of_definition(&self) -> bool;

    /// The OUT ports.
    fn out_ports(&self) -> &[OutPortSpec];

    /// The ports for notices.
    fn notice_ports(&self) -> &[String];

    /// What the component cannot be built without.
    fn needed(&self) -> &[Need];

    /// What the component uses when it is given.
    fn accepted(&self) -> &[Need];
}

/// What the graph reads of an IN port that a component declares.
pub trait ReadInPort {
    /// The name of the port. It is empty for the port of [`super::Ports::inputs`], which
    /// stands for several.
    fn name(&self) -> &str;

    /// The labels that the port wants.
    fn wanted_labels(&self) -> &[String];
}

/// What the graph reads of an OUT port that a component declares.
pub trait ReadOutPort {
    /// Returns whether a reader of the port can start from a present state. In
    /// the ports that [`super::ComponentType::ports`] gives, no port does when
    /// the component has no `present_state`.
    fn gives_state(&self) -> bool;

    /// The name of the port.
    fn name(&self) -> &str;

    /// What the port carries. None means that the component does not say.
    fn schemas(&self) -> &[Schema];
}

/// What only the graph says of an OUT port.
pub trait SetOutPort {
    /// The port carries this, whatever the component declares: a schema in the definition
    /// takes the place of the one in the code (Rule C3).
    fn set_schemas(&mut self, schemas: impl IntoIterator<Item = Schema>);

    /// The port has transforms and the definition says nothing of what comes out of them,
    /// so its records are not checked (Rule C3). The label of its rows stays: no transform
    /// changes that.
    fn forget_schemas(&mut self);
}
