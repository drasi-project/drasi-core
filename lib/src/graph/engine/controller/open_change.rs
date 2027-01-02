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

mod configurations;

use self::configurations::{component, takes_the_resources, with_the_parts, Configurations};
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
        ComponentRole, DependencyWait, DisposeReason, ResourceId,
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

/// The failure for which the change is put back.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum FailedInChange {
    Component {
        name: ComponentName,
        failure: ComponentFailure,
    },
    /// The store of a logged graph has failed, and no component has (L4).
    Store { cause: String },
}

impl FailedInChange {
    /// The failure as the entry of the put-back has it.
    pub(crate) fn reason(&self) -> PutBackReason {
        match self {
            Self::Component { name, failure } => PutBackReason::Failed {
                component: name.to_string(),
                cause: failure.cause.to_string(),
            },
            Self::Store { cause } => PutBackReason::StoreFailed {
                cause: cause.clone(),
            },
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
pub(super) struct ComesBack {
    /// The update that brings it.
    update: Arc<str>,
    damaged: Option<switch::Damage>,
}

/// The change that is open. It is the only copy in the graph.
pub(super) struct OpenChange {
    status: OpenChangeStatus,
    /// The graph has said that the change is applied, so its driver can have ended it. A
    /// component that fails after that does not take this back.
    was_applied: bool,
    /// The configuration from before the change, and what the change makes of it.
    configurations: Configurations,
    /// The components that were to leave when the apply began, and that the change has.
    brought_back: Stayed,
    added: BTreeSet<ComponentId>,
    changed: BTreeSet<ComponentId>,
    /// The updates of the changed components.
    updates: BTreeMap<ComponentId, ComponentUpdateExecution>,
    /// What the change and its put-back stop ends its work at once.
    at_once: bool,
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
    /// The new object that an earlier change gives the component, and that is not there, with
    /// how the component stops for it.
    earlier: BTreeMap<ComponentId, (ComponentUpdateExecution, bool)>,
    /// The components that take the change on the object that they have.
    in_place: BTreeSet<ComponentId>,
    /// The components whose object the graph builds at the apply, and not beside another.
    built_at_the_apply: BTreeSet<ComponentId>,
    /// The components whose object from before the put-back brings back.
    come_back: BTreeSet<ComponentId>,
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

/// What opens a change.
pub(in crate::graph::engine) struct ToOpen {
    pub(in crate::graph::engine) revision: u64,
    /// What the graph was given last.
    pub(in crate::graph::engine) previous: DesiredTopology,
    /// The accepted configuration from before the change. The graph does not have all of it
    /// while an earlier change goes on.
    pub(in crate::graph::engine) accepted: DesiredTopology,
    pub(in crate::graph::engine) desired: DesiredTopology,
    pub(in crate::graph::engine) bindings: TopologyBindings,
    pub(in crate::graph::engine) updates: BTreeMap<ComponentId, ComponentUpdateExecution>,
    /// What the change and its put-back stop ends its work at once (P5).
    pub(in crate::graph::engine) at_once: bool,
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
        mut previous,
        accepted,
        desired,
        mut bindings,
        mut updates,
        at_once,
    } = to_open;
    let current = graph.snapshot.select(GraphSelection::All)?;
    operations.gives_what_was_left(graph, &mut previous, &desired);
    let planned: BTreeSet<_> = updates.keys().cloned().collect();
    let configurations =
        Configurations::open(current.clone(), previous, accepted, desired, &planned)?;
    let added = configurations.added();
    let mut changed = configurations.changed();
    changed.extend(planned.into_iter().filter(|id| !added.contains(id)));
    updates.retain(|id, _| changed.contains(id));
    for update in updates.values_mut() {
        // The driver confirms the change at its end, and not each of its updates.
        update.require_confirmation = false;
    }
    let first = with_the_parts(&current, configurations.target(), &added);
    // A resource of an earlier change comes with that one.
    let comes = |id: &ResourceId| first.resources.iter().any(|resource| resource.id == *id);
    bindings.resources.retain(|id, _| comes(id));
    bindings.resource_constructors.retain(|id, _| comes(id));
    let status = OpenChangeStatus {
        revision,
        phase: OpenChangePhase::Preparing,
        failure: None,
        waits: added.clone(),
    };
    let earlier = graph.open_change.replace(Arc::new(status.clone()));
    debug_assert!(earlier.is_none());
    operations.open = Some(Box::new(OpenChange {
        status,
        was_applied: false,
        configurations,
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
        at_once,
        earlier: BTreeMap::new(),
        in_place: BTreeSet::new(),
        built_at_the_apply: BTreeSet::new(),
        come_back: BTreeSet::new(),
        is_put_back: false,
        again: None,
        tries: 0,
    }));
    let opened = async {
        // It knows the component types of the change only now.
        if first != current || !bindings.component_types.component_types.is_empty() {
            let gets = gets_the_parts(graph, operations, cancel, commands, first, bindings);
            Box::pin(gets).await?;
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

/// Gives the graph the parts of the open change that `with` has more than it.
async fn gets_the_parts(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
    commands: &mut CommandReceiver,
    with: DesiredTopology,
    bindings: TopologyBindings,
) -> GraphResult<()> {
    let changes = vec![DesiredMutation::SetTopology(with)];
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
    let report = reconcile::execute(graph, operations, cancel, preview, bindings, commands).await?;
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
    Ok(())
}

/// A removal of the configuration from before took a component that the change has. So the
/// change adds it now (rule 57).
async fn gets_what_was_taken(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
    commands: &mut CommandReceiver,
) -> GraphResult<()> {
    let Some(open) = operations.open.as_mut() else {
        return Ok(());
    };
    let new = open.configurations.added().into_iter();
    let new: BTreeSet<_> = new.filter(|id| !graph.ids.contains_key(id)).collect();
    open.added.extend(new.iter().cloned());
    open.status.waits.extend(new.iter().cloned());
    graph.open_change = Some(Arc::new(open.status.clone()));
    let current = graph.snapshot.select(GraphSelection::All)?;
    let with = with_the_parts(&current, open.configurations.target(), &new);
    let bindings = TopologyBindings {
        defer_activation: open.defer_activation,
        deferred_management_validation: open.deferred_management_validation,
        ..TopologyBindings::default()
    };
    gets_the_parts(graph, operations, cancel, commands, with, bindings).await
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
        (OpenChangePhase::Preparing | OpenChangePhase::Prepared, _)
            if open.lacks_a_component(graph) =>
        {
            Box::pin(gets_what_was_taken(graph, operations, cancel, commands)).await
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
            let again = operations.to_give_again(graph);
            if again.is_empty() {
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
            let current = graph.snapshot.select(GraphSelection::All)?;
            let changes = vec![DesiredMutation::SetTopology(current)];
            let erases = BTreeSet::new();
            commits(
                graph, operations, cancel, commands, changes, again, erases, None,
            )
            .await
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
            if error.is_only_early() {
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
            stay: kept.clone(),
            rebuild: BTreeSet::new(),
            leaves: kept,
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
    if open.at_once {
        preview.stops_all_at_once();
    }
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
            let earlier = switch.map(|switch| (switch.update.clone(), switch.at_once));
            let accepted = graph.snapshot.specifications.get(id);
            let had = match &earlier {
                Some((earlier, _)) => Some(earlier.current.clone()),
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
    let target = open.configurations.target().clone();
    let updates = open.updates.clone();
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
    let mut back = open.configurations.before().clone();
    takes_the_resources(&mut back, &current);
    let stayed = std::mem::take(&mut open.brought_back);
    operations.leave_again(stayed);
    let (updates, stay, rebuild) = operations.plans_the_way_back(graph);
    let Some(open) = operations.open.as_mut() else {
        return Ok(());
    };
    let erases = open.added.iter().filter(|id| graph.ids.contains_key(*id));
    let erases = erases.filter(|id| open.configurations.is_new(id));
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
        let at_once = open.at_once;
        // The `start` of an object that goes is cut, as by any other stop (P9).
        let goes = open.added.iter().chain(&open.come_back).chain(&rebuild);
        let mut starts: BTreeSet<_> = goes.filter_map(|id| graph.ids.get(id).copied()).collect();
        starts.retain(|index| {
            let active = operations.active.get(index);
            active.is_some_and(|active| active.operation == Operation::Start)
        });
        if !starts.is_empty() {
            if at_once {
                // None of these has work that the graph could cut.
                starts
                    .iter()
                    .for_each(|index| graph.components[*index].stops_at_once());
            }
            let (reply, _) = tokio::sync::oneshot::channel();
            operations.begin_stop_of_the_instance(graph, starts, reply);
        }
        reconcile::settle_failure_stops(graph, operations, cancel, commands, &affected).await?;
        // For its readers a component that is to leave again has left, whatever its clean-up
        // has come to meanwhile.
        let leaves = operations.leaving.clone();
        let back = DesiredMutation::SetTopology(back);
        let changes = vec![
            back,
            DesiredMutation::PutBack {
                stay,
                rebuild,
                leaves,
            },
        ];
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

/// No object of the change is left, so its resources go too, and the change is over. When one
/// cannot be stopped or disposed, they leave later ([`Operations::gives_what_was_left`]).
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
    takes_the_resources(&mut back, open.configurations.before());
    let same = crate::management::equivalent(&current, &back);
    let same =
        same.map_err(|error| GraphError::internal_cause("cannot compare definitions", error));
    let mut changed = open.changed.iter().filter_map(|id| graph.ids.get(id));
    let is_left = |index: &usize| {
        let old = operations.old_objects.get(index);
        operations.stop_failed.contains(index) || old.is_some_and(|old| old.has_failed())
    };
    if changed.any(is_left) {
        let has = |id: &ResourceId| back.resources.iter().any(|it| it.id == *id);
        let left = current.resources.iter().map(|resource| &resource.id);
        let left = left.filter(|id| !has(id)).cloned();
        operations.left_resources.extend(left);
    } else if !same? {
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
    for (id, (update, at_once)) in open.earlier {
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
        operations.switch_to(graph, index, update, generation, at_once);
        follow_graph(graph);
    }
    operations.publish_next_steps(graph);
    Ok(())
}

impl Operations {
    /// What a change that was put back had brought goes with the next configuration that does not
    /// have it, as all that the driver gave the graph in `previous`. While an object that a
    /// component is to lose has it, it stays (P6), and nothing waits for that.
    pub(super) fn gives_what_was_left(
        &mut self,
        graph: &Graph,
        previous: &mut DesiredTopology,
        desired: &DesiredTopology,
    ) {
        let resources = &graph.snapshot.resources;
        self.left_resources.retain(|id| resources.contains_key(id));
        let slots = graph.components.iter();
        let used = slots.flat_map(|slot| [slot.active_resources(), slot.staged_resources()]);
        let mut used: BTreeSet<_> = used.flatten().flatten().collect();
        let dependencies = &graph.snapshot.resource_dependencies;
        crate::graph::engine::resources::include_dependencies(dependencies, &mut used);
        let has = |id: &ResourceId| desired.resources.iter().any(|it| it.id == *id);
        let left = &self.left_resources;
        previous.resources.retain(|it| !left.contains(&it.id));
        let goes = left.iter().filter(|id| has(id) || !used.contains(*id));
        let goes = goes.filter_map(|id| resources.get(id));
        previous.resources.extend(goes.cloned());
    }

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

    /// The change is applied, so what it brings stays, also what was to leave. Another component
    /// that is to leave first does so, and comes with the earlier change.
    fn brings_back(&mut self, graph: &Graph) {
        let Some(mut open) = self.open.take() else {
            return;
        };
        let brings = |id: &ComponentId| open.configurations.brings(id, &open.changed);
        open.brought_back = self.stay(graph, brings);
        self.open = Some(open);
    }

    fn put_back(&mut self) {
        if let Some(open) = &mut self.open {
            open.asked = Some(Asked::PutBack);
            open.again = None;
        }
    }

    /// The store of a logged graph has failed, and every object has gone, also those that the
    /// change has made and those that it keeps. So the change goes back as in a new process (rule
    /// 56), which builds each component again. One whose end the driver has written is over.
    pub(super) fn the_store_fails_the_change(&mut self, cause: String) {
        let Some(open) = &mut self.open else {
            return;
        };
        open.preparations.clear();
        open.planned_for = None;
        open.in_place.clear();
        open.built_at_the_apply.clear();
        open.come_back.clear();
        if open.status.failure.is_none() && open.status.phase != OpenChangePhase::PuttingBack {
            log::error!("The store of the graph fails the open change: {cause}");
            open.status.failure = Some(FailedInChange::Store { cause });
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

    /// Whether the exchange for `update` gives the component its kept object back.
    #[cfg(feature = "test-support")]
    pub(super) fn comes_back(&self, id: &ComponentId, update: &str) -> bool {
        let back = self.come_back.get(id);
        back.is_some_and(|back| &*back.update == update)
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
        // A pass can wait for something while this time comes, and the step is tried after it. A
        // time that has passed would wake that wait without end.
        let soonest = Instant::now() + AGAIN_INITIAL;
        open.again.map(|again| again.max(soonest))
    }

    /// Whether an update in place that the object refuses leaves it as it is (choice 52).
    pub(super) fn goes_on_after_a_refusal(&self, id: &ComponentId) -> bool {
        let open = self.open.as_ref();
        open.is_some_and(|open| {
            open.status.phase == OpenChangePhase::Applying && open.in_place.contains(id)
        })
    }

    /// The configuration of the graph while a change is open is not the one of the driver, so
    /// a retry and a change of it work with this one. What the open change changes itself
    /// waits for the end of it, and stays as the graph has it. Its resources stay too.
    pub(super) fn keeps_the_change(
        &self,
        graph: &Graph,
        previous: &DesiredTopology,
        desired: &DesiredTopology,
        is_between: bool,
    ) -> GraphResult<Option<DesiredTopology>> {
        let Some(open) = &self.open else {
            return Ok(None);
        };
        let current = graph.snapshot.select(GraphSelection::All)?;
        let of_the_pass = [previous, desired];
        let configurations = &open.configurations;
        let next = configurations.after_a_pass(&current, of_the_pass, &open.changed, is_between);
        Ok(Some(next))
    }

    /// A pass from `previous` to `desired` has made the graph of `was` what it is now. What
    /// the graph had before the change follows it, and the change is made again from that.
    pub(super) fn follows_the_pass(
        &mut self,
        graph: &Graph,
        [was, is]: [&DesiredTopology; 2],
        of_the_pass: [&DesiredTopology; 2],
    ) {
        let Some(mut open) = self.open.take() else {
            return;
        };
        let configurations = &mut open.configurations;
        let followed = configurations.follows([was, is], of_the_pass, &open.changed);
        open.changed.retain(|id| is.has_component(id));
        open.updates.retain(|id, _| is.has_component(id));
        match followed {
            Ok(()) => open.changed.extend(open.configurations.changed()),
            // It is put back as one that fails.
            Err(error) => {
                let mut its = open.changed.iter().chain(&open.added);
                if let Some(id) = its.next().cloned() {
                    open.tells(graph, &id, failure(error, FailurePhase::Validation));
                }
            }
        }
        self.open = Some(open);
    }

    pub(super) fn is_changed_by_the_open_change(&self, id: &ComponentId) -> bool {
        let open = self.open.as_ref();
        open.is_some_and(|open| open.changed.contains(id) || open.added.contains(id))
    }

    /// Finds how each changed component gets the settings of the change, when that can have
    /// changed since the last look.
    fn plans(&mut self, graph: &Graph) -> GraphResult<()> {
        if self.waits_for_one_that_must_leave(graph) {
            return Ok(());
        }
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
        let changes = vec![DesiredMutation::SetTopology(open.configurations.target().clone())];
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
            let node = component(open.configurations.target(), id)?;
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

    /// Whether the change brings a component back that must leave first, or gives its name to
    /// another one (T3). When that has left, the change adds the new one. One that the change has
    /// nothing to do with holds nothing back (`beginApplyDue`).
    fn waits_for_one_that_must_leave(&self, graph: &Graph) -> bool {
        let Some(open) = &self.open else {
            return false;
        };
        let mut leave = self.must_leave(graph);
        open.configurations.waits_for_a_name()
            || leave.any(|id| open.configurations.brings(id, &open.changed))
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
                && !slot.is_exchanging()
            {
                self.prepare(graph, index, open.configurations.target(), &mut it);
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
            && !self.waits_for_one_that_must_leave(graph)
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
                for id in std::mem::take(&mut open.come_back) {
                    let Some(&index) = graph.ids.get(&id) else {
                        continue;
                    };
                    let (Some(switch), Some(old), Some(had)) = (
                        self.switches.get(&index),
                        self.old_objects.remove(&index),
                        open.had.get(&id),
                    ) else {
                        continue;
                    };
                    let update = switch.update.operation_id.clone();
                    graph.components[index].comes_back(update.clone(), had.clone());
                    let damaged = old.damage();
                    // The object from before comes first.
                    self.pending_auto_start.remove(&index);
                    self.come_back.insert(id, ComesBack { update, damaged });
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
    ) -> (Option<switch::Kept>, Option<switch::Damage>) {
        let slot = &graph.components[index];
        // A newer change can have come since, and this is its object.
        let back = self.come_back.remove(&slot.id);
        if let Some(back) = back.filter(|back| &*back.update == update) {
            return (None, back.damaged);
        }
        let Some(open) = &mut self.open else {
            return (None, None);
        };
        let its = open.updates.get(&slot.id);
        let is_of_the_change = matches!(
            open.status.phase,
            OpenChangePhase::Applying | OpenChangePhase::Applied | OpenChangePhase::PuttingBack
        ) && !open.is_put_back
            && its.is_some_and(|its| &*its.operation_id == update);
        let kept = is_of_the_change.then(|| {
            let observed = graph.observed();
            let node = observed.components.get(&slot.id);
            switch::Kept::new(slot, node.and_then(|node| node.failure.clone()))
        });
        (kept, None)
    }

    /// Tells the first failure for which the change is put back (`failsTheChange`).
    pub(super) fn tells_failures(&mut self, graph: &Graph) {
        if self.open.is_some() {
            self.hears_late_refusals(graph);
        }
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
                // One that had failed before the apply does not fail the change (rule 55), but for
                // an object that cannot be stopped and that the change needs at rest.
                let is_earlier = open.failed_before.get(id) == Some(&node.generation);
                let told = match switch.map(|switch| switch.why_not_built()) {
                    Some(Some(failure)) => Some(failure.clone()),
                    // A clean-up that the graph calls again by itself has not failed yet.
                    _ if !has_its_update || node.clean_up_failed() => {
                        let is_told = || {
                            has_its_update && !is_earlier
                                || node.state() == crate::graph::LifecycleState::Stopping
                                    && self.has_to_rest(graph, &open, *index)
                        };
                        let is_stalled = node.clean_up_failed() && !observed.own_retry_due(node);
                        node.failure.clone().filter(|_| is_stalled && is_told())
                    }
                    _ => node.failure.clone().filter(|_| !is_earlier),
                };
                if let Some(failure) = told {
                    open.tells(graph, id, failure);
                    break;
                }
            }
        }
        self.open = Some(open);
    }

    /// Whether the change needs the component at rest: it gets settings or an object, or it loses
    /// an OUT port that it reads at an exchange that is still to come (P7). The data flow knows of
    /// that from the commit of the apply on.
    fn has_to_rest(&self, graph: &Graph, open: &OpenChange, index: usize) -> bool {
        let id = &graph.components[index].id;
        let mut switching = self.switches.keys().map(|it| &graph.components[*it].id);
        let loses_a_port = |sender: &ComponentId| {
            let readers = graph.data_flow.readers_that_lose_a_port_of(sender);
            readers.contains(id)
        };
        open.updates.contains_key(id)
            || self.switches.contains_key(&index)
            || switching.any(loses_a_port)
    }

    /// The object that works has answered that it does not take its settings. Returns whether it
    /// goes on with those that it has.
    pub(super) fn has_refused_in_place(
        &mut self,
        graph: &Graph,
        index: usize,
        refusal: anyhow::Error,
    ) -> bool {
        if let Some(active) = self.active.get_mut(&index) {
            active.given = None;
        }
        let error = GraphError::Component {
            component: graph.components[index].id.clone(),
            operation: "take its new settings",
            source: refusal,
        };
        self.refuses_in_place(graph, index, error).is_none()
    }

    /// Hears the refusals that came after the graph had stopped waiting for the answer.
    fn hears_late_refusals(&mut self, graph: &Graph) {
        for &index in &graph.order {
            let given = self.active.get_mut(&index).map(|it| &mut it.given);
            let late = given.and_then(|it| it.as_mut()?.late.as_mut()?.try_recv().ok()?);
            if let Some(refusal) = late {
                self.has_refused_in_place(graph, index, refusal);
            }
        }
    }

    /// The update of the change whose settings the object of this component has still to get.
    fn owes_the_change(&self, graph: &Graph, id: &ComponentId) -> Option<ComponentUpdateExecution> {
        let slot = &graph.components[*graph.ids.get(id)?];
        let its = self.open.as_ref()?.updates.get(id)?;
        let owed = slot.owed_update()?;
        (owed.operation_id == its.operation_id && slot.is_constructed()).then_some(owed)
    }

    /// The updates of the change that nobody gives any more, because a stop cut the call
    /// (`updateDue`).
    fn to_give_again(&self, graph: &Graph) -> BTreeMap<ComponentId, ComponentUpdateExecution> {
        let open = self.open.iter();
        let open = open.filter(|open| open.status.failure.is_none());
        let due = open.flat_map(|open| &open.changed).filter_map(|id| {
            let (index, owed) = (*graph.ids.get(id)?, self.owes_the_change(graph, id)?);
            let active = self.active.get(&index);
            let is_given = active.is_some_and(|it| it.operation != Operation::Process)
                || self.to_answer(graph, index) == Some(&owed.operation_id);
            (!is_given).then(|| (id.clone(), owed))
        });
        due.collect()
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
            let owes = self.owes_the_change(graph, id).is_some();
            // Only a person goes on with a clean-up that had failed before (rule 55).
            let waits_for_a_person = is_earlier && node.clean_up_failed();
            let passes = !waits_for_a_person
                && matches!(
                    node.lifecycle,
                    ComponentLifecycle::Starting
                        | ComponentLifecycle::Stopping
                        | ComponentLifecycle::Quiescing
                );
            let fails = node.lifecycle == ComponentLifecycle::Running && has_failed(id);
            !self.switches.contains_key(&index)
                && !owes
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
                self.disposes_the_second(graph, index);
            } else if !was_applied && !self.builds_for_a_switch(index) {
                // A build of the change that goes on is cut, and none of an earlier one.
                if self.staging.contains_key(&index) && !self.old_objects.contains_key(&index) {
                    self.disposes_the_second(graph, index);
                }
            }
        }
        self.open = Some(open);
        is_known
    }

    /// How each changed component gets the settings from before the change again: the updates
    /// of those that get them, those that have them still, and those whose object goes before
    /// another one is built. There the object from before is gone, or has refused an update
    /// (`needsNew`), or there was none and the change had built the one that is there
    /// (decision 110). When the new one cannot be built, nothing of the change works on. An
    /// object that cannot be stopped does not go before a request (P12), so the next one is
    /// built beside it. One that cannot be disposed stays too, and its retry builds the next.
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
        let observed = graph.observed();
        for id in &open.changed {
            let Some(&index) = graph.ids.get(id) else {
                continue;
            };
            let slot = &graph.components[index];
            let its = open.updates.get(id);
            let back = |loses: Loss| {
                let proposed = specification_of(component(open.configurations.before(), id)?)?;
                Some(ComponentUpdateExecution {
                    operation_id: new_operation(),
                    plan: UpdatePlan::new(loses, false),
                    current: Arc::new(graph.snapshot.specifications.get(id)?.clone()),
                    proposed: Arc::new(proposed.clone()),
                    require_confirmation: false,
                    loses_its_store: false,
                })
            };
            let kept = self.old_objects.get_mut(&index);
            let kept = kept.filter(|it| it.is_kept());
            let has_switched = kept.is_some() || open.built_at_the_apply.contains(id);
            let cannot_be_stopped = self.stop_failed.contains(&index);
            let is_disposed = observed.components.get(id).is_some_and(|node| {
                node.state() == crate::graph::LifecycleState::Disposing && node.clean_up_failed()
            });
            if is_disposed && !cannot_be_stopped {
                stay.insert(id.clone());
            } else if has_switched || slot.refusal().is_some() {
                let its = its.filter(|_| has_switched);
                let loses = its.map_or(Loss::Object, |its| its.plan.loses.max(Loss::Object));
                let Some(update) = back(loses) else { continue };
                updates.insert(id.clone(), update);
                let comes_back = kept.as_ref().is_some_and(|it| !it.has_refused());
                if comes_back && slot.staged.is_taken() {
                    open.come_back.insert(id.clone());
                } else if !cannot_be_stopped {
                    rebuild.insert(id.clone());
                } else if let Some(kept) = kept {
                    // Its place is for the next one.
                    kept.is_let_go();
                }
            } else if open.in_place.contains(id) && !self.switches.contains_key(&index) {
                // One that refused the settings of the change is not among them.
                updates.extend(back(Loss::None).map(|update| (id.clone(), update)));
            } else if slot.is_constructed() {
                stay.insert(id.clone());
            }
        }
        (updates, stay, rebuild)
    }

    fn has_settled_after_the_put_back(&self, graph: &Graph) -> bool {
        let Some(open) = &self.open else {
            return false;
        };
        let index = |id: &ComponentId| graph.ids.get(id).copied();
        // One whose `stop` has failed for good waits for a request (P12).
        let waits = |id: &ComponentId| index(id).is_none_or(|it| self.stop_failed.contains(&it));
        let mut come_back = open
            .changed
            .iter()
            .filter(|id| self.come_back.contains_key(*id));
        come_back.all(waits)
            && open.changed.iter().filter_map(index).all(|index| {
                let works = self.active.get(&index);
                (!self.is_given_up(index) || self.stop_failed.contains(&index))
                    && !self.switch_goes_on(graph, index)
                    && !self.staging.contains_key(&index)
                    && !self.old_object_is_under_way(index)
                    && works.is_none_or(|active| active.operation == Operation::Process)
            })
    }
}

impl OpenChange {
    /// Whether the graph does not have a component of the change that it can have now.
    fn lacks_a_component(&self, graph: &Graph) -> bool {
        let is_new = |id: &ComponentId| !graph.ids.contains_key(id);
        let mut components = self.configurations.target().components.iter();
        // The first look is the quick one.
        components.any(|node| is_new(node.descriptor.id()))
            && self.configurations.added().iter().any(is_new)
    }

    fn tells(&mut self, graph: &Graph, id: &ComponentId, failure: ComponentFailure) {
        if self.status.failure.is_some() || self.status.phase == OpenChangePhase::PuttingBack {
            return;
        }
        let Some(node) = graph.snapshot.component_by_id(id) else {
            return;
        };
        log::error!("`{}` fails the open change: {}", node.name, failure.cause);
        self.status.failure = Some(FailedInChange::Component {
            name: node.name.clone(),
            failure,
        });
    }
}
