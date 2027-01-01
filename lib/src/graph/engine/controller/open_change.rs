// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The graph's half of an all-or-nothing change (rules 41, 53 to 58, 60 and 61 of
//! `spec/rules/drasilib-as-a-unit.md`; `spec/unit_change.qnt`).
//!
//! While the change is prepared the graph has the configuration from before it. Only the
//! objects that are built beside get the settings of the change ([`Preparation`]), and a
//! component that the change adds has its node and waits ([`DependencyWait::ItsChange`]).
//! When all is prepared and the driver has asked for the apply, the configuration of the
//! graph becomes the one of the change in one commit, and the switches of [`super::switch`]
//! follow. Each object that a switch replaces stays until the change ends
//! ([`super::switch::Kept`]), so that a put-back can switch back to it.
//!
//! What the driver asks for is taken at once, and the controller does it in its own loop
//! ([`advance`]). How far it is comes as [`OpenChangeStatus`] with each publication of the
//! registry.

use std::time::Duration;

use drasi_contracts::{configuration_change::PutBackReason, contract::Loss};
use tokio::time::Instant;

use super::{
    reconcile::DesiredMutation,
    switch::{poll_build, Build},
    *,
};
use crate::{
    graph::{
        engine::{
            ComponentConstruction, ComponentSpecification, ComponentUpdateExecution,
            DesiredComponent, DesiredTopology, TopologyBindings,
        },
        instance::StartupCancellation,
        AwaitedPart, ComponentRole, DependencyWait, DesiredRelationship, DisposeReason, ResourceId,
    },
    management::UpdatePlan,
};

const AGAIN_INITIAL: Duration = Duration::from_millis(100);
const AGAIN_MAX: Duration = Duration::from_secs(10);

/// How far the open change is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpenChangePhase {
    /// The new objects are built beside. Nothing of the change is applied.
    Preparing,
    /// All is prepared, and the apply is not asked for or is about to begin.
    Prepared,
    /// The graph has the settings of the change, and its components follow.
    Applying,
    /// No component of the change has a step left, so the change can end.
    Applied,
    /// The graph works toward the settings from before the change.
    PuttingBack,
}

/// The component for which the change is put back, with its failure.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FailedInChange {
    pub(crate) component: ComponentName,
    pub(crate) failure: ComponentFailure,
}

impl FailedInChange {
    /// The failure as the entry of the put-back has it.
    pub(crate) fn reason(&self) -> PutBackReason {
        PutBackReason::Failed {
            component: self.component.to_string(),
            cause: self.failure.cause.to_string(),
        }
    }
}

/// What the driver reads of the open change, with each publication of the registry. When the
/// change has ended there is none.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OpenChangeStatus {
    pub(crate) revision: u64,
    pub(crate) phase: OpenChangePhase,
    /// The first failure for which the change is put back (rule 55). It never changes.
    pub(crate) failure: Option<FailedInChange>,
    /// The components that wait for the change (rule 57).
    pub(crate) waits: BTreeSet<ComponentId>,
}

/// What the driver has asked for and the controller has still to begin.
enum Asked {
    Apply(Option<StartupCancellation>),
    PutBack,
}

/// A commit of the change that goes on now.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Commits {
    Apply,
    PutBack,
}

/// The new object of one component, while the change is prepared.
struct Preparation {
    update: ComponentUpdateExecution,
    build: Build,
    /// What the log says that it waits for.
    said: Vec<DependencyWait>,
}

/// An object that comes back, with the damage that it had when it was replaced.
struct ComesBack {
    damaged: Option<(Arc<GraphError>, Option<ComponentFailure>)>,
}

/// The change that is open. It is the only copy in the graph.
pub(super) struct OpenChange {
    status: OpenChangeStatus,
    /// The graph has said that the change is applied, so its driver can have ended it. A
    /// component that fails after that does not take this back.
    was_applied: bool,
    /// The configuration from before the change.
    before: DesiredTopology,
    /// The configuration of the change, with all that it removes: that goes only after the
    /// end (rule 34).
    target: DesiredTopology,
    /// What `target` has only until that end.
    leaves: BTreeSet<ComponentId>,
    /// The components that were to leave when the apply began, and that the change has.
    brought_back: Stayed,
    added: BTreeSet<ComponentId>,
    changed: BTreeSet<ComponentId>,
    /// The updates of the changed components.
    updates: BTreeMap<ComponentId, ComponentUpdateExecution>,
    preparations: BTreeMap<ComponentId, Preparation>,
    /// The state of the graph for which `preparations` were planned.
    planned_for: Option<(GraphRevision, Vec<Planned>)>,
    /// How the commits of the change are made.
    defer_activation: bool,
    deferred_management_validation: bool,
    asked: Option<Asked>,
    commits: Option<Commits>,
    /// The components with a failure when the apply began (`failedBefore`). A new object has
    /// another number.
    failed_before: BTreeMap<ComponentId, ComponentGeneration>,
    /// The settings of the object that each component had at the apply.
    had: BTreeMap<ComponentId, Arc<ComponentSpecification>>,
    /// The new object that an earlier change gives the component, and that is not there.
    earlier: BTreeMap<ComponentId, ComponentUpdateExecution>,
    /// The components that take the change on the object that they have.
    in_place: BTreeSet<ComponentId>,
    /// The components whose object the graph builds at the apply, and not beside another.
    built_at_the_apply: BTreeSet<ComponentId>,
    /// The components whose object from before is to come back, until it is there.
    come_back: BTreeMap<ComponentId, Option<ComesBack>>,
    /// The put-back was committed, and what is left are its last steps.
    is_put_back: bool,
    /// When a step that did not go is tried again, with the number of tries.
    again: Option<Instant>,
    tries: u32,
}

/// What of a component decides how it gets the settings of the change.
#[derive(PartialEq)]
struct Planned {
    generation: Option<ComponentGeneration>,
    has_object: bool,
    failed: bool,
    switches: bool,
}

impl Graph {
    /// The revision of the open change that the component waits for (rule 57).
    pub(super) fn waits_for_its_change(&self, id: &ComponentId) -> Option<u64> {
        let open = self.open_change.as_ref()?;
        open.waits.contains(id).then_some(open.revision)
    }
}

fn specification_of(node: &DesiredComponent) -> Option<&ComponentSpecification> {
    match &node.construction {
        ComponentConstruction::Factory(specification) => Some(specification),
        ComponentConstruction::External { .. } => None,
    }
}

fn component<'a>(topology: &'a DesiredTopology, id: &ComponentId) -> Option<&'a DesiredComponent> {
    let mut components = topology.components.iter();
    components.find(|node| node.descriptor.id() == id)
}

fn inputs_of(
    topology: &DesiredTopology,
    id: &ComponentId,
) -> BTreeSet<crate::graph::EdgeDefinition> {
    let edges = topology.relationships.iter().map(|edge| &edge.definition);
    edges
        .filter(|edge| &edge.to.component == id)
        .cloned()
        .collect()
}

/// The change of one keyed part: what `previous` and `desired` say of it, laid over `current`.
fn lays_over<K: Ord + Clone, V: Clone + PartialEq>(
    current: &mut BTreeMap<K, V>,
    previous: &BTreeMap<K, V>,
    desired: &BTreeMap<K, V>,
) {
    for key in previous.keys() {
        if !desired.contains_key(key) {
            current.remove(key);
        }
    }
    for (key, value) in desired {
        if previous.get(key) != Some(value) {
            current.insert(key.clone(), value.clone());
        }
    }
}

/// `current` with what differs between `previous` and `desired`, and nothing else: while a
/// change is open the graph has more than the configuration that the driver works with.
pub(super) fn with_the_difference(
    mut current: DesiredTopology,
    previous: &DesiredTopology,
    desired: &DesiredTopology,
) -> DesiredTopology {
    let of = |id: &ComponentId, topology: &DesiredTopology| component(topology, id).cloned();
    let ids = previous.components.iter().chain(&desired.components);
    let ids: BTreeSet<_> = ids.map(|node| node.descriptor.id().clone()).collect();
    for id in ids {
        let (before, after) = (of(&id, previous), of(&id, desired));
        if before != after {
            current.components.retain(|it| it.descriptor.id() != &id);
            current.components.extend(after);
        }
    }
    let ids = previous.resources.iter().chain(&desired.resources);
    let ids: BTreeSet<_> = ids.map(|resource| resource.id.clone()).collect();
    for id in ids {
        let its = |topology: &DesiredTopology| {
            let mut resources = topology.resources.iter();
            resources.find(|resource| resource.id == id).cloned()
        };
        let (before, after) = (its(previous), its(desired));
        if before != after {
            current.resources.retain(|resource| resource.id != id);
            current.resources.extend(after);
        }
    }
    type Edges = fn(&mut DesiredTopology) -> &mut Vec<DesiredRelationship>;
    let kinds: [Edges; 2] = [|it| &mut it.relationships, |it| &mut it.boundary_relationships];
    let (mut previous, mut desired) = (previous.clone(), desired.clone());
    for edges in kinds {
        let (before, after) = (edges(&mut previous).clone(), edges(&mut desired).clone());
        let its = edges(&mut current);
        its.retain(|edge| !before.contains(edge) || after.contains(edge));
        let new = after.into_iter().filter(|edge| !before.contains(edge));
        for edge in new {
            if !its.contains(&edge) {
                its.push(edge);
            }
        }
    }
    lays_over(
        &mut current.resource_configurations,
        &previous.resource_configurations,
        &desired.resource_configurations,
    );
    lays_over(
        &mut current.resource_dependencies,
        &previous.resource_dependencies,
        &desired.resource_dependencies,
    );
    lays_over(
        &mut current.component_resources,
        &previous.component_resources,
        &desired.component_resources,
    );
    lays_over(
        &mut current.component_plugins,
        &previous.component_plugins,
        &desired.component_plugins,
    );
    lays_over(&mut current.awaiting, &previous.awaiting, &desired.awaiting);
    current
}

/// `whole`, the configuration after the change, with all that the change removes. A reader
/// that still names a producer which leaves keeps it, and so waits for nothing yet.
fn with_what_leaves(current: &DesiredTopology, mut whole: DesiredTopology) -> DesiredTopology {
    let after = whole.clone();
    let leaves: BTreeMap<_, _> = current
        .components
        .iter()
        .map(|node| (node.descriptor.id(), node))
        .filter(|(id, _)| component(&after, id).is_none())
        .collect();
    // These have nothing of their own in the change: their bootstrap provider leaves.
    let [then, now] = [current, &after].map(|topology| crate::graph::engine::GraphOfChange {
        topology,
        awaiting: &topology.awaiting,
    });
    for node in &mut whole.components {
        let id = node.descriptor.id().clone();
        if crate::graph::engine::follows_its_provider(then, now, &id) {
            if let Some(before) = component(current, &id) {
                *node = before.clone();
            }
        }
    }
    let waits_for = |reader: &ComponentId, sender: &ComponentId| {
        let name = leaves.get(sender).map(|node| &node.name);
        let mut parts = after.awaiting.get(reader).into_iter().flatten();
        parts.any(|part| matches!(part, AwaitedPart::Component(it) if Some(it) == name))
    };
    for edge in &current.relationships {
        let (from, to) = (
            &edge.definition.from.component,
            &edge.definition.to.component,
        );
        let goes_on = leaves.contains_key(to)
            || leaves.contains_key(from)
                && (waits_for(to, from)
                    || after
                        .boundary_relationships
                        .iter()
                        .any(|it| it.definition == edge.definition));
        if goes_on && !whole.relationships.contains(edge) {
            whole.relationships.push(edge.clone());
            let unbound = &mut whole.boundary_relationships;
            unbound.retain(|it| it.definition != edge.definition);
            if let (Some(sender), Some(parts)) = (leaves.get(from), whole.awaiting.get_mut(to)) {
                parts.retain(|part| *part != AwaitedPart::Component(sender.name.clone()));
            }
        }
    }
    whole.awaiting.retain(|_, parts| !parts.is_empty());
    for (id, node) in leaves {
        whole.components.push(node.clone());
        let its = &current.component_resources;
        let its = its.get(id).map(|its| (id.clone(), its.clone()));
        whole.component_resources.extend(its);
        let plugin = current.component_plugins.get(id);
        let plugin = plugin.map(|plugin| (id.clone(), plugin.clone()));
        whole.component_plugins.extend(plugin);
        let parts = current.awaiting.get(id);
        let parts = parts.map(|parts| (id.clone(), parts.clone()));
        whole.awaiting.extend(parts);
    }
    adds_the_resources(&mut whole, current);
    whole
}

/// Puts the resources of `from` that `topology` does not have into it.
fn adds_the_resources(topology: &mut DesiredTopology, from: &DesiredTopology) {
    for resource in &from.resources {
        let id = &resource.id;
        if topology.resources.iter().any(|it| it.id == *id) {
            continue;
        }
        topology.resources.push(resource.clone());
        if let Some(configuration) = from.resource_configurations.get(id) {
            let configurations = &mut topology.resource_configurations;
            configurations.insert(id.clone(), configuration.clone());
        }
        if let Some(dependencies) = from.resource_dependencies.get(id) {
            let its = &mut topology.resource_dependencies;
            its.insert(id.clone(), dependencies.clone());
        }
    }
}

/// The resources of `from`, all of them, in the place of those of `topology`.
fn takes_the_resources(topology: &mut DesiredTopology, from: &DesiredTopology) {
    topology.resources.clone_from(&from.resources);
    topology
        .resource_configurations
        .clone_from(&from.resource_configurations);
    topology
        .resource_dependencies
        .clone_from(&from.resource_dependencies);
}

fn node_of(node: &DesiredComponent) -> NodeSnapshot {
    NodeSnapshot {
        name: node.name.clone(),
        descriptor: node.descriptor.clone(),
        role: node.role,
        completion: node.completion,
        output_streams: node.streams.clone(),
    }
}

fn new_operation() -> Arc<str> {
    uuid::Uuid::new_v4().to_string().into()
}

/// An error after which the same step can go later.
fn is_only_early(error: &GraphError) -> bool {
    matches!(
        error.underlying(),
        GraphError::OperationInProgress
            | GraphError::StaleGeneration
            | GraphError::StaleRevision { .. }
            | GraphError::StalePreview { .. }
            | GraphError::ReconciliationTimeout
    )
}

/// What opens a change.
pub(in crate::graph::engine) struct ToOpen {
    pub(in crate::graph::engine) revision: u64,
    pub(in crate::graph::engine) previous: DesiredTopology,
    pub(in crate::graph::engine) desired: DesiredTopology,
    pub(in crate::graph::engine) bindings: TopologyBindings,
    pub(in crate::graph::engine) updates: BTreeMap<ComponentId, ComponentUpdateExecution>,
}

/// Opens a change: the graph gets the nodes that it adds, which wait, and the resources that
/// it brings. Nothing of the graph from before changes.
///
/// # Errors
///
/// Returns why the graph does not take the change. No change is open then, or its nodes are
/// there already and it is put back: the publication says when it has ended.
pub(super) async fn open(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
    commands: &mut CommandReceiver,
    to_open: ToOpen,
) -> GraphResult<()> {
    if operations.open.is_some() {
        return Err(topology("a change is open in the graph"));
    }
    let ToOpen {
        revision,
        previous,
        desired,
        bindings,
        mut updates,
    } = to_open;
    let current = graph.snapshot.select(GraphSelection::All)?;
    let whole = crate::management::compose_definition(current.clone(), &previous, &desired)
        .map_err(|error| GraphError::topology_cause("cannot compose the change", error))?;
    let leaves = current.components.iter().map(|node| node.descriptor.id());
    let leaves = leaves.filter(|id| !whole.has_component(id)).cloned();
    let leaves = leaves.collect();
    let target = with_what_leaves(&current, whole);
    let added: BTreeSet<_> = target
        .components
        .iter()
        .map(|node| node.descriptor.id())
        .filter(|id| component(&current, id).is_none())
        .cloned()
        .collect();
    let differs = |node: &&DesiredComponent| {
        let id = node.descriptor.id();
        component(&current, id).is_some_and(|before| {
            node.construction != before.construction
                || node.descriptor != before.descriptor
                || node.streams != before.streams
                || inputs_of(&target, id) != inputs_of(&current, id)
        })
    };
    let changed: BTreeSet<_> = target
        .components
        .iter()
        .filter(differs)
        .map(|node| node.descriptor.id().clone())
        .chain(updates.keys().cloned())
        .filter(|id| !added.contains(id))
        .collect();
    updates.retain(|id, _| changed.contains(id));
    for update in updates.values_mut() {
        // The driver confirms the change at its end, and not each of its updates.
        update.require_confirmation = false;
    }
    let mut first = current.clone();
    takes_the_resources(&mut first, &target);
    for node in &target.components {
        let id = node.descriptor.id();
        if !added.contains(id) {
            continue;
        }
        first.components.push(node.clone());
        if let Some(resources) = target.component_resources.get(id) {
            let its = &mut first.component_resources;
            its.insert(id.clone(), resources.clone());
        }
    }
    let status = OpenChangeStatus {
        revision,
        phase: OpenChangePhase::Preparing,
        failure: None,
        waits: added.clone(),
    };
    let earlier = graph.open_change.replace(Arc::new(status.clone()));
    debug_assert!(earlier.is_none());
    operations.open = Some(OpenChange {
        status,
        was_applied: false,
        before: current.clone(),
        target,
        leaves,
        brought_back: Stayed::new(),
        added,
        changed,
        updates,
        preparations: BTreeMap::new(),
        planned_for: None,
        defer_activation: bindings.defer_activation,
        deferred_management_validation: bindings.deferred_management_validation,
        asked: None,
        commits: None,
        failed_before: BTreeMap::new(),
        had: BTreeMap::new(),
        earlier: BTreeMap::new(),
        in_place: BTreeSet::new(),
        built_at_the_apply: BTreeSet::new(),
        come_back: BTreeMap::new(),
        is_put_back: false,
        again: None,
        tries: 0,
    });
    let opened = async {
        // It knows the component types of the change only now.
        if first != current || !bindings.component_types.component_types.is_empty() {
            let changes = vec![DesiredMutation::SetTopology(first)];
            let preview = reconcile::preview(graph, changes)?;
            let touches_an_object = |id: &&ComponentId| {
                let index = graph.ids.get(*id);
                index.is_some_and(|index| graph.components[*index].is_constructed())
            };
            if preview.touched().any(|id| touches_an_object(&id)) {
                return Err(topology(
                    "a resource that a component uses cannot change while the change is open",
                ));
            }
            let report =
                reconcile::execute(graph, operations, cancel, preview, bindings, commands).await?;
            if !report.committed {
                let cause = report.failures.into_iter().next();
                return Err(cause.map_or(GraphError::OperationInProgress, |failure| {
                    GraphError::Reported {
                        cause: failure.cause,
                    }
                }));
            }
            for failure in report.failures {
                // What needs it waits, and says for what.
                log::error!("A part of the open change is not there: {}", failure.cause);
            }
        }
        // A change that cannot be planned is refused.
        operations.plans(graph)
    }
    .await;
    if let Err(error) = opened {
        let added = operations.open.iter().flat_map(|open| &open.added);
        if added.into_iter().any(|id| graph.ids.contains_key(id)) {
            // The nodes of the change are there, so it goes as every other put-back.
            log::error!("The open change cannot be planned: {error}");
            operations.put_back();
            super::super::registry::publish(graph);
            return Err(error);
        }
        operations.open = None;
        graph.open_change = None;
        super::super::registry::publish(graph);
        return Err(error);
    }
    // The driver sees the change when it has the answer.
    super::super::registry::publish(graph);
    Ok(())
}

/// One step of the open change that needs the whole graph. Returns whether it did one.
///
/// # Errors
///
/// Returns [`GraphError::Cancelled`] when the graph ends.
pub(super) async fn advance(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
    commands: &mut CommandReceiver,
) -> GraphResult<bool> {
    if operations.terminal_stop || operations.reconciliation.is_some() {
        return Ok(false);
    }
    let Some(open) = operations.open.as_mut() else {
        return Ok(false);
    };
    if open.again.is_some_and(|again| Instant::now() < again) {
        return Ok(false);
    }
    open.again = None;
    let phase = open.status.phase;
    let step = match (phase, &open.asked) {
        (OpenChangePhase::PuttingBack, _) if open.is_put_back => {
            if !operations.has_settled_after_the_put_back(graph) {
                return Ok(false);
            }
            finishes_the_put_back(graph, operations, cancel, commands).await
        }
        (OpenChangePhase::PuttingBack, _) | (_, Some(Asked::PutBack)) => {
            puts_back(graph, operations, cancel, commands).await
        }
        (OpenChangePhase::Preparing | OpenChangePhase::Prepared, asked) => {
            let asked = asked.is_some();
            if let Err(error) = operations.plans(graph) {
                log::debug!("The open change is planned again later: {error}");
                return Ok(false);
            }
            operations.prepares(graph);
            let is_prepared = operations.is_prepared(graph);
            let Some(open) = operations.open.as_mut() else {
                return Ok(false);
            };
            open.status.phase = match is_prepared {
                true => OpenChangePhase::Prepared,
                false => OpenChangePhase::Preparing,
            };
            if !(is_prepared && asked) {
                return Ok(false);
            }
            applies(graph, operations, cancel, commands).await
        }
        (OpenChangePhase::Applying | OpenChangePhase::Applied, _) => {
            let is_applied = operations.is_applied(graph);
            if let Some(open) = &mut operations.open {
                open.was_applied |= is_applied;
                open.status.phase = match is_applied {
                    true => OpenChangePhase::Applied,
                    false => OpenChangePhase::Applying,
                };
            }
            return Ok(false);
        }
    };
    let Some(open) = operations.open.as_mut() else {
        return step.map(|()| true);
    };
    match step {
        Ok(()) => {
            open.tries = 0;
            Ok(true)
        }
        Err(GraphError::Cancelled) => Err(GraphError::Cancelled),
        Err(error) => {
            // An operation can be in the way, and its end wakes the controller too.
            let pause = drasi_contracts::runtime::reconnect::delay(
                AGAIN_INITIAL,
                AGAIN_MAX,
                open.tries,
                None,
            );
            open.tries += 1;
            open.again = Some(Instant::now() + pause);
            if is_only_early(&error) {
                log::debug!("A step of the open change is tried again: {error}");
            } else {
                log::error!("A step of the open change did not go, and is tried again: {error}");
            }
            Ok(true)
        }
    }
}

async fn commits(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
    commands: &mut CommandReceiver,
    mut changes: Vec<DesiredMutation>,
    updates: BTreeMap<ComponentId, ComponentUpdateExecution>,
    mut erases: BTreeSet<ComponentId>,
    commits: Option<Commits>,
) -> GraphResult<()> {
    let current = graph.snapshot.select(GraphSelection::All)?;
    let mut kept = BTreeSet::new();
    for change in &mut changes {
        if let DesiredMutation::SetTopology(target) = change {
            kept = operations.keeps_removals(graph, &current, target, &mut erases);
        }
    }
    if !kept.is_empty() {
        changes.push(DesiredMutation::PutBack {
            stay: kept,
            rebuild: BTreeSet::new(),
        });
    }
    let mut preview = loop {
        let preview = reconcile::preview_with_updates(graph, changes.clone(), updates.clone())?;
        if !reconcile::settle_operations(graph, operations, cancel, commands, &preview).await? {
            break preview;
        }
    };
    preview.delete_owned_resources = erases;
    let Some(open) = operations.open.as_mut() else {
        return Ok(());
    };
    if commits == Some(Commits::Apply) {
        // The driver can have withdrawn it while something settled.
        if matches!(open.asked, Some(Asked::PutBack)) || open.status.failure.is_some() {
            return Ok(());
        }
        open.in_place = preview.updated().clone();
        open.built_at_the_apply = preview.replaced().clone();
        for id in &open.changed {
            let switch = graph
                .ids
                .get(id)
                .and_then(|index| operations.switches.get(index));
            let earlier = switch.map(|switch| switch.update.clone());
            let accepted = graph.snapshot.specifications.get(id);
            let had = match &earlier {
                Some(earlier) => Some(earlier.current.clone()),
                None => accepted.map(|accepted| Arc::new(accepted.clone())),
            };
            open.had.extend(had.map(|had| (id.clone(), had)));
            open.earlier.extend(earlier.map(|it| (id.clone(), it)));
        }
    }
    open.commits = commits;
    let bindings = TopologyBindings {
        defer_activation: open.defer_activation,
        deferred_management_validation: open.deferred_management_validation,
        ..TopologyBindings::default()
    };
    let report = reconcile::execute(graph, operations, cancel, preview, bindings, commands).await;
    if let Some(open) = operations.open.as_mut() {
        open.commits = None;
    }
    let report = report?;
    if !report.committed {
        let cause = report.failures.into_iter().next();
        return Err(cause.map_or(GraphError::OperationInProgress, |failure| {
            GraphError::Reported {
                cause: failure.cause,
            }
        }));
    }
    Ok(())
}

/// All is prepared: the graph gets the configuration of the change (`beginApply`).
async fn applies(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
    commands: &mut CommandReceiver,
) -> GraphResult<()> {
    let Some(open) = operations.open.as_mut() else {
        return Ok(());
    };
    let (target, updates) = (open.target.clone(), open.updates.clone());
    let changes = vec![DesiredMutation::SetTopology(target)];
    let applied = Some(Commits::Apply);
    let erases = BTreeSet::new();
    commits(
        graph, operations, cancel, commands, changes, updates, erases, applied,
    )
    .await?;
    let Some(open) = operations.open.as_mut() else {
        return Ok(());
    };
    if open.status.phase == OpenChangePhase::Applying {
        let asked = open.asked.take_if(|it| matches!(it, Asked::Apply(_)));
        operations.brings_back(graph);
        if let Some(Asked::Apply(activation)) = asked {
            activate(graph, operations, activation);
        }
        // The prepared objects come before each start (`theOldObjectIsNotStartedAgain`).
        operations.advance_switches(graph)?;
    }
    Ok(())
}

/// The change is carried out: the graph starts what is to run and rests. `activation`
/// withdraws these starts.
pub(super) fn activate(
    graph: &Graph,
    operations: &mut Operations,
    activation: Option<StartupCancellation>,
) {
    if activation
        .as_ref()
        .is_some_and(StartupCancellation::is_cancelled)
    {
        return;
    }
    let observed = graph.observed();
    for (id, &index) in &graph.ids {
        let Some(node) = observed.components.get(id) else {
            continue;
        };
        let rests = node.failure.is_none()
            && !matches!(
                node.lifecycle,
                ComponentLifecycle::Running | ComponentLifecycle::Starting
            );
        if rests
            && starts_by_itself(graph, id)
            && !operations.starts_with_its_new_object(graph, index)
        {
            let start = PendingActivation {
                by: StartedBy::Graph,
                cancellation: activation.clone(),
            };
            // A start that a person asked for stays that one's.
            operations.pending_auto_start.entry(index).or_insert(start);
        }
    }
}

/// The graph gets the configuration from before the change again (`putBack`). The resources
/// that the change brought stay until no object uses them.
async fn puts_back(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
    commands: &mut CommandReceiver,
) -> GraphResult<()> {
    if !operations.gives_up_what_is_not_switched(graph) {
        return Err(GraphError::OperationInProgress);
    }
    let Some(open) = operations.open.as_mut() else {
        return Ok(());
    };
    let current = graph.snapshot.select(GraphSelection::All)?;
    let mut back = open.before.clone();
    takes_the_resources(&mut back, &current);
    let stayed = std::mem::take(&mut open.brought_back);
    operations.leave_again(stayed);
    let (updates, stay, rebuild) = operations.plans_the_way_back(graph);
    let Some(open) = operations.open.as_mut() else {
        return Ok(());
    };
    let erases = open.added.iter().filter(|id| graph.ids.contains_key(*id));
    let erases: BTreeSet<_> = erases.cloned().collect();
    let same = crate::management::equivalent(&current, &back);
    let same =
        same.map_err(|error| GraphError::internal_cause("cannot compare definitions", error));
    if !erases.is_empty() || !updates.is_empty() || !rebuild.is_empty() || !same? {
        let affected = open.added.iter().chain(&open.changed);
        let affected = affected
            .filter_map(|id| graph.ids.get(id).copied())
            .filter(|index| !operations.stop_failed.contains(index))
            .collect();
        reconcile::settle_failure_stops(graph, operations, cancel, commands, &affected).await?;
        let changes =
            vec![DesiredMutation::SetTopology(back), DesiredMutation::PutBack { stay, rebuild }];
        let put_back = Some(Commits::PutBack);
        commits(
            graph, operations, cancel, commands, changes, updates, erases, put_back,
        )
        .await?;
    }
    if let Some(open) = operations.open.as_mut() {
        open.is_put_back = true;
    }
    Ok(())
}

/// No object of the change is left, so its resources go too, and the change is over.
async fn finishes_the_put_back(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
    commands: &mut CommandReceiver,
) -> GraphResult<()> {
    let Some(open) = operations.open.as_ref() else {
        return Ok(());
    };
    let current = graph.snapshot.select(GraphSelection::All)?;
    let mut back = current.clone();
    takes_the_resources(&mut back, &open.before);
    let same = crate::management::equivalent(&current, &back);
    let same =
        same.map_err(|error| GraphError::internal_cause("cannot compare definitions", error));
    if !same? {
        let changes = vec![DesiredMutation::SetTopology(back)];
        let (updates, erases) = (BTreeMap::new(), BTreeSet::new());
        commits(
            graph, operations, cancel, commands, changes, updates, erases, None,
        )
        .await?;
    }
    let Some(open) = operations.open.take() else {
        return Ok(());
    };
    for (id, update) in open.earlier {
        let is_wanted = graph.snapshot.specifications.get(&id) == Some(&*update.proposed);
        let Some(&index) = graph.ids.get(&id).filter(|_| is_wanted) else {
            continue;
        };
        let slot = &graph.components[index];
        if slot.is_switching() || !slot.is_constructed() {
            continue;
        }
        let generation = ComponentGeneration(graph.next_generation);
        let next = graph.next_generation.checked_add(1);
        graph.next_generation =
            next.ok_or_else(|| GraphError::internal("construction generation exhausted"))?;
        slot.goes_on_with(resources_of_settings(graph, &id, &update.current));
        operations.switch_to(graph, index, update, generation);
        follow_graph(graph);
    }
    operations.publish_next_steps(graph);
    Ok(())
}

impl Operations {
    /// The driver asks for the apply, which begins when all is prepared.
    ///
    /// # Errors
    ///
    /// Returns an error when no change is open, or it is applied or put back already.
    pub(super) fn apply_when_prepared(
        &mut self,
        activation: Option<StartupCancellation>,
    ) -> GraphResult<()> {
        let open = self.open.as_mut().filter(|open| {
            open.asked.is_none()
                && matches!(
                    open.status.phase,
                    OpenChangePhase::Preparing | OpenChangePhase::Prepared
                )
        });
        let open = open.ok_or_else(|| topology("no change waits for its apply"))?;
        open.asked = Some(Asked::Apply(activation));
        Ok(())
    }

    /// The driver asks for the put-back.
    ///
    /// # Errors
    ///
    /// Returns an error when no change is open.
    pub(super) fn asks_for_the_put_back(&mut self) -> GraphResult<()> {
        if self.open.is_none() {
            return Err(topology("no change is open in the graph"));
        }
        self.put_back();
        Ok(())
    }

    /// The change is applied, so what it has stays, also what was to leave.
    fn brings_back(&mut self, graph: &Graph) {
        let Some(mut open) = self.open.take() else {
            return;
        };
        let has = |id: &ComponentId| open.target.has_component(id) && !open.leaves.contains(id);
        open.brought_back = self.stay(graph, has);
        self.open = Some(open);
    }

    fn put_back(&mut self) {
        if let Some(open) = &mut self.open {
            open.asked = Some(Asked::PutBack);
            open.again = None;
        }
    }

    /// The driver ends the change (`endChange`): the objects from before it go as after any
    /// other switch.
    ///
    /// # Errors
    ///
    /// Returns an error when the change was never applied, or goes back.
    pub(super) fn ends_the_change(&mut self, graph: &Graph) -> GraphResult<()> {
        self.tells_failures(graph);
        let is_applied = self.is_applied(graph);
        let open = self.open.take_if(|open| {
            (is_applied || open.was_applied)
                && open.asked.is_none()
                && matches!(
                    open.status.phase,
                    OpenChangePhase::Applying | OpenChangePhase::Applied
                )
        });
        open.ok_or_else(|| topology("no change is applied in the graph"))?;
        for old in self.old_objects.values_mut() {
            old.is_let_go();
        }
        #[cfg(feature = "test-support")]
        crate::test_support::reconciliation::note(&graph.execution_scope, || {
            crate::test_support::reconciliation::Step::ChangeEnded
        });
        Ok(())
    }

    /// Whether the next exchange of the component gives it its kept object back.
    #[cfg(feature = "test-support")]
    pub(super) fn comes_back(&self, id: &ComponentId) -> bool {
        let open = self.open.as_ref();
        open.is_some_and(|open| open.come_back.get(id).is_some_and(Option::is_some))
    }

    pub(super) fn open_change_status(&self) -> Option<&OpenChangeStatus> {
        self.open.as_ref().map(|open| &open.status)
    }

    /// What the new objects of the change that are not built yet wait for.
    pub(super) fn preparations_that_wait(
        &self,
    ) -> impl Iterator<Item = (&ComponentId, &Vec<DependencyWait>)> {
        let preparations = self.open.iter().flat_map(|open| &open.preparations);
        let waits = preparations.map(|(id, it)| (id, &it.said));
        waits.filter(|(_, waits)| !waits.is_empty())
    }

    pub(super) fn next_try_of_the_change(&self) -> Option<Instant> {
        let open = self.open.as_ref().filter(|_| !self.terminal_stop)?;
        open.again
    }

    /// Whether an update in place that the object refuses leaves it as it is (choice 52).
    pub(super) fn goes_on_after_a_refusal(&self, id: &ComponentId) -> bool {
        let open = self.open.as_ref();
        open.is_some_and(|open| {
            open.status.phase == OpenChangePhase::Applying && open.in_place.contains(id)
        })
    }

    /// The configuration of the graph while a change is open is not the one of the driver, so
    /// a retry and a change of it work with this one.
    pub(super) fn keeps_the_change(
        &mut self,
        graph: &Graph,
        previous: &DesiredTopology,
        desired: &DesiredTopology,
    ) -> GraphResult<Option<DesiredTopology>> {
        let Some(open) = &mut self.open else {
            return Ok(None);
        };
        let current = graph.snapshot.select(GraphSelection::All)?;
        let next = with_the_difference(current, previous, desired);
        open.before = with_the_difference(open.before.clone(), previous, desired);
        open.target = with_the_difference(open.target.clone(), previous, desired);
        let left = |id: &ComponentId| component(&open.target, id).is_none();
        open.changed.retain(|id| !left(id));
        Ok(Some(next))
    }

    pub(super) fn is_changed_by_the_open_change(&self, id: &ComponentId) -> bool {
        let open = self.open.as_ref();
        open.is_some_and(|open| open.changed.contains(id) || open.added.contains(id))
    }

    /// Finds how each changed component gets the settings of the change, when that can have
    /// changed since the last look.
    fn plans(&mut self, graph: &Graph) -> GraphResult<()> {
        let Some(mut open) = self.open.take() else {
            return Ok(());
        };
        let planned = self.plans_for(graph, &mut open);
        self.open = Some(open);
        planned
    }

    fn plans_for(&mut self, graph: &Graph, open: &mut OpenChange) -> GraphResult<()> {
        let observed = graph.observed();
        let look = |id: &ComponentId| {
            let slot = graph.ids.get(id).map(|index| &graph.components[*index]);
            let node = observed.components.get(id);
            Planned {
                generation: slot.map(|slot| slot.generation()),
                has_object: slot.is_some_and(|slot| slot.is_constructed())
                    && node.is_some_and(|node| {
                        matches!(
                            node.realization,
                            RealizationState::Created | RealizationState::Blocked
                        )
                    }),
                failed: node.is_some_and(|node| node.lifecycle == ComponentLifecycle::Failed)
                    || slot.is_some_and(|slot| slot.damage().is_some()),
                switches: slot.is_some_and(|slot| slot.is_switching()),
            }
        };
        let now = (
            graph.snapshot.revision,
            open.changed.iter().map(look).collect(),
        );
        if open.planned_for.as_ref() == Some(&now) {
            return Ok(());
        }
        let changes = vec![DesiredMutation::SetTopology(open.target.clone())];
        let plan = reconcile::preview_with_updates(graph, changes, open.updates.clone())?;
        open.planned_for = Some(now);
        for id in plan.beside().iter().chain(plan.updated()) {
            open.changed.insert(id.clone());
            if let Some(update) = plan.update_of(id) {
                open.updates.insert(id.clone(), update.clone());
            }
        }
        let beside = plan.beside();
        let gone: Vec<_> = open
            .preparations
            .keys()
            .filter(|id| !beside.contains(*id) && !open.added.contains(*id))
            .cloned()
            .collect();
        for id in &gone {
            open.preparations.remove(id);
        }
        let added = open.added.iter().filter_map(|id| {
            let node = component(&open.target, id)?;
            let specification = Arc::new(specification_of(node)?.clone());
            let update = ComponentUpdateExecution {
                operation_id: new_operation(),
                plan: UpdatePlan::new(Loss::Object, false),
                current: specification.clone(),
                proposed: specification,
                require_confirmation: false,
                loses_its_store: false,
            };
            Some((id.clone(), update))
        });
        let beside = beside
            .iter()
            .filter_map(|id| Some((id.clone(), plan.update_of(id)?.clone())));
        for (id, update) in beside.chain(added).collect::<Vec<_>>() {
            let preparation = open.preparations.entry(id).or_insert(Preparation {
                update: update.clone(),
                build: Build::Due,
                said: Vec::new(),
            });
            // The same object is for more or less of a loss.
            preparation.update.plan = update.plan;
        }
        let needs_the_place = plan
            .replaced()
            .iter()
            .find(|id| open.changed.contains(*id) && look(id).has_object);
        if let Some(id) = needs_the_place {
            let error = topology("the new object cannot be built beside the one that is there");
            open.tells(graph, id, failure(error, FailurePhase::Creation));
        }
        for id in gone {
            if let Some(&index) = graph.ids.get(&id) {
                if !self.old_objects.contains_key(&index) && !self.switches.contains_key(&index) {
                    drop(self.discard(graph, index, DisposeReason::Replacement));
                }
            }
        }
        Ok(())
    }

    /// Builds the new objects beside (`stageNewDue`).
    fn prepares(&mut self, graph: &Graph) {
        let Some(mut open) = self.open.take() else {
            return;
        };
        let ids: Vec<_> = open.preparations.keys().cloned().collect();
        for id in ids {
            let Some(&index) = graph.ids.get(&id) else {
                continue;
            };
            let slot = &graph.components[index];
            let Some(mut it) = open.preparations.remove(&id) else {
                continue;
            };
            poll_build(&mut it.build);
            // The switch of an earlier change can have taken the place.
            if matches!(it.build, Build::Ready) && !slot.is_prepared_for(&it.update.operation_id) {
                it.build = Build::Due;
            }
            if matches!(it.build, Build::Due)
                && !self.switch_goes_on(graph, index)
                && !self.old_objects.contains_key(&index)
            {
                self.prepare(graph, index, &open.target, &mut it);
            }
            if let Build::Failed(failed) = &it.build {
                component_log::not_built(graph, &id, &failed.cause);
                let failed = failed.clone();
                open.tells(graph, &id, failed);
            }
            open.preparations.insert(id, it);
        }
        self.open = Some(open);
    }

    fn prepare(
        &mut self,
        graph: &Graph,
        index: usize,
        target: &DesiredTopology,
        it: &mut Preparation,
    ) {
        let id = &graph.components[index].id;
        let Some(node) = component(target, id) else {
            return;
        };
        let specification = &it.update.proposed;
        let waits = absent_for(graph, &node.name, specification);
        if it.said != waits {
            component_log::waits_to_build(graph, id, &waits);
            it.said.clone_from(&waits);
        }
        if !waits.is_empty() {
            return;
        }
        let component_type = graph.component_types.get(&specification.implementation);
        let ports = component_type.and_then(|it| it.ports(specification).ok());
        let place = ports.map_or(Ok(()), |ports| {
            let flow = node.descriptor.flow();
            let wanted = (ComponentRole::into(node.role), ports, flow);
            graph
                .data_flow
                .checks_place(id, wanted, &target.relationships)
        });
        let its_own = target.component_resources.get(id);
        let to_stage = ToStage {
            update: it.update.clone(),
            of_the_change: Some(NodeOfChange {
                node: node_of(node),
                resources: named_in(specification)
                    .chain(its_own.into_iter().flatten())
                    .cloned()
                    .collect::<BTreeSet<ResourceId>>(),
            }),
        };
        let staged = place.and_then(|()| self.stage(graph, index, to_stage));
        it.build = match staged {
            Ok(answer) => Build::GoesOn(answer),
            Err(GraphError::OperationInProgress) => Build::Due,
            Err(error) => Build::Failed(failure(error, FailurePhase::Creation)),
        };
        poll_build(&mut it.build);
    }

    /// Whether the change can be applied (`beginApplyDue`): each new object is ready, and no
    /// build of the graph goes on. A component that waits to be built does not hold it, and
    /// neither does one that waits for a producer (rule 59).
    fn is_prepared(&self, graph: &Graph) -> bool {
        let Some(open) = &self.open else {
            return false;
        };
        let observed = graph.observed();
        let queued = |index: &usize| {
            let id = graph.nodes[*index].descriptor.id();
            let node = observed.components.get(id);
            node.is_some_and(|node| node.build_queued() && node.failure.is_none())
        };
        let mut preparations = open.preparations.values();
        open.status.failure.is_none()
            && preparations.all(|it| matches!(it.build, Build::Ready))
            && !self
                .active
                .values()
                .any(|active| active.operation == Operation::Create)
            && !self.pending_creation.keys().any(queued)
            && !self.stages_an_object()
            && !open.changed.iter().any(|id| {
                let index = graph.ids.get(id);
                index.is_some_and(|index| self.switch_goes_on(graph, *index))
            })
    }

    /// In the commit of a change, before the data flow follows it: at the apply the wait of
    /// the added components ends (`release`), and at a put-back the objects from before are
    /// made ready. Returns the components whose wait has ended.
    pub(super) fn the_change_commits(&mut self, graph: &mut Graph) -> BTreeSet<ComponentId> {
        let Some(mut open) = self.open.take() else {
            return BTreeSet::new();
        };
        let mut released = BTreeSet::new();
        match open.commits {
            Some(Commits::Apply) => {
                let observed = graph.observed();
                for id in &open.changed {
                    let node = observed.components.get(id);
                    if let Some(node) = node.filter(|node| node.failure.is_some()) {
                        open.failed_before.insert(id.clone(), node.generation);
                    }
                }
                released = std::mem::take(&mut open.status.waits);
                open.status.phase = OpenChangePhase::Applying;
                open.preparations.clear();
                for id in &released {
                    let Some(&index) = graph.ids.get(id) else {
                        continue;
                    };
                    self.pending_creation.insert(index, Operation::Create);
                    if starts_by_itself(graph, id) {
                        // One that a person asked for meanwhile stays that one's.
                        self.pending_auto_start.entry(index).or_default();
                    }
                }
            }
            Some(Commits::PutBack) => {
                open.status.waits.clear();
                for (id, comes_back) in &mut open.come_back {
                    let Some(&index) = graph.ids.get(id) else {
                        continue;
                    };
                    let (Some(update), Some(old), Some(had)) = (
                        self.switches.get(&index).map(|it| it.update.clone()),
                        self.old_objects.remove(&index),
                        open.had.get(id),
                    ) else {
                        continue;
                    };
                    let slot = &graph.components[index];
                    slot.comes_back(update.operation_id, had.clone());
                    let damaged = old.damage();
                    // The object from before comes first.
                    self.pending_auto_start.remove(&index);
                    *comes_back = Some(ComesBack { damaged });
                }
            }
            None => {}
        }
        graph.open_change = Some(Arc::new(open.status.clone()));
        self.open = Some(open);
        self.dependencies_changed();
        released
    }

    /// What the component gets with the exchange that has just happened: the damage of the
    /// object that came back, and what is kept of the other one.
    pub(super) fn is_exchanged_in_the_change(
        &mut self,
        graph: &Graph,
        index: usize,
        update: &str,
    ) -> (
        Option<switch::Kept>,
        Option<(Arc<GraphError>, Option<ComponentFailure>)>,
    ) {
        let slot = &graph.components[index];
        let Some(open) = &mut self.open else {
            return (None, None);
        };
        let comes_back = open.come_back.get(&slot.id).is_some_and(Option::is_some);
        if comes_back {
            let back = open.come_back.remove(&slot.id).flatten();
            return (None, back.and_then(|back| back.damaged));
        }
        let its = open.updates.get(&slot.id);
        let is_of_the_change = matches!(
            open.status.phase,
            OpenChangePhase::Applying | OpenChangePhase::Applied | OpenChangePhase::PuttingBack
        ) && !open.is_put_back
            && its.is_some_and(|its| &*its.operation_id == update);
        let kept = is_of_the_change.then(|| {
            let observed = graph.observed();
            let node = observed.components.get(&slot.id);
            switch::Kept::new(slot.damage(), node.and_then(|node| node.failure.clone()))
        });
        (kept, None)
    }

    /// Tells the first failure for which the change is put back (`failsTheChange`).
    pub(super) fn tells_failures(&mut self, graph: &Graph) {
        let Some(mut open) = self.open.take() else {
            return;
        };
        let applies = matches!(
            open.status.phase,
            OpenChangePhase::Applying | OpenChangePhase::Applied
        );
        if open.status.failure.is_none() && open.status.phase != OpenChangePhase::PuttingBack {
            let observed = graph.observed();
            // Producers first.
            for index in &graph.order {
                let id = graph.nodes[*index].descriptor.id();
                let is_changed = open.changed.contains(id);
                if !is_changed && !open.added.contains(id) {
                    continue;
                }
                let Some(node) = observed.components.get(id) else {
                    continue;
                };
                let switch = self.switches.get(index).filter(|_| applies);
                let has_its_update = applies && switch.is_none();
                let told = match switch.map(|switch| switch.why_not_built()) {
                    Some(Some(failure)) => Some(failure.clone()),
                    // A clean-up that the graph calls again by itself has not failed yet.
                    _ if !has_its_update || node.clean_up_failed() => {
                        let is_told = has_its_update
                            || is_changed && node.state() == crate::graph::LifecycleState::Stopping;
                        let is_stalled = node.clean_up_failed() && !observed.own_retry_due(node);
                        node.failure.clone().filter(|_| is_told && is_stalled)
                    }
                    _ => {
                        let is_earlier = open.failed_before.get(id) == Some(&node.generation);
                        node.failure.clone().filter(|_| !is_earlier)
                    }
                };
                if let Some(failure) = told {
                    open.tells(graph, id, failure);
                    break;
                }
            }
        }
        self.open = Some(open);
    }

    /// The object did not take its settings, and goes on with those that it has.
    ///
    /// Gives the error back when that is not so: it is the failure of the component then.
    pub(super) fn refuses_in_place(
        &mut self,
        graph: &Graph,
        index: usize,
        error: GraphError,
    ) -> Option<GraphError> {
        let slot = &graph.components[index];
        if !self.goes_on_after_a_refusal(&slot.id) || slot.damage().is_some() {
            return Some(error);
        }
        if let Ok(mut lease) = slot.take() {
            lease.pending_update = None;
        }
        if let Some(open) = &mut self.open {
            open.in_place.remove(&slot.id);
            open.tells(graph, &slot.id, failure(error, FailurePhase::Creation));
        }
        None
    }

    /// Whether no component of the change has a step left (`applied`). A Blocked component
    /// has none (rule 59). The runner knows of a lost place before the graph fails the
    /// component for it (UF5), so the graph looks at the flow too.
    fn is_applied(&self, graph: &Graph) -> bool {
        let Some(open) = &self.open else {
            return false;
        };
        let observed = graph.observed();
        let flow = graph.data_flow.view();
        if !flow.has_followed(&observed) {
            return false;
        }
        let has_failed = |id: &ComponentId| {
            let flow = flow.flow_of(id);
            flow.is_some_and(|flow| flow.doing == drasi_graph_runner::Doing::Failed)
        };
        let rests = |id: &ComponentId| {
            let (Some(&index), Some(node)) = (graph.ids.get(id), observed.components.get(id))
            else {
                return false;
            };
            let state = node.state();
            let starts = self.pending_auto_start.contains_key(&index)
                && state == crate::graph::LifecycleState::Stopped
                || self
                    .starting
                    .iter()
                    .any(|group| group.pending.contains(&index));
            let works = self
                .active
                .get(&index)
                .is_some_and(|active| active.operation != Operation::Process);
            let is_earlier = open.failed_before.get(id) == Some(&node.generation);
            let passes = matches!(
                node.lifecycle,
                ComponentLifecycle::Starting
                    | ComponentLifecycle::Stopping
                    | ComponentLifecycle::Quiescing
            );
            let fails = node.lifecycle == ComponentLifecycle::Running && has_failed(id);
            !self.switches.contains_key(&index)
                && !fails
                && !starts
                && !works
                && !passes
                && !node.build_queued()
                && !matches!(
                    node.realization,
                    RealizationState::Creating | RealizationState::Disposing
                )
                && !observed.own_retry_due(node)
                && (node.failure.is_none() || is_earlier)
                && (!open.added.contains(id) || graph.components[index].is_constructed())
        };
        matches!(
            open.status.phase,
            OpenChangePhase::Applying | OpenChangePhase::Applied
        ) && open.status.failure.is_none()
            && self.reconciliation.is_none()
            && open.added.iter().chain(&open.changed).all(rests)
    }

    /// The put-back begins: no component that has its object from before switches any more,
    /// and the prepared objects go. Returns false while an exchange has happened that the
    /// controller did not look at yet.
    fn gives_up_what_is_not_switched(&mut self, graph: &Graph) -> bool {
        let Some(mut open) = self.open.take() else {
            return true;
        };
        let was_applied = matches!(
            open.status.phase,
            OpenChangePhase::Applying | OpenChangePhase::Applied
        ) || open.status.phase == OpenChangePhase::PuttingBack
            && !open.had.is_empty();
        open.status.phase = OpenChangePhase::PuttingBack;
        open.preparations.clear();
        let mut is_known = true;
        for id in &open.changed {
            let Some(&index) = graph.ids.get(id) else {
                continue;
            };
            let slot = &graph.components[index];
            let its = open.updates.get(id).map(|update| &update.operation_id);
            let switches = was_applied
                && self
                    .switches
                    .get(&index)
                    .is_some_and(|switch| Some(&switch.update.operation_id) == its);
            if switches {
                if !slot.gives_up_the_switch() {
                    is_known = false;
                    continue;
                }
                self.gives_up_the_switch(index);
            }
            if !self.old_objects.contains_key(&index)
                && its.is_some_and(|its| slot.is_ready_for(its) || slot.is_prepared_for(its))
                || switches
            {
                drop(self.discard(graph, index, DisposeReason::Replacement));
            } else if !was_applied && !self.switches.contains_key(&index) {
                // A build that goes on is cut.
                if self.staging.contains_key(&index) && !self.old_objects.contains_key(&index) {
                    drop(self.discard(graph, index, DisposeReason::Replacement));
                }
            }
        }
        self.open = Some(open);
        is_known
    }

    /// How each changed component gets the settings from before the change again: the updates
    /// of those that get them, those that have them still, and those whose object goes before
    /// another one is built, because the object from before is gone (P6).
    #[allow(clippy::type_complexity)]
    fn plans_the_way_back(
        &mut self,
        graph: &Graph,
    ) -> (
        BTreeMap<ComponentId, ComponentUpdateExecution>,
        BTreeSet<ComponentId>,
        BTreeSet<ComponentId>,
    ) {
        let (mut updates, mut stay, mut rebuild) =
            (BTreeMap::new(), BTreeSet::new(), BTreeSet::new());
        let Some(open) = &mut self.open else {
            return (updates, stay, rebuild);
        };
        open.come_back.clear();
        for id in &open.changed {
            let Some(&index) = graph.ids.get(id) else {
                continue;
            };
            let slot = &graph.components[index];
            let its = open.updates.get(id);
            let back = |loses: Loss| {
                let proposed = specification_of(component(&open.before, id)?)?;
                Some(ComponentUpdateExecution {
                    operation_id: new_operation(),
                    plan: UpdatePlan::new(loses, false),
                    current: Arc::new(graph.snapshot.specifications.get(id)?.clone()),
                    proposed: Arc::new(proposed.clone()),
                    require_confirmation: false,
                    loses_its_store: false,
                })
            };
            let loses = its.map_or(Loss::Object, |its| its.plan.loses.max(Loss::Object));
            let has_kept = self.old_objects.get(&index).is_some_and(|it| it.is_kept());
            if has_kept {
                let Some(update) = back(loses) else { continue };
                updates.insert(id.clone(), update);
                if slot.staged.is_taken() {
                    open.come_back.insert(id.clone(), None);
                } else {
                    rebuild.insert(id.clone());
                }
            } else if open.in_place.contains(id) && !self.switches.contains_key(&index) {
                // One that refused the settings of the change is not among them.
                updates.extend(back(Loss::None).map(|update| (id.clone(), update)));
            } else if slot.is_constructed() && !open.built_at_the_apply.contains(id) {
                stay.insert(id.clone());
            }
        }
        (updates, stay, rebuild)
    }

    fn has_settled_after_the_put_back(&self, graph: &Graph) -> bool {
        let Some(open) = &self.open else {
            return false;
        };
        let index = |id| graph.ids.get(id).copied();
        open.come_back.is_empty()
            && open.changed.iter().filter_map(index).all(|index| {
                let works = self.active.get(&index);
                // One whose `stop` keeps failing has its old object, and waits for a request.
                (!self.is_given_up(index) || self.stop_failed.contains(&index))
                    && !self.switch_goes_on(graph, index)
                    && !self.staging.contains_key(&index)
                    && !self.old_object_is_under_way(index)
                    && works.is_none_or(|active| active.operation == Operation::Process)
            })
    }
}

impl OpenChange {
    fn tells(&mut self, graph: &Graph, id: &ComponentId, failure: ComponentFailure) {
        if self.status.failure.is_some() || self.status.phase == OpenChangePhase::PuttingBack {
            return;
        }
        let Some(node) = graph.snapshot.component_by_id(id) else {
            return;
        };
        log::error!("`{}` fails the open change: {}", node.name, failure.cause);
        self.status.failure = Some(FailedInChange {
            component: node.name.clone(),
            failure,
        });
    }
}
