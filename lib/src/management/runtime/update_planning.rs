// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::application::supplied::ADD_AGAIN;
use crate::definition::{CompileContext, DefinitionError};
use crate::graph::component_type::{store_of, PlannedChange, TypeDescription};
use crate::management::{
    AcceptedComponentUpdate, ComponentUpdateDefinition, PlannedLoss, UpdatePlan,
};
use drasi_contracts::{configuration_change::RecordKey, contract::Loss};

/// How long update planning waits for an in-flight creation attempt to settle.
const CREATION_SETTLE: std::time::Duration = std::time::Duration::from_secs(10);

/// A creation attempt in flight settles as Created, Blocked or failed. A
/// declaration that ends Blocked takes its change directly, while a created
/// component needs an accepted update, so plan against the settled state rather
/// than the transient one. An attempt that outlasts the bound is planned as is.
async fn settle_creation(control: &GraphControl, components: &BTreeSet<ComponentId>) {
    if components.is_empty() {
        return;
    }
    let mut observed = control.subscribe_observed();
    let _ = tokio::time::timeout(
        CREATION_SETTLE,
        observed.wait_for(|state| {
            components.iter().all(|id| {
                state
                    .components
                    .get(id)
                    .is_none_or(|node| node.realization != RealizationState::Creating)
            })
        }),
    )
    .await;
}

/// Waits until none of `components` is in one of `states`, or has failed.
/// A wait that outlasts the bound is acted on as is.
async fn settle_out_of(
    mut observed: tokio::sync::watch::Receiver<Arc<crate::graph::ObservedGraph>>,
    components: &BTreeSet<ComponentId>,
    states: &[ComponentLifecycle],
) {
    let _ = tokio::time::timeout(
        LIFECYCLE_SETTLE,
        observed.wait_for(|state| {
            components.iter().all(|id| {
                state
                    .components
                    .get(id)
                    .is_none_or(|node| node.failure.is_some() || !states.contains(&node.lifecycle))
            })
        }),
    )
    .await;
}

/// How long a directive waits for a start or stop in flight to settle.
const LIFECYCLE_SETTLE: std::time::Duration = std::time::Duration::from_secs(10);

/// The change a directive follows may have begun starting or stopping its
/// component. A preview taken during that transition is stale once it
/// finishes, so a directive acts on the settled state. A transition that
/// outlasts the bound is acted on as is. A `stop` that failed is not in flight:
/// this driver has to go on for the graph to call it again.
async fn settle_lifecycle(control: &GraphControl, id: &ComponentId) {
    let mut observed = control.subscribe_observed();
    let _ = tokio::time::timeout(
        LIFECYCLE_SETTLE,
        observed.wait_for(|state| {
            state.components.get(id).is_none_or(|node| {
                !matches!(
                    node.lifecycle,
                    ComponentLifecycle::Starting | ComponentLifecycle::Stopping
                ) || node.clean_up_failed()
            })
        }),
    )
    .await;
}

/// Whether the graph builds a new object of the component now, or exchanges it.
fn gets_its_object(control: &GraphControl, id: &ComponentId) -> bool {
    let publication = control.registry_snapshot();
    let object = publication.new_objects.get(id);
    object.is_some_and(|object| {
        object.switches_to.is_some() && object.waits_for.is_empty() && object.not_built.is_none()
    })
}

/// What a change does to the components that it keeps.
pub(super) struct Planned {
    /// The updates that the graph of this instance carries out.
    pub(super) updates: Vec<AcceptedComponentUpdate>,
    /// What each component loses for which the graph of this instance has no update: an
    /// isolated one, whose child instance plans it, and one without an object, whose store
    /// says it when the component is built.
    pub(super) told: Vec<(ComponentId, Loss)>,
}

/// The components that the words of a request name.
struct Named {
    replace: BTreeSet<ComponentId>,
    begin_again: BTreeSet<ComponentId>,
}

impl Named {
    /// What the words ask the component to lose.
    fn loss_of(&self, id: &ComponentId) -> Option<Loss> {
        if self.begin_again.contains(id) {
            Some(Loss::Data)
        } else {
            self.replace.contains(id).then_some(Loss::Object)
        }
    }
}

pub(super) fn changed_resource_recipes(
    previous: &DesiredTopology,
    proposed: &DesiredTopology,
) -> BTreeSet<ResourceId> {
    previous
        .resources
        .iter()
        .filter_map(|current| {
            let target = proposed
                .resources
                .iter()
                .find(|target| target.id == current.id)?;
            (current != target
                || previous.resource_configurations.get(&current.id)
                    != proposed.resource_configurations.get(&current.id)
                || previous.resource_dependencies.get(&current.id)
                    != proposed.resource_dependencies.get(&current.id))
            .then(|| current.id.clone())
        })
        .collect()
}

/// The components a change moves to other stores: those whose own
/// resources (their dependency slots' resources) it rebuilds over a
/// changed recipe. The store a component keeps its state in is part of
/// that state, so such a move is a state change of the component (7.3):
/// its resources come and go with it, and it is built again over the new
/// store with its state reset or rebuilt.
pub(super) fn moved_components(
    previous: &DesiredInstance,
    desired: &DesiredInstance,
) -> BTreeSet<ComponentId> {
    let changed = changed_resource_recipes(&previous.topology, &desired.topology);
    let kept = |id: &ComponentId| {
        [&previous.topology, &desired.topology]
            .iter()
            .all(|topology| {
                topology
                    .components
                    .iter()
                    .any(|node| node.descriptor.id() == id)
            })
    };
    [&previous.configuration, &desired.configuration]
        .into_iter()
        .flat_map(|configuration| &configuration.resource_origins)
        .filter(|(resource, _)| changed.contains(*resource))
        .filter_map(|(_, origin)| match origin {
            crate::management::ResourceOrigin::Slot { component, .. } if kept(component) => {
                Some(component.clone())
            }
            _ => None,
        })
        .collect()
}

/// The resources of the components in `components` (their dependency
/// slots' resources), in either configuration.
pub(super) fn own_resources(
    previous: &DesiredInstance,
    desired: &DesiredInstance,
    components: &BTreeSet<ComponentId>,
) -> BTreeSet<ResourceId> {
    [&previous.configuration, &desired.configuration]
        .into_iter()
        .flat_map(|configuration| &configuration.resource_origins)
        .filter(|(_, origin)| {
            matches!(origin, crate::management::ResourceOrigin::Slot { component, .. }
                if components.contains(component))
        })
        .map(|(resource, _)| resource.clone())
        .collect()
}

/// Refuses a change of `resource` that loses what its users keep in it, at
/// the entry of the resource (T4). The resolver says what the change loses
/// ([`ManagementResourceResolver::plan_update`]).
fn keeps_the_data(
    loses: Loss,
    resource: &ResourceId,
    current: &DesiredInstance,
    desired: &DesiredInstance,
) -> Result<()> {
    if loses < Loss::Data {
        return Ok(());
    }
    let entry = |state: &DesiredInstance| {
        let mut providers = state.providers.iter();
        let provider =
            providers.find(|it| provider_resource(it.role, &it.name).as_ref() == Some(resource))?;
        Some((provider.role, provider.name.clone(), provider.kind.clone()))
    };
    let (before, after) = (entry(current), entry(desired));
    let key = match before == after {
        true => "config",
        false => "kind",
    };
    let (place, name) = match after {
        Some((role, name, _)) => (
            format!("{}.{name}.{key}", role.section()),
            format!("`{name}`"),
        ),
        None => (String::new(), resource.to_string()),
    };
    let message = format!(
        "this change of {name} discards the data that its users keep in it; \
         declare the changed resource under another name and name it in its users"
    );
    Err(DefinitionError::single(place, message).into())
}

fn construction<'a>(
    topology: &'a DesiredTopology,
    id: &ComponentId,
) -> Option<&'a ComponentConstruction> {
    let mut components = topology.components.iter();
    let component = components.find(|component| component.descriptor.id() == id);
    component.map(|component| &component.construction)
}

/// Deleted components that the graph gets once more, to erase what they hold.
pub(super) struct ToErase {
    /// They and what they use, and nothing else.
    pub(super) configuration: DesiredInstance,
    pub(super) ids: BTreeSet<ComponentId>,
}

impl Driver {
    pub(super) async fn update_bindings(
        &mut self,
        compiled: &DesiredTopology,
    ) -> Result<BTreeMap<ComponentId, crate::graph::ComponentUpdateExecution>> {
        let updates = self.basis.current.pending_updates.iter();
        let losing = &self.basis.losing_their_store;
        let mut executions = self.executions(compiled, updates, losing)?;
        if executions.is_empty() {
            return Ok(executions);
        }
        let types = self.effective_types().await?;
        // A component whose plugin is not installed has no object to update. It waits, and what
        // does not need it is built (rule 19).
        executions.retain(|_, it| types.get(&it.proposed.implementation).is_some());
        for execution in executions.values_mut() {
            execution.require_confirmation = true;
        }
        Ok(executions)
    }

    /// What the graph does for `updates` in `compiled`, without a confirmation of each.
    /// `losing` are the components whose store in memory leaves with the change.
    pub(super) fn executions<'a>(
        &self,
        compiled: &DesiredTopology,
        updates: impl IntoIterator<Item = &'a AcceptedComponentUpdate>,
        losing: &BTreeSet<ComponentId>,
    ) -> Result<BTreeMap<ComponentId, crate::graph::ComponentUpdateExecution>> {
        let mut bindings = BTreeMap::new();
        for update in updates {
            let Some(target) = compiled
                .components
                .iter()
                .find(|node| node.descriptor.id() == &update.component_id)
            else {
                continue;
            };
            let ComponentConstruction::Factory(proposed) = &target.construction else {
                anyhow::bail!("accepted update no longer has a registered target");
            };
            let ComponentUpdateDefinition::Component(current) = &update.current;
            let current = current.clone();
            bindings.insert(
                update.component_id.clone(),
                crate::graph::ComponentUpdateExecution {
                    operation_id: update.operation_id.clone().into(),
                    plan: update.plan,
                    current: Arc::new(current),
                    proposed: Arc::new(proposed.clone()),
                    require_confirmation: false,
                    loses_its_store: losing.contains(&update.component_id),
                },
            );
        }
        Ok(bindings)
    }

    /// Records the completion of the updates that the graph has carried out. A component that
    /// begins again settles its start first, so that what waits for it follows here.
    pub(super) async fn finish_ready_updates(&mut self) -> Result<()> {
        if self.basis.current.pending_updates.is_empty() {
            return Ok(());
        }
        if self.open.is_some() {
            // No turn waits for a component while a change is open.
            return self.complete_ready_updates().await;
        }
        let updates = self.basis.current.pending_updates.iter();
        let begin_again = updates.filter(|update| update.plan.loses == Loss::Data);
        let starting: BTreeSet<ComponentId> = begin_again
            .map(|update| update.component_id.clone())
            .collect();
        let control = self.basis.graph.get().await?.control();
        settle_out_of(
            control.subscribe_observed(),
            &starting,
            &[ComponentLifecycle::Starting],
        )
        .await;
        self.complete_ready_updates().await
    }

    /// Records the completion of each accepted update the graph completed. None of a component
    /// that waits for a clean-up: the graph has not been given it.
    async fn complete_ready_updates(&mut self) -> Result<()> {
        let control = self.basis.graph.get().await?.control().management_control();
        let wanted: BTreeSet<_> =
            super::super::declarations::identities(self.basis.current.for_the_graph())
                .into_iter()
                .map(|identity| identity.id)
                .collect();
        let applied: BTreeSet<_> = self
            .basis
            .applied
            .components
            .iter()
            .map(|component| component.descriptor.id().clone())
            .collect();
        // A missing node during initial restoration is not a completed removal.
        // The owner must first have applied the corresponding declaration/removal.
        let completed = control
            .completed_updates(
                self.basis
                    .current
                    .pending_updates
                    .iter()
                    .filter(|update| {
                        let id = &update.component_id;
                        wanted.contains(id) == applied.contains(id) && !self.waiting.contains(id)
                    })
                    .map(AcceptedComponentUpdate::completion)
                    .collect(),
            )
            .await?;
        let values = &self.basis.value_updates;
        let (of_values, mut completed): (Vec<_>, Vec<_>) = completed
            .into_iter()
            .partition(|completed| values.contains_key(&completed.operation_id));
        let in_their_place = of_values
            .iter()
            .filter_map(|it| values.get(&it.operation_id));
        completed.extend(in_their_place.flatten().cloned());
        if !completed.is_empty() {
            let result = self
                .store
                .complete_updates(self.basis.current.revision, &completed)
                .await;
            // A readback resolves an acknowledgement lost after durable completion.
            self.refresh_committed().await?;
            if completed.iter().any(|completed| {
                self.basis.stored.pending_updates.iter().any(|pending| {
                    pending.component_id == completed.component_id
                        && pending.operation_id == completed.operation_id
                })
            }) {
                result?;
                anyhow::bail!("configuration store did not confirm completed update intent");
            }
        }
        if !of_values.is_empty() {
            control.confirm_updates(of_values.clone()).await?;
            self.forget_value_updates(&of_values);
        }
        Ok(())
    }

    /// Executes the accepted directives of the current configuration that
    /// run after their commit, and confirms each through the configuration
    /// store, so that each is carried out once. `replace` and `begin_again` have their plan in
    /// the change, and without one there was no object to replace: nothing is left to do
    /// here. A component that the change makes wait is stopped when it still works, and is
    /// then started: its start waits. One that failed meanwhile keeps its failure. Nothing is done
    /// for one that waits for a clean-up: it has not got its part of the change. An erasure
    /// is complete once a committed reconciliation removed its component with everything it
    /// holds.
    pub(super) async fn finish_directives(&mut self) -> Result<()> {
        use crate::management::DirectiveAction;
        if self.basis.current.pending_directives.is_empty() {
            return Ok(());
        }
        let control = self.basis.graph.get().await?.control().management_control();
        let mut completed = Vec::new();
        for directive in self.basis.current.pending_directives.clone() {
            // A child instance carries out a directive for what it runs.
            if self.isolated_directive(&directive) {
                continue;
            }
            let id = &directive.component_id;
            if self.waiting.contains(id) {
                continue;
            }
            let mut components = self.basis.applied.components.iter();
            let is_applied = components.any(|node| node.descriptor.id() == id);
            match (directive.action, is_applied) {
                (DirectiveAction::Erase, false)
                    if !self.pending_deprovision.contains(id) || self.erased.contains(id) => {}
                (DirectiveAction::Erase, _) => continue,
                // A replacement has its plan in the change. Without one there was no object.
                (DirectiveAction::Replace | DirectiveAction::BeginAgain, _)
                | (DirectiveAction::Restart, false) => {}
                // Its new object comes, and starts by itself.
                (DirectiveAction::Restart, true) if gets_its_object(&control, id) => {}
                (DirectiveAction::Restart, true) => {
                    settle_lifecycle(&control, id).await;
                    let observed = control.observed();
                    let state = observed.components.get(id);
                    let exact = || GraphSelection::Exact(vec![id.clone()]);
                    // The graph says it: the configuration can have a sender again whose
                    // name is still taken.
                    let waits = control.desired_snapshot().awaiting.contains_key(id);
                    let change = match state {
                        // A component the request leaves waiting for a part that
                        // its drain left Quiesced is stopped and started again: the
                        // start waits, so it is Blocked (`graph_topology.qnt`, T3).
                        // When the part is there again, the graph has restarted it.
                        Some(state)
                            if waits
                                && state.realization == RealizationState::Created
                                && (state.lifecycle == ComponentLifecycle::Running
                                    || state.lifecycle == ComponentLifecycle::Quiesced
                                        && state.failure.is_none()) =>
                        {
                            Some(DesiredMutation::Restart(exact()))
                        }
                        Some(state)
                            if state.realization == RealizationState::Created
                                && state.failure.is_none()
                                && matches!(
                                    state.lifecycle,
                                    ComponentLifecycle::Stopped | ComponentLifecycle::Quiesced
                                )
                                && state.to_run =>
                        {
                            let generation = state.generation;
                            control
                                .start_members(BTreeMap::from([(id.clone(), generation)]))
                                .await?;
                            None
                        }
                        _ => None,
                    };
                    if let Some(change) = change {
                        let component_types = self.effective_types().await?;
                        // The work the accepted change started (a start, a
                        // drain) may still hold the component: the directive
                        // waits for the graph's next publication, as
                        // `settle_lifecycle` does, and tries again.
                        let deadline = tokio::time::Instant::now() + LIFECYCLE_SETTLE;
                        let mut observed = control.subscribe_observed();
                        let report = loop {
                            observed.borrow_and_update();
                            let attempt = async {
                                let preview = control
                                    .preview(
                                        control.desired_snapshot().revision,
                                        vec![change.clone()],
                                    )
                                    .await?;
                                let bindings = TopologyBindings {
                                    component_types: component_types.clone(),
                                    ..Default::default()
                                };
                                control.reconcile(preview, bindings).await
                            }
                            .await;
                            match attempt {
                                Err(crate::graph::GraphError::OperationInProgress)
                                    if tokio::time::Instant::now() < deadline =>
                                {
                                    if let Ok(Err(_)) =
                                        tokio::time::timeout_at(deadline, observed.changed()).await
                                    {
                                        return Err(
                                            crate::graph::GraphError::ControllerClosed.into()
                                        );
                                    }
                                }
                                other => break other?,
                            }
                        };
                        anyhow::ensure!(
                            report.committed,
                            "the restart of component {id} did not complete: {:?}",
                            report.failures
                        );
                    }
                }
            }
            completed.push(directive.completion());
        }
        if completed.is_empty() {
            return Ok(());
        }
        let result = self
            .store
            .complete_updates(self.basis.current.revision, &completed)
            .await;
        // A readback resolves an acknowledgement lost after durable completion.
        self.refresh_committed().await?;
        if completed.iter().any(|completed| {
            self.basis
                .current
                .pending_directives
                .iter()
                .any(|pending| pending.operation_id == completed.operation_id)
        }) {
            result?;
            anyhow::bail!("configuration store did not confirm completed directives");
        }
        Ok(())
    }

    /// The deleted components whose erasure is pending, and that the graph does not have although
    /// they can have data; none when there is nothing to erase like that.
    ///
    /// A process can end after it has stored a deletion and before it has erased the data, and a
    /// put-back can take a component out of the graph that keeps its data. Erasing what it holds
    /// needs the component. So the graph gets it beside the configuration: it has no connection,
    /// does not start, and has its name. The next reconciliation removes it with its data, again
    /// if the earlier process had erased that already. Of two components of one name the second
    /// one comes when the first one has left. One whose name a component has that is in the graph
    /// and stays there waits for a later process.
    ///
    /// # Errors
    ///
    /// Returns an error when the store does not give its journal.
    pub(super) async fn unbuilt_erasures(&mut self) -> Result<Option<ToErase>> {
        use crate::management::DirectiveAction;
        use drasi_contracts::configuration_change::{ChangeRecord, ConfigurationOperation};
        let desired = self.basis.current.for_the_graph();
        let is_configured = |id: &ComponentId| desired.topology.has_component(id);
        let publication = self.basis.graph.get().await?.control().registry_snapshot();
        let directives = self.basis.current.pending_directives.iter();
        let erases = directives.filter(|directive| directive.action == DirectiveAction::Erase);
        let pending: BTreeSet<&ComponentId> = erases
            .map(|directive| &directive.component_id)
            .filter(|id| self.built_before.contains(*id) && !is_configured(id))
            .filter(|id| publication.desired.component_by_id(id).is_none())
            .collect();
        if pending.is_empty() {
            return Ok(None);
        }
        let changes = match self.store.configuration_changes(0).await {
            Ok(changes) => changes,
            // The journal keeps the entry of each erasure that is not complete.
            Err(error) => match error.downcast_ref::<ManagementError>() {
                Some(ManagementError::ChangesNotRetained { retained_after, .. }) => {
                    self.store.configuration_changes(*retained_after).await?
                }
                _ => return Err(error),
            },
        };
        // What is not there any more, as the last change that had it found it.
        let mut gone = BTreeMap::new();
        for operation in changes.into_iter().flat_map(|change| change.operations) {
            if let ConfigurationOperation::Deleted { before } = operation {
                gone.insert(before.key(), before);
            }
        }
        let records = crate::management::configuration_records(desired)?;
        let (comes_later, records): (BTreeMap<_, _>, BTreeMap<_, _>) =
            records.into_iter().partition(|(key, _)| {
                matches!(key, RecordKey::Component(_) | RecordKey::Connection(_))
            });
        let mut operations: Vec<_> = comes_later
            .into_values()
            .map(|before| ConfigurationOperation::Deleted { before })
            .collect();
        let stays = self.basis.applied.components.iter();
        let stays = stays.filter(|node| is_configured(node.descriptor.id()));
        let mut names: BTreeSet<_> = stays.map(|node| node.name.to_string()).collect();
        let mut ids = BTreeSet::new();
        let mut uses = Vec::new();
        for id in pending {
            let record = gone.remove(&RecordKey::Component(id.clone()));
            let Some(ChangeRecord::Component(mut component)) = record else {
                log::error!("The journal does not say how the deleted component {id} was");
                continue;
            };
            if !names.insert(component.name.clone()) {
                continue;
            }
            component.auto_start = false;
            uses.extend(component.resources.iter().cloned());
            uses.extend(component.dependencies.values().flatten().cloned());
            let of_the_settings = component.config.values();
            uses.extend(of_the_settings.flat_map(|it| it.resources()).cloned());
            ids.insert(id.clone());
            let record = ChangeRecord::Component(component);
            operations.push(ConfigurationOperation::Added { record });
        }
        while let Some(id) = uses.pop() {
            let key = RecordKey::Resource(id);
            if records.contains_key(&key) {
                continue;
            }
            if let Some(ChangeRecord::Resource(resource)) = gone.remove(&key) {
                uses.extend(resource.dependencies.keys().cloned());
                let record = ChangeRecord::Resource(resource);
                operations.push(ConfigurationOperation::Added { record });
            }
        }
        if ids.is_empty() {
            return Ok(None);
        }
        let restored = crate::management::apply_change(desired, &operations);
        let refused = |error| log::error!("What an earlier program had does not fit: {error}");
        let restored = restored.map_err(refused).ok();
        Ok(restored.map(|configuration| ToErase { configuration, ids }))
    }
}

impl Basis {
    /// Whether the store `resource` can hold data of a component whose plugin is not
    /// installed. A store in memory holds none after the program that filled it.
    fn is_kept_for_a_plugin(&self, resource: &ResourceId, desired: &DesiredInstance) -> bool {
        let in_memory = |topology: &DesiredTopology| {
            matches!(
                topology.resource_configurations.get(resource),
                Some(crate::graph::ResourceEntry::MemoryStateStore { .. })
            )
        };
        let previous = &self.current.desired.topology;
        let users = previous.component_resource_users(resource);
        let context = CompileContext::new(&self.component_types, &self.instance_id);
        !in_memory(previous)
            && !in_memory(&desired.topology)
            && !users.is_disjoint(&crate::definition::without_plugin(
                &self.current.desired,
                &context,
            ))
    }

    fn assess_resource_updates(
        &self,
        desired: &DesiredInstance,
        control: &GraphControl,
        publication: &GraphRegistrySnapshot,
    ) -> Result<BTreeSet<ComponentId>> {
        let previous = &self.current.desired.topology;
        let mut changed_resources = changed_resource_recipes(previous, &desired.topology);
        // A moved component's own resources come and go with it (it is
        // planned as a state change), so they are not live updates.
        let moved = own_resources(
            &self.current.desired,
            desired,
            &moved_components(&self.current.desired, desired),
        );
        changed_resources.retain(|resource| !moved.contains(resource));
        if changed_resources.is_empty() {
            return Ok(BTreeSet::new());
        }
        let actual = publication
            .desired
            .select(crate::graph::GraphSelection::All)?;
        let mut resource_users = BTreeSet::new();
        for resource in &changed_resources {
            let current = previous
                .resources
                .iter()
                .find(|spec| &spec.id == resource)
                .ok_or_else(|| {
                    anyhow::anyhow!("updated resource {resource} has no current recipe")
                })?;
            let proposed = desired
                .topology
                .resources
                .iter()
                .find(|spec| &spec.id == resource)
                .ok_or_else(|| {
                    anyhow::anyhow!("updated resource {resource} has no target recipe")
                })?;
            anyhow::ensure!(
                current.ownership == proposed.ownership,
                "provider ownership changes require explicit removal and addition"
            );
            let mut affected = BTreeSet::from([resource.clone()]);
            previous.include_resource_dependents(&mut affected);
            actual.include_resource_dependents(&mut affected);
            desired.topology.include_resource_dependents(&mut affected);
            anyhow::ensure!(!affected.iter().any(|id| publication.observed.resources.get(id)
                .is_some_and(|resource| resource.realization == crate::graph::ResourceRealization::CleanupRequired)),
                "resource recipe change overlaps unfinished provider cleanup; retry the accepted target first");
            let users: BTreeSet<_> = affected
                .iter()
                .flat_map(|id| {
                    previous
                        .component_resource_users(id)
                        .into_iter()
                        .chain(actual.component_resource_users(id))
                        .chain(desired.topology.component_resource_users(id))
                })
                .filter(|id| {
                    publication
                        .observed
                        .components
                        .get(id)
                        .is_some_and(|node| node.realization == RealizationState::Created)
                })
                .collect();
            if users.is_empty() {
                if self.is_kept_for_a_plugin(resource, desired) {
                    let loses = self
                        .resolver
                        .plan_update(resource, previous, &desired.topology)?;
                    keeps_the_data(loses, resource, &self.current.desired, desired)?;
                }
                continue;
            }
            for id in &affected {
                for topology in [previous, &desired.topology] {
                    if let Some(specification) =
                        topology.resources.iter().find(|spec| &spec.id == id)
                    {
                        anyhow::ensure!(
                            specification.ownership == crate::graph::ResourceOwnership::Graph,
                            "live recipe updates cannot take authority over borrowed resource {id}"
                        );
                    }
                }
            }
            anyhow::ensure!(current == proposed,
                "live resource updates must retain their identity, role, ownership and binding interface");
            let user = users
                .first()
                .ok_or_else(|| anyhow::anyhow!("resource update has no live user"))?;
            let loses = control.assess_component_update(user, || {
                self.resolver
                    .plan_update(resource, previous, &desired.topology)
            })?;
            keeps_the_data(loses, resource, &self.current.desired, desired)?;
            anyhow::ensure!(
                loses == Loss::Object,
                "a change of a resource needs a new object of it: a resource has no operation that takes a change"
            );
            resource_users.extend(users);
        }
        for id in &resource_users {
            let node = previous
                .components
                .iter()
                .find(|node| node.descriptor.id() == id)
                .ok_or_else(|| anyhow::anyhow!("live resource user {id} has no managed recipe"))?;
            let ComponentConstruction::Factory(specification) = &node.construction else {
                anyhow::bail!("external resource users require explicit removal and addition");
            };
            anyhow::ensure!(
                self.component_types
                    .get(&specification.implementation)
                    .is_some(),
                "the component type of resource user {id} is not registered"
            );
        }
        Ok(resource_users)
    }

    /// Why the graph cannot give the component `id` of `desired` another object, as a word
    /// of a request asks. Without its plugin nobody can say how it begins again.
    pub(super) fn cannot_build_again(
        &self,
        desired: &DesiredInstance,
        begins_again: bool,
        id: &ComponentId,
    ) -> Option<String> {
        let construction = construction(&desired.topology, id)?;
        if construction.is_supplied() {
            return Some(format!(
                "the program supplied its object, and the graph cannot build another one; \
                 {ADD_AGAIN}"
            ));
        }
        let has_its_plugin = match construction {
            ComponentConstruction::Factory(specification) => self
                .component_types
                .get(&specification.implementation)
                .is_some(),
            ComponentConstruction::External { .. } => false,
        };
        (begins_again && !has_its_plugin).then(|| "its plugin is not installed".to_owned())
    }

    /// What the words of the request make the component lose. None when no word names it,
    /// and when the word has nothing to do: a component without an object has none to
    /// replace. One that waits without an object, or whose creation failed, can have data, and
    /// gives it up (B6).
    fn loss_by_word(
        named: &Named,
        id: &ComponentId,
        publication: &GraphRegistrySnapshot,
    ) -> Option<Loss> {
        let loss = named.loss_of(id)?;
        let node = publication.observed.components.get(id);
        let has_object = publication.is_constructed(id)
            && node.is_some_and(|node| {
                matches!(
                    node.realization,
                    RealizationState::Created | RealizationState::Blocked
                )
            });
        (has_object || loss == Loss::Data).then_some(loss)
    }

    /// What the change to `desired` with these plans throws away (rules 12 and 14).
    pub(super) fn losses(
        &self,
        desired: &DesiredInstance,
        planned: &Planned,
        publication: &GraphRegistrySnapshot,
    ) -> Vec<PlannedLoss> {
        let updates = planned.updates.iter();
        let updates = updates.map(|update| (update.component_id.clone(), update.plan.loses));
        let mut losses: BTreeMap<ComponentId, Loss> = updates
            .chain(planned.told.iter().cloned())
            .filter(|(_, loss)| *loss != Loss::None)
            .collect();
        let (now, after) = (&self.current.desired.topology, &desired.topology);
        // One that has run begins again when a sender of it leaves, comes, or is another component
        // under the same name (P5, B6), whatever its own plan says.
        for component in &after.components {
            let id = component.descriptor.id();
            if publication.flow.has_data(id) && now.senders_of(id) != after.senders_of(id) {
                losses.insert(id.clone(), Loss::Data);
            }
        }
        // A reader follows its sender in the flow (B7). A bootstrap provider is no sender (K2).
        let mut follow: Vec<ComponentId> = losses
            .iter()
            .filter(|(_, loss)| **loss == Loss::Data)
            .map(|(id, _)| id.clone())
            .collect();
        while let Some(sender) = follow.pop() {
            if after.is_provider(&sender) {
                continue;
            }
            let edges = after.relationships.iter().map(|edge| &edge.definition);
            for edge in edges.filter(|edge| edge.from.component == sender) {
                let reader = &edge.to.component;
                if losses.insert(reader.clone(), Loss::Data) != Some(Loss::Data) {
                    follow.push(reader.clone());
                }
            }
        }
        // A component that this change adds has nothing to lose, and nobody asked for one
        // that DrasiLib generates.
        let before = &self.current.desired;
        let named = before.topology.components.iter().filter_map(|component| {
            let id = component.descriptor.id();
            if before.configuration.origin(id).is_some() {
                return None;
            }
            let mut kept = after.components.iter();
            let kept = kept.find(|kept| kept.descriptor.id() == id);
            let loss = match kept {
                Some(_) => *losses.get(id)?,
                None => Loss::Data,
            };
            let component = kept.unwrap_or(component).name.to_string();
            Some(PlannedLoss { component, loss })
        });
        let mut named: Vec<PlannedLoss> = named.collect();
        named.sort_by(|left, right| left.component.cmp(&right.component));
        named
    }

    pub(super) async fn plan_updates(
        &self,
        desired: &DesiredInstance,
        request: &str,
        directives: &[ChangeDirective],
    ) -> Result<Planned> {
        let directed = |pick: fn(&ChangeDirective) -> Option<&Vec<ComponentId>>| {
            directives
                .iter()
                .filter_map(pick)
                .flatten()
                .cloned()
                .collect::<BTreeSet<_>>()
        };
        let named = Named {
            replace: directed(|directive| match directive {
                ChangeDirective::Replace(components) => Some(components),
                _ => None,
            }),
            begin_again: directed(|directive| match directive {
                ChangeDirective::BeginAgain(components) => Some(components),
                _ => None,
            }),
        };
        let restart = directed(|directive| match directive {
            ChangeDirective::Restart(components) => Some(components),
            _ => None,
        });
        let control = self.graph.get().await?.control();
        let mut settling = self.changed_components(desired);
        settling.extend(named.replace.union(&named.begin_again).cloned());
        settle_creation(&control, &settling).await;
        let publication = control.registry_snapshot();
        let resource_users = self.assess_resource_updates(desired, &control, &publication)?;
        let moved = moved_components(&self.current.desired, desired);
        let awaited = [&self.current.desired, desired].map(crate::management::awaited_parts);
        let sides =
            [(&self.current.desired.topology, &awaited[0]), (&desired.topology, &awaited[1])];
        let [before, after] =
            sides.map(|(topology, awaiting)| crate::graph::GraphOfChange { topology, awaiting });
        // An object whose resource leaves the graph is disposed before that is released, and
        // the component waits in Pending (P6, T2).
        let unmet = crate::management::findings::unmet_resources(desired);
        // One whose settings waited before the change goes on waiting.
        let waited = crate::management::findings::unmet_resources(&self.current.desired);
        // Another store does not have the data of the component, so it begins again (G6).
        let loses_its_store = |id: &ComponentId| {
            let mut stores = self
                .current
                .desired
                .providers
                .iter()
                .filter_map(|provider| {
                    (provider.role == ResourceRole::StateStore)
                        .then(|| provider_resource(provider.role, &provider.name))?
                });
            let its = unmet.get(id);
            its.is_some_and(|its| stores.any(|store| its.contains(&store)))
        };
        let has_the_same_inputs = |id: &ComponentId| crate::graph::same_inputs(before, after, id);
        let mut updates = Vec::new();
        let mut told = Vec::new();
        for proposed in &desired.topology.components {
            let id = proposed.descriptor.id();
            // A child instance plans and carries out the updates of what it runs. The type
            // is asked here too, so that a change that it refuses is refused before it is
            // accepted (4.6).
            if crate::management::isolation::group_of(desired, id).is_some() {
                let loss = self.isolated_loss(id, desired, named.loss_of(id))?;
                told.push((id.clone(), loss));
                continue;
            }
            let Some(current) = self
                .current
                .desired
                .topology
                .components
                .iter()
                .find(|current| current.descriptor.id() == id)
            else {
                continue;
            };
            let unchanged = current.construction == proposed.construction
                && current.descriptor == proposed.descriptor
                && current.role == proposed.role
                && current.streams == proposed.streams;
            // Its bootstrap provider has left or is back, and nothing of its own changes: the
            // object waits, and goes on (P5, G6).
            let waits_to_be_built = unmet
                .get(id)
                .is_some_and(|its| waited.get(id).is_none_or(|before| !its.is_subset(before)));
            let follows = !moved.contains(id)
                && !waits_to_be_built
                && crate::graph::follows_its_provider(before, after, id);
            let mut pending = self.current.pending_updates.iter();
            let pending = pending.find(|pending| &pending.component_id == id);
            let by_word = Self::loss_by_word(&named, id, &publication);
            if follows && pending.is_none() && by_word.is_none() {
                continue;
            }
            // The later plan replaces an earlier one that is not complete (U3). A word of the
            // request and a change of a resource that it uses do so too, and so does the first change
            // that stores the form that is used.
            let is_stored_anew = self.stored_construction(id) != Some(&proposed.construction);
            let replaces_the_plan = pending.is_some()
                && (by_word.is_some()
                    || restart.contains(id)
                    || resource_users.contains(id)
                    || is_stored_anew);
            if unchanged
                && !moved.contains(id)
                && !waits_to_be_built
                && !replaces_the_plan
                && by_word.is_none()
            {
                continue;
            }
            // The graph did not carry the earlier update out, as far as this process knows:
            // the object and the data are those from before it, or those that it makes.
            // So it is while the new object is not the active one.
            let is_not_switched = pending.is_some_and(|pending| {
                let object = publication.new_objects.get(id);
                object.is_some_and(|object| {
                    object.switches_to.as_deref() == Some(pending.operation_id.as_str())
                })
            });
            let unfinished = pending.filter(|_| {
                is_not_switched || self.applied_construction(id) != Some(&current.construction)
            });
            let realization = publication
                .observed
                .components
                .get(id)
                .map(|node| node.realization);
            // A component that was never built has nothing to update: the
            // graph builds it from its new configuration.
            let constructed = publication.is_constructed(id);
            let deferred = publication
                .observed
                .components
                .get(id)
                .is_some_and(|node| node.build_deferred());
            let is_not_built = realization == Some(RealizationState::Pending) && !deferred
                || (realization == Some(RealizationState::Blocked) || deferred) && !constructed
                || waits_to_be_built && !constructed;
            // An unfinished update can have data to lose without an object, and so can a
            // component that is to begin again.
            if is_not_built && unfinished.is_none() && by_word.is_none() {
                let is_kept =
                    has_the_same_inputs(id) && !moved.contains(id) && !loses_its_store(id);
                let answer = |change: &PlannedChange<'_>, component_type: &dyn TypeDescription| {
                    let plans = || crate::graph::plan_by_loss(component_type, change);
                    control.assess_component_update(id, plans).ok()
                };
                let loss = self.loss_on_disk((current, proposed), is_kept, answer);
                told.extend(loss.map(|loss| (id.clone(), loss)));
                continue;
            }
            // The one object that it has goes on, whatever changes around it (rule 47). When its
            // store leaves, the object is disposed and there is no other one.
            if proposed.construction.is_supplied() {
                let has_object = constructed
                    && matches!(
                        realization,
                        Some(RealizationState::Created | RealizationState::Blocked)
                    );
                let is_changed = moved.contains(id)
                    || resource_users.contains(id)
                    || current.construction != proposed.construction;
                if has_object && !waits_to_be_built && is_changed {
                    let place = crate::management::apply::component_location(desired, id);
                    return Err(crate::definition::DefinitionError::single(
                        place.unwrap_or_default(),
                        format!(
                            "the request changes what `{}` is built from, and the program \
                             supplied its object; {ADD_AGAIN}",
                            proposed.name
                        ),
                    )
                    .into());
                }
                if !has_object || !waits_to_be_built {
                    continue;
                }
            }
            // A Failed component gets a new object, also for settings that its type would
            // take in place, and so does one whose object refused its last update or could
            // not be built (`needsNew` in `spec/unit_change.qnt`). Any other object gets
            // them as it is: Blocked, Stopped, or when the hook that runs on it has returned.
            let needs_new = publication.observed.components.get(id).is_none_or(|node| {
                node.lifecycle == ComponentLifecycle::Failed
                    || node.update_failed()
                    || !matches!(
                        node.realization,
                        RealizationState::Created | RealizationState::Blocked
                    )
            });
            let name = proposed.name.clone();
            let (ComponentConstruction::Factory(current), ComponentConstruction::Factory(proposed)) =
                (&current.construction, &proposed.construction)
            else {
                anyhow::bail!("external objects require explicit removal and addition, not managed replacement");
            };
            let component_type = self.component_types.get(&current.implementation);
            let before_it = unfinished.map(|pending| {
                let ComponentUpdateDefinition::Component(before) = &pending.current;
                before
            });
            let built = before_it.unwrap_or(current);
            anyhow::ensure!(
                built.implementation == proposed.implementation,
                "changing a component implementation requires explicit removal and addition"
            );
            let begins_again = moved.contains(id) || loses_its_store(id);
            let inputs_changed = begins_again || !has_the_same_inputs(id);
            let loss_from = |old: &ComponentSpecification| {
                // A word of the request can come without a change.
                if old == proposed && !inputs_changed {
                    return Ok(Loss::None);
                }
                // Without its plugin nobody says that it keeps its data (G6).
                let Some(component_type) = component_type else {
                    return Ok(Loss::Data);
                };
                control.assess_component_update(id, || {
                    crate::graph::plan_by_loss(
                        component_type.as_ref(),
                        &PlannedChange {
                            instance_id: &self.instance_id,
                            name: name.as_str(),
                            old,
                            new: proposed,
                            inputs_changed,
                        },
                    )
                })
            };
            // What an unfinished update loses can be lost already, or not yet: the later plan
            // loses it too.
            let planned = match unfinished {
                _ if follows => Ok(unfinished.map_or(Loss::None, |pending| pending.plan.loses)),
                Some(pending) => loss_from(built)
                    .and_then(|loses| Ok(loses.max(pending.plan.loses).max(loss_from(current)?))),
                None => loss_from(built),
            };
            let mut loses = match planned {
                Ok(loses) => loses,
                // The request asks for a new object, and a component that failed gets one
                // too: with other settings it begins again.
                Err(_) if by_word.is_some() || needs_new => {
                    match begins_again || built != proposed {
                        true => Loss::Data,
                        false => Loss::Object,
                    }
                }
                Err(error) => return Err(error.into()),
            };
            let gets_its_resource = unchanged && resource_users.contains(id);
            loses = loses.max(by_word.unwrap_or(Loss::None));
            if needs_new || waits_to_be_built || gets_its_resource {
                loses = loses.max(Loss::Object);
            }
            let plan = UpdatePlan::new(loses, restart.contains(id));
            // The request only makes the component wait, and the directive says it. The earlier
            // plan stays: it is carried out and not marked as complete yet, or its object is being
            // built, and there is no other one for the same settings (K2).
            let only_waits = unchanged
                && !is_stored_anew
                && !moved.contains(id)
                && !waits_to_be_built
                && !gets_its_resource
                && by_word.is_none();
            if only_waits && unfinished.map_or(loses == Loss::None, |pending| pending.plan == plan)
            {
                continue;
            }
            if resource_users.contains(id) {
                anyhow::ensure!(
                    loses == Loss::Object || by_word != Some(Loss::Data),
                    "component `{name}` cannot begin again in a request that also changes a resource that it uses; send the two in two requests"
                );
                anyhow::ensure!(
                    loses == Loss::Object,
                    "a change of component `{name}` together with a resource that it uses must give it a new object that keeps its data"
                );
            }
            updates.push(AcceptedComponentUpdate {
                component_id: id.clone(),
                operation_id: crate::management::journal::update_operation_id(request, id),
                plan,
                current: ComponentUpdateDefinition::Component(current.clone()),
                proposed: ComponentUpdateDefinition::Component(proposed.clone()),
            });
        }
        updates.sort_by(|left, right| left.component_id.cmp(&right.component_id));
        Ok(Planned { updates, told })
    }

    /// What a change loses of the data that a component without an object can have in a store
    /// that outlives the process. When nobody answers for the type it is lost (G6). None
    /// without such a store.
    fn loss_on_disk(
        &self,
        (before, after): (&DesiredComponent, &DesiredComponent),
        has_the_same_inputs: bool,
        answer: impl FnOnce(&PlannedChange<'_>, &dyn TypeDescription) -> Option<Loss>,
    ) -> Option<Loss> {
        let (ComponentConstruction::Factory(old), ComponentConstruction::Factory(new)) =
            (&before.construction, &after.construction)
        else {
            return None;
        };
        let stores = &self.current.desired.topology.resource_configurations;
        let is_on_disk = matches!(
            stores.get(store_of(old)?),
            Some(crate::graph::ResourceEntry::StateStore {
                temporary: false,
                ..
            })
        );
        let change = PlannedChange {
            instance_id: &self.instance_id,
            name: after.name.as_str(),
            old,
            new,
            inputs_changed: !has_the_same_inputs,
        };
        let component_type = self.component_types.get(&new.implementation);
        let component_type = component_type.filter(|_| old.implementation == new.implementation);
        let loss = component_type.and_then(|it| answer(&change, it.as_ref()));
        // It has no object to lose.
        let is_lost = loss.is_none_or(|loss| loss == Loss::Data);
        (is_on_disk && is_lost).then_some(Loss::Data)
    }

    /// What the isolated component `id` loses, as its type and the word of the request say.
    /// The child instance that runs it plans the change.
    ///
    /// # Errors
    ///
    /// Returns why the component refuses the change.
    fn isolated_loss(
        &self,
        id: &ComponentId,
        desired: &DesiredInstance,
        by_word: Option<Loss>,
    ) -> Result<Loss> {
        let least = by_word.unwrap_or(Loss::None);
        let find = |state: &DesiredInstance| {
            state
                .topology
                .components
                .iter()
                .find(|component| component.descriptor.id() == id)
                .cloned()
        };
        let (Some(before), Some(after)) = (find(&self.current.desired), find(desired)) else {
            return Ok(Loss::None);
        };
        let (ComponentConstruction::Factory(current), ComponentConstruction::Factory(proposed)) =
            (&before.construction, &after.construction)
        else {
            return Ok(least);
        };
        if current == proposed {
            return Ok(least);
        }
        let component_type = self
            .component_types
            .get(&current.implementation)
            .ok_or_else(|| anyhow::anyhow!("the component type of an update is not registered"))?;
        let change = PlannedChange {
            instance_id: &self.instance_id,
            name: after.name.as_str(),
            old: current,
            new: proposed,
            inputs_changed: false,
        };
        match component_type.loss_of(&change) {
            Ok(loss) => Ok(loss.max(least)),
            // The request asks for a new object, which begins again with other settings.
            Err(_) if by_word.is_some() => Ok(Loss::Data),
            Err(error) => Err(error),
        }
    }

    /// How the stored configuration builds the component `id`.
    fn stored_construction(&self, id: &ComponentId) -> Option<&ComponentConstruction> {
        construction(&self.stored.desired.topology, id)
    }

    /// How the graph builds the component `id` since the last change that it carried out.
    fn applied_construction(&self, id: &ComponentId) -> Option<&ComponentConstruction> {
        construction(&self.applied, id)
    }

    /// Components whose saved definition this request changes.
    fn changed_components(&self, desired: &DesiredInstance) -> BTreeSet<ComponentId> {
        let current = &self.current.desired;
        desired
            .topology
            .components
            .iter()
            .filter_map(|proposed| {
                let id = proposed.descriptor.id();
                current
                    .topology
                    .components
                    .iter()
                    .find(|component| component.descriptor.id() == id)
                    .filter(|component| *component != proposed)
                    .map(|_| id.clone())
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resource_owner_requires_explicit_live_update_support() -> Result<()> {
        let topology = crate::graph::Graph::empty("owner-assessment")?
            .snapshot()
            .select(crate::graph::GraphSelection::All)?;
        let error = NoManagementResources
            .plan_update(&ResourceId::try_new("provider")?, &topology, &topology)
            .err()
            .ok_or_else(|| anyhow::anyhow!("default resolver unexpectedly approved an update"))?;
        assert!(error
            .to_string()
            .contains("owner does not support live recipe updates"));
        Ok(())
    }
}
