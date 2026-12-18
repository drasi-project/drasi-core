// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Component instances: creation, the component vtable, inspection and control binding.

use super::*;

pub(super) struct Instance {
    pub(super) execution_scope: crate::telemetry::ExecutionScope,
    pub(super) component: tokio::sync::Mutex<Component>,
    // Fixed descriptor/capabilities; inspected queries come from the read binding.
    pub(super) metadata: InstanceMetadata,
    pub(super) factory: FactoryMetadata,
    pub(super) factory_state: FactoryState,
    pub(super) codec: Arc<BinaryEnvelopeCodec>,
    pub(super) control: ControlSender,
    pub(super) control_handler: Option<Arc<dyn PluginControlHandler>>,
    pub(super) reread_check: Option<Arc<dyn crate::SourceRereadCheck>>,
    pub(super) wakeup: Option<Arc<dyn WakeupSource>>,
    pub(super) busy: AtomicBool,
    pub(super) running: AtomicBool,
    pub(super) bootstrapping: AtomicBool,
    pub(super) administration: Arc<StateAdministration>,
    pub(super) activation_credentials_bound: bool,
    pub(super) source_schema: Option<Arc<source_schema::SchemaState>>,
    pub(super) output_reads: Option<Arc<output_reads::ReadBinding>>,
    pub(super) coordinator: Option<bootstrap_coordination::SourceLease>,
    pub(super) damaged: Arc<transport::PanicState>,
    pub(super) admission: bool,
    pub(super) batching: bool,
    pub(super) progress: Option<SourceProgressView>,
    pub(super) recovery: Option<crate::services::progress::InstanceRecovery>,
    pub(super) input_position_policy: Option<crate::input_position::ExportedInputPositionPolicy>,
    pub(super) delivery_reaction:
        Option<Box<crate::component::delivery_reaction::DeliveryReactionState>>,
}

pub(super) fn source_recovery(
    component: &Component,
    progress: &SourceProgressView,
) -> anyhow::Result<crate::services::progress::InstanceRecovery> {
    let Component::Source(source) = component else {
        anyhow::bail!("source progress requires a source");
    };
    anyhow::ensure!(
        source
            .recovery_reader()
            .is_some_and(|reader| reader.same_owner(progress)),
        "source must use its actual negotiated progress reader"
    );
    let retention = match source.replay_retention() {
        Some((retention, subscriber)) => {
            anyhow::ensure!(
                &subscriber == progress.component_id(),
                "replay retention names a different progress owner"
            );
            Some(retention)
        }
        None => None,
    };
    Ok(crate::services::progress::InstanceRecovery { retention })
}

pub(super) fn validate_position_policy(
    component: &Component,
    expected: &Option<crate::input_position::ExportedInputPositionPolicy>,
) -> anyhow::Result<()> {
    let actual = component.base().input_position_policy();
    anyhow::ensure!(
        match (expected, &actual) {
            (None, None) => true,
            (Some(expected), Some(actual)) => expected.is_policy(actual),
            _ => false,
        },
        "producer changed its captured input position policy"
    );
    Ok(())
}

/// Checks that the declared snapshot inputs are exactly the input ports for which the
/// constructed reaction registered a handler. Reading a handler performs no I/O.
pub(super) fn validate_snapshot_inputs(
    metadata: &FactoryMetadata,
    reaction: &mut dyn PluginReaction,
) -> anyhow::Result<()> {
    let mut declared = std::collections::BTreeSet::new();
    for port in &metadata.capabilities.snapshot_inputs {
        anyhow::ensure!(
            declared.insert(port),
            "reaction declares snapshot input {port} more than once"
        );
    }
    let mut actual = std::collections::BTreeSet::new();
    for port in &metadata.ports {
        if port.direction() == PortDirection::Input && reaction.snapshot_reader(port.id()).is_some()
        {
            actual.insert(port.id());
        }
    }
    anyhow::ensure!(
        declared == actual,
        "reaction snapshot handlers do not match its declared snapshot inputs"
    );
    Ok(())
}

/// Creates a component, the single create entry: every bound Host service arrives in one table.
pub(super) unsafe extern "C" fn create_component(
    state: *mut c_void,
    input: BorrowedBytes,
    bindings: *const abi::services::ServiceBindings,
    out: *mut abi::ComponentHandle,
) -> Status {
    transport::status_boundary(|| {
        require_output(out)?;
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let state = unsafe { state_ref::<FactoryState>(state)? };
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        let bindings = *unsafe { transport::checked_table(bindings)? };
        if bindings.delivery_reaction > 1 {
            return Err(Failure::protocol("invalid service bindings"));
        }
        let metadata = &state.plugin.definition.metadata.factories[state.index];
        let (request, execution_scope, contextual) = crate::transport::telemetry::decode_creation(
            // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
            // `borrowed_bytes` enforces the size bound.
            unsafe { transport::borrowed_bytes(input, abi::MAX_MESSAGE_BYTES)? },
            metadata,
        )
        .map_err(Failure::from)?;
        let create = || -> anyhow::Result<Arc<Instance>> {
            validate_create_request(state, &request)?;
            let resolved = metadata.for_configuration(&request.configuration)?;
            let metadata = &resolved;
            let control = ControlSender::default();
            let factory = &state.plugin.definition.factories[state.index];
            let declared = &metadata.capabilities.services;
            let delivery_reaction_bound = bindings.delivery_reaction == 1;
            anyhow::ensure!(
                delivery_reaction_bound == declared.delivery_reaction.is_some(),
                "delivery reaction requires exactly its declared host-owned delivery service"
            );
            let delivery_reaction_mode = declared.delivery_reaction;
            let services = ServiceBindings {
                source_progress: (!bindings.source_progress.is_null())
                    // SAFETY: the other side supplied this pointer for the binding, and the ABI
                    // requires it to obey that table's contract (the callee's `# Safety`).
                    .then(|| unsafe {
                        crate::HostSourceProgress::from_borrowed(bindings.source_progress)
                    })
                    .transpose()?,
                admission: (!bindings.admission.is_null())
                    // SAFETY: the other side supplied this pointer for the binding, and the ABI
                    // requires it to obey that table's contract (the callee's `# Safety`).
                    .then(|| unsafe {
                        crate::HostAdmission::from_borrowed(
                            bindings.admission,
                            state.plugin.codec.clone(),
                        )
                        .map(|admission| admission.with_context_transport(contextual))
                    })
                    .transpose()?,
                output_snapshots: (!bindings.output_snapshots.is_null())
                    // SAFETY: the other side supplied this pointer for the binding, and the ABI
                    // requires it to obey that table's contract (the callee's `# Safety`).
                    .then(|| unsafe {
                        crate::HostOutputSnapshots::from_borrowed(bindings.output_snapshots)
                    })
                    .transpose()?,
                processing: (!bindings.processing.is_null())
                    // SAFETY: the other side supplied this pointer for the binding, and the ABI
                    // requires it to obey that table's contract (the callee's `# Safety`).
                    .then(|| unsafe { crate::HostProcessing::from_borrowed(bindings.processing) })
                    .transpose()?,
                credentials: (!bindings.credentials.is_null())
                    // SAFETY: the other side supplied this pointer for the binding, and the ABI
                    // requires it to obey that table's contract (the callee's `# Safety`).
                    .then(|| unsafe {
                        crate::providers::identity::CredentialService::from_borrowed(
                            bindings.credentials,
                        )
                    })
                    .transpose()?,
                state: (!bindings.state.is_null())
                    // SAFETY: the other side supplied this pointer for the binding, and the ABI
                    // requires it to obey that table's contract (the callee's `# Safety`).
                    .then(|| unsafe { crate::ComponentStateService::from_borrowed(bindings.state) })
                    .transpose()?,
            };
            services.check(declared, metadata.capabilities.indexed_processing)?;
            if let Some(processing) = &services.processing {
                anyhow::ensure!(
                    metadata.capabilities.scheduled_processing == processing.scheduling().is_some(),
                    "scheduling requires its explicitly declared processing extension"
                );
            }
            let progress = services
                .source_progress
                .as_ref()
                .map(|progress| progress.reader());
            if let Some(reader) = &progress {
                anyhow::ensure!(
                    request
                        .scope
                        .as_ref()
                        .is_some_and(|scope| scope.graph_id == reader.graph_id()),
                    "progress belongs to a different graph"
                );
            }
            let admission = services.admission.is_some();
            let coordinator = if bindings.coordinator.is_null() {
                None
            } else {
                anyhow::ensure!(
                    declared.bootstrap_coordination,
                    "factory does not declare source/bootstrap coordination"
                );
                // SAFETY: the arguments are the ones the ABI passed to this callback, so the
                // callee's `# Safety` contract is this callback's own.
                Some(unsafe {
                    bootstrap_coordination::source_lease(bindings.coordinator, state, &request)?
                })
            };
            let created = match &coordinator {
                Some(coordinator) => {
                    // The coordinator constructs its source from the same,
                    // single progress binding and the other bound services:
                    // `HostServices::validate` refuses source admission and
                    // component state beside coordination.
                    let live = match &services.source_progress {
                        Some(progress) => {
                            crate::SourceBootstrapLiveProgress::Single(progress.reader())
                        }
                        None => anyhow::bail!(
                            "source/bootstrap coordination requires its actual live progress"
                        ),
                    };
                    coordinator.create_source(&request, control.clone(), live, services)?
                }
                None => factory.create(&request, control.clone(), services)?,
            };
            let mut component = created.component;
            metadata.validate_instance(component.base().descriptor(), &request.id)?;
            let role = match &mut component {
                Component::Source(source) => {
                    anyhow::ensure!(
                        progress.is_some() || source.recovery_reader().is_none(),
                        "source progress requires its negotiated recovery service"
                    );
                    drasi_contracts::ComponentRole::Source
                }
                Component::ContinuousModel(_) | Component::Transactional(_) => {
                    drasi_contracts::ComponentRole::ContinuousModel
                }
                Component::Reaction(reaction) => {
                    anyhow::ensure!(
                        metadata.completion == Some(reaction.completion()),
                        "reaction completion mismatch"
                    );
                    validate_snapshot_inputs(metadata, reaction.as_mut())?;
                    let batching = reaction.batching();
                    anyhow::ensure!(
                        batching.is_some() == declared.reaction_batching,
                        "reaction batch handler does not match its declared capability"
                    );
                    if let Some(Some(policy)) =
                        batching.map(|handler| handler.policy()).transpose()?
                    {
                        policy.validate()?;
                    }
                    drasi_contracts::ComponentRole::Reaction
                }
                Component::DeliveryReaction(_) | Component::TransactionalDeliveryReaction(_) => {
                    drasi_contracts::ComponentRole::Reaction
                }
                Component::Service(_) => drasi_contracts::ComponentRole::Service,
            };
            anyhow::ensure!(
                metadata.role == role,
                "factory returned the wrong component role"
            );
            let actual_mode = match &component {
                Component::DeliveryReaction(_) => Some(crate::DeliveryReactionMode::External),
                Component::TransactionalDeliveryReaction(_) => {
                    Some(crate::DeliveryReactionMode::Transactional)
                }
                _ => None,
            };
            anyhow::ensure!(
                actual_mode == delivery_reaction_mode,
                "delivery-reaction mode differs from factory declaration"
            );
            anyhow::ensure!(
                metadata.capabilities.transactional
                    == matches!(&component, Component::Transactional(_)),
                "transactional interface does not match metadata"
            );
            anyhow::ensure!(
                created.control_handler.is_some() == metadata.capabilities.control,
                "control handler does not match metadata"
            );
            anyhow::ensure!(
                component.base_mut().management().is_some() == metadata.capabilities.management,
                "management capability mismatch"
            );
            anyhow::ensure!(
                component.base_mut().input_bindings().is_some()
                    == metadata.capabilities.input_binding_updates,
                "input-binding handler does not match its declared capability"
            );
            if let Ok(model) = component.continuous_model_mut() {
                use drasi_contracts::BootstrapAcceptance;
                let bootstrap = model.bootstrap_input().map(|input| match input {
                    crate::BootstrapInput::Quiescent(_) => BootstrapAcceptance::Quiescent,
                    crate::BootstrapInput::Bounded(_) => BootstrapAcceptance::Bounded,
                    crate::BootstrapInput::Durable(_) => BootstrapAcceptance::Durable,
                });
                anyhow::ensure!(
                    bootstrap
                        == metadata
                            .capabilities
                            .bootstrap_input()
                            .map(|(profile, _)| profile),
                    "bootstrap handler does not match its declared bootstrap input"
                );
                anyhow::ensure!(
                    model.durable_output().is_some() == metadata.capabilities.durable_output,
                    "durable output handler does not match its declared capability"
                );
            }
            let (wakeup, continuations) = match component.continuous_model_mut() {
                Ok(model) => (
                    model.wakeups().map(|wakeups| wakeups.wakeup_source()),
                    model.continuations().is_some(),
                ),
                Err(_) => (None, false),
            };
            anyhow::ensure!(
                wakeup.is_some() == metadata.capabilities.wakeups,
                "wakeup handler does not match its declared capability"
            );
            anyhow::ensure!(
                continuations == metadata.capabilities.continuations,
                "continuation handler does not match its declared capability"
            );
            if let Component::Transactional(step) = &component {
                let input = metadata
                    .ports
                    .iter()
                    .find(|p| p.direction() == PortDirection::Input)
                    .ok_or_else(|| anyhow::anyhow!("transactional component has no input port"))?;
                let output = metadata
                    .ports
                    .iter()
                    .find(|p| p.direction() == PortDirection::Output)
                    .ok_or_else(|| anyhow::anyhow!("transactional component has no output port"))?;
                anyhow::ensure!(
                    step.transaction_input_schema().descriptor() == input.schema()
                        && step.transaction_output_schema().descriptor() == output.schema(),
                    "transactional schemas differ from factory ports"
                );
            }
            let configuration = component.base().configuration()?;
            metadata.configuration.validate(&configuration)?;
            let recovery = progress
                .as_ref()
                .map(|progress| source_recovery(&component, progress))
                .transpose()?;
            let damaged = Arc::new(transport::PanicState::default());
            let input_position_policy = component
                .base()
                .input_position_policy()
                .map(|policy| {
                    crate::input_position::ExportedInputPositionPolicy::new(policy, damaged.clone())
                })
                .transpose()?;
            validate_position_policy(&component, &input_position_policy)?;
            let delivery_reaction = delivery_reaction_mode
                .map(|mode| {
                    crate::component::delivery_reaction::DeliveryReactionState::new(
                        mode,
                        &request,
                        &state.plugin.definition.schemas,
                    )
                    .map(Box::new)
                })
                .transpose()?;
            let output_reads = output_reads::capture(
                metadata,
                component.base().descriptor(),
                component.base().output_readers(),
                state.plugin.codec.clone(),
                damaged.clone(),
                state.plugin.io.clone(),
            )?;
            let source_schema = match &component {
                Component::Source(source) => source
                    .source_schema_reader()
                    .map(source_schema::SchemaState::new),
                _ => None,
            };
            let reread_check = match &component {
                Component::Source(source) => source.reread_check(),
                _ => None,
            };
            anyhow::ensure!(
                reread_check.is_some() == metadata.capabilities.reread_check,
                "re-read check does not match its declared capability"
            );
            Ok(Arc::new(Instance {
                execution_scope: execution_scope
                    .with_context(crate::telemetry::ExecutionContext::default()),
                metadata: InstanceMetadata {
                    descriptor: metadata.descriptor(request.id.clone())?,
                    capabilities: metadata.capabilities.clone(),
                    state_reads: output_reads
                        .as_ref()
                        .map(|reads| reads.state_reads(metadata))
                        .unwrap_or_default(),
                    queries: Default::default(),
                },
                component: tokio::sync::Mutex::new(component),
                factory: metadata.clone(),
                factory_state: FactoryState {
                    plugin: state.plugin.clone(),
                    index: state.index,
                },
                codec: state.plugin.codec.clone(),
                control,
                control_handler: created.control_handler,
                reread_check,
                wakeup,
                busy: AtomicBool::new(false),
                running: AtomicBool::new(false),
                bootstrapping: AtomicBool::new(false),
                administration: Arc::new(StateAdministration::new(request.clone(), configuration)),
                activation_credentials_bound: request.activation_credentials_bound,
                source_schema,
                output_reads,
                coordinator,
                damaged,
                admission,
                batching: declared.reaction_batching,
                progress,
                recovery,
                input_position_policy,
                delivery_reaction,
            }))
        };
        let instance = execution_scope.in_scope(create).map_err(Failure::from)?;
        // SAFETY: `out` is the output slot passed for this call; the ABI requires it to be
        // writable and unowned, and `write_out` refuses null.
        unsafe {
            transport::write_out(
                out,
                abi::ComponentHandle {
                    state: Box::into_raw(Box::new(instance)).cast(),
                    vtable: &COMPONENT_VTABLE,
                },
            )
        }
    })
}

pub(super) static COMPONENT_VTABLE: abi::ComponentVtable = abi::ComponentVtable {
    header: Header::new::<abi::ComponentVtable>(),
    release: Some(release_component),
    inspect: Some(inspect_component),
    configuration: Some(configuration),
    bind_control: Some(bind_control),
    begin: Some(begin),
};
pub(super) unsafe extern "C" fn release_component(state: *mut c_void) {
    transport::drop_boundary(|| {
        // SAFETY: the pointer came from `Box::into_raw` when this side handed out the state,
        // and the ABI calls release exactly once.
        let instance = unsafe { Box::from_raw(state.cast::<Arc<Instance>>()) };
        // Release fences borrowed capabilities but cannot run or acknowledge
        // asynchronous disposal. The owner must have awaited DISPOSE first.
        if instance.administration.fence_independent(true).is_err() {
            instance.damaged.quarantine();
        }
        if let Some(schema) = &instance.source_schema {
            schema.deactivate();
        }
        if let Some(reads) = &instance.output_reads {
            reads.retire();
        }
        drop(instance);
    });
}
pub(super) unsafe extern "C" fn inspect_component(state: *mut c_void) -> Reply {
    transport::reply_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let instance = unsafe { state_ref::<Arc<Instance>>(state)? };
        let mut metadata = instance.metadata.clone();
        if let Some(reads) = &instance.output_reads {
            metadata.queries = reads.query_descriptions()?;
        }
        serde_json::to_vec(&metadata)
            .map_err(anyhow::Error::from)
            .map_err(Failure::from)
    })
}
pub(super) unsafe extern "C" fn inspect_recovery(state: *mut c_void) -> Reply {
    transport::reply_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let instance = unsafe { state_ref::<Arc<Instance>>(state)? };
        let recovery = instance.recovery.as_ref().ok_or_else(|| {
            Failure::new(abi::status::UNSUPPORTED, "source progress is not bound")
        })?;
        crate::services::progress::encode(recovery).map_err(Failure::from)
    })
}
pub(super) unsafe extern "C" fn inspect_position_policy(state: *mut c_void) -> Reply {
    transport::reply_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let instance = unsafe { state_ref::<Arc<Instance>>(state)? };
        crate::input_position::encode(&crate::input_position::PositionPolicyDeclaration {
            position_policy: instance.input_position_policy.is_some(),
        })
        .map_err(Failure::from)
    })
}
pub(super) unsafe extern "C" fn input_position_policy(
    state: *mut c_void,
    out: *mut abi::position_policy::InputPositionPolicy,
) -> Status {
    transport::status_boundary(|| {
        require_output(out)?;
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let instance = unsafe { state_ref::<Arc<Instance>>(state)? };
        let policy = instance.input_position_policy.as_ref().map_or_else(
            abi::position_policy::InputPositionPolicy::null,
            crate::input_position::ExportedInputPositionPolicy::table,
        );
        // SAFETY: `out` is the output slot passed for this call; the ABI requires it to be
        // writable and unowned, and `write_out` refuses null.
        unsafe { transport::write_out(out, policy) }
    })
}
pub(super) unsafe extern "C" fn configuration(state: *mut c_void) -> Reply {
    transport::reply_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let instance = unsafe { state_ref::<Arc<Instance>>(state)? };
        if instance.damaged.is_damaged() {
            return Err(Failure::panicked());
        }
        let component = instance.component.try_lock().map_err(|_| {
            Failure::new(
                abi::status::BUSY,
                "configuration requires a data-operation boundary",
            )
        })?;
        let configuration = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            instance
                .execution_scope
                .in_scope(|| component.base().configuration().map_err(Failure::from))
        })) {
            Ok(result) => {
                if result
                    .as_ref()
                    .is_err_and(|failure| failure.code == abi::status::PANICKED)
                {
                    instance.damaged.quarantine();
                }
                result?
            }
            Err(_) => {
                instance.damaged.quarantine();
                return Err(Failure::panicked());
            }
        };
        instance
            .factory
            .configuration
            .validate(&configuration)
            .map_err(Failure::from)?;
        serde_json::to_vec(&configuration)
            .map_err(anyhow::Error::from)
            .map_err(Failure::from)
    })
}
pub(super) unsafe extern "C" fn bind_control(
    state: *mut c_void,
    control: *const abi::Control,
) -> Status {
    transport::status_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let instance = unsafe { state_ref::<Arc<Instance>>(state)? };
        if !instance.factory.capabilities.control {
            return Err(Failure::new(
                abi::status::UNSUPPORTED,
                "component has no control interface",
            ));
        }
        if instance.administration.state()?.retiring {
            return Err(Failure::closed());
        }
        // SAFETY: the arguments are the ones the ABI passed to this callback, so the callee's
        // `# Safety` contract is this callback's own.
        unsafe { instance.control.bind(control) }
    })
}
