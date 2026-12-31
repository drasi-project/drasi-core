// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The steps the graph's controller executes when it reconciles, in order,
//! for tests that check them against the configuration change that asked
//! for them (specification 7.7).
//!
//! [`record`] starts recording the steps of the graph whose execution scope
//! is an instance's ID: each reconciliation it commits ([`Step::Committed`],
//! with the mutations the controller planned), each resource it constructs
//! or releases, each component operation it launches and each connection it
//! binds or unbinds. Nothing is recorded while no recording is active, and
//! the hooks exist only with the `test-support` feature.
//! [`checks`] holds the checkers tests run over a recording.

use crate::graph::{
    ComponentId, DesiredTopology, DisposeReason, EdgeDefinition, ResourceId, StateIntent,
};
use drasi_contracts::sync::MutexExt as _;
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex, Weak},
};

pub mod checks;
pub mod harness;

/// One step the controller executed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// A reconciliation committed its desired topology; the controller's
    /// plan for it. The connections it unbinds are recorded just before.
    Committed(Box<CommittedPlan>),
    /// A resource was constructed.
    Constructed(ResourceId),
    /// A resource was shut down and released.
    Released(ResourceId),
    /// An operation of a component was launched.
    Launched {
        /// The component.
        component: ComponentId,
        /// The operation.
        operation: ComponentOperation,
    },
    /// The new object of a component has taken the place of the old one, which waits for its
    /// `dispose`.
    Exchanged {
        /// The component.
        component: ComponentId,
        /// Which object came, and what becomes of the one that it replaced.
        exchange: Exchange,
    },
    /// The open all-or-nothing change has ended as applied: the objects that were kept go.
    ChangeEnded,
    /// A connection was bound.
    Bound(EdgeDefinition),
    /// A bound connection was unbound at a commit.
    Unbound(EdgeDefinition),
}

/// What an exchange did with the two objects of a component.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exchange {
    /// A new object came, and the old one goes.
    New,
    /// A new object came with an open change, and the old one is kept until that ends.
    KeepsTheOld,
    /// The change is put back: the kept object came back, and the one of the change goes.
    ComesBack,
}

/// A component operation the controller launches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComponentOperation {
    /// Construct and initialize a new object.
    Create,
    /// Construct and initialize a new object beside the active one.
    Stage,
    /// Dispose of the object beside the active one.
    Discard {
        /// It was the active one before; else it has never been.
        replaced: bool,
    },
    /// Apply an accepted update to the existing object.
    Reconfigure,
    /// Start it.
    Start,
    /// Stop it; with a retirement, the object is then retired.
    Stop(Option<(DisposeReason, StateIntent)>),
    /// Stop it if needed and dispose of it.
    Dispose(Option<(DisposeReason, StateIntent)>),
}

/// The mutations one committed reconciliation planned, as the controller
/// computed them from the desired topology and the observed graph.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommittedPlan {
    /// The graph revision the commit produced.
    pub revision: u64,
    /// New components.
    pub create: BTreeSet<ComponentId>,
    /// Components whose object goes before the next one is built.
    pub replace: BTreeSet<ComponentId>,
    /// Components whose new object is built beside the one that they have.
    pub beside: BTreeSet<ComponentId>,
    /// Components updated on their existing objects.
    pub update: BTreeSet<ComponentId>,
    /// Components removed.
    pub remove: BTreeSet<ComponentId>,
    /// Removed components whose owned state is erased.
    pub erase: BTreeSet<ComponentId>,
    /// Components restarted without reconstruction.
    pub restart: BTreeSet<ComponentId>,
    /// Components whose name changed, and nothing else that rebuilds them.
    pub renamed: BTreeSet<ComponentId>,
    /// Components whose graph-held metadata (lifecycle policy, input merge,
    /// provided resources or
    /// plugin identity) changed without a rebuild.
    pub metadata: BTreeSet<ComponentId>,
    /// Connections (re)bound: new ones and existing ones whose binding is
    /// rebuilt.
    pub rebind: BTreeSet<EdgeDefinition>,
    /// Connections removed.
    pub unbind: BTreeSet<EdgeDefinition>,
    /// Existing connections whose policy changed in place, without
    /// rebinding.
    pub relink: BTreeSet<EdgeDefinition>,
    /// Resources (re)constructed.
    pub resources: BTreeSet<ResourceId>,
    /// Resources removed.
    pub remove_resources: BTreeSet<ResourceId>,
}

impl CommittedPlan {
    /// Fills the facts that compare the topology before the commit, `old`,
    /// with the committed one, `new`.
    pub(crate) fn compare(&mut self, old: &DesiredTopology, new: &DesiredTopology) {
        let rebuilt = |id: &ComponentId| {
            self.create.contains(id)
                || self.replace.contains(id)
                || self.update.contains(id)
                || self.remove.contains(id)
        };
        type Links<'t> = (
            Option<&'t BTreeSet<ResourceId>>,
            Option<&'t crate::graph::PluginIdentity>,
        );
        fn links<'t>(topology: &'t DesiredTopology, id: &ComponentId) -> Links<'t> {
            (
                topology
                    .component_resources
                    .get(id)
                    .filter(|resources| !resources.is_empty()),
                topology.component_plugins.get(id),
            )
        }
        for node in &new.components {
            let id = node.descriptor.id();
            let Some(before) = old.components.iter().find(|old| old.descriptor.id() == id) else {
                continue;
            };
            if before.name != node.name {
                self.renamed.insert(id.clone());
            }
            if !rebuilt(id)
                && (before.lifecycle != node.lifecycle || links(old, id) != links(new, id))
            {
                self.metadata.insert(id.clone());
            }
        }
        for edge in &new.relationships {
            if self.rebind.contains(&edge.definition) {
                continue;
            }
            if old
                .relationships
                .iter()
                .any(|before| before.definition == edge.definition && before != edge)
            {
                self.relink.insert(edge.definition.clone());
            }
        }
    }
}

type Steps = Arc<Mutex<Vec<Step>>>;

static ACTIVE: Mutex<Vec<(String, Weak<Mutex<Vec<Step>>>)>> = Mutex::new(Vec::new());

/// A recording of the steps of one instance's graph; it ends when dropped.
pub struct Recording {
    steps: Steps,
}

/// Starts recording the steps of the graph of instance `instance`.
pub fn record(instance: &str) -> Recording {
    let steps = Steps::default();
    let mut active = ACTIVE.lock_recover();
    active.retain(|(scope, recording)| scope != instance && recording.strong_count() > 0);
    active.push((instance.to_owned(), Arc::downgrade(&steps)));
    Recording { steps }
}

impl Recording {
    /// The steps recorded since the last call, in order.
    pub fn take(&self) -> Vec<Step> {
        std::mem::take(&mut *self.steps.lock_recover())
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        ACTIVE
            .lock_recover()
            .retain(|(_, recording)| recording.strong_count() > 0);
    }
}

fn recording(scope: &str) -> Option<Steps> {
    ACTIVE
        .lock_recover()
        .iter()
        .find(|(instance, _)| instance == scope)
        .and_then(|(_, recording)| recording.upgrade())
}

/// Whether the graph of execution scope `scope` is being recorded.
pub(crate) fn recorded(scope: &str) -> bool {
    recording(scope).is_some()
}

/// Records `step` for the graph of execution scope `scope`, if it is being
/// recorded.
pub(crate) fn note(scope: &str, step: impl FnOnce() -> Step) {
    if let Some(steps) = recording(scope) {
        steps.lock_recover().push(step());
    }
}
