// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Launching one member's lifecycle operation, including live component updates.

use super::*;
use drasi_contracts::sync::RwLockExt;

pub(super) async fn apply_component_update(
    lease: &mut InstanceLease,
    node: &NodeSnapshot,
    hooks: &HookScopes,
    deadline: tokio::time::Instant,
    update: super::super::ComponentUpdateExecution,
    context: ConstructionContext,
) -> GraphResult<()> {
    if lease.applied_update.as_ref() == Some(&update.operation_id) {
        return Ok(());
    }
    let apply = crate::graph::ApplyContext::new(
        crate::graph::OperationScope::new(
            update.operation_id.clone(),
            hooks.component.clone(),
            hooks.generation,
            Some(deadline),
            hooks.token.clone(),
        ),
        update.plan.mode.into(),
    );
    let reassessed = lease
        .component
        .assess_update(&update.current, &update.proposed);
    let result = match reassessed {
        Ok(crate::graph::LiveAnswer::Assessed(Some(crate::graph::Assessment::Unsupported {
            reason,
        }))) => Err(crate::graph::ApplyError::Refused {
            now_requires: None,
            reason,
        }),
        Ok(crate::graph::LiveAnswer::Assessed(Some(crate::graph::Assessment::Supported {
            boundary,
            ..
        }))) if boundary > crate::graph::UpdateBoundary::from(update.plan.mode) => {
            Err(crate::graph::ApplyError::Refused {
                now_requires: Some(boundary),
                reason: "the accepted assessment is stale".into(),
            })
        }
        Err(source) => Err(crate::graph::ApplyError::Failed(source)),
        Ok(_) => Ok(()),
    };
    let result = match result {
        Err(error) => Err(error),
        Ok(()) => {
            lease
                .component
                .apply_update(
                    &apply,
                    super::super::ComponentUpdateContext {
                        operation_id: update.operation_id.clone(),
                        plan: update.plan,
                        current: update.current,
                        proposed: context,
                    },
                )
                .await
        }
    };
    if let Err(error) = result {
        let damaged = error.damages_object();
        let failure = component_error(node, "apply update", anyhow::Error::new(error));
        if damaged {
            let cause = lease.slot.quarantine(failure);
            return Err(GraphError::Reported { cause });
        }
        return Err(failure);
    }
    lease.applied_update = Some(update.operation_id);
    if !update.require_confirmation {
        lease.pending_update = None;
    }
    Ok(())
}

impl Operations {
    pub(super) fn launch(
        &mut self,
        graph: &Graph,
        index: usize,
        operation: Operation,
    ) -> GraphResult<()> {
        if matches!(operation, Operation::Create | Operation::Reconfigure) {
            self.pending_creation.remove(&index);
        }
        self.launch_cleanup(graph, index, operation, None)
    }

    pub(super) fn launch_cleanup(
        &mut self,
        graph: &Graph,
        index: usize,
        operation: Operation,
        retirement: Option<Retirement>,
    ) -> GraphResult<()> {
        self.launch_guarded(graph, index, operation, retirement, None)
    }

    // INVARIANT: component; validated requirement
    #[allow(clippy::expect_used)]
    pub(super) fn launch_guarded(
        &mut self,
        graph: &Graph,
        index: usize,
        operation: Operation,
        retirement: Option<Retirement>,
        start_guard: Option<crate::graph::instance::StartupCancellation>,
    ) -> GraphResult<()> {
        // A dispose of a started object is two operations, so that each hook
        // runs in its own state (`spec/component_state.qnt`): the Stop here,
        // and the Dispose when that stop completes (`Operations::complete`).
        let dispose_follows = operation == Operation::Dispose
            && graph.components[index]
                .take()
                .is_ok_and(|lease| lease.attempted);
        let operation = if dispose_follows {
            Operation::Stop
        } else {
            operation
        };
        #[cfg(feature = "test-support")]
        let recorded = {
            use crate::test_support::reconciliation::ComponentOperation;
            let retired = retirement.map(|retirement| (retirement.reason, retirement.intent));
            match operation {
                Operation::Create => Some(ComponentOperation::Create),
                Operation::Reconfigure => Some(ComponentOperation::Reconfigure),
                Operation::Start => Some(ComponentOperation::Start),
                Operation::Stop => Some(ComponentOperation::Stop(retired)),
                Operation::Dispose => Some(ComponentOperation::Dispose(retired)),
                Operation::Process => None,
            }
        };
        if operation == Operation::Create {
            self.attach_control(graph, index)?;
        }
        let slot = &graph.components[index];
        if !operation.is_cleanup() {
            if let Some(cause) = slot.damage() {
                return Err(GraphError::Reported { cause });
            }
        }
        let recovery = if matches!(operation, Operation::Start | Operation::Process) {
            graph.validate_recovery_activation(&slot.id)
        } else {
            Ok(None)
        };
        if operation == Operation::Start {
            graph.peers.reset_ready(&slot.id, slot.generation)?;
        }
        // Whether the connections kept everything sent through the last
        // stop (they stayed on, or skipped nothing), as of the moment the
        // start switches them on.
        let mut inputs_kept = false;
        if operation == Operation::Start {
            let contract = slot.recovery_contract()?;
            inputs_kept = !graph.start_subscriber(
                &slot.id,
                contract
                    .committed_progress
                    .or(contract.volatile_input_progress),
            )?;
        }
        let port_view = if matches!(operation, Operation::Start | Operation::Process) {
            graph.port_view(&slot.id)
        } else {
            None
        };
        let reached = if matches!(operation, Operation::Start | Operation::Process) {
            graph.reached_channels(&graph.nodes[index])
        } else {
            super::super::ReachedChannels::new()
        };
        // The journals this component reads, by subscriber: a component
        // rebuilt from its inputs reads their retained history again (7.3).
        let journals: Vec<(Arc<crate::graph::QosChannel>, String)> =
            if operation == Operation::Start {
                graph
                    .edges
                    .values()
                    .filter(|edge| edge.definition.to.component == slot.id)
                    .filter_map(|edge| match &edge.pipe {
                        super::super::DesiredPipe::Qos(config) => graph
                            .resource_handles
                            .get(&config.resource)
                            .and_then(|handle| handle.get::<crate::graph::QosChannel>().ok())
                            .map(|channel| (channel, config.subscriber.clone())),
                        _ => None,
                    })
                    .collect()
            } else {
                Vec::new()
            };
        let mut lease = slot.take()?;
        if operation == Operation::Start {
            lease.bootstrap.set_inputs_kept(inputs_kept);
        }
        let outputs = lease
            .outputs
            .iter()
            .map(|output| (output.edge, output.progress.clone()))
            .collect();
        let node = graph.nodes[index].clone();
        let generation = slot.generation;
        let scoped = crate::observability::ScopedComponent::described(
            node.role,
            &node.descriptor,
            graph
                .snapshot
                .specifications
                .get(&slot.id)
                .map(|specification| specification.implementation.name.as_ref()),
        );
        let observations = graph
            .observability
            .telemetry
            .observations(scoped.clone(), generation.0)
            .map_err(|error| component_error(&node, "bind operation telemetry", error.into()))?;
        if let Some(specification) = graph.snapshot.specifications.get(&slot.id) {
            observations
                .bind_implementation(&specification.implementation)
                .map_err(|error| {
                    component_error(&node, "bind implementation telemetry", error.into())
                })?;
        }
        #[cfg(feature = "test-support")]
        if operation == Operation::Start {
            let clock = graph.test_clock(&graph.nodes[index].name);
            lease
                .component
                .bind_test_support(&graph.inspector(), generation, clock);
        }
        let epoch = OperationEpoch(
            graph.observed().components[&slot.id]
                .operation
                .0
                .checked_add(1)
                .ok_or_else(|| GraphError::internal("component operation epoch exhausted"))?,
        );
        if operation == Operation::Create {
            let _changed = MetadataChange(slot);
            *slot.construction_reservation.lock_recover() = Some(epoch);
        }
        let timeout = graph.cleanup_timeout;
        let construction_timeout = graph.construction_timeout;
        let activation_timeout = graph.activation_timeout;
        let declarations = graph.snapshot.resources.clone();
        let resources = graph.resource_handles.clone();
        let scope = graph.execution_scope.clone();
        let graph_id = graph.snapshot.id.clone();
        // Keep construction/update context out of processing/continuation futures.
        let observability = (matches!(operation, Operation::Create | Operation::Reconfigure)
            || (operation == Operation::Start && lease.pending_update.is_some()))
        .then(|| {
            Box::new(crate::observability::RuntimeObservability {
                logging: graph.observability.logging.clone(),
                telemetry: graph.observability.telemetry.component(scoped.clone()),
            })
        });
        let output_catalogue = crate::graph::OutputCatalogue::from_publications(
            graph.registry.subscribe(),
            graph.state.subscribe(),
        );
        let peer_control = self.peer_controls.get(&index).cloned();
        let admission_snapshot = graph.snapshot.clone();
        let reconfiguration = if operation == Operation::Reconfigure {
            let specification = graph
                .snapshot
                .specifications
                .get(&slot.id)
                .cloned()
                .ok_or_else(|| topology("reconfiguration requires a factory specification"))?;
            let factory = graph
                .factories
                .get(&specification.implementation)
                .cloned()
                .ok_or_else(|| topology("reconfiguration factory is not registered"))?;
            Some((Arc::new(specification), factory))
        } else {
            None
        };
        let resolved_factory = graph
            .snapshot
            .specifications
            .get(&slot.id)
            .and_then(|specification| graph.factories.get(&specification.implementation))
            .cloned();
        let creation_check = graph
            .creation_check
            .read_checked("creation check")
            .map(|check| check.clone());
        let (quiesce, mut quiescence) = watch::channel(false);
        let feedback = graph.feedback.clone();
        let startup_work = if operation == Operation::Process {
            feedback
                .as_ref()
                .map(|activity| activity.enter(false).ok_or(GraphError::OperationInProgress))
                .transpose()?
        } else {
            None
        };
        let pause_component = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let perform_pause = pause_component.clone();
        let released_sends = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let node_released_sends = released_sends.clone();
        let identity = super::super::execution::Identity {
            slot: slot.clone(),
            epoch,
            phase: operation.phase(),
            action: operation.action(),
        };
        let work_identity = identity.clone();
        let hooks = HookScopes {
            component: Arc::from(node.descriptor.id().to_string()),
            generation: generation.0,
            epoch: epoch.0,
            token: crate::graph::CancellationToken::new(),
        };
        let operation_token = hooks.token.clone();
        let span = tracing::info_span!("graph_component",
            instance_id = %graph.execution_scope,
            component_id = %node.descriptor.id(),
            component_role = node.role.as_str(),
            generation = generation.0);
        let execution_scope = crate::observability::ExecutionScope::new(
            self.lifecycle_contexts
                .get(&index)
                .cloned()
                .unwrap_or_else(crate::observability::ExecutionContext::current),
        )
        .with_component(
            crate::observability::TelemetryScope::graph(
                graph.execution_scope.clone(),
                graph.snapshot.id.clone(),
            )
            .map_err(|error| component_error(&node, "bind execution scope", error.into()))?
            .scoped(scoped.clone()),
            generation.0,
        )
        .with_adapter(graph.observability.telemetry.context_adapter().cloned())
        .with_required_transport(
            graph
                .observability
                .telemetry
                .policy()
                .distributed_tracing_required(),
        )
        .with_plugin_telemetry(Some(
            graph
                .observability
                .telemetry
                .plugin_binding(
                    crate::observability::TelemetryScope::graph(
                        graph.execution_scope.clone(),
                        graph.snapshot.id.clone(),
                    )
                    .map_err(|error| component_error(&node, "bind plugin scope", error.into()))?
                    .scoped(scoped),
                    generation.0,
                    "component",
                    graph.observability.logging.clone(),
                )
                .map_err(|error| component_error(&node, "bind plugin telemetry", error.into()))?,
        ));
        let lifecycle_parent = execution_scope.context().clone();
        let admission_activation = if operation == Operation::Process
            && matches!(&lease.component, NodeObject::Source(_))
        {
            lease
                .slot
                .recovery_contract()?
                .source_admission
                .map(|admission| {
                    admission
                        .bind_activity(graph.feedback.clone())
                        .map_err(|error| {
                            component_error(&node, "bind feedback admission", error.into())
                        })?;
                    admission
                        .begin_activation()
                        .map_err(|error| component_error(&node, "activate admission", error.into()))
                })
                .transpose()?
        } else {
            None
        };
        // The clean-up of a failed initialization is part of the creation and
        // has no state of its own. Every other dispose is Disposing.
        let disposing = operation == Operation::Dispose
            && retirement.map_or(lease.initialized, |retirement| {
                retirement.reason != crate::graph::DisposeReason::InitializationFailure
            });
        if disposing {
            publish_disposing(graph, &slot.id);
        }
        // A stop operation on a stopped component whose `stop` hook is not due
        // only releases what the graph holds for it: it has no state.
        let stop_hook_due = lease.attempted;
        update(graph, |state| {
            let observed = state.components.get_mut(&slot.id).expect("component");
            observed.operation = epoch;
            if operation != Operation::Process {
                observed.read_epoch = epoch;
            }
            observed.revision = state.revision;
            observed.transition_time = Utc::now();
            // Only a construction is Creating (`spec/component_state.qnt`).
            // An object that is built is not built again when a later run of
            // the graph finds it, and an update of an object in place leaves
            // the state as it is.
            if operation == Operation::Create
                && !matches!(
                    observed.realization,
                    RealizationState::Created | RealizationState::Blocked
                )
            {
                observed.realization = RealizationState::Creating;
                observed.deferred = false;
                observed.waiting_for.clear();
            } else if operation == Operation::Start {
                observed.lifecycle = ComponentLifecycle::Starting;
            } else if operation == Operation::Stop
                && (stop_hook_due || observed.lifecycle != ComponentLifecycle::Stopped)
            {
                observed.lifecycle = ComponentLifecycle::Stopping;
            }
        });
        let future = async move {
            if !operation.is_cleanup() {
                if let Some(cause) = lease.slot.damage() {
                    return Err(GraphError::Reported { cause });
                }
            }
            match operation {
                Operation::Create | Operation::Reconfigure => {
                    // A stopped component keeps an in-place update, complete
                    // once accepted, and applies it when it next starts.
                    if operation == Operation::Reconfigure
                        && lease.initialized
                        && !lease.attempted
                        && !lease.disposal_started
                    {
                        if let Some(update) = lease.pending_update.as_mut().filter(|update|
                            update.plan.mode == crate::graph::ComponentUpdateMode::InPlace)
                        {
                            update.require_confirmation = false;
                            return Ok(());
                        }
                    }
                    let construction_deadline = tokio::time::Instant::now() + construction_timeout;
                    super::super::validate_role(&node.descriptor, node.role, node.completion).map_err(
                        |error| super::super::addition::validation_failure(node.descriptor.id(), error),
                    )?;
                    let definition = if let Some(definition) = reconfiguration {
                        Some(definition)
                    } else if let NodeObject::Deferred {
                        specification,
                        factory,
                    } = &lease.component
                    {
                        Some((specification.clone(), factory.clone()))
                    } else if let NodeObject::Unresolved(definition) = &lease.component {
                        match &definition.construction {
                            super::super::ComponentConstruction::Factory(specification) => {
                                resolved_factory.clone()
                                    .map(|factory| (Arc::new(specification.clone()), factory))
                            }
                            _ => None,
                        }
                    } else {
                        None
                    };
                    if let Some((specification, factory)) = definition {
                        super::super::specification::validate_specification(
                            &graph_id,
                            &specification,
                            factory.as_ref(),
                            &declarations,
                            &resources,
                        )
                        .map_err(|error| {
                            super::super::addition::validation_failure(node.descriptor.id(), error)
                        })?;
                        let input_bindings = if factory.binds_inputs() {
                            super::super::specification::snapshot_input_bindings(
                                &admission_snapshot,
                                node.descriptor.id(),
                            )
                            .map_err(|endpoint| {
                                GraphError::Creation {
                                    component: node.descriptor.id().clone(),
                                    disposition: FailureDisposition::Retryable,
                                    source: anyhow::anyhow!(
                                        "input '{}:{}' has no declared output stream",
                                        endpoint.component,
                                        endpoint.port
                                    ),
                                }
                            })?
                        } else {
                            Vec::new()
                        };
                        let construction_observability = observability.as_deref().cloned().ok_or_else(|| {
                            component_error(&node, "construct", anyhow::anyhow!("missing construction observability owner"))
                        })?;
                        let context = tokio::time::timeout_at(construction_deadline, ConstructionContext::resolve(
                            scope.clone(),
                            graph_id.clone(),
                            generation,
                            specification,
                            resources.clone(),
                            &factory.descriptor().configuration,
                            output_catalogue.clone(),
                            super::super::ConstructionBindings {
                                name: node.name.clone(),
                                inputs: input_bindings,
                                bootstrap_producers: super::super::specification::snapshot_bootstrap_producers(
                                    &admission_snapshot,
                                    node.descriptor.id(),
                                ),
                                data_inputs: super::super::specification::snapshot_has_data_inputs(
                                    &admission_snapshot,
                                    node.descriptor.id(),
                                ),
                                replacement: lease.replacement,
                                // A reset of a factory that does not rebuild
                                // state builds the component as a new one is.
                                update: lease.pending_update.as_ref()
                                    .filter(|update| update.plan.mode == crate::graph::ComponentUpdateMode::Recreate)
                                    .filter(|update| update.plan.data != crate::graph::ComponentUpdateData::Reset
                                        || factory.supports_state_reconstruction())
                                    .map(|update| crate::graph::ComponentUpdateDirective {
                                        operation_id: update.operation_id.clone(),
                                        plan: update.plan,
                                    }),
                            },
                            construction_observability,
                        ))
                        .await
                        .map_err(|_| work_identity.interrupted("configuration resolution timeout"))?
                        .map_err(|error| GraphError::Creation {
                            component: node.descriptor.id().clone(),
                            disposition: error.disposition,
                            source: error.source,
                        })?;
                        let declared = declared_description(&node, factory.as_ref(), &context)?;
                        // Check point 2: this build's declaration against
                        // what this process provides (5.5).
                        let creation_check = creation_check.map_err(|poisoned| GraphError::Creation {
                            component: node.descriptor.id().clone(),
                            disposition: FailureDisposition::Terminal,
                            source: poisoned.into(),
                        })?;
                        if let Some(check) = &creation_check {
                            check.check(node.descriptor.id(), &declared).map_err(|source| {
                                GraphError::Creation {
                                    component: node.descriptor.id().clone(),
                                    disposition: FailureDisposition::Terminal,
                                    source,
                                }
                            })?;
                        }
                        if operation == Operation::Reconfigure {
                            let observation = super::super::observe(&node, crate::observability::ObservedOperation::Reconfigure,
                                &lifecycle_parent, Default::default())?;
                            let update = lease.pending_update.clone()
                                .ok_or_else(|| topology("component update has no accepted factory plan"))?;
                            if !lease.initialized || lease.disposal_started {
                                return Err(topology("component update requires an initialized, retained object"));
                            }
                            // The quiescing cut pauses running processing. An active
                            // component whose processing already ended was never paused,
                            // so pause it to establish the in-place boundary.
                            if update.plan.mode == crate::graph::ComponentUpdateMode::InPlace
                                && lease.attempted
                                && !lease.processing_paused
                            {
                                lease.processing_paused = true;
                                lease.slot.processing_ready.store(false, std::sync::atomic::Ordering::Release);
                                let pause = crate::graph::PauseContext::new(
                                    hooks.scope("pause", HookScopes::after(activation_timeout)),
                                );
                                tokio::time::timeout_at(construction_deadline, lease.component.pause(&pause))
                                    .await
                                    .map_err(|_| work_identity.interrupted("pause for update timeout"))?
                                    .map_err(|source| component_error(&node, "pause for update", source))?;
                            }
                            tokio::time::timeout_at(construction_deadline, observation.run(apply_component_update(&mut lease, &node, &hooks, construction_deadline, update, context)))
                                .await
                                .map_err(|_| work_identity.interrupted("update timeout"))??;
                        } else {
                            let constructed =
                                tokio::time::timeout_at(construction_deadline, factory.create(context))
                                    .await
                                    .map_err(|error| GraphError::Creation {
                                        component: node.descriptor.id().clone(),
                                        disposition: FailureDisposition::Retryable,
                                        source: anyhow::Error::new(error).context(format!(
                                            "component construction exceeded {construction_timeout:?}"
                                        )),
                                    })?
                                    .map_err(|error| GraphError::Creation {
                                        component: node.descriptor.id().clone(),
                                        disposition: error.disposition,
                                        source: error.source,
                                    })?;
                            lease.component = constructed.0;
                        }
                        if !lease
                            .component
                            .description()
                            .is_some_and(|built| built.same_claims_and_relations(&declared))
                        {
                            return Err(GraphError::Incompatible {
                                component: node.descriptor.id().clone(),
                                phase: FailurePhase::Creation,
                                context: "the constructed instance's description differs from \
                                          its factory's declaration"
                                    .into(),
                                source: drasi_contracts::Incompatibility::InstanceDescription,
                            });
                        }
                        lease.slot.set_description(declared);
                        lease.refresh_configuration()?;
                    } else if let NodeObject::Unresolved(definition) = &lease.component {
                        if matches!(
                            definition.construction,
                            super::super::ComponentConstruction::Factory(_)
                        ) {
                            return Err(GraphError::Creation {
                                component: node.descriptor.id().clone(),
                                disposition: FailureDisposition::Retryable,
                                source: anyhow::anyhow!("component factory is not registered"),
                            });
                        }
                        return Err(super::super::addition::validation_failure(
                            node.descriptor.id(),
                            GraphError::internal("component instance binding is missing"),
                        ));
                    }
                    if lease.component.role() != node.role {
                        return Err(super::super::addition::validation_failure(
                            node.descriptor.id(),
                            topology("constructed role differs from its declaration"),
                        ));
                    }
                    if let Some(control) = peer_control {
                        lease.component.bind_control(control);
                    }
                    let bootstrap = lease.bootstrap.clone();
                    lease.component.bind_bootstrap(bootstrap);
                    if operation == Operation::Create && !lease.initialized {
                        if lease.initialization_attempted || lease.disposal_started {
                            return Err(topology("failed initialization requires a newly constructed object"));
                        }
                        tokio::time::timeout_at(construction_deadline,
                            super::super::bind_inputs(&mut lease.component, &node, &admission_snapshot))
                            .await.map_err(|_| work_identity.interrupted("input binding timeout"))??;
                        lease.initialization_attempted = true;
                        let context = crate::graph::InitializeContext::new(
                            hooks.scope("initialize", construction_deadline),
                        );
                        tokio::time::timeout_at(construction_deadline, lease.component.initialize(&context))
                            .await
                            .map_err(|_| work_identity.interrupted("initialization timeout"))?
                            .map_err(|source| component_error(&node, "initialize", source))?;
                        lease.initialized = true;
                    }
                    if operation == Operation::Create {
                        if let Some(update) = lease.pending_update.clone() {
                            match update.plan.mode {
                                crate::graph::ComponentUpdateMode::Recreate => {
                                    // A reset built as a new component has
                                    // no state to rebuild once it runs.
                                    if update.plan.data == crate::graph::ComponentUpdateData::Preserve
                                        || (update.plan.data == crate::graph::ComponentUpdateData::Reset
                                            && resolved_factory.as_ref().is_some_and(|factory|
                                                !factory.supports_state_reconstruction())) {
                                        lease.applied_update = Some(update.operation_id.clone());
                                        if !update.require_confirmation {
                                            lease.pending_update = None;
                                        }
                                    }
                                }
                                crate::graph::ComponentUpdateMode::Restart => {
                                    let factory = resolved_factory.as_ref().ok_or_else(||
                                        topology("restored update factory is not registered"))?;
                                    let bindings = if factory.binds_inputs() {
                                        super::super::specification::snapshot_input_bindings(&admission_snapshot, node.descriptor.id())
                                            .map_err(|_| GraphError::internal("restored update input binding is unavailable"))?
                                    } else { Vec::new() };
                                    tokio::time::timeout_at(construction_deadline, async {
                                        let context = ConstructionContext::resolve(
                                            scope.clone(), graph_id.clone(), generation, update.proposed.clone(),
                                            resources.clone(), &factory.descriptor().configuration,
                                            output_catalogue.clone(), super::super::ConstructionBindings {
                                                name: node.name.clone(),
                                                inputs: bindings,
                                                bootstrap_producers: super::super::specification::snapshot_bootstrap_producers(&admission_snapshot, node.descriptor.id()),
                                                data_inputs: super::super::specification::snapshot_has_data_inputs(&admission_snapshot, node.descriptor.id()),
                                                replacement: false,
                                                update: None,
                                            },
                                            observability.as_deref().cloned().ok_or_else(|| GraphError::internal("restored update has no observability owner"))?,
                                        ).await.map_err(|error| component_error(&node, "resolve update", error.source))?;
                                        apply_component_update(&mut lease, &node, &hooks, construction_deadline, update, context).await
                                    }).await.map_err(|_| work_identity.interrupted("restored update timeout"))??;
                                }
                                crate::graph::ComponentUpdateMode::InPlace => {}
                            }
                        }
                    }
                    if operation == Operation::Create {
                        lease.replacement = false;
                    }
                    lease.refresh_configuration()?;
                    lease.refresh_control();
                    check_descriptor(&lease.component, &node).map_err(|error| {
                        super::super::addition::validation_failure(node.descriptor.id(), error)
                    })
                }
                Operation::Start => tokio::time::timeout(activation_timeout, async {
                    if !lease.initialized || lease.disposal_started {
                        return Err(topology("component is not initialized for activation"));
                    }
                    if lease.pending_update.as_ref().is_some_and(|update|
                        update.require_confirmation && lease.applied_update.as_ref() == Some(&update.operation_id))
                    {
                        return Err(topology("accepted update is awaiting durable completion"));
                    }
                    if lease.pending_update.as_ref().is_some_and(|update|
                        update.plan.mode != crate::graph::ComponentUpdateMode::InPlace
                            && !(update.plan.mode == crate::graph::ComponentUpdateMode::Recreate
                                && update.plan.data != crate::graph::ComponentUpdateData::Preserve))
                    {
                        return Err(topology("accepted update must complete before activation"));
                    }
                    if start_guard.as_ref().is_some_and(|guard| guard.is_cancelled()) {
                        return Err(GraphError::StartSuperseded { component: node.descriptor.id().clone() });
                    }
                    let requirement = recovery?;
                    let admission_before = lease.component.recovery_contract();
                    let captured = lease.slot.recovery_contract()?;
                    if (admission_before.source_admission.is_some()
                        || captured.source_admission.is_some()
                        || admission_before.volatile_input_progress.is_some()
                        || captured.volatile_input_progress.is_some())
                        && admission_before != captured
                    {
                        return Err(component_error(
                            &node,
                            "validate progress binding",
                            anyhow::anyhow!("bound progress changed before activation"),
                        ));
                    }
                    super::super::input_progress::validate(&admission_before, &node, &graph_id).map_err(
                        |source| component_error(&node, "validate input progress", source),
                    )?;
                    let expected = if requirement.is_some() {
                        Some(lease.slot.recovery_contract()?)
                    } else {
                        None
                    };
                    check_descriptor(&lease.component, &node)?;
                    super::super::validate_source_progress(&lease.component, &graph_id)?;
                    if let NodeObject::Source(source) = &lease.component {
                        if let Some(admission) = source.admission() {
                            super::super::validate_admission(
                                &admission,
                                &node,
                                &admission_snapshot,
                                &resources,
                                Some(&scope),
                            )
                            .map_err(|error| {
                                component_error(&node, "validate admission", error.into())
                            })?;
                            if lease.outputs.iter().any(|output| {
                                    output.port != *admission.port()
                                        || !output.admission_channel.as_ref().is_some_and(
                                            |channel| Arc::ptr_eq(channel, admission.channel()),
                                        )
                                })
                            {
                                return Err(component_error(
                                    &node,
                                    "validate recovery binding",
                                    super::super::emission_error(
                                        &node,
                                        "source admission output is not bound",
                                    )
                                    .into(),
                                ));
                            }
                        }
                    }
                    super::super::input_progress::InputProgress::configure(
                        &mut lease.input_progress,
                        admission_before.volatile_input_progress.as_ref(),
                    )
                    .map_err(|source| component_error(&node, "configure input progress", source))?;
                    let progress_fence = if let Some(progress) = &mut lease.input_progress {
                        progress.start().map_err(|source| {
                            component_error(&node, "start input progress", source)
                        })?;
                        Some(progress.fence())
                    } else {
                        None
                    };
                    let already_activated = lease.attempted;
                    if already_activated && !(lease.processing_paused
                        && lease.pending_update.as_ref().is_some_and(|update|
                            update.plan.mode == crate::graph::ComponentUpdateMode::InPlace))
                    {
                        return Err(topology("unfinished activation must be stopped before reactivation"));
                    }
                    lease.attempted = true;
                    lease.slot.set_observers_released(false);
                    if let Some(control) = peer_control {
                        lease.component.bind_control(control);
                    }
                    let bootstrap = lease.bootstrap.clone();
                    lease.component.bind_bootstrap(bootstrap);
                    super::super::bind_inputs(&mut lease.component, &node, &admission_snapshot).await?;
                    if !already_activated {
                        // A rebuilt component, or a reset one whose factory
                        // rebuilds its state (and so its output), reads its
                        // input journals from their retained start again, as
                        // a new subscriber does. One built as a new component
                        // without such support keeps its output sequence and
                        // reads on.
                        // One a verified drain rebuilt does too: its state may
                        // have started empty with a moved store, and what it
                        // kept is skipped as handled.
                        if lease.rejoins_inputs || lease.pending_update.as_ref().is_some_and(|update| {
                            update.plan.mode == crate::graph::ComponentUpdateMode::Recreate
                                && (update.plan.data == crate::graph::ComponentUpdateData::Rebootstrap
                                    || update.plan.data == crate::graph::ComponentUpdateData::Reset
                                        && resolved_factory.as_ref().is_some_and(|factory|
                                            factory.supports_state_reconstruction()))
                                && lease.applied_update.as_ref() != Some(&update.operation_id)
                        }) {
                            for (journal, subscriber) in &journals {
                                journal.rewind(subscriber).await.map_err(|source| {
                                    component_error(&node, "rewind input journal", source.into())
                                })?;
                            }
                            lease.rejoins_inputs = false;
                        }
                        lease.bootstrap.take_cuts();
                        lease.bootstrap.arm_windows();
                        lease.bootstrap.check_windows().map_err(|source| component_error(&node, "bootstrap live suffix", source))?;
                        // The producer's port view is loaded before it
                        // starts; nothing waits for a subscriber.
                        if let Some(view) = &port_view {
                            view.restart();
                            Box::pin(view.activate()).await.map_err(|source| {
                                component_error(&node, "load port progress", source)
                            })?;
                            view.record_start();
                        }
                        let declaration = lease.slot.declaration()?;
                        Box::pin(super::super::assign_output_incarnations(
                            &node,
                            declaration.as_ref(),
                            &mut lease.incarnations,
                            &reached,
                            port_view.as_deref(),
                        ))
                        .await
                        .map_err(|source| component_error(&node, "assign output incarnations", source))?;
                        let mut context = crate::graph::StartContext::new(
                            hooks.scope("start", HookScopes::after(activation_timeout)),
                        ).with_unconnected_inputs(!admission_snapshot.has_input_definition(node.descriptor.id()))
                        .with_state_subscribers(!lease.bootstrap.outputs().is_empty())
                        .with_retained_inputs(crate::graph::RetainedInputs::new(
                            lease.inputs.iter().filter_map(|input| input.receiver.retained_input()).collect(),
                        ))
                        .with_output_sequence_floors(lease.sequences.clone())
                        .with_output_incarnations(lease.incarnations.clone())
                        .with_persistent_connections(super::super::persistent_connections(
                            &admission_snapshot,
                            node.descriptor.id(),
                        ));
                        if !lease.bootstrap.outputs().is_empty() && lease.component.recovery_contract().output_bindings.is_some() {
                            context = context.with_rebuild_destinations(super::super::bound_output_destinations(
                                &node, &lease.outputs, &admission_snapshot, &resources,
                            )?);
                        }
                        super::super::observe(&node, crate::observability::ObservedOperation::Start,
                            &lifecycle_parent, Default::default())?
                            .run(lease.component.start(&context))
                            .await
                            .map_err(|source| component_error(&node, "start", source))?;
                        lease.bootstrap.check_windows().map_err(|source| component_error(&node, "bootstrap live suffix", source))?;
                        let cuts = lease.bootstrap.take_cuts();
                        if let Some(progress) = &mut lease.input_progress {
                            progress.start_at(cuts).map_err(|source| component_error(&node, "start input progress", source))?;
                        }
                    }
                    // A component binds its output destinations while it
                    // processes, before it pauses for a restored update.
                    {
                        let Instance {
                            component, outputs, ..
                        } = &mut *lease;
                        super::super::bind_output_destinations(
                            component,
                            &node,
                            outputs,
                            &admission_snapshot,
                            &resources,
                        )
                        .await?;
                    }
                    if let Some(update) = lease.pending_update.clone() {
                        if update.plan.mode != crate::graph::ComponentUpdateMode::Recreate
                            && !lease.processing_paused {
                            lease.processing_paused = true;
                            lease.slot.processing_ready.store(false, std::sync::atomic::Ordering::Release);
                            let context = crate::graph::PauseContext::new(
                                hooks.scope("pause", HookScopes::after(activation_timeout)),
                            );
                            lease.component.pause(&context).await
                                .map_err(|source| component_error(&node, "pause update recovery", source))?;
                        }
                        if update.plan.mode != crate::graph::ComponentUpdateMode::Recreate {
                            let factory = resolved_factory.as_ref().ok_or_else(||
                                topology("restored update factory is not registered"))?;
                            let bindings = if factory.binds_inputs() {
                                super::super::specification::snapshot_input_bindings(&admission_snapshot, node.descriptor.id())
                                    .map_err(|_| GraphError::internal("restored update input binding is unavailable"))?
                            } else { Vec::new() };
                            let context = ConstructionContext::resolve(
                                scope.clone(), graph_id.clone(), generation, update.proposed.clone(),
                                resources.clone(), &factory.descriptor().configuration,
                                output_catalogue.clone(), super::super::ConstructionBindings {
                                    name: node.name.clone(),
                                    inputs: bindings,
                                    bootstrap_producers: super::super::specification::snapshot_bootstrap_producers(&admission_snapshot, node.descriptor.id()),
                                    data_inputs: super::super::specification::snapshot_has_data_inputs(&admission_snapshot, node.descriptor.id()),
                                    replacement: false,
                                    update: None,
                                },
                                *observability.ok_or_else(|| GraphError::internal("restored update has no observability owner"))?,
                            ).await.map_err(|error| component_error(&node, "resolve update", error.source))?;
                            apply_component_update(&mut lease, &node, &hooks, HookScopes::after(activation_timeout), update, context).await?;
                        }
                    }
                    if lease.pending_update.as_ref().is_some_and(|update|
                        update.plan.mode == crate::graph::ComponentUpdateMode::Recreate)
                        && !lease.processing_paused
                    {
                        lease.processing_paused = true;
                        lease.slot.processing_ready.store(false, std::sync::atomic::Ordering::Release);
                        let context = crate::graph::PauseContext::new(
                            hooks.scope("pause", HookScopes::after(activation_timeout)),
                        );
                        lease.component.pause(&context).await
                            .map_err(|source| component_error(&node, "pause update recovery", source))?;
                    }
                    let actual = lease.refresh_recovery()?;
                    if (admission_before.source_admission.is_some()
                        || actual.source_admission.is_some()
                        || admission_before.volatile_input_progress.is_some()
                        || actual.volatile_input_progress.is_some())
                        && admission_before != actual
                    {
                        return Err(component_error(
                            &node,
                            "validate admission",
                            super::super::emission_error(
                                &node,
                                "admission or input progress changed during activation",
                            )
                            .into(),
                        ));
                    }
                    if let Some(admission) = &actual.source_admission {
                        super::super::validate_admission(
                            admission,
                            &node,
                            &admission_snapshot,
                            &resources,
                            Some(&scope),
                        )
                        .map_err(|error| {
                            component_error(&node, "validate admission", error.into())
                        })?;
                    }
                    if let Some(requirement) = requirement {
                        if expected.as_ref() != Some(&actual) {
                            return Err(GraphError::Recovery(crate::graph::RecoveryValidationError {
                                subscriber: requirement.subscriber,
                                issues: vec![crate::graph::RecoveryIssue {
                                    participant: crate::graph::RecoveryParticipant::Component(
                                        node.descriptor.id().clone(),
                                    ),
                                    guarantee: *requirement.guarantees.iter().next().expect("validated requirement"),
                                    reason: crate::graph::RecoveryIncompatibility::ContractChangedDuringActivation,
                                }],
                            }));
                        }
                    }
                    lease.refresh_control();
                    check_descriptor(&lease.component, &node)?;
                    if let Some(progress) = &lease.input_progress {
                        progress.ready();
                    }
                    if let Some(fence) = progress_fence {
                        fence.completed();
                    }
                    if let Some(update) = lease.pending_update.clone().filter(|update|
                        update.plan.mode == crate::graph::ComponentUpdateMode::Recreate)
                    {
                        lease.applied_update = Some(update.operation_id.clone());
                        if !update.require_confirmation {
                            lease.pending_update = None;
                        }
                    }
                    Ok(())
                }).await.map_err(|_| work_identity.interrupted("activation timeout"))?,
                Operation::Process => {
                    if lease.pending_update.as_ref().is_some_and(|update| update.require_confirmation) {
                        return Err(topology("accepted update is awaiting durable completion"));
                    }
                    if lease.processing_paused {
                        let context = crate::graph::ResumeContext::new(
                            hooks.scope("resume", HookScopes::after(activation_timeout)),
                        );
                        tokio::time::timeout(activation_timeout, lease.component.resume(&context))
                            .await
                            .map_err(|_| work_identity.interrupted("resume processing timeout"))?
                            .map_err(|source| component_error(&node, "resume processing", source))?;
                        lease.processing_paused = false;
                        let _changed = MetadataChange(&lease.slot);
                        lease.slot.processing_ready.store(true, std::sync::atomic::Ordering::Release);
                    }
                    recovery?;
                    super::super::bind_inputs(&mut lease.component, &node, &admission_snapshot).await?;
                    let delivery = lease.slot.delivery.clone();
                    let positions = lease.slot.recovery_contract()?.subscriber_positions;
                    let port_view = port_view.clone();
                    let declaration = lease.slot.declaration()?;
                    // An output port bound after the component started gets
                    // its incarnation when it is first processed.
                    {
                        Box::pin(super::super::assign_output_incarnations(
                            &node,
                            declaration.as_ref(),
                            &mut lease.incarnations,
                            &reached,
                            port_view.as_deref(),
                        ))
                        .await
                        .map_err(|source| component_error(&node, "assign output incarnations", source))?;
                    }
                    let stamps = super::super::output_stamps(
                        &node,
                        declaration.as_ref(),
                        &lease.incarnations,
                        &scope,
                        &graph_id,
                    )?;
                    let Instance {
                        component,
                        sequences,
                        inputs,
                        outputs,
                        reaction_batch,
                        input_progress,
                        ..
                    } = &mut *lease;
                    let progress_fence = input_progress.as_ref().map(|progress| progress.fence());
                    super::super::bind_output_destinations(
                        component,
                        &node,
                        outputs,
                        &admission_snapshot,
                        &resources,
                    )
                    .await?;
                    let worker_failures = component.worker_failures();
                    let budget = super::super::NodeWorkBudget::default();
                    let processing = budget
                        .run(run_node(
                            component,
                            &node,
                            sequences,
                            inputs,
                            outputs,
                            &mut quiescence,
                            super::super::SourceRouting {
                                graph_id: &graph_id,
                                positions: positions.as_ref(),
                                view: port_view.as_deref(),
                                stamps: &stamps,
                            },
                            &budget,
                            reaction_batch,
                            input_progress,
                            &delivery,
                            startup_work,
                            &node_released_sends,
                        ));
                    let processing = async {
                        if let Some(feedback) = &feedback {
                            feedback.scope(processing).await
                        } else {
                            processing.await
                        }
                    };
                    // A failed owned worker fails the node even while no
                    // operation of the component is in flight (an idle reaction).
                    let result = match &worker_failures {
                        Some(failures) => tokio::select! {
                            biased;
                            result = processing => result,
                            failure = failures.wait() => Err(component_error(
                                &node,
                                "owned worker",
                                crate::graph::LifecycleError::retryable(failure).into(),
                            )),
                        },
                        None => processing.await,
                    };
                    if result.is_ok() {
                        if let Some(fence) = progress_fence {
                            fence.completed();
                        }
                    }
                    result?;
                    if *quiescence.borrow() && perform_pause.load(std::sync::atomic::Ordering::Acquire) {
                        lease.processing_paused = true;
                        lease.slot.processing_ready.store(false, std::sync::atomic::Ordering::Release);
                        let context = crate::graph::PauseContext::new(
                            hooks.scope("pause", HookScopes::after(timeout)),
                        );
                        tokio::time::timeout(timeout, lease.component.pause(&context))
                            .await
                            .map_err(|_| work_identity.interrupted("pause processing timeout"))?
                            .map_err(|source| component_error(&node, "pause processing", source))?;
                    }
                    Ok(())
                }
                Operation::Stop | Operation::Dispose => tokio::time::timeout(timeout, async {
                    let progress_fence = lease
                        .input_progress
                        .as_ref()
                        .map(|progress| progress.fence());
                    if lease.attempted {
                        let mode = if lease.slot.damage().is_some() {
                            crate::graph::StopMode::Abort
                        } else {
                            crate::graph::StopMode::Drain
                        };
                        let context = crate::graph::StopContext::new(
                            hooks.scope("stop", HookScopes::after(timeout)),
                            mode,
                        );
                        super::super::observe(&node, crate::observability::ObservedOperation::Stop,
                            &lifecycle_parent, Default::default())?
                            .run(lease.component.stop(&context))
                            .await
                            .map_err(|source| component_error(&node, "stop", source))?;
                        lease.bootstrap.arm_windows();
                        lease.attempted = false;
                        lease.processing_paused = false;
                        lease.slot.processing_ready.store(true, std::sync::atomic::Ordering::Release);
                    }
                    let erase = retirement.is_some_and(|retirement| {
                        retirement.intent == crate::graph::StateIntent::Erase
                    });
                    // An unresolved/deferred declaration has no component-owned
                    // state. Its declared resource owners are still retired by
                    // reconciliation, including acquisitions retained after failure.
                    if erase && !lease.component.is_constructed()
                        && (lease.initialization_attempted || lease.attempted || lease.disposal_started)
                    {
                        return Err(topology("unconstructed declaration has unfinished component lifecycle work"));
                    }
                    // The admission journal holds the component's output,
                    // which a removal erases and a reset keeps (7.3).
                    let erase_journal = retirement.is_some_and(|retirement| {
                        retirement.intent == crate::graph::StateIntent::Erase
                            && retirement.reason == crate::graph::DisposeReason::Removal
                    });
                    // An object already disposed (after its initialization
                    // failed) cannot be asked again; the graph still erases
                    // what it keeps for the component.
                    if erase_journal && lease.disposed && lease.component.is_constructed() {
                        super::super::erase_owned_admission(&lease.component, &resources).await
                            .map_err(|source| component_error(&node, "erase admission journal", source.into()))?;
                    }
                    if operation == Operation::Dispose && !lease.disposed && lease.component.is_constructed() {
                        let requested = retirement.unwrap_or_else(|| {
                            Retirement::preserve(if lease.initialized {
                                crate::graph::DisposeReason::Shutdown
                            } else {
                                crate::graph::DisposeReason::InitializationFailure
                            })
                        });
                        let retirement = *lease.retirement.get_or_insert(requested);
                        if retirement.intent != requested.intent {
                            return Err(topology("dispose retry changed its state intent"));
                        }
                        lease.disposal_started = true;
                        lease.dispose_attempts = lease.dispose_attempts.saturating_add(1);
                        let context = crate::graph::DisposeContext::new(
                            hooks.dispose_scope(HookScopes::after(timeout)),
                            retirement.reason,
                            retirement.intent,
                            lease.dispose_attempts,
                        )
                        .map_err(|source| component_error(&node, "dispose", source.into()))?;
                        lease.component.dispose(&context).await
                            .map_err(|source| component_error(&node, "dispose", source))?;
                        // The component may read admission-backed state while
                        // erasing; its graph-owned journal goes after, and a
                        // failed erase retries the (idempotent) disposal.
                        if retirement.intent == crate::graph::StateIntent::Erase
                            && retirement.reason == crate::graph::DisposeReason::Removal
                        {
                            super::super::erase_owned_admission(&lease.component, &resources).await
                                .map_err(|source| component_error(&node, "erase admission journal", source.into()))?;
                        }
                        lease.disposed = true;
                        lease.initialized = false;
                    }
                    if let Some(progress) = &mut lease.input_progress {
                        progress.stopped().map_err(|source| {
                            component_error(&node, "stop input progress", source)
                        })?;
                    }
                    if let Some(fence) = progress_fence {
                        fence.completed();
                    }
                    Ok(())
                })
                .await
                .map_err(|_| GraphError::StopTimeout {
                    component: node.descriptor.id().clone(),
                })?,
            }
        };
        // The observation, execution-scope, tracing and abort wrappers below
        // move their inner future by value; boxing keeps those moves to one
        // pointer so unoptimized builds do not overflow 2 MiB worker stacks.
        let future = Box::pin(future);
        let (abort, registration) = AbortHandle::new_pair();
        let joined = graph
            .tasks
            .nodes
            .spawn(identity.clone(), abort.clone(), async move {
                let result = identity
                    .run(async {
                        Abortable::new(
                            observations.scope(
                                execution_scope.scope(
                                    async move {
                                        let guard = operation_token.drop_guard();
                                        let result = future.await;
                                        if result.is_ok() {
                                            guard.disarm();
                                        }
                                        result
                                    }
                                    .instrument(span),
                                ),
                            ),
                            registration,
                        )
                        .await
                        .unwrap_or_else(|_| {
                            Err(if operation == Operation::Reconfigure {
                                identity.interrupted("reconfiguration cancellation")
                            } else {
                                GraphError::Cancelled
                            })
                        })
                    })
                    .await;
                Completion {
                    index,
                    generation,
                    epoch,
                    operation,
                    result: Ok(result),
                }
            })?;
        #[cfg(feature = "test-support")]
        if let Some(operation) = recorded {
            crate::test_support::reconciliation::note(&graph.execution_scope, || {
                crate::test_support::reconciliation::Step::Launched {
                    component: graph.nodes[index].descriptor.id().clone(),
                    operation,
                }
            });
        }
        self.futures.push(
            async move {
                joined.await.unwrap_or_else(|error| Completion {
                    index,
                    generation,
                    epoch,
                    operation,
                    result: Ok(Err(error)),
                })
            }
            .boxed(),
        );
        self.active.insert(
            index,
            Active {
                _admission_activation: admission_activation,
                epoch,
                operation,
                abort,
                quiesce,
                pause_component,
                released_sends,
                outputs,
                reply: None,
            },
        );
        if dispose_follows {
            self.dispose_after_stop.insert(index, retirement);
        }
        Ok(())
    }
}
