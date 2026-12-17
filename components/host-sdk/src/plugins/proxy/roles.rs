// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Source, continuous model, reaction, snapshot reader and service roles of a plugin component.

use super::*;

#[async_trait]
impl Source for PluginComponentProxy {
    fn recovery_progress(&self) -> Option<Arc<QuerySourceProgress>> {
        self.bindings
            .progress
            .as_ref()
            .map(|progress| progress.owner.clone())
    }
    fn admission(&self) -> Option<Arc<SourceAdmission>> {
        self.bindings
            .admission
            .as_ref()
            .map(|(admission, _)| admission.clone())
    }
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        if let Some(relay) = self.bootstrap_relay.clone() {
            if !self.live_hold_decided {
                if relay.relays_sessions() && self.fresh_start(true).await? == Some(true) {
                    relay.hold_live();
                }
                self.live_hold_decided = true;
            }
            relay.live_released().await;
        }
        let reply = self.inner.call(abi::operation::NEXT, &[]).await?;
        let output: Option<wire::Envelope<'_>> = wire::decode(&reply)?;
        reply.check_contexts(usize::from(output.is_some()))?;
        let output = output
            .map(|output| {
                Ok::<_, anyhow::Error>(
                    output
                        .into_output(&self.codec)?
                        .with_execution_context(reply.context(0, 1)?),
                )
            })
            .transpose()?;
        if let Some(output) = &output {
            wire::check_port(
                &self.descriptor,
                &output.port,
                &output.envelope,
                PortDirection::Output,
            )?;
        }
        Ok(output)
    }
}
#[async_trait]
impl ContinuousModel for PluginComponentProxy {
    fn processing_context(&self) -> Option<ExecutionContext> {
        self.telemetry_binding
            .as_ref()
            .and_then(|binding| binding.processing_context())
    }

    fn observes_input(&self, input: &InputEnvelope) -> bool {
        self.telemetry_binding
            .as_ref()
            .is_some_and(|binding| binding.query_observations_active())
            && GraphChangeCodec::is_futures_due(&input.envelope)
    }

    async fn bind_output_destinations(
        &mut self,
        bindings: &drasi_lib::graph::OutputBindings,
    ) -> anyhow::Result<()> {
        match &mut self.processing {
            Some(processing) => processing.bind_outputs(bindings).await?,
            None => {
                anyhow::ensure!(
                    bindings.destinations().is_empty(),
                    "continuous model does not track durable output destinations"
                );
            }
        }
        if self.metadata.capabilities.durable_output {
            let call = self
                .processing
                .as_ref()
                .context("durable processing")?
                .progress_call()?;
            self.inner
                .unit(abi::operation::DELIVERY_RESUME, &[])
                .await?;
            self.pending = true;
            if let Some(call) = call {
                call.complete();
            }
        }
        Ok(())
    }
    async fn transform(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        let progress_call = self.begin_processing()?;
        let scope = drasi_lib::observability::ExecutionScope::for_input(&input.execution_context);
        let bytes = self.input(&input)?;
        let outputs = scope
            .scope(self.outputs(
                abi::operation::TRANSFORM,
                &bytes,
                &[input.execution_context],
            ))
            .await?;
        if let Some(call) = progress_call {
            call.complete();
        }
        Ok(outputs)
    }
    async fn delivery_completed(&mut self, outputs: &[OutputEnvelope]) -> anyhow::Result<()> {
        let progress_call = self.begin_processing()?;
        let contexts = outputs
            .iter()
            .map(|output| output.execution_context.clone())
            .collect::<Vec<_>>();
        let outputs = outputs
            .iter()
            .map(|output| wire::Envelope::output(output, &self.codec))
            .collect::<anyhow::Result<Vec<_>>>()?;
        self.inner
            .unit_inputs(
                abi::operation::DELIVERY_COMPLETED,
                &wire::encode(&outputs)?,
                &contexts,
            )
            .await?;
        if let Some(call) = progress_call {
            call.complete();
        }
        Ok(())
    }
    fn has_pending_emissions(&self) -> bool {
        self.pending || !self.bootstrap_replay.is_empty() || self.test_clock.draining
    }
    async fn continue_transform(&mut self) -> anyhow::Result<Vec<OutputEnvelope>> {
        if !self.pending {
            if let Some(input) = self.bootstrap_replay.front().cloned() {
                let outputs = self.transform(input).await?;
                self.bootstrap_replay.pop_front();
                return Ok(outputs);
            }
        }
        let progress_call = self.begin_processing()?;
        let outputs = self.outputs(abi::operation::CONTINUE, &[], &[]).await?;
        self.finish_drain(&outputs).await?;
        if let Some(call) = progress_call {
            call.complete();
        }
        Ok(outputs)
    }
    fn wakeup_source(&self) -> Option<Arc<dyn WakeupSource>> {
        // A controlled continuous model wakes only for its control's drains;
        // a declared query without a control takes its due work from its
        // scheduled source instead.
        let controlled = self.test_clock.clock.is_some()
            || self
                .query_construction
                .as_ref()
                .is_some_and(|binding| binding.construction.scheduling.is_some());
        if controlled {
            return self
                .test_clock
                .session
                .as_ref()
                .and_then(drasi_lib::graph::TestClockSession::wakeup_source);
        }
        self.metadata
            .capabilities
            .wakeups
            .then(|| Arc::new(PluginWakeup(self.inner.clone())) as Arc<dyn WakeupSource>)
    }
    async fn on_wakeup(&mut self) -> anyhow::Result<Vec<OutputEnvelope>> {
        if !self.pending && self.bootstrap_replay.is_empty() {
            if let Some(session) = &mut self.test_clock.session {
                if !session.begin() {
                    return Ok(Vec::new());
                }
                self.test_clock.draining = true;
            }
        }
        let progress_call = self.begin_processing()?;
        let outputs = self.outputs(abi::operation::ON_WAKEUP, &[], &[]).await?;
        self.finish_drain(&outputs).await?;
        if let Some(call) = progress_call {
            call.complete();
        }
        Ok(outputs)
    }
}
#[async_trait]
impl Reaction for PluginComponentProxy {
    fn batching(&self) -> anyhow::Result<Option<ReactionBatching>> {
        let Some(extension) = &self.batching else {
            return Ok(None);
        };
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        let bytes = unsafe {
            take_reply(extension.policy.context(
                "plugin callback table lacks an entry it was validated to have",
            )?(self.inner.state()))
            .map_err(operation_failure)?
        };
        let mut policy: Option<ReactionBatching> = wire::decode(&bytes)?;
        if let Some(policy) = &mut policy {
            policy.validate()?;
            if self.inner.context_enabled || !ExecutionContext::current().is_empty() {
                policy.max_bytes = policy
                    .max_bytes
                    .min(abi::MAX_MESSAGE_BYTES - telemetry_transport::CONTEXT_FRAME_OVERHEAD);
            }
        }
        Ok(policy)
    }
    async fn handle_batch(&mut self, inputs: Vec<InputEnvelope>) -> anyhow::Result<()> {
        let policy = self
            .batching()?
            .ok_or_else(|| anyhow::anyhow!("batching is disabled"))?;
        policy.validate_inputs(&inputs)?;
        let mut kept = Vec::with_capacity(inputs.len());
        for input in inputs {
            if !self.covered(&input)? {
                kept.push(input);
            }
        }
        let contexts = kept
            .iter()
            .map(|input| input.execution_context.clone())
            .collect::<Vec<_>>();
        let batch = kept
            .iter()
            .map(|input| {
                wire::check_port(
                    &self.descriptor,
                    &input.port,
                    &input.envelope,
                    PortDirection::Input,
                )?;
                wire::Envelope::input(input, &self.codec)
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        if batch.is_empty() {
            return Ok(());
        }
        self.inner
            .unit_inputs(
                abi::operation::HANDLE_BATCH,
                &wire::encode(&batch)?,
                &contexts,
            )
            .await
            .map_err(delivery_cause)
    }
    /// Exposed only for the input ports the factory metadata lists, which the
    /// plugin validated against its actual handlers at construction.
    fn snapshot_reader(&mut self, port: &PortId) -> Option<&mut dyn SnapshotReader> {
        if self.metadata.capabilities.snapshot_inputs.contains(port) {
            Some(self)
        } else {
            None
        }
    }
    // INVARIANT: reaction role
    #[allow(clippy::expect_used)]
    fn completion(&self) -> ReactionCompletion {
        self.metadata.completion.expect("reaction role")
    }
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        if self.covered(&input)? {
            return Ok(());
        }
        let scope = drasi_lib::observability::ExecutionScope::for_input(&input.execution_context);
        scope
            .scope(self.inner.unit_inputs(
                abi::operation::HANDLE,
                &self.input(&input)?,
                &[input.execution_context],
            ))
            .await
            .map_err(delivery_cause)
    }
}

/// A delivery that failed because the activation is closed or broke
/// the protocol cannot succeed by delivering the same input again, so it is
/// marked terminal for the activation; the graph fails the node instead of
/// retrying it.
pub(super) fn delivery_cause(error: anyhow::Error) -> anyhow::Error {
    let closed = error.chain().any(|cause| {
        cause.downcast_ref::<Failure>().is_some_and(|failure| {
            matches!(failure.code, abi::status::CLOSED | abi::status::PROTOCOL)
        })
    });
    if closed {
        LifecycleError::terminal(error).into()
    } else {
        error
    }
}
#[async_trait]
impl SnapshotReader for PluginComponentProxy {
    async fn replace_snapshot(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.metadata
                .capabilities
                .snapshot_inputs
                .contains(&input.port),
            "reaction input {} does not support snapshot replacement",
            input.port
        );
        self.inner
            .unit_inputs(
                abi::operation::SNAPSHOT,
                &self.input(&input)?,
                &[input.execution_context],
            )
            .await
    }

    async fn complete_starting_state(&mut self, port: &PortId) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.metadata.capabilities.snapshot_inputs.contains(port),
            "reaction input {port} does not support snapshot replacement"
        );
        self.inner
            .unit(
                abi::operation::SNAPSHOT_COMPLETE,
                &wire::encode(&port.as_str())?,
            )
            .await
    }
}
#[async_trait]
impl Service for PluginComponentProxy {
    async fn run(&mut self) -> anyhow::Result<()> {
        self.inner.unit(abi::operation::RUN, &[]).await
    }
}
/// Waits on the plugin's independent WORKER_FAILURE operation while the graph
/// processes the component.
pub(in crate::plugins) struct PluginWorkerFailures(pub(super) Arc<RemoteComponent>);
#[async_trait]
impl WorkerFailures for PluginWorkerFailures {
    async fn wait(&self) -> anyhow::Error {
        match self.0.unit(abi::operation::WORKER_FAILURE, &[]).await {
            Err(error) if !no_worker_failure(&error) => error,
            // No activation (CLOSED), an ended wait or an unexpected success
            // reports nothing; the next processing operation waits again.
            _ => std::future::pending().await,
        }
    }
}
pub(super) fn no_worker_failure(error: &anyhow::Error) -> bool {
    error
        .chain()
        .find_map(|cause| cause.downcast_ref::<Failure>())
        .is_some_and(|failure| {
            matches!(
                failure.code,
                abi::status::CLOSED | abi::status::CANCELLED | abi::status::UNSUPPORTED
            )
        })
}
pub(super) struct PluginWakeup(Arc<RemoteComponent>);
#[async_trait]
impl WakeupSource for PluginWakeup {
    async fn wait(&self) -> anyhow::Result<()> {
        self.0.unit(abi::operation::WAKE_WAIT, &[]).await
    }
    async fn has_pending(&self) -> anyhow::Result<bool> {
        wire::decode(&self.0.call(abi::operation::WAKE_PENDING, &[]).await?)
    }
}
