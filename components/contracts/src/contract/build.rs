// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{fmt, sync::Arc};

use drasi_core_types::{
    interface::{ElementArchiveIndex, ElementIndex, FutureQueue, ResultIndex},
    ComponentId,
};

use super::{graph_side::GraphSide, Result};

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
    /// The name of the component in the definition.
    pub name: String,
    /// The identity provider, for a component that declared it (Rule K4).
    pub identity: Option<Identity>,
    graph: Arc<dyn GraphSide>,
}

impl Build {
    pub(super) fn new(
        component_id: ComponentId,
        instance_id: InstanceId,
        name: String,
        identity: Option<Identity>,
        graph: Arc<dyn GraphSide>,
    ) -> Self {
        Self {
            component_id,
            instance_id,
            name,
            identity,
            graph,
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
