// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{fmt, sync::Arc};

use drasi_core_types::{
    interface::{ElementArchiveIndex, ElementIndex, FutureQueue, ResultIndex},
    ComponentId,
};

use super::{graph_side::GraphSide, Result};
use crate::telemetry::ScopedMetricEmitter;

/// The id of the instance of DrasiLib that a component is in.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct InstanceId(Arc<str>);

impl InstanceId {
    /// The id with this text.
    pub fn new(id: impl Into<Arc<str>>) -> Self {
        Self(id.into())
    }

    /// The text of the id.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for InstanceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The identity provider that the definition gives to a component. The calls
/// that give credentials come with the step that puts the plugin SDK on this
/// contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// The name of the provider in the definition.
    pub name: String,
}

/// What a component is built with.
pub struct Build {
    /// The id of the component. It stays when the component gets another name.
    pub component_id: ComponentId,
    /// The id of the instance.
    pub instance_id: InstanceId,
    /// The name of the component in the definition. An object that is built only to erase what
    /// an earlier one has left has the ID of the component at the end of it.
    pub name: String,
    /// The identity provider, for a component that declared it (Rule K4).
    pub identity: Option<Identity>,
    graph: Arc<dyn GraphSide>,
    metrics: ScopedMetricEmitter,
}

impl Build {
    pub(super) fn new(
        component_id: ComponentId,
        instance_id: InstanceId,
        name: String,
        identity: Option<Identity>,
        graph: Arc<dyn GraphSide>,
        metrics: ScopedMetricEmitter,
    ) -> Self {
        Self {
            component_id,
            instance_id,
            name,
            identity,
            graph,
            metrics,
        }
    }

    /// The index store of the component, to own for its whole life (Rule C7).
    ///
    /// # Errors
    ///
    /// Returns an error when the component has none.
    pub fn index(&self) -> Result<IndexHandle> {
        self.graph.index()
    }

    /// The door to the metrics that only the component can count: a counter, a gauge or a
    /// histogram. What the graph can count of a component, such as its records, it counts
    /// itself.
    ///
    /// ```
    /// # use drasi_contracts::contract::prelude::*;
    /// use drasi_contracts::telemetry::Gauge;
    ///
    /// # #[derive(Settings)]
    /// # struct Settings {}
    /// struct BigOrders {
    ///     rows: Gauge,
    /// }
    ///
    /// # #[component("example/big-orders")]
    /// # impl ContinuousModel for BigOrders {
    /// # type Settings = Settings;
    /// # fn ports(_: &Settings, ports: &mut Ports) -> Result<()> {
    /// #     ports.input("in");
    /// #     Ok(())
    /// # }
    /// fn build(settings: Settings, build: &Build) -> Result<Self> {
    ///     let rows = build.metrics().gauge("live_results", MetricUnit::Rows, "Rows of the result")?;
    ///     Ok(Self { rows })
    /// }
    ///
    /// async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
    ///     self.rows.increment(record.changes().len() as f64);
    ///     Ok(())
    /// }
    /// # }
    /// ```
    ///
    /// - The series is `drasi.plugin.<kind>.<name>`, with the labels of the component: here
    ///   `drasi.plugin.example-continuous-model-big-orders.live_results`.
    /// - A name has small letters, digits, `_`, `-` and `.`, begins with a letter, and is not
    ///   longer than 114 characters. A wrong name fails the component, and the graph does not
    ///   try it again. So does a name that the component has already with another unit, or
    ///   with other labels.
    /// - When telemetry is off, or the registry of the host refuses the metric, the metric
    ///   counts nothing and the component works all the same. So an author never asks if
    ///   telemetry is on. Example: the registry has no room, or another component of the same
    ///   kind has the metric with other labels. The log then says what is missing.
    /// - A new object of the component goes on with the same series. A gauge shows what the
    ///   active object says: what one says that is not active yet is shown when it is.
    pub fn metrics(&self) -> ScopedMetricEmitter {
        self.metrics.clone()
    }
}

/// The indexes of a component, with the calls that the query engine makes.
/// Each call is a part of the step that runs, and an error outside a step.
///
/// One call is different: the joins of a query ([`ElementIndex::set_joins`]) are
/// a setting of the index and not data, so a component calls it in `start`.
#[derive(Clone)]
pub struct IndexHandle {
    /// The graph elements and their match slots.
    pub elements: Arc<dyn ElementIndex>,
    /// The earlier versions of elements. They only grow in number, so a store has an
    /// archive only for a component that asks for it with [`super::Need::Archive`].
    pub archive: Option<Arc<dyn ElementArchiveIndex>>,
    /// The accumulators of a query.
    pub results: Arc<dyn ResultIndex>,
    /// The query's own stored list of due work, in the same transaction as its
    /// state (Rule C10). [`super::Step::notify_at`] wakes the component when the
    /// time comes.
    pub delayed: Arc<dyn FutureQueue>,
}
