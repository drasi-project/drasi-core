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

//! `CheckpointedReaction`: a reaction that commits its delivery progress with each handled input.

use super::*;

/// Native handling checkpoint adapter. Acceptance-only reactions are rejected.
pub struct CheckpointedReaction {
    pub(super) inner: Box<dyn EnvelopeReaction>,
    pub(super) progress: Arc<dyn DeliveryProgressStore>,
    pub(super) accept_skipped_resets: bool,
    pub(super) checkpoint_failure: ConsumerRecoveryPolicy,
    /// The latest handled checkpoint whose write failed under `AutoSkipGap`.
    pub(super) uncommitted: Option<ConsumerCheckpoint>,
}

impl CheckpointedReaction {
    pub fn new(
        inner: Box<dyn EnvelopeReaction>,
        progress: Arc<dyn DeliveryProgressStore>,
    ) -> anyhow::Result<Self> {
        if inner.completion() != ReactionCompletion::Handled {
            anyhow::bail!("handled checkpoints cannot wrap an acceptance-only reaction");
        }
        anyhow::ensure!(
            inner.recovery_contract().delivery.is_none(),
            "checkpointed reaction cannot forward retirement proof that excludes its progress store"
        );
        Ok(Self {
            inner,
            progress,
            accept_skipped_resets: false,
            checkpoint_failure: ConsumerRecoveryPolicy::Strict,
            uncommitted: None,
        })
    }

    /// What a failed checkpoint write after successful handling does.
    /// `Strict` and `AutoReset` report the failure, so the delivery is
    /// retried (and the effect may repeat). `AutoSkipGap` keeps delivering:
    /// the handled input is acknowledged, later checkpoints advance past it,
    /// and after a restart before the next successful write the inputs since
    /// the last stored checkpoint are delivered again.
    pub fn checkpoint_failure_policy(mut self, policy: ConsumerRecoveryPolicy) -> Self {
        self.checkpoint_failure = policy;
        self
    }

    /// Accept explicit progress-only AutoSkipGap decisions, including their
    /// expected prior cursor. This never permits arbitrary live discontinuities.
    pub fn allow_skipped_resets(mut self) -> Self {
        self.accept_skipped_resets = true;
        self
    }
}

#[async_trait]
impl Component for CheckpointedReaction {
    fn description(&self) -> crate::graph::ComponentDescription {
        crate::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        self.inner.descriptor()
    }
    fn recovery_contract(&self) -> crate::graph::ComponentRecovery {
        self.inner.recovery_contract()
    }
    fn query_api(&self) -> Option<Arc<crate::graph::QueryApi>> {
        self.inner.query_api()
    }
    fn source_schema_reader(&self) -> Option<Arc<dyn crate::graph::SourceSchemaReader>> {
        self.inner.source_schema_reader()
    }
    fn output_readers(&self) -> crate::graph::OutputReaders {
        self.inner.output_readers()
    }
    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::json!({
            "inner": self.inner.configuration()?,
            "accept_skipped_resets": self.accept_skipped_resets,
            "continue_after_checkpoint_failure":
                self.checkpoint_failure == ConsumerRecoveryPolicy::AutoSkipGap,
        }))
    }
    fn binds_inputs(&self) -> bool {
        self.inner.binds_inputs()
    }
    async fn bind_inputs(&mut self, bindings: &[crate::graph::InputBinding]) -> anyhow::Result<()> {
        self.inner.bind_inputs(bindings).await
    }
    fn bind_control(&mut self, control: crate::graph::ComponentControl) {
        self.inner.bind_control(control);
    }
    fn bind_bootstrap(&mut self, ports: crate::graph::BootstrapPorts) {
        self.inner.bind_bootstrap(ports);
    }
    fn control_handler(&self) -> Option<Arc<dyn crate::graph::ControlHandler>> {
        self.inner.control_handler()
    }
    fn requires_readiness_confirmation(&self) -> bool {
        self.inner.requires_readiness_confirmation()
    }
    async fn initialize(
        &mut self,
        context: &crate::graph::InitializeContext,
    ) -> anyhow::Result<()> {
        self.inner.initialize(context).await
    }
    async fn start(&mut self, context: &crate::graph::StartContext) -> anyhow::Result<()> {
        self.inner.start(context).await
    }
    async fn pause(&mut self, context: &crate::graph::PauseContext) -> anyhow::Result<()> {
        self.inner.pause(context).await
    }
    async fn resume(&mut self, context: &crate::graph::ResumeContext) -> anyhow::Result<()> {
        self.inner.resume(context).await
    }
    async fn stop(&mut self, context: &crate::graph::StopContext) -> anyhow::Result<()> {
        self.inner.stop(context).await
    }
    /// Erasure removes the progress store's scoped records first, so a retried
    /// disposal repeats an idempotent deletion before the inner reaction's.
    async fn dispose(&mut self, context: &crate::graph::DisposeContext) -> anyhow::Result<()> {
        if context.erases_owned_state() {
            self.progress.erase().await?;
        }
        self.inner.dispose(context).await
    }
    fn management(&self) -> Option<&dyn crate::graph::ComponentManagement> {
        self.inner.management()?;
        Some(self)
    }
    fn management_mut(&mut self) -> Option<&mut dyn crate::graph::ComponentManagement> {
        self.inner.management_mut()?;
        Some(self)
    }
}

#[async_trait]
impl crate::graph::ComponentManagement for CheckpointedReaction {
    fn assess(
        &self,
        current: &crate::graph::ComponentSpecification,
        proposed: &crate::graph::ComponentSpecification,
    ) -> anyhow::Result<Option<crate::graph::Assessment>> {
        self.inner
            .management()
            .ok_or_else(|| anyhow::anyhow!("inner reaction no longer exposes management"))?
            .assess(current, proposed)
    }
    async fn apply(
        &mut self,
        context: &crate::graph::ApplyContext,
        update: crate::graph::ComponentUpdateContext,
    ) -> Result<(), crate::graph::ApplyError> {
        self.inner
            .management_mut()
            .ok_or_else(|| crate::graph::ApplyError::Refused {
                now_requires: Some(crate::graph::UpdateBoundary::Replace),
                reason: "inner reaction no longer exposes management".into(),
            })?
            .apply(context, update)
            .await?;
        if self.inner.recovery_contract().delivery.is_some() {
            return Err(crate::graph::ApplyError::Damaged(anyhow::anyhow!(
                "checkpointed reaction cannot forward retirement proof that excludes its progress store"
            )));
        }
        Ok(())
    }
}

#[async_trait]
impl EnvelopeReaction for CheckpointedReaction {
    fn batching(&self) -> anyhow::Result<Option<crate::graph::ReactionBatching>> {
        self.inner.batching()
    }
    async fn handle_batch(&mut self, inputs: Vec<InputEnvelope>) -> anyhow::Result<()> {
        let limits = self
            .batching()?
            .ok_or_else(|| anyhow::anyhow!("inner reaction does not support batching"))?;
        limits.validate_inputs(&inputs)?;
        for input in inputs {
            self.handle(input).await?;
        }
        Ok(())
    }
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    /// Exposed only where the inner reaction supports snapshots on `port`; the
    /// wrapper itself runs the checkpointed replacement workflow.
    fn snapshot_consumer(&mut self, port: &PortId) -> Option<&mut dyn SnapshotConsumer> {
        if self.inner.snapshot_consumer(port).is_some() {
            Some(self)
        } else {
            None
        }
    }
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        let query = QueryChangeCodec::metadata(&input.envelope)?.query_id;
        let sequence = QueryChangeCodec::query_sequence(&input.envelope)?;
        let generation = QueryChangeCodec::query_generation(&input.envelope)?;
        let checkpoint = ConsumerCheckpoint {
            sequence,
            generation,
            identity: QueryRecoveryIdentity::from_envelope(&input.envelope)?,
        };
        checkpoint.validate(&query)?;
        let decision = ConsumerRecoveryDecision::from_envelope(&input.envelope)?;
        let snapshot = QueryChangeCodec::is_snapshot(&input.envelope);
        let progress_only = QueryChangeCodec::is_progress_only(&input.envelope);
        match &decision {
            Some(decision) => {
                if let Some(previous) = &decision.previous {
                    previous.validate(&query)?;
                }
                match decision.action {
                    ConsumerRecoveryAction::ReplaceSnapshot if snapshot && !progress_only => {}
                    ConsumerRecoveryAction::Skip
                        if progress_only
                            && !snapshot
                            && input.envelope.changes().operations().is_empty() =>
                    {
                        if !self.accept_skipped_resets {
                            return Err(ConsumerRecoveryError::SkipNotAllowed.into());
                        }
                    }
                    _ => {
                        return Err(ConsumerRecoveryError::InvalidDecision(
                            "decision does not match the envelope's control kind".into(),
                        )
                        .into());
                    }
                }
            }
            None if snapshot || progress_only => {
                return Err(ConsumerRecoveryError::ResetRequired.into());
            }
            None if sequence == 0 => {
                return Err(ConsumerRecoveryError::InvalidInput(
                    "live query sequences begin at one".into(),
                )
                .into());
            }
            None => {}
        }
        let stored = self.progress.load(&query).await?;
        if let Some(stored) = &stored {
            stored.validate(&query)?;
        }
        // A newer handled checkpoint whose write failed under AutoSkipGap
        // stands in for the stored one until a later write succeeds.
        let handled = match (&stored, &self.uncommitted) {
            (Some(stored), Some(uncommitted))
                if uncommitted.identity == stored.identity
                    && uncommitted.generation == stored.generation
                    && uncommitted.sequence > stored.sequence =>
            {
                Some(uncommitted.clone())
            }
            (None, Some(uncommitted)) => Some(uncommitted.clone()),
            _ => stored.clone(),
        };
        if let Some(handled) = &handled {
            if handled.identity == checkpoint.identity
                && handled.generation == generation
                && handled.sequence >= sequence
            {
                return Ok(());
            }
        }
        if let Some(decision) = decision {
            if stored != decision.previous {
                return Err(ConsumerRecoveryError::CheckpointConflict.into());
            }
            let handled = stored;
            validate_commit(handled.as_ref(), &checkpoint, true)?;
            if decision.action == ConsumerRecoveryAction::ReplaceSnapshot {
                let port = input.port.clone();
                let Some(consumer) = self.inner.snapshot_consumer(&port) else {
                    anyhow::bail!(
                        "reaction input {port} does not support explicit snapshot replacement"
                    );
                };
                consumer.replace_snapshot(input).await?;
            }
            self.progress
                .commit_recovery(&query, handled, checkpoint)
                .await?;
            self.uncommitted = None;
            Ok(())
        } else {
            validate_commit(handled.as_ref(), &checkpoint, false)?;
            let previous = handled.as_ref().map_or(0, |handled| handled.sequence);
            if previous
                .checked_add(1)
                .ok_or(ConsumerRecoveryError::SequenceExhausted)?
                != sequence
            {
                return Err(ConsumerRecoveryError::Gap {
                    handled: previous,
                    received: sequence,
                }
                .into());
            }
            self.inner.handle(input).await?;
            match self
                .progress
                .commit_handled(&query, checkpoint.clone())
                .await
            {
                Ok(()) => {
                    self.uncommitted = None;
                    Ok(())
                }
                Err(error) if self.checkpoint_failure == ConsumerRecoveryPolicy::AutoSkipGap => {
                    log::warn!(
                        "Consumer checkpoint {} of query {query} was not stored; continuing \
                         under AutoSkipGap (redelivered after a restart): {error:#}",
                        checkpoint.sequence
                    );
                    self.uncommitted = Some(checkpoint);
                    Ok(())
                }
                Err(error) => Err(error),
            }
        }
    }
}

#[async_trait]
impl SnapshotConsumer for CheckpointedReaction {
    /// Runs the full checkpointed workflow (decision, conflict and checkpoint
    /// validation, the inner replacement, then recovery commit); a live or
    /// progress-only envelope is never accepted as a snapshot.
    async fn replace_snapshot(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        anyhow::ensure!(
            QueryChangeCodec::is_snapshot(&input.envelope)
                && !QueryChangeCodec::is_progress_only(&input.envelope),
            "snapshot replacement requires a snapshot envelope"
        );
        EnvelopeReaction::handle(self, input).await
    }
}
