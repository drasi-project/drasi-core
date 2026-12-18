// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Dispatch of one operation payload to the component's role.

use super::*;

pub(super) async fn execute_payload(
    instance: Arc<Instance>,
    call: Call,
    transaction: Option<RetainedTransaction>,
    output_contexts: &mut Vec<crate::telemetry::ExecutionContext>,
    acknowledged: bool,
) -> anyhow::Result<Vec<u8>> {
    use abi::operation::*;
    let code = call.code;
    if acknowledged {
        if code == STOP {
            if let Some(delivery) = &instance.delivery_reaction {
                delivery.clear()?;
            }
        }
        return Ok(Vec::new());
    }
    if code == APPLY {
        return management::execute_apply(instance, call).await;
    }
    if code == WORKER_FAILURE {
        // Observation only: independent of bootstrap coordination and data.
        let reason = instance.damaged.wait_worker_failure().await;
        return Err(Failure::failed(reason).retryable().into());
    }
    let input = &call.input;
    let contexts = &call.contexts;
    if !matches!(code, STOP | DISPOSE) {
        if let Some(coordinator) = &instance.coordinator {
            coordinator.check_active()?;
        }
    }
    if code == CONTROL {
        instance
            .control_handler
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("component has no control interface"))?
            .on_message(wire::decode(input)?, instance.control.clone())
            .await?;
        return Ok(Vec::new());
    }
    if code == REREAD_CHECK {
        let after: drasi_contracts::SourceCatchUp = wire::decode(input)?;
        let retained = instance
            .reread_check
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("component has no re-read check"))?
            .can_reread(&after)
            .await?;
        return wire::encode(&retained);
    }
    if code == WAKE_WAIT {
        instance
            .wakeup
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("component has no wake-up source"))?
            .wait()
            .await?;
        return Ok(Vec::new());
    }
    if code == WAKE_PENDING {
        return wire::encode(
            &instance
                .wakeup
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("component has no wake-up source"))?
                .has_pending()
                .await?,
        );
    }
    if matches!(code, INITIALIZE | STOP | PAUSE | DISPOSE) {
        quiesce(&instance).await?;
    }
    let mut component = instance.component.lock().await;
    if !matches!(
        code,
        INITIALIZE
            | START
            | STOP
            | DISPOSE
            | PAUSE
            | RESUME
            | BIND_INPUTS
            | BOOTSTRAP_INPUT
            | BOOTSTRAP_COMPLETE
            | BOOTSTRAP_STATUS
            | BOOTSTRAP_RESET
            | BOOTSTRAP_REBUILD
            | TRANSACT
    ) {
        anyhow::ensure!(
            instance.running.load(Ordering::Acquire),
            "component has not started"
        );
    }
    match code {
        INITIALIZE => {
            let scope = call.scope();
            let context = crate::lifecycle::InitializeContext::new(scope.clone());
            run_hook(&scope, component.base_mut().initialize(&context)).await?;
            instance.administration.state()?.initialization = Initialization::Complete;
            instance.administration.activate_independent()?;
        }
        START => {
            if let Some(delivery) = &instance.delivery_reaction {
                delivery.check_ready()?;
            }
            instance.administration.activate_independent()?;
            if let Some(progress) = &instance.progress {
                anyhow::ensure!(
                    Some(source_recovery(&component, progress)?) == instance.recovery,
                    "source changed its negotiated recovery contract"
                );
            }
            validate_position_policy(&component, &instance.input_position_policy)?;
            if let Some(coordinator) = &instance.coordinator {
                coordinator.starting()?;
            }
            let scope = call.scope();
            let credentials = call
                .context
                .as_ref()
                .and_then(|context| context.credentials.clone());
            let fresh_start = call
                .context
                .as_ref()
                .and_then(|context| context.fresh_start);
            let mut context = crate::lifecycle::StartContext::new(scope.clone(), credentials)
                .with_fresh_start(fresh_start)
                .with_unconnected_inputs(
                    call.context.as_ref().is_some_and(|c| c.unconnected_inputs),
                )
                .with_state_subscribers(call.context.as_ref().is_some_and(|c| c.state_subscribers))
                .with_output_sequence_floors(
                    call.context
                        .as_ref()
                        .map(|context| context.output_sequence_floors.clone())
                        .unwrap_or_default(),
                )
                .with_output_incarnations(
                    call.context
                        .as_ref()
                        .map(|context| context.output_incarnations.clone())
                        .unwrap_or_default(),
                );
            // Workers of an earlier activation were joined by its STOP.
            instance.damaged.clear_worker_failure();
            let started = run_hook(&scope, component.base_mut().start(&mut context)).await;
            drop(context);
            if instance.activation_credentials_bound {
                started.map_err(|error| {
                    // Only a credential-free reason survives redaction.
                    let unsupported = error
                        .chain()
                        .find_map(|cause| {
                            cause
                                .downcast_ref::<crate::providers::identity::UnsupportedCredentials>(
                                )
                        })
                        .copied();
                    let redacted = match unsupported {
                        Some(unsupported) => {
                            anyhow::anyhow!("activation with credentials failed: {unsupported}")
                        }
                        None => anyhow::anyhow!("activation with credentials failed"),
                    };
                    match error.downcast::<crate::lifecycle::LifecycleError>() {
                        Ok(error) => anyhow::Error::from(crate::lifecycle::LifecycleError::new(
                            error.kind(),
                            redacted,
                        )),
                        Err(_) => redacted,
                    }
                })?;
            } else {
                started?;
            }
            let bootstrapping = instance.factory.capabilities.provider_bootstrap().is_some();
            if let Some(progress) = &instance.progress {
                anyhow::ensure!(
                    Some(source_recovery(&component, progress)?) == instance.recovery,
                    "source changed its recovery contract during activation"
                );
            }
            validate_position_policy(&component, &instance.input_position_policy)?;
            if let Some(schema) = &instance.source_schema {
                schema.activate()?;
            }
            if let Some(reads) = instance.output_reads.as_ref().filter(|_| !bootstrapping) {
                reads.activate()?;
            }
            {
                let mut state = instance.administration.state()?;
                state.activation = Activation::Started;
                state.processing = Processing::Running;
            }
            instance
                .bootstrapping
                .store(bootstrapping, Ordering::Release);
            instance.running.store(!bootstrapping, Ordering::Release);
        }
        STOP => {
            instance.running.store(false, Ordering::Release);
            instance.bootstrapping.store(false, Ordering::Release);
            if let Some(coordinator) = &instance.coordinator {
                coordinator.stopping();
            }
            let stop_hook_complete = instance.administration.state()?.stop_hook_complete;
            if !stop_hook_complete {
                let scope = call.scope();
                let mode = call
                    .context
                    .as_ref()
                    .and_then(|context| context.stop_mode)
                    .context("validated stop mode")?;
                let context = crate::lifecycle::StopContext::new(scope.clone(), mode);
                run_hook(&scope, component.base_mut().stop(&context)).await?;
                instance.administration.state()?.stop_hook_complete = true;
            }
            if let Some(delivery) = &instance.delivery_reaction {
                delivery.clear()?;
            }
            if let Some(coordinator) = &instance.coordinator {
                coordinator.stopped();
            }
            if let Some(reads) = &instance.output_reads {
                reads.retain_recovery()?;
            }
            let mut state = instance.administration.state()?;
            state.activation = Activation::Stopped;
            state.processing = Processing::Running;
        }
        DISPOSE => {
            if let Some(delivery) = &instance.delivery_reaction {
                delivery.clear()?;
            }
            let scope = call.scope();
            let request = call
                .context
                .as_ref()
                .and_then(|context| context.dispose)
                .context("validated dispose request")?;
            let credentials = call
                .context
                .as_ref()
                .and_then(|context| context.credentials.clone());
            let context = crate::lifecycle::DisposeContext::new(
                scope.clone(),
                request.reason,
                request.intent,
                request.attempt,
            )?
            .with_credentials(credentials);
            run_hook(&scope, component.base_mut().dispose(&context)).await?;
            instance.administration.state()?.disposed = true;
        }
        PAUSE => {
            let scope = call.scope();
            let context = crate::lifecycle::PauseContext::new(scope.clone());
            run_hook(&scope, component.base_mut().pause(&context)).await?;
            instance.administration.state()?.processing = Processing::Paused;
            instance.administration.activate_independent()?;
        }
        RESUME => {
            let scope = call.scope();
            let context = crate::lifecycle::ResumeContext::new(scope.clone());
            run_hook(&scope, component.base_mut().resume(&context)).await?;
            if let Some(schema) = &instance.source_schema {
                schema.activate()?;
            }
            if let Some(reads) = &instance.output_reads {
                reads.resume()?;
            }
            instance.administration.activate_independent()?;
            instance.administration.state()?.processing = Processing::Running;
        }
        BIND_INPUTS => {
            let bindings: Vec<drasi_contracts::InputBinding> = wire::decode(input)?;
            for binding in &bindings {
                anyhow::ensure!(
                    instance.metadata.descriptor.ports().iter().any(|port| {
                        port.direction() == PortDirection::Input && port.id() == &binding.input_port
                    }),
                    "input-binding update names an undeclared input port"
                );
            }
            component
                .base_mut()
                .input_bindings()
                .ok_or_else(|| anyhow::anyhow!("component does not declare input-binding updates"))?
                .bind_inputs(&bindings)
                .await?;
        }
        BOOTSTRAP_INPUT => {
            anyhow::ensure!(
                instance.bootstrapping.load(Ordering::Acquire),
                "continuous model is not initializing"
            );
            let input = wire::decode::<wire::Envelope>(input)?.into_input(&instance.codec)?;
            anyhow::ensure!(
                instance.factory.capabilities.provider_bootstrap() == Some(&input.port),
                "bootstrap envelope targets an undeclared initialization input"
            );
            wire::check_port(
                &instance.metadata.descriptor,
                &input.port,
                &input.envelope,
                PortDirection::Input,
            )?;
            bootstrap_input(&mut component)?.bootstrap(input).await?;
        }
        BOOTSTRAP_COMPLETE => {
            anyhow::ensure!(
                instance.bootstrapping.load(Ordering::Acquire),
                "continuous model is not awaiting bootstrap completion"
            );
            let completion = if instance.factory.capabilities.quiescent_bootstrap.is_none() {
                drasi_contracts::BootstrapCompletion::try_from(wire::decode::<
                    crate::bootstrap::Completed,
                >(input)?)?
            } else {
                anyhow::ensure!(
                    input.is_empty(),
                    "quiescent bootstrap has no completion payload"
                );
                drasi_contracts::BootstrapCompletion::default()
            };
            bootstrap_input(&mut component)?
                .bootstrap_completed(completion)
                .await?;
            instance.bootstrapping.store(false, Ordering::Release);
            instance.running.store(true, Ordering::Release);
            if let Some(reads) = &instance.output_reads {
                reads.activate()?;
            }
        }
        BOOTSTRAP_STATUS => {
            anyhow::ensure!(
                input.is_empty() && !instance.running.load(Ordering::Acquire),
                "continuous model cannot inspect bootstrap requirements while running"
            );
            return wire::encode(&bootstrap_input(&mut component)?.bootstrap_status()?);
        }
        BOOTSTRAP_REBUILD => {
            anyhow::ensure!(
                instance.bootstrapping.load(Ordering::Acquire),
                "continuous model is not initializing"
            );
            let crate::BootstrapInput::Durable(handler) = bootstrap_input(&mut component)? else {
                anyhow::bail!("a rebuild requires a durable bootstrap input");
            };
            return wire::encode(&handler.begin_rebuild(wire::decode(input)?)?);
        }
        BOOTSTRAP_RESET => {
            anyhow::ensure!(
                input.is_empty() && instance.bootstrapping.load(Ordering::Acquire),
                "continuous model is not initializing"
            );
            match bootstrap_input(&mut component)? {
                crate::BootstrapInput::Durable(input) => input.reset_bootstrap().await?,
                crate::BootstrapInput::Quiescent(_) | crate::BootstrapInput::Bounded(_) => {
                    anyhow::bail!("a volatile bootstrap input cannot be reset in-place")
                }
            }
        }
        DELIVERY_RESUME => {
            anyhow::ensure!(input.is_empty(), "delivery resumption takes no payload");
            durable_output(&mut component)?.resume_delivery()?;
        }
        NEXT => {
            let Component::Source(source) = &mut *component else {
                anyhow::bail!("operation {code} does not apply to the component's role")
            };
            let output = source.next().await?;
            if let Some(coordinator) = &instance.coordinator {
                coordinator.check_active()?;
            }
            if let Some(output) = &output {
                wire::check_port(
                    &instance.metadata.descriptor,
                    &output.port,
                    &output.envelope,
                    PortDirection::Output,
                )?;
            }
            if contexts.is_some()
                || output
                    .as_ref()
                    .is_some_and(|output| !output.execution_context.is_empty())
            {
                *output_contexts = output
                    .iter()
                    .map(|output| output.execution_context.clone())
                    .collect();
            }
            return wire::encode(
                &output
                    .as_ref()
                    .map(|output| wire::Envelope::output(output, &instance.codec))
                    .transpose()?,
            );
        }
        TRANSFORM | CONTINUE | ON_WAKEUP => {
            let model = component.continuous_model_mut()?;
            let outputs = match code {
                TRANSFORM => {
                    let mut input =
                        wire::decode::<wire::Envelope>(input)?.into_input(&instance.codec)?;
                    input.execution_context =
                        crate::transport::telemetry::input_context(contexts.as_ref(), 0, 1)?;
                    wire::check_port(
                        &instance.metadata.descriptor,
                        &input.port,
                        &input.envelope,
                        PortDirection::Input,
                    )?;
                    model.transform(input).await?
                }
                CONTINUE => {
                    model
                        .continuations()
                        .context("continuous model declares no continuations")?
                        .continue_transform()
                        .await?
                }
                _ => {
                    model
                        .wakeups()
                        .context("continuous model declares no wakeups")?
                        .on_wakeup()
                        .await?
                }
            };
            let pending = model
                .continuations()
                .is_some_and(|continuations| continuations.has_pending_emissions());
            for output in &outputs {
                wire::check_port(
                    &instance.metadata.descriptor,
                    &output.port,
                    &output.envelope,
                    PortDirection::Output,
                )?;
            }
            if contexts.is_some()
                || outputs
                    .iter()
                    .any(|output| !output.execution_context.is_empty())
            {
                *output_contexts = outputs
                    .iter()
                    .map(|output| output.execution_context.clone())
                    .collect();
            }
            let query_observation = if instance.factory.capabilities.query_observations {
                let port = &instance.factory.capabilities.output_queries[0];
                if outputs.iter().any(|output| &output.port == port) {
                    let reader = instance
                        .output_reads
                        .as_ref()
                        .context("missing query observation binding")?
                        .readers
                        .ports()
                        .get(port)
                        .and_then(|output| output.query())
                        .context("missing query observation reader")?;
                    let observation = reader.query_observation().await?;
                    observation.validate(
                        instance.metadata.descriptor.id(),
                        &instance
                            .output_reads
                            .as_ref()
                            .context("missing query observation binding")?
                            .query_description(port)?,
                    )?;
                    Some(crate::output_reads::WireQueryObservation::new(
                        &observation,
                    )?)
                } else {
                    None
                }
            } else {
                None
            };
            return wire::encode(&wire::OutputBatch {
                outputs: outputs
                    .iter()
                    .map(|output| wire::Envelope::output(output, &instance.codec))
                    .collect::<anyhow::Result<_>>()?,
                pending,
                query_observation,
            });
        }
        DELIVERY_COMPLETED => {
            let outputs: Vec<wire::Envelope> = wire::decode(input)?;
            if let Some(contexts) = contexts {
                contexts.require_inputs(outputs.len())?;
            }
            let total = outputs.len();
            let outputs = outputs
                .into_iter()
                .enumerate()
                .map(|(index, output)| {
                    Ok(output.into_output(&instance.codec)?.with_execution_context(
                        crate::transport::telemetry::input_context(
                            contexts.as_ref(),
                            index,
                            total,
                        )?,
                    ))
                })
                .collect::<anyhow::Result<Vec<_>>>()?;
            for output in &outputs {
                wire::check_port(
                    &instance.metadata.descriptor,
                    &output.port,
                    &output.envelope,
                    PortDirection::Output,
                )?;
            }
            if instance.factory.capabilities.durable_output {
                durable_output(&mut component)?
                    .delivery_completed(&outputs)
                    .await?;
            } else {
                component
                    .continuous_model_mut()?
                    .delivery_completed(&outputs)
                    .await?;
            }
        }
        HANDLE_BATCH => {
            let Component::Reaction(reaction) = &mut *component else {
                anyhow::bail!("batching requires a plain reaction");
            };
            let batch: Vec<wire::Envelope> = wire::decode(input)?;
            anyhow::ensure!(batch.len() <= 1024, "reaction batch input limit exceeded");
            if let Some(contexts) = contexts {
                contexts.require_inputs(batch.len())?;
            }
            let total = batch.len();
            let inputs = batch
                .into_iter()
                .enumerate()
                .map(|(index, input)| {
                    Ok(input.into_input(&instance.codec)?.with_execution_context(
                        crate::transport::telemetry::input_context(
                            contexts.as_ref(),
                            index,
                            total,
                        )?,
                    ))
                })
                .collect::<anyhow::Result<Vec<_>>>()?;
            let handler = reaction
                .batching()
                .context("reaction declares no host-owned batching")?;
            let policy = handler
                .policy()?
                .ok_or_else(|| anyhow::anyhow!("reaction batching is disabled"))?;
            policy.validate_inputs(&inputs)?;
            for input in &inputs {
                wire::check_port(
                    &instance.metadata.descriptor,
                    &input.port,
                    &input.envelope,
                    PortDirection::Input,
                )?;
            }
            handler.handle_batch(inputs).await?;
        }
        HANDLE | SNAPSHOT => {
            let Component::Reaction(reaction) = &mut *component else {
                anyhow::bail!(
                    "delivery-reaction operations require their negotiated delivery service"
                );
            };
            let input = wire::decode::<wire::Envelope>(input)?
                .into_input(&instance.codec)?
                .with_execution_context(crate::transport::telemetry::input_context(
                    contexts.as_ref(),
                    0,
                    1,
                )?);
            wire::check_port(
                &instance.metadata.descriptor,
                &input.port,
                &input.envelope,
                PortDirection::Input,
            )?;
            if code == SNAPSHOT {
                let port = input.port.clone();
                anyhow::ensure!(
                    instance
                        .factory
                        .capabilities
                        .snapshot_inputs
                        .contains(&port),
                    "reaction input {port} has no registered snapshot capability"
                );
                let Some(subscriber) = reaction.snapshot_reader(&port) else {
                    anyhow::bail!("reaction input {port} does not support snapshot replacement");
                };
                subscriber.replace_snapshot(input).await?;
            } else {
                reaction.handle(input).await?;
            }
        }
        SNAPSHOT_COMPLETE => {
            let Component::Reaction(reaction) = &mut *component else {
                anyhow::bail!(
                    "delivery-reaction operations require their negotiated delivery service"
                );
            };
            let port = drasi_contracts::PortId::try_new(wire::decode::<String>(input)?)?;
            anyhow::ensure!(
                instance
                    .factory
                    .capabilities
                    .snapshot_inputs
                    .contains(&port),
                "reaction input {port} has no registered snapshot capability"
            );
            let Some(subscriber) = reaction.snapshot_reader(&port) else {
                anyhow::bail!("reaction input {port} does not support snapshot replacement");
            };
            subscriber.complete_starting_state(&port).await?;
        }
        RUN => {
            let Component::Service(service) = &mut *component else {
                anyhow::bail!("operation {code} does not apply to the component's role")
            };
            service.run().await?;
        }
        TRANSACT => {
            let Component::Transactional(step) = &*component else {
                anyhow::bail!("operation {code} does not apply to the component's role")
            };
            let input = instance.codec.decode(input)?;
            anyhow::ensure!(
                input.changes().schema() == step.transaction_input_schema().descriptor(),
                "transaction input schema mismatch"
            );
            let context = HostTransactionContext::new(
                instance.metadata.descriptor.id(),
                transaction
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("transactional step has no transaction"))?,
                &instance.codec,
            );
            let output = step.transform_in_transaction(input, &context).await?;
            anyhow::ensure!(
                output.changes().schema() == step.transaction_output_schema().descriptor(),
                "transaction output schema mismatch"
            );
            return Ok(instance.codec.encode(&output)?);
        }
        _ => anyhow::bail!("unsupported operation"),
    }
    Ok(Vec::new())
}

pub(super) fn bootstrap_input(
    component: &mut Component,
) -> anyhow::Result<crate::BootstrapInput<'_>> {
    component
        .continuous_model_mut()?
        .bootstrap_input()
        .ok_or_else(|| {
            anyhow::anyhow!("continuous model does not declare provider-driven bootstrap")
        })
}

pub(super) fn durable_output(
    component: &mut Component,
) -> anyhow::Result<&mut dyn crate::PluginDurableOutput> {
    component
        .continuous_model_mut()?
        .durable_output()
        .ok_or_else(|| anyhow::anyhow!("continuous model does not declare durable output"))
}
