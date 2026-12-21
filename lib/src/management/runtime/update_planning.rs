// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::graph::{ComponentUpdateData, ComponentUpdateMode, ComponentUpdatePlan};
use crate::management::transitions::without_membership_changes;
use crate::management::{AcceptedComponentUpdate, ComponentUpdateDefinition};
use drasi_contracts::configuration_change::{AcceptedPlan, RecordKey};
use sha2::{Digest, Sha256};

fn validate_plan(plan: ComponentUpdatePlan) -> Result<()> {
    anyhow::ensure!(
        plan.data == ComponentUpdateData::Preserve || plan.mode == ComponentUpdateMode::Recreate,
        "data reconstruction requires Recreate"
    );
    Ok(())
}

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
/// outlasts the bound is acted on as is.
async fn settle_lifecycle(control: &GraphControl, id: &ComponentId) {
    let mut observed = control.subscribe_observed();
    let _ = tokio::time::timeout(
        LIFECYCLE_SETTLE,
        observed.wait_for(|state| {
            state.components.get(id).is_none_or(|node| {
                !matches!(
                    node.lifecycle,
                    ComponentLifecycle::Starting | ComponentLifecycle::Stopping
                )
            })
        }),
    )
    .await;
}

/// What a change plans besides the updates of the components it changes,
/// which its rebuilds cascade from too (7.3).
struct Plans<'a> {
    /// The components the `replace` directive recreates.
    replace: &'a BTreeSet<ComponentId>,
    /// The updates stopped components hold for their next start.
    held: &'a BTreeMap<ComponentId, Arc<ComponentSpecification>>,
    /// The plans of the changed components other instances run (4.6).
    isolated: &'a BTreeMap<ComponentId, ComponentUpdatePlan>,
    /// The updates the parent planned for components this child instance
    /// runs (4.6).
    given: &'a BTreeMap<ComponentId, AcceptedPlan>,
    /// For each idle component, the producers its object has begun reading
    /// a starting state from. Such a reader holds what it read of the
    /// producer's output, whether or not it runs now.
    read: &'a BTreeMap<ComponentId, BTreeSet<ComponentId>>,
}

/// The class of a change (7.3): that of the stored specifications'
/// fingerprints, raised by that of the fingerprints recorded when each side
/// was configured, when both sides have them.
fn fingerprint_change(
    factory: &dyn crate::graph::ComponentFactory,
    (current, current_inputs): (&ComponentSpecification, &[crate::graph::InputBinding]),
    (proposed, proposed_inputs): (&ComponentSpecification, &[crate::graph::InputBinding]),
    recorded: Option<(drasi_contracts::Fingerprints, drasi_contracts::Fingerprints)>,
) -> crate::graph::FingerprintChange {
    let class = |before: &drasi_contracts::Fingerprints, after: &drasi_contracts::Fingerprints| {
        crate::graph::change_class(
            factory,
            crate::graph::UpdateSide {
                specification: current,
                fingerprints: before,
                inputs: current_inputs,
            },
            crate::graph::UpdateSide {
                specification: proposed,
                fingerprints: after,
                inputs: proposed_inputs,
            },
        )
    };
    let stored = class(
        &crate::graph::specification_fingerprints(factory, current, current_inputs),
        &crate::graph::specification_fingerprints(factory, proposed, proposed_inputs),
    );
    match recorded {
        Some((before, after)) => stored.max(class(&before, &after)),
        None => stored,
    }
}

/// Whether `component` takes a starting state ([`crate::graph::takes_starting_state`]).
fn starting_state(desired: &DesiredInstance, component: &ComponentId) -> bool {
    crate::graph::takes_starting_state(&desired.topology, component)
}

fn operation_id(request: &str, component: &ComponentId) -> String {
    let mut digest = Sha256::new();
    digest.update(b"drasi/component-update/1\0");
    digest.update(request.as_bytes());
    digest.update(b"\0");
    digest.update(component.as_str().as_bytes());
    format!("{:x}", digest.finalize())
}

fn retained_interface(
    current: &ComponentSpecification,
    proposed: &ComponentSpecification,
    plan: ComponentUpdatePlan,
) -> Result<()> {
    anyhow::ensure!(
        current.implementation == proposed.implementation,
        "changing a component implementation requires explicit removal and addition"
    );
    if plan.mode != ComponentUpdateMode::Recreate {
        anyhow::ensure!(
            current.descriptor == proposed.descriptor
                && current.role == proposed.role
                && current.completion == proposed.completion
                && current.dependencies == proposed.dependencies,
            "retained-object updates cannot change immutable interfaces or resource bindings"
        );
    }
    Ok(())
}

fn changed_resource_recipes(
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
fn moved_components(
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
fn own_resources(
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

pub(super) fn input_descriptions(
    topology: &DesiredTopology,
    component: &ComponentId,
) -> BTreeSet<(EdgeDefinition, Option<StreamId>)> {
    topology
        .relationships
        .iter()
        .chain(&topology.boundary_relationships)
        .filter(|edge| &edge.definition.to.component == component)
        .map(|edge| {
            let stream = topology
                .components
                .iter()
                .find(|node| node.descriptor.id() == &edge.definition.from.component)
                .and_then(|node| node.streams.get(&edge.definition.from.port))
                .cloned();
            (edge.definition.clone(), stream)
        })
        .collect()
}

impl Driver {
    pub(super) async fn update_bindings(
        &mut self,
        compiled: &DesiredTopology,
    ) -> Result<BTreeMap<ComponentId, crate::graph::ComponentUpdateExecution>> {
        let mut bindings = BTreeMap::new();
        for update in &self.current.pending_updates {
            validate_plan(update.plan)?;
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
            let factory = self
                .effective_factories()
                .await?
                .get(&proposed.implementation)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("accepted update factory is not registered"))?;
            factory.validate_update_plan(&current, proposed, update.plan)?;
            bindings.insert(
                update.component_id.clone(),
                crate::graph::ComponentUpdateExecution {
                    operation_id: update.operation_id.clone().into(),
                    plan: update.plan,
                    current: Arc::new(current),
                    proposed: Arc::new(proposed.clone()),
                    require_confirmation: true,
                },
            );
        }
        Ok(bindings)
    }

    pub(super) async fn finish_ready_updates(&mut self) -> Result<()> {
        // A stopped component rebuilt from a producer whose own update is
        // under way or awaits its confirmation (a rebuild that cascades,
        // 7.3) is rebuilt once that update is confirmed and the producer
        // runs. When none of the producers it waits for was confirmed, it is
        // rebuilt as it is.
        let mut defer = true;
        loop {
            if self.current.pending_updates.is_empty() {
                return Ok(());
            }
            let (deferred, awaited) = self.rebuild_stopped_updates(defer).await?;
            // A rebuild under way, and a producer starting, finish before
            // the updates are recorded complete: what waits for them
            // follows, here or in another instance.
            let control = self.graph.get().await?.control();
            let starting: BTreeSet<ComponentId> = self
                .current
                .pending_updates
                .iter()
                .filter(|update| update.plan.data != ComponentUpdateData::Preserve)
                .map(|update| update.component_id.clone())
                .chain(awaited.iter().cloned())
                .collect();
            settle_out_of(
                control.subscribe_observed(),
                &starting,
                &[ComponentLifecycle::Starting],
            )
            .await;
            let completed = self.complete_ready_updates(&deferred).await?;
            if deferred.is_empty() {
                return Ok(());
            }
            let confirmed: BTreeSet<ComponentId> = completed
                .into_iter()
                .map(|completed| completed.component_id)
                .filter(|id| awaited.contains(id))
                .collect();
            if confirmed.is_empty() {
                defer = false;
                continue;
            }
            settle_out_of(
                control.subscribe_observed(),
                &confirmed,
                &[
                    ComponentLifecycle::Stopped,
                    ComponentLifecycle::Starting,
                    ComponentLifecycle::Quiesced,
                ],
            )
            .await;
        }
    }

    /// Rebuilds each stopped component whose accepted update rebuilds its
    /// state; with `defer`, returns those that wait for a producer whose own
    /// update is under way or awaits its confirmation, and those producers.
    async fn rebuild_stopped_updates(
        &mut self,
        defer: bool,
    ) -> Result<(BTreeSet<ComponentId>, BTreeSet<ComponentId>)> {
        let public_control = self.graph.get().await?.control();
        // On a running instance a producer that does not run yet is starting
        // (or is started by the rebuild); only a stopped instance leaves it
        // stopped until the instance starts.
        let running = *self.running.read().await;
        let observed = public_control.observed();
        let confirming: BTreeSet<&ComponentId> = self
            .current
            .pending_updates
            .iter()
            .filter(|_| defer)
            .map(|update| &update.component_id)
            .filter(|id| {
                observed.components.get(*id).is_some_and(|node| {
                    matches!(
                        node.lifecycle,
                        ComponentLifecycle::Stopped
                            | ComponentLifecycle::Starting
                            | ComponentLifecycle::Quiesced
                    ) && node.failure.is_none()
                })
            })
            .collect();
        let (mut deferred, mut awaited) = (BTreeSet::new(), BTreeSet::new());
        for update in &self.current.pending_updates {
            let observed = public_control.observed();
            if update.plan.data == ComponentUpdateData::Preserve
                || !running
                    && rebuild_waits_for_producers(
                        &self.current.desired.topology,
                        &observed,
                        update,
                    )
                || !observed
                    .components
                    .get(&update.component_id)
                    .is_some_and(|node| {
                        node.realization == RealizationState::Created
                            && node.lifecycle == ComponentLifecycle::Stopped
                            && node.failure.is_none()
                    })
            {
                continue;
            }
            let waits_for: Vec<&ComponentId> = self
                .current
                .desired
                .topology
                .relationships
                .iter()
                .filter(|edge| edge.definition.to.component == update.component_id)
                .map(|edge| &edge.definition.from.component)
                .filter(|producer| confirming.contains(producer))
                .collect();
            if !waits_for.is_empty() {
                deferred.insert(update.component_id.clone());
                awaited.extend(waits_for.into_iter().cloned());
                continue;
            }
            let report = public_control
                .prepare_state_rebuild(update.component_id.clone())
                .await?;
            if report.summary != OperationSummary::Completed {
                return Err(crate::graph::LifecycleReportError::Start(report).into());
            }
        }
        Ok((deferred, awaited))
    }

    /// Records the completion of each accepted update the graph completed,
    /// except those of `deferred`, and returns them.
    async fn complete_ready_updates(
        &mut self,
        deferred: &BTreeSet<ComponentId>,
    ) -> Result<Vec<crate::management::ComponentUpdateCompletion>> {
        let control = self.graph.get().await?.control().management_control();
        let wanted: BTreeSet<_> = super::super::declarations::identities(&self.current.desired)
            .into_iter()
            .map(|identity| identity.id)
            .collect();
        let applied: BTreeSet<_> = self
            .applied
            .components
            .iter()
            .map(|component| component.descriptor.id().clone())
            .collect();
        // A missing node during initial restoration is not a completed removal.
        // The owner must first have applied the corresponding declaration/removal.
        let completed = control
            .completed_updates(
                self.current
                    .pending_updates
                    .iter()
                    .filter(|update| {
                        wanted.contains(&update.component_id)
                            == applied.contains(&update.component_id)
                            && !deferred.contains(&update.component_id)
                    })
                    .map(AcceptedComponentUpdate::completion)
                    .collect(),
            )
            .await?;
        if completed.is_empty() {
            return Ok(completed);
        }
        let result = self
            .store
            .complete_updates(self.current.revision, &completed)
            .await;
        // A readback resolves an acknowledgement lost after durable completion.
        self.refresh_committed().await?;
        if completed.iter().any(|completed| {
            self.current.pending_updates.iter().any(|pending| {
                pending.component_id == completed.component_id
                    && pending.operation_id == completed.operation_id
            })
        }) {
            result?;
            anyhow::bail!("configuration store did not confirm completed update intent");
        }
        Ok(completed)
    }

    /// Executes the accepted directives of the current configuration that
    /// run after their commit, and confirms each through the configuration
    /// store, so that each runs once (7.5). `replace` recreates its component
    /// through the controller's own mutations. `restart` restarts a running
    /// component without reconstruction, starts a stopped one, retries one
    /// that failed retryably, and rebuilds, with its state kept, one whose
    /// failure left its object unusable or that was never built; each start
    /// is attempted before the directive completes, and a repeat failure
    /// stays visible on the component. A `replace` of a component that was
    /// never built has nothing to do. An erasure is complete once a
    /// committed reconciliation removed its component with everything it
    /// holds.
    pub(super) async fn finish_directives(&mut self) -> Result<()> {
        use crate::management::DirectiveAction;
        if self.current.pending_directives.is_empty() {
            return Ok(());
        }
        let control = self.graph.get().await?.control().management_control();
        let mut completed = Vec::new();
        for directive in self.current.pending_directives.clone() {
            // A child instance carries out a directive for what it runs.
            if self.isolated_directive(&directive) {
                continue;
            }
            let id = &directive.component_id;
            let node = self
                .applied
                .components
                .iter()
                .find(|node| node.descriptor.id() == id)
                .cloned();
            match (directive.action, node) {
                (DirectiveAction::Erase, None)
                    if !self.pending_deprovision.contains(id) || self.erased.contains(id) => {}
                (DirectiveAction::Erase, _) => continue,
                (_, None) => {}
                (action, Some(node)) => {
                    settle_lifecycle(&control, id).await;
                    let observed = control.observed();
                    let state = observed.components.get(id);
                    let exact = || GraphSelection::Exact(vec![id.clone()]);
                    let change = match (action, state) {
                        (DirectiveAction::Replace, Some(state))
                            if state.realization == RealizationState::Created =>
                        {
                            Some(DesiredMutation::ReplaceComponent(node))
                        }
                        // A component the request leaves waiting for a part
                        // (`ComponentRecord::awaiting`) that its drain left
                        // Quiesced is stopped and started again: the start
                        // waits, so it is Blocked (`graph_topology.qnt`, T3).
                        (DirectiveAction::Restart, Some(state))
                            if state.realization == RealizationState::Created
                                && (state.lifecycle == ComponentLifecycle::Running
                                    || state.lifecycle == ComponentLifecycle::Quiesced
                                        && state.failure.is_none()
                                        && self
                                            .current
                                            .desired
                                            .configuration
                                            .components
                                            .get(id)
                                            .is_some_and(|record| !record.awaiting.is_empty())) =>
                        {
                            Some(DesiredMutation::Restart(exact()))
                        }
                        (DirectiveAction::Restart, Some(state))
                            if state.retried_by_reconciliation() =>
                        {
                            Some(DesiredMutation::Retry(exact()))
                        }
                        (DirectiveAction::Restart, Some(state))
                            if state.realization == RealizationState::Created
                                && state.failure.is_none()
                                && matches!(
                                    state.lifecycle,
                                    ComponentLifecycle::Stopped | ComponentLifecycle::Quiesced
                                ) =>
                        {
                            let generation = state.generation;
                            control
                                .start_members(BTreeMap::from([(id.clone(), generation)]))
                                .await?;
                            None
                        }
                        (DirectiveAction::Restart, Some(state))
                            if state.failure.is_some()
                                || state.realization != RealizationState::Created =>
                        {
                            Some(DesiredMutation::ReplaceComponent(node))
                        }
                        _ => None,
                    };
                    if let Some(change) = change {
                        let factories = self.effective_factories().await?;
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
                                    factories: factories.clone(),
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
                            "the `{action:?}` directive of component {id} did not complete: {:?}",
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
            .complete_updates(self.current.revision, &completed)
            .await;
        // A readback resolves an acknowledgement lost after durable completion.
        self.refresh_committed().await?;
        if completed.iter().any(|completed| {
            self.current
                .pending_directives
                .iter()
                .any(|pending| pending.operation_id == completed.operation_id)
        }) {
            result?;
            anyhow::bail!("configuration store did not confirm completed directives");
        }
        Ok(())
    }

    /// The current configuration with each deleted component whose erasure
    /// is pending and that this process has not built put back, as the
    /// change that deleted it found it, else None.
    ///
    /// A process that stops after committing a deletion, before the
    /// reconciliation that erases the component records its completion,
    /// opens without the component, and erasing what it holds needs the
    /// component. It comes back with its connections and its own resources
    /// built over resources the configuration keeps
    /// ([`super::super::transitions::without_membership_changes`]), without
    /// starting, and the next reconciliation removes it with its data
    /// erased, again if the stopped process had erased it already.
    pub(super) async fn unbuilt_erasures(&mut self) -> Result<Option<DesiredInstance>> {
        use crate::management::DirectiveAction;
        use drasi_contracts::configuration_change::{ChangeRecord, ConfigurationOperation};
        let desired = &self.current.desired;
        let publication = self.graph.get().await?.control().registry_snapshot();
        let pending: BTreeMap<&str, &ComponentId> = self
            .current
            .pending_directives
            .iter()
            .filter(|directive| {
                let id = &directive.component_id;
                directive.action == DirectiveAction::Erase
                    && self.reopened_erasures.contains(id)
                    && self.pending_deprovision.contains(id)
                    && !desired
                        .topology
                        .components
                        .iter()
                        .chain(&self.applied.components)
                        .any(|node| node.descriptor.id() == id)
                    && publication.desired.component_by_id(id).is_none()
            })
            .map(|directive| (directive.operation_id.as_str(), &directive.component_id))
            .collect();
        if pending.is_empty() {
            return Ok(None);
        }
        let present = crate::management::configuration_records(desired)?;
        let mut restore: BTreeMap<RecordKey, ChangeRecord> = BTreeMap::new();
        for change in self.store.configuration_changes(0).await? {
            let erased: BTreeSet<&ComponentId> =
                crate::management::journal::accepted_directives(&change)
                    .iter()
                    .filter_map(|directive| pending.get(directive.operation_id.as_str()).copied())
                    .collect();
            if erased.is_empty() {
                continue;
            }
            let deleted: Vec<&ChangeRecord> = change
                .operations
                .iter()
                .filter_map(|operation| match operation {
                    ConfigurationOperation::Deleted { before } => Some(before),
                    _ => None,
                })
                .filter(|record| !present.contains_key(&record.key()))
                .collect();
            for record in &deleted {
                if let ChangeRecord::Component(component) = record {
                    if erased.contains(&component.id) {
                        restore.insert(record.key(), (*record).clone());
                    }
                }
            }
            loop {
                let found: Vec<&ChangeRecord> = deleted
                    .iter()
                    .copied()
                    .filter(|record| !restore.contains_key(&record.key()))
                    .filter(|record| match record {
                        ChangeRecord::Resource(resource) => {
                            !resource.dependencies.is_empty()
                                && resource.dependencies.keys().all(|over| {
                                    let key = RecordKey::Resource(over.clone());
                                    present.contains_key(&key) || restore.contains_key(&key)
                                })
                        }
                        _ => false,
                    })
                    .collect();
                if found.is_empty() {
                    break;
                }
                for record in found {
                    restore.insert(record.key(), record.clone());
                }
            }
            let known = |id: &ComponentId, restore: &BTreeMap<RecordKey, ChangeRecord>| {
                let key = RecordKey::Component(id.clone());
                present.contains_key(&key) || restore.contains_key(&key)
            };
            for record in &deleted {
                if let ChangeRecord::Connection(connection) = record {
                    if (erased.contains(&connection.subscriber)
                        || erased.contains(&connection.producer))
                        && known(&connection.subscriber, &restore)
                        && known(&connection.producer, &restore)
                    {
                        restore.insert(record.key(), (*record).clone());
                    }
                }
            }
        }
        if restore.is_empty() {
            return Ok(None);
        }
        let operations: Vec<_> = restore
            .into_values()
            .map(|record| ConfigurationOperation::Added { record })
            .collect();
        let mut restored = crate::management::apply_change(desired, &operations)?;
        for node in &mut restored.topology.components {
            if pending.values().any(|id| *id == node.descriptor.id()) {
                node.lifecycle.auto_start = false;
            }
        }
        Ok(Some(restored))
    }

    fn assess_resource_updates(
        &self,
        desired: &DesiredInstance,
        control: &GraphControl,
        publication: &GraphRegistrySnapshot,
        drained: Option<&RecoveryTransitionRequired>,
    ) -> Result<BTreeSet<ComponentId>> {
        let previous = &self.current.desired.topology;
        let mut changed_resources = changed_resource_recipes(previous, &desired.topology);
        if let Some(drained) = drained {
            changed_resources.retain(|resource| !drained.resources().contains(resource));
        }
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
            let plan = control.assess_component_update(user, || {
                self.resolver
                    .plan_update(resource, previous, &desired.topology)
            })?;
            // The resolver plans the change from the entry's fingerprints
            // (`resource_update_plan`): a state change of a store discards
            // the data its users keep there.
            anyhow::ensure!(
                plan.data == ComponentUpdateData::Preserve,
                "a state change of resource {resource} discards the data its users keep in it, \
                 which changes their recovery domain; only the `retire` directive allows that"
            );
            anyhow::ensure!(
                plan.mode == ComponentUpdateMode::Recreate,
                "resource owner updates require Recreate with Preserve: a resource has no operation that takes a change in place"
            );
            resource_users.extend(users);
        }
        for id in &resource_users {
            anyhow::ensure!(
                !self
                    .current
                    .pending_updates
                    .iter()
                    .any(|pending| &pending.component_id == id),
                "component {id} already has an incomplete accepted update"
            );
            let node = previous
                .components
                .iter()
                .find(|node| node.descriptor.id() == id)
                .ok_or_else(|| anyhow::anyhow!("live resource user {id} has no managed recipe"))?;
            let ComponentConstruction::Factory(specification) = &node.construction else {
                anyhow::bail!("external resource users require explicit removal and addition");
            };
            let factory = self
                .factories
                .get(&specification.implementation)
                .ok_or_else(|| {
                    anyhow::anyhow!("resource user {id} requires a registered factory")
                })?;
            factory.validate_update_plan(
                specification,
                specification,
                ComponentUpdatePlan {
                    mode: ComponentUpdateMode::Recreate,
                    data: ComponentUpdateData::Preserve,
                },
            )?;
        }
        Ok(resource_users)
    }

    pub(super) async fn plan_updates(
        &mut self,
        desired: &DesiredInstance,
        request: &str,
        drained: Option<&RecoveryTransitionRequired>,
        directives: &[ChangeDirective],
        given: &BTreeMap<ComponentId, AcceptedPlan>,
    ) -> Result<Vec<AcceptedComponentUpdate>> {
        let directed = |pick: fn(&ChangeDirective) -> Option<&Vec<ComponentId>>| {
            directives
                .iter()
                .filter_map(pick)
                .flatten()
                .cloned()
                .collect::<BTreeSet<_>>()
        };
        let replace = directed(|directive| match directive {
            ChangeDirective::Replace(components) => Some(components),
            _ => None,
        });
        let restart = directed(|directive| match directive {
            ChangeDirective::Restart(components) => Some(components),
            _ => None,
        });
        let control = self.graph.get().await?.control();
        settle_creation(&control, &self.changed_components(desired)).await;
        let publication = control.registry_snapshot();
        let resource_users =
            self.assess_resource_updates(desired, &control, &publication, drained)?;
        let moved = moved_components(&self.current.desired, desired);
        let created = |id: &ComponentId| {
            publication
                .observed
                .components
                .get(id)
                .is_some_and(|node| node.realization == RealizationState::Created)
        };
        // A stopped component holds an update for its next start; a newer one
        // replaces it, planned from what the component was built from (7.3).
        let held = control
            .management_control()
            .held_updates(
                desired
                    .topology
                    .components
                    .iter()
                    .map(|component| component.descriptor.id().clone())
                    .collect(),
            )
            .await?;
        // What each idle object has read: a reader that is stopped or waits
        // still holds the starting state it read (C1 of
        // `changing_graph.qnt`).
        let read = control
            .management_control()
            .read_starting_states(
                desired
                    .topology
                    .components
                    .iter()
                    .map(|component| component.descriptor.id().clone())
                    .collect(),
            )
            .await?;
        let mut updates = Vec::new();
        // The plans of the components other instances run, which those
        // instances carry out themselves.
        let mut isolated = BTreeMap::new();
        for proposed in &desired.topology.components {
            let id = proposed.descriptor.id();
            if drained.is_some_and(|drained| drained.components().contains(id)) {
                continue;
            }
            // A child instance plans and carries out the updates of what it
            // runs; its factory's plan is checked here too, so that the
            // change is refused before it is accepted (4.6), and the
            // rebuilds it causes elsewhere are planned with this change.
            if crate::management::isolation::group_of(desired, id).is_some() {
                let plan = if replace.contains(id) {
                    Some(ComponentUpdatePlan {
                        mode: ComponentUpdateMode::Recreate,
                        data: ComponentUpdateData::Preserve,
                    })
                } else {
                    self.check_isolated_update(id, desired)?
                };
                if let Some(plan) = plan {
                    isolated.insert(id.clone(), plan);
                }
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
            if created(id) && !replace.contains(id) {
                if let ComponentConstruction::Factory(specification) = &current.construction {
                    if self
                        .factories
                        .get(&specification.implementation)
                        .is_some_and(|factory| factory.binds_inputs())
                    {
                        anyhow::ensure!(input_descriptions(&self.current.desired.topology, id) == input_descriptions(&desired.topology, id),
                            "component `{}` binds its own inputs, which cannot change while it runs; the `replace` directive recreates it with its new inputs",
                            current.name);
                    }
                }
            }
            let unchanged = current.construction == proposed.construction
                && current.descriptor == proposed.descriptor
                && current.role == proposed.role
                && current.streams == proposed.streams;
            let (current_inputs, proposed_inputs) = crate::graph::comparable_inputs(
                &self.current.desired.topology,
                &desired.topology,
                id,
            );
            let recorded = |state: &DesiredInstance| {
                state
                    .configuration
                    .components
                    .get(id)
                    .and_then(|record| record.fingerprints.clone())
            };
            let recorded = (recorded(&self.current.desired), recorded(desired));
            let refingerprinted =
                matches!(&recorded, (Some(before), Some(after)) if before != after);
            // A change of the inputs alone is planned only where it changes
            // the class (7.3): the graph rebinds the inputs of a component
            // that keeps nothing built from them.
            let inputs_matter = current_inputs != proposed_inputs
                && match (&current.construction, &proposed.construction) {
                    (
                        ComponentConstruction::Factory(before),
                        ComponentConstruction::Factory(after),
                    ) => self
                        .factories
                        .get(&before.implementation)
                        .is_some_and(|factory| {
                            fingerprint_change(
                                factory.as_ref(),
                                (before, &current_inputs),
                                (after, &proposed_inputs),
                                None,
                            ) != crate::graph::FingerprintChange::None
                        }),
                    _ => false,
                };
            // A directive for an unchanged component runs after the commit.
            if unchanged && !refingerprinted && !inputs_matter && !moved.contains(id) {
                continue;
            }
            let realization = publication
                .observed
                .components
                .get(id)
                .map(|node| node.realization);
            // A component that was never built has nothing to update: the
            // graph builds it from its new configuration.
            let constructed = publication
                .source_schema_admission(id)
                .is_some_and(|(_, constructed)| constructed);
            let deferred = publication
                .observed
                .components
                .get(id)
                .is_some_and(|node| node.build_deferred());
            if realization == Some(RealizationState::Pending) && !deferred
                || (realization == Some(RealizationState::Blocked) || deferred) && !constructed
            {
                continue;
            }
            // A built component that does not run (blocked, or failed) is
            // built again from its new configuration, and the change records
            // that plan for the controller to apply. An object that did not
            // take its update is not asked about a later change: it is not
            // started again, and the component is built anew.
            let update_failed = publication
                .observed
                .components
                .get(id)
                .is_some_and(|node| node.update_failed());
            let blocked = realization != Some(RealizationState::Created) || update_failed;
            anyhow::ensure!(
                held.contains_key(id)
                    || !self
                        .current
                        .pending_updates
                        .iter()
                        .any(|pending| &pending.component_id == id),
                "component `{}` ({id}) already has an incomplete accepted update",
                current.name
            );
            let (ComponentConstruction::Factory(current), ComponentConstruction::Factory(proposed)) =
                (&current.construction, &proposed.construction)
            else {
                anyhow::bail!("external objects require explicit removal and addition, not managed replacement");
            };
            let factory = self
                .factories
                .get(&current.implementation)
                .ok_or_else(|| anyhow::anyhow!("update factory is not registered"))?;
            let built = held.get(id).map_or(current, |held| held.as_ref());
            // The plan follows from the fingerprints (7.3) of the stored
            // specifications, and of those recorded when each side was
            // configured (which see a changed reference value or plugin
            // version), whichever says more. The live object may only lower
            // its boundary.
            let mut change = fingerprint_change(
                factory.as_ref(),
                (built, &current_inputs),
                (proposed, &proposed_inputs),
                match recorded {
                    (Some(before), Some(after)) if !held.contains_key(id) => Some((before, after)),
                    _ => None,
                },
            );
            if moved.contains(id) {
                change = crate::graph::FingerprintChange::State;
            }
            let rebuild =
                crate::graph::state_rebuild(factory.as_ref(), starting_state(desired, id));
            let mut plan = {
                match control.assess_component_update(id, || {
                    // An application component is the program's object: the
                    // program builds it again, and nothing else about it
                    // changes (3.12).
                    anyhow::ensure!(
                        !crate::application::kinds::is_application(&current.implementation)
                            || built == proposed,
                        "an application component cannot change in place; only its name can change"
                    );
                    // The factory refuses a configuration it cannot take
                    // before the change is accepted.
                    if built != proposed {
                        factory.validate(proposed)?;
                    }
                    let live = if change == crate::graph::FingerprintChange::State || update_failed
                    {
                        crate::graph::LiveAnswer::Assessed(None)
                    } else {
                        publication.assess_live(id, built, proposed)?
                    };
                    Ok(crate::graph::plan_for_change(
                        change,
                        rebuild,
                        &live,
                        &factory.live_update_modes(proposed),
                    ))
                }) {
                    Ok(plan) => plan,
                    // `replace` recreates the component, keeping its data
                    // unless its state changed; one that does not run is
                    // built again from its new configuration.
                    Err(_) if replace.contains(id) || blocked => crate::graph::plan_for_change(
                        change,
                        rebuild,
                        &crate::graph::LiveAnswer::Assessed(None),
                        &[],
                    ),
                    Err(error) => return Err(error.into()),
                }
            };
            if replace.contains(id) || blocked {
                plan.mode = ComponentUpdateMode::Recreate;
            } else if restart.contains(id) && plan.mode == ComponentUpdateMode::InPlace {
                plan.mode = ComponentUpdateMode::Restart;
            }
            validate_plan(plan)?;
            factory.validate_update_plan(built, proposed, plan)?;
            if resource_users.contains(id) {
                anyhow::ensure!(
                    plan.mode == ComponentUpdateMode::Recreate
                        && plan.data == ComponentUpdateData::Preserve,
                    "combined component/provider updates require Recreate with Preserve"
                );
            }
            retained_interface(built, proposed, plan)?;
            self.validate_live_update(&publication, id, plan)?;
            updates.push(AcceptedComponentUpdate {
                component_id: id.clone(),
                operation_id: operation_id(request, id),
                plan,
                current: ComponentUpdateDefinition::Component(current.clone()),
                proposed: ComponentUpdateDefinition::Component(proposed.clone()),
            });
        }
        self.cascade_rebuilds(
            desired,
            request,
            &publication,
            Plans {
                replace: &replace,
                held: &held,
                isolated: &isolated,
                given,
                read: &read,
            },
            drained,
            &mut updates,
        )?;
        let recreated: BTreeSet<ComponentId> = updates
            .iter()
            .filter(|update| update.plan.mode == ComponentUpdateMode::Recreate)
            .map(|update| update.component_id.clone())
            .collect();
        for update in &updates {
            if update.plan.data != ComponentUpdateData::Preserve {
                desired
                    .topology
                    .validate_state_reset_subscribers(&update.component_id, &recreated)?;
            }
        }
        updates.sort_by(|left, right| left.component_id.cmp(&right.component_id));
        Ok(updates)
    }

    /// Rebuilds cascade (7.3): a producer rebuilt from its inputs (a plan
    /// that rebuilds or resets its data, or a recreation or replacement of a
    /// component that keeps its state on a memory store, 7.2) has every
    /// subscriber rebuilt with it, and so on down the graph, each planned in the
    /// change. A subscriber that keeps state rebuilds it as it starts afresh
    /// (from its inputs' starting state, or empty without one); one that
    /// keeps none but takes a starting state from the producer is recreated
    /// and takes a new one; one that takes changes only has nothing to
    /// rebuild and follows the rebuilt producer from the rebuild.
    ///
    /// The cascade crosses isolation boundaries (4.6): a generated bridge
    /// reaction that takes a new starting state has its bridge source in
    /// the other instance recreated to serve it, and the subscribers there are
    /// planned too. A component another instance runs is not observed here,
    /// so it is planned as built and holding state; that instance applies
    /// the plan only to what it built (`given`).
    fn cascade_rebuilds(
        &self,
        desired: &DesiredInstance,
        request: &str,
        publication: &GraphRegistrySnapshot,
        plans: Plans<'_>,
        drained: Option<&RecoveryTransitionRequired>,
        updates: &mut Vec<AcceptedComponentUpdate>,
    ) -> Result<()> {
        let Plans {
            replace,
            held,
            isolated,
            given,
            read,
        } = plans;
        let isolated_here =
            |id: &ComponentId| crate::management::isolation::group_of(desired, id).is_some();
        let topology = &desired.topology;
        let specification = |id: &ComponentId| {
            topology
                .components
                .iter()
                .find(|component| component.descriptor.id() == id)
                .and_then(|component| match &component.construction {
                    ComponentConstruction::Factory(specification) => Some(specification),
                    ComponentConstruction::External { .. } => None,
                })
        };
        let keeps_state = |specification: &ComponentSpecification| {
            self.factories
                .get(&specification.implementation)
                .is_some_and(|factory| factory.supports_state_reconstruction())
        };
        // State on a memory store lives in the running object (7.2). The
        // stores of a component another instance runs are not built here, so
        // its state counts as on a memory store: rebuilding its subscribers when
        // it kept its state rebuilds them from what they read already.
        let in_memory = |specification: &ComponentSpecification| {
            !specification
                .dependencies
                .values()
                .flatten()
                .any(|resource| {
                    publication.resource(resource).is_ok_and(|handle| {
                        handle.claims().iter().any(|claim| {
                            claim.capability == drasi_contracts::Capability::Persistence
                        })
                    })
                })
        };
        // How a component that keeps state rebuilds it: from its inputs'
        // starting state, or empty when no input supplies one.
        let rebuild = |id: &ComponentId| {
            let starting_state = starting_state(desired, id);
            let data = specification(id)
                .and_then(|specification| {
                    self.factories
                        .get(&specification.implementation)
                        .map(|factory| {
                            crate::graph::state_rebuild(factory.as_ref(), starting_state)
                        })
                })
                .unwrap_or(if starting_state {
                    ComponentUpdateData::Rebootstrap
                } else {
                    ComponentUpdateData::Reset
                });
            ComponentUpdatePlan {
                mode: ComponentUpdateMode::Recreate,
                data,
            }
        };
        // A component on a memory store that has not run since it was built
        // holds no state yet: its first start builds it from its inputs.
        let holds_state = |id: &ComponentId, specification: &ComponentSpecification| {
            !in_memory(specification)
                || publication.observed.components.get(id).is_some_and(|node| {
                    node.started
                        || matches!(
                            node.lifecycle,
                            ComponentLifecycle::Starting | ComponentLifecycle::Running
                        )
                })
        };
        let mut rebuilt = BTreeSet::new();
        for update in updates.iter_mut() {
            let ComponentUpdateDefinition::Component(current) = &update.current;
            let ComponentUpdateDefinition::Component(proposed) = &update.proposed;
            if update.plan.mode == ComponentUpdateMode::Recreate
                && update.plan.data == ComponentUpdateData::Preserve
                && keeps_state(proposed)
                && in_memory(proposed)
                && holds_state(&update.component_id, proposed)
            {
                // The plan says so where the factory can rebuild the state
                // in place of the old one; the state is rebuilt either way.
                let plan = rebuild(&update.component_id);
                if self
                    .factories
                    .get(&proposed.implementation)
                    .is_some_and(|factory| {
                        factory
                            .validate_update_plan(current, proposed, plan)
                            .is_ok()
                    })
                {
                    update.plan = plan;
                }
                rebuilt.insert(update.component_id.clone());
            }
            if update.plan.data != ComponentUpdateData::Preserve {
                rebuilt.insert(update.component_id.clone());
            }
        }
        // A component another instance runs, rebuilt there.
        for (id, plan) in isolated {
            let Some(specification) = specification(id) else {
                continue;
            };
            if plan.data != ComponentUpdateData::Preserve
                || plan.mode == ComponentUpdateMode::Recreate
                    && keeps_state(specification)
                    && in_memory(specification)
            {
                rebuilt.insert(id.clone());
            }
        }
        let planned = |updates: &Vec<AcceptedComponentUpdate>, id: &ComponentId| {
            updates.iter().position(|update| &update.component_id == id)
        };
        let created = |id: &ComponentId| {
            publication
                .observed
                .components
                .get(id)
                .is_some_and(|node| node.realization == RealizationState::Created)
        };
        let incomplete = |id: &ComponentId| {
            !held.contains_key(id)
                && self
                    .current
                    .pending_updates
                    .iter()
                    .any(|pending| &pending.component_id == id)
        };
        // The parent's plans for what this child instance runs (4.6), each
        // applied to a component built here that holds what it rebuilds.
        for (id, accepted) in given {
            let Some(specification) = specification(id) else {
                continue;
            };
            let plan = accepted.plan();
            if drained.is_some_and(|drained| drained.components().contains(id))
                || !created(id)
                || plan.data != ComponentUpdateData::Preserve && !holds_state(id, specification)
            {
                continue;
            }
            validate_plan(plan)?;
            match planned(updates, id) {
                Some(index) => {
                    let update = &mut updates[index];
                    if plan.mode == ComponentUpdateMode::Recreate {
                        update.plan.mode = ComponentUpdateMode::Recreate;
                    }
                    if plan.data != ComponentUpdateData::Preserve {
                        update.plan.data = plan.data;
                    }
                }
                None => {
                    anyhow::ensure!(
                        !incomplete(id),
                        "component `{id}` already has an incomplete accepted update, so it cannot be rebuilt with its producer"
                    );
                    updates.push(AcceptedComponentUpdate {
                        component_id: id.clone(),
                        operation_id: accepted.operation_id.clone(),
                        plan,
                        current: ComponentUpdateDefinition::Component(
                            held.get(id).map_or_else(
                                || specification.clone(),
                                |held| held.as_ref().clone(),
                            ),
                        ),
                        proposed: ComponentUpdateDefinition::Component(specification.clone()),
                    });
                }
            }
            if plan.data != ComponentUpdateData::Preserve {
                rebuilt.insert(id.clone());
            }
        }
        // A replaced component that keeps its state in memory is rebuilt: the
        // directive is then part of its plan.
        for id in replace {
            let Some(specification) = specification(id) else {
                continue;
            };
            if planned(updates, id).is_some()
                || !created(id)
                || !keeps_state(specification)
                || !in_memory(specification)
                || !holds_state(id, specification)
            {
                continue;
            }
            updates.push(AcceptedComponentUpdate {
                component_id: id.clone(),
                operation_id: operation_id(request, id),
                plan: rebuild(id),
                current: ComponentUpdateDefinition::Component(
                    held.get(id)
                        .map_or_else(|| specification.clone(), |held| held.as_ref().clone()),
                ),
                proposed: ComponentUpdateDefinition::Component(specification.clone()),
            });
            rebuilt.insert(id.clone());
        }
        let mut pending: Vec<ComponentId> = rebuilt.iter().cloned().collect();
        let mut visited = rebuilt;
        while let Some(producer) = pending.pop() {
            let mut readers: BTreeMap<ComponentId, bool> = BTreeMap::new();
            for edge in topology
                .relationships
                .iter()
                .filter(|edge| edge.definition.from.component == producer)
            {
                *readers
                    .entry(edge.definition.to.component.clone())
                    .or_default() |= edge.policy.initial_state == Some(true);
            }
            // A bridge reaction's source in the other instance serves what
            // the reaction reads, and a starting state when it takes one.
            if let Some(source) = crate::management::isolation::bridge_partner(desired, &producer) {
                *readers.entry(source).or_default() |= topology.relationships.iter().any(|edge| {
                    edge.definition.to.component == producer
                        && edge.policy.initial_state == Some(true)
                });
            }
            for (reader, starting_state) in readers {
                if !visited.insert(reader.clone()) {
                    continue;
                }
                pending.push(reader.clone());
                let Some(specification) = specification(&reader) else {
                    continue;
                };
                // One that was never built or is being drained is not
                // rebuilt, nor one that holds nothing yet: it has not run
                // and has read no starting state of the producer. One that
                // is stopped or waits after it read one holds it, and is
                // rebuilt to read the new one. One another instance runs is
                // not observed here.
                let has_read = read
                    .get(&reader)
                    .is_some_and(|producers| producers.contains(&producer));
                if drained.is_some_and(|drained| drained.components().contains(&reader))
                    || !isolated_here(&reader)
                        && (!created(&reader) || !holds_state(&reader, specification) && !has_read)
                {
                    continue;
                }
                let plan = if keeps_state(specification) {
                    rebuild(&reader)
                } else if starting_state {
                    ComponentUpdatePlan {
                        mode: ComponentUpdateMode::Recreate,
                        data: ComponentUpdateData::Preserve,
                    }
                } else {
                    continue;
                };
                match planned(updates, &reader) {
                    Some(index) => {
                        let update = &mut updates[index];
                        update.plan.mode = ComponentUpdateMode::Recreate;
                        if plan.data != ComponentUpdateData::Preserve {
                            update.plan.data = plan.data;
                        }
                    }
                    None => {
                        anyhow::ensure!(
                            !incomplete(&reader),
                            "component `{reader}` already has an incomplete accepted update, so it cannot be rebuilt with its producer"
                        );
                        updates.push(AcceptedComponentUpdate {
                            component_id: reader.clone(),
                            operation_id: operation_id(request, &reader),
                            plan,
                            current: ComponentUpdateDefinition::Component(
                                held.get(&reader).map_or_else(
                                    || specification.clone(),
                                    |held| held.as_ref().clone(),
                                ),
                            ),
                            proposed: ComponentUpdateDefinition::Component(specification.clone()),
                        });
                    }
                }
            }
        }
        Ok(())
    }

    /// The plan of a change to the isolated component `id`, none when it does
    /// not change, from its fingerprints (7.3). Its live object runs in the
    /// child instance, which may lower the boundary when it applies the
    /// change; here it is planned at the class's default boundary.
    fn check_isolated_update(
        &self,
        id: &ComponentId,
        desired: &DesiredInstance,
    ) -> Result<Option<ComponentUpdatePlan>> {
        let find = |state: &DesiredInstance| {
            state
                .topology
                .components
                .iter()
                .find(|component| component.descriptor.id() == id)
                .cloned()
        };
        let (Some(current), Some(proposed)) = (find(&self.current.desired), find(desired)) else {
            return Ok(None);
        };
        let (ComponentConstruction::Factory(current), ComponentConstruction::Factory(proposed)) =
            (&current.construction, &proposed.construction)
        else {
            return Ok(None);
        };
        let recorded = |state: &DesiredInstance| {
            state
                .configuration
                .components
                .get(id)
                .and_then(|record| record.fingerprints.clone())
        };
        let recorded = (recorded(&self.current.desired), recorded(desired));
        if current == proposed
            && !matches!(&recorded, (Some(before), Some(after)) if before != after)
        {
            return Ok(None);
        }
        let factory = self
            .factories
            .get(&current.implementation)
            .ok_or_else(|| anyhow::anyhow!("update factory is not registered"))?;
        if current != proposed {
            factory.validate(proposed)?;
        }
        let (current_inputs, proposed_inputs) =
            crate::graph::comparable_inputs(&self.current.desired.topology, &desired.topology, id);
        let change = fingerprint_change(
            factory.as_ref(),
            (current, &current_inputs),
            (proposed, &proposed_inputs),
            match recorded {
                (Some(before), Some(after)) => Some((before, after)),
                _ => None,
            },
        );
        let plan = crate::graph::plan_for_change(
            change,
            crate::graph::state_rebuild(factory.as_ref(), starting_state(desired, id)),
            &crate::graph::LiveAnswer::Assessed(None),
            &[],
        );
        validate_plan(plan)?;
        factory.validate_update_plan(current, proposed, plan)?;
        Ok(Some(plan))
    }

    /// The planned updates of a request whose change to a protected recovery
    /// domain is only components the planner updates (or that are not built,
    /// and are built from their new configuration), components it adds,
    /// components it removes and connections between the components that
    /// stay; else why not.
    ///
    /// A factory-planned update keeps the component's resources and lets the
    /// component itself rebuild or reset its own state (for example a
    /// durable query's semantic change), so it neither retires nor rebinds
    /// the domain's storage. An added or removed component comes or goes
    /// with its connections and its own resources built over the stores that
    /// stay ([`without_membership_changes`]): a new one starts with fresh
    /// state, and a removed one is disposed with everything it holds erased.
    /// A changed connection is drained before it changes, as any is (7.7).
    /// The rest of the domain keeps running. The resolver's own policy
    /// decides: the current configuration without the removed components, to
    /// the request without the added ones, with each kept component, the
    /// current connections and each resource the resolver rebuilds with its
    /// users (holding no data) put back, must be a transition the resolver
    /// accepts.
    pub(super) async fn accepted_domain_changes(
        &mut self,
        desired: &DesiredInstance,
        request: &str,
        directives: &[ChangeDirective],
        given: &BTreeMap<ComponentId, AcceptedPlan>,
    ) -> Result<Vec<AcceptedComponentUpdate>> {
        let updates = self
            .plan_updates(desired, request, None, directives, given)
            .await
            .context("its component updates cannot be planned")?;
        let current = &self.current.desired.topology;
        let (remaining, mut unchanged) = without_membership_changes(current, &desired.topology);
        // The planner accepted the change of each component the request
        // keeps: as an update, or, for one that is not built, as the
        // configuration it is built from.
        for node in &mut unchanged.components {
            if let Some(before) = current
                .components
                .iter()
                .find(|before| before.descriptor.id() == node.descriptor.id())
            {
                *node = before.clone();
            }
        }
        // Connections change between the components that stay: a subscriber
        // rewired, a pipe or a policy changed (7.3). The reconciliation
        // drains each changed connection before it changes it (7.7).
        unchanged.relationships = remaining.relationships.clone();
        unchanged.boundary_relationships = remaining.boundary_relationships.clone();
        unchanged.subscriptions = remaining.subscriptions.clone();
        unchanged.control_connections = remaining.control_connections.clone();
        unchanged.recovery_requirements = remaining.recovery_requirements.clone();
        // A resource its owner rebuilds with its users and that holds no
        // data (the resolver plans its change as Recreate with Preserve; for
        // example a reader of current output, which follows its reaction's
        // inputs, 4.7) changes, comes or goes with them: it is not recovery
        // state.
        let ids: BTreeSet<ResourceId> = remaining
            .resources
            .iter()
            .chain(&unchanged.resources)
            .map(|resource| resource.id.clone())
            .collect();
        for id in ids {
            let recipe = |topology: &crate::graph::DesiredTopology| {
                (
                    topology
                        .resources
                        .iter()
                        .find(|resource| resource.id == id)
                        .cloned(),
                    topology.resource_configurations.get(&id).cloned(),
                    topology.resource_dependencies.get(&id).cloned(),
                )
            };
            let before = recipe(&remaining);
            if before == recipe(&unchanged) {
                continue;
            }
            // A store keeps data: one the request adds or removes is a
            // change of its recovery domain, whatever its owner plans.
            let after = recipe(&unchanged);
            if before.0.is_none() != after.0.is_none()
                && [&before.1, &after.1]
                    .into_iter()
                    .any(|entry| matches!(entry, Some(ResourceEntry::StateStore { .. })))
            {
                continue;
            }
            let side = if before.0.is_some() && after.0.is_none() {
                &remaining
            } else {
                &unchanged
            };
            let rebuilt = self
                .resolver
                .plan_update(&id, &remaining, side)
                .is_ok_and(|plan| {
                    plan == ComponentUpdatePlan {
                        mode: ComponentUpdateMode::Recreate,
                        data: ComponentUpdateData::Preserve,
                    }
                });
            if !rebuilt {
                continue;
            }
            let (specification, entry, dependencies) = before;
            unchanged.resources.retain(|resource| resource.id != id);
            unchanged.resources.extend(specification);
            match entry {
                Some(entry) => unchanged.resource_configurations.insert(id.clone(), entry),
                None => unchanged.resource_configurations.remove(&id),
            };
            match dependencies {
                Some(dependencies) => unchanged.resource_dependencies.insert(id, dependencies),
                None => unchanged.resource_dependencies.remove(&id),
            };
        }
        // A component planned to reset or rebuild its state takes its own
        // resources with it, as an added or removed component does: they
        // come and go with it (a component moved to another store, 7.3),
        // and so does a store only they used. A removed component is erased
        // with its own resources, and with a store only it used, as the
        // last user of a store a definition still declares.
        let rebuilt: BTreeSet<ComponentId> = updates
            .iter()
            .filter(|update| update.plan.data != ComponentUpdateData::Preserve)
            .map(|update| update.component_id.clone())
            .chain(
                current
                    .components
                    .iter()
                    .map(|node| node.descriptor.id())
                    .filter(|id| {
                        !desired
                            .topology
                            .components
                            .iter()
                            .any(|node| node.descriptor.id() == *id)
                    })
                    .cloned(),
            )
            .collect();
        let mut restored = own_resources(&self.current.desired, desired, &rebuilt);
        let mut pending: Vec<ResourceId> = restored.iter().cloned().collect();
        while let Some(id) = pending.pop() {
            for dependency in remaining
                .resource_dependencies
                .get(&id)
                .into_iter()
                .flat_map(|dependencies| dependencies.keys())
            {
                if !unchanged
                    .resources
                    .iter()
                    .any(|resource| &resource.id == dependency)
                    && restored.insert(dependency.clone())
                {
                    pending.push(dependency.clone());
                }
            }
        }
        for id in restored {
            let before = (
                remaining
                    .resources
                    .iter()
                    .find(|resource| resource.id == id)
                    .cloned(),
                remaining.resource_configurations.get(&id).cloned(),
                remaining.resource_dependencies.get(&id).cloned(),
            );
            let (specification, entry, dependencies) = before;
            unchanged.resources.retain(|resource| resource.id != id);
            unchanged.resources.extend(specification);
            match entry {
                Some(entry) => unchanged.resource_configurations.insert(id.clone(), entry),
                None => unchanged.resource_configurations.remove(&id),
            };
            match dependencies {
                Some(dependencies) => unchanged.resource_dependencies.insert(id, dependencies),
                None => unchanged.resource_dependencies.remove(&id),
            };
        }
        self.resolver
            .validate_transition(&remaining, &unchanged)
            .context("it changes the domain's storage, not only its components")?;
        Ok(updates)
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

    fn validate_live_update(
        &self,
        publication: &GraphRegistrySnapshot,
        id: &ComponentId,
        plan: ComponentUpdatePlan,
    ) -> Result<()> {
        // A stopped component keeps an in-place update and applies it when
        // it next starts.
        if plan.mode == ComponentUpdateMode::InPlace {
            anyhow::ensure!(
                publication
                    .observed
                    .components
                    .get(id)
                    .is_some_and(|node| matches!(
                        node.lifecycle,
                        ComponentLifecycle::Running
                            | ComponentLifecycle::Quiesced
                            | ComponentLifecycle::Stopped
                    )),
                "InPlace requires an activated or stopped component"
            );
        }
        Ok(())
    }
}

/// Whether `update` rebuilds the state of a stopped component whose start
/// waits for a producer that does not run, or whose rebuild reads a starting
/// state from one: the rebuild reads the component's inputs, so on a stopped
/// instance it happens when the component next starts (when the instance
/// starts).
pub(super) fn rebuild_waits_for_producers(
    topology: &crate::graph::DesiredTopology,
    observed: &crate::graph::ObservedGraph,
    update: &AcceptedComponentUpdate,
) -> bool {
    update.plan.data != ComponentUpdateData::Preserve
        && observed
            .components
            .get(&update.component_id)
            .is_some_and(|node| node.lifecycle == ComponentLifecycle::Stopped)
        && topology.relationships.iter().any(|edge| {
            edge.definition.to.component == update.component_id
                && (edge.policy.activation == crate::graph::ActivationCoupling::RequiresRunning
                    || update.plan.data == ComponentUpdateData::Rebootstrap
                        && edge.policy.initial_state != Some(false))
                && observed
                    .components
                    .get(&edge.definition.from.component)
                    .is_none_or(|node| node.lifecycle != ComponentLifecycle::Running)
        })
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
