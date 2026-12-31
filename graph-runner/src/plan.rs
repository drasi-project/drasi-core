// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{collections::BTreeMap, num::NonZeroUsize, sync::Arc, time::Duration};

use drasi_contracts::{
    contract::{
        graph_side::{ReadOutPort, ReadPorts},
        ComponentId, IndexHandle, Need, OutPortSpec, Ports,
    },
    definition::TransformEntry,
    Role,
};
use drasi_core_types::interface::SessionControl;
use drasi_graph_flow::{ComponentDefinition, Start as FlowStart};

use crate::StateStore;

/// The most records that a buffer holds when the definition does not say it.
pub const DEFAULT_BUFFER: NonZeroUsize = const {
    match NonZeroUsize::new(1000) {
        Some(size) => size,
        None => NonZeroUsize::MIN,
    }
};

/// How a component that has inputs starts (B1 to B3).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Start {
    /// B1: empty.
    Empty,
    /// B2: from the present state of each sender. A sender whose port gives none
    /// adds nothing.
    #[default]
    FromInputs,
    /// B3: from this bootstrap provider, which is in the graph already.
    FromProvider(ComponentId),
    /// B3: from a bootstrap provider that is not in the graph yet. The component cannot
    /// run before [`Runner::replan`](crate::Runner::replan) names the provider (T2).
    FromMissingProvider,
}

impl Start {
    pub(crate) fn of_flow(&self) -> FlowStart {
        match self {
            Self::Empty => FlowStart::Empty,
            Self::FromInputs => FlowStart::FromInputs,
            Self::FromProvider(_) | Self::FromMissingProvider => FlowStart::FromProvider,
        }
    }
}

/// The index store of one component (C7), with the session that its indexes write
/// in. No other component writes in this session.
#[derive(Clone)]
pub struct IndexStore {
    /// What the component gets from its `Build`.
    pub handle: IndexHandle,
    /// C6: the runner begins it before each step, and commits it or rolls it back
    /// with the step. A step in which a change of an index failed is rolled back,
    /// whatever the component answers.
    pub session: Arc<dyn SessionControl>,
}

/// What the runner must know of a component before it runs.
#[derive(Clone)]
pub struct ComponentPlan {
    /// Its id, which every call names.
    pub id: ComponentId,
    /// Its name in the definition.
    pub name: String,
    /// Its role: the one of its object (`ComponentObject::role`). The flow of a logged graph
    /// gives a reaction a record only when the store has it (L3), so it must know each one, and
    /// [`Runner::built`](crate::Runner::built) refuses an object with another role.
    pub role: Role,
    /// Its ports, as `ComponentType::ports` gives them.
    pub ports: Ports,
    /// Its way to start, when it has inputs.
    pub start: Start,
    /// F1: whether its switch is on at first.
    pub switched_on: bool,
    /// The size of the buffer of an OUT port, by the name of the port. A port
    /// that is not here has [`DEFAULT_BUFFER`].
    pub buffers: BTreeMap<String, NonZeroUsize>,
    /// C3, C4: the transforms of an IN port or of an OUT port, by the name of the port and
    /// in their order. A plan with one that is refused is refused
    /// ([`RunnerError::RefusedTransform`](crate::RunnerError::RefusedTransform)).
    pub transforms: BTreeMap<String, Vec<TransformEntry>>,
    /// C5: the window in which its join puts records back in order: how long a record waits
    /// at most for a sender that lags, from when the record arrived. A part of a millisecond does not count.
    pub reorder_window: Duration,
    /// Where its state is kept in a memory graph. None: in memory. A logged graph has the state
    /// in its log, and refuses a plan that names a store
    /// ([`RunnerError::HasItsOwnStore`](crate::RunnerError::HasItsOwnStore)).
    pub state: Option<Arc<dyn StateStore>>,
    /// Its index store in a memory graph, for a continuous model or a reaction that asks for one: its
    /// ports have `Need::IndexStore`. Without that the store is not used. An
    /// archive ([`IndexHandle::archive`]) only grows, so the component gets it only when
    /// its ports have `Need::Archive`.
    ///
    /// A logged graph has the indexes and the archive in its log, and refuses a plan that names
    /// a store, as for the state.
    pub index: Option<IndexStore>,
}

impl ComponentPlan {
    /// A component that starts from its inputs, with its switch on, buffers of
    /// the default size, ports without transforms, a join that never waits and its state in memory,
    /// and no index store.
    pub fn new(id: ComponentId, name: impl Into<String>, role: Role, ports: Ports) -> Self {
        Self {
            id,
            name: name.into(),
            role,
            ports,
            start: Start::default(),
            switched_on: true,
            buffers: BTreeMap::new(),
            transforms: BTreeMap::new(),
            reorder_window: Duration::ZERO,
            state: None,
            index: None,
        }
    }

    /// What the flow knows of the component.
    pub(crate) fn definition(&self) -> ComponentDefinition {
        self.definition_in(self.ports.out_ports())
    }

    /// The same with its OUT ports in the order of these.
    pub(crate) fn definition_in(&self, outs: &[OutPortSpec]) -> ComponentDefinition {
        let size = |name: &str| self.buffers.get(name).copied().unwrap_or(DEFAULT_BUFFER);
        let outs = outs.iter();
        ComponentDefinition {
            start: self.start.of_flow(),
            switched_on: self.switched_on,
            grows_before_push: false,
            window: u64::try_from(self.reorder_window.as_millis()).unwrap_or(u64::MAX),
            read_ahead: NonZeroUsize::MIN,
            ports: outs.map(|port| size(port.name())).collect(),
        }
    }

    /// K4: what the ports need of the runner and the plan of a memory graph does not have. The
    /// runner cannot see if a state store is on disk, and has no part in an identity.
    pub(crate) fn lacks(&self) -> Option<Need> {
        let archive = |index: &IndexStore| index.handle.archive.is_some();
        let has = |need: Need| match need {
            Need::IndexStore => self.index.is_some(),
            Need::Archive => self.index.as_ref().is_some_and(archive),
            Need::StateStore | Need::Identity => true,
        };
        self.ports.needed().iter().copied().find(|need| !has(*need))
    }
}

/// An IN port of a reader, and the OUT port that it subscribes to (C1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Input {
    /// The reader.
    pub reader: ComponentId,
    /// Its IN port.
    pub in_port: String,
    /// The sender.
    pub sender: ComponentId,
    /// Its OUT port.
    pub out_port: String,
}
