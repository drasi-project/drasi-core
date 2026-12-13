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

use async_trait::async_trait;
use bytes::Bytes;
#[cfg(test)]
use drasi_core::graph::QueryExecution;
#[cfg(test)]
use drasi_core::interface::{IndexError, StorageDurability};
use std::sync::Arc;

use crate::graph::{ChangeEnvelope, StreamId};

#[cfg(test)]
pub(in crate::graph) const BOOTSTRAP_STATE: &str = drasi_contracts::BOOTSTRAP_STATE_CHECKPOINT;

pub use drasi_contracts::{
    BootstrapPreparation, BootstrapSnapshot, BootstrapState, BootstrapWatermark,
    MAX_BOOTSTRAP_STATE_BYTES,
};

#[cfg(test)]
pub(in crate::graph) struct QueryBootstrapState(std::sync::Weak<drasi_core::graph::Transaction>);

#[cfg(test)]
impl QueryBootstrapState {
    #[cfg(test)]
    pub(in crate::graph) fn new(query: &QueryExecution) -> Self {
        Self(query.retirement_owner())
    }

    #[cfg(test)]
    fn owner(&self) -> anyhow::Result<Arc<drasi_core::graph::Transaction>> {
        self.0
            .upgrade()
            .ok_or_else(|| anyhow::anyhow!("bootstrap transaction owner retired"))
    }
}

pub(in crate::graph) fn validate_bootstrap_state(state: &Bytes) -> anyhow::Result<()> {
    anyhow::ensure!(
        !state.is_empty() && state.len() <= MAX_BOOTSTRAP_STATE_BYTES,
        "bootstrap handover state must contain 1..={MAX_BOOTSTRAP_STATE_BYTES} bytes"
    );
    Ok(())
}

#[cfg(test)]
#[async_trait]
impl BootstrapState for QueryBootstrapState {
    fn durability(&self) -> StorageDurability {
        self.0
            .upgrade()
            .map_or(StorageDurability::UNKNOWN, |owner| {
                owner.resources().durability()
            })
    }

    async fn read(&self) -> anyhow::Result<Option<Bytes>> {
        let owner = self.owner()?;
        let Some(checkpoint) = owner.resources().checkpoint_store() else {
            return Ok(None);
        };
        let Some(state) = checkpoint
            .read_checkpoint(&drasi_core::interface::CheckpointKey::Metadata(
                BOOTSTRAP_STATE.to_owned(),
            ))
            .await?
        else {
            return Ok(None);
        };
        anyhow::ensure!(
            state.sequence == 1,
            "invalid bootstrap handover state version"
        );
        let state = state
            .source_position
            .ok_or_else(|| anyhow::anyhow!("bootstrap handover state is missing"))?;
        validate_bootstrap_state(&state)?;
        Ok(Some(state))
    }

    async fn write(&self, state: Bytes) -> anyhow::Result<()> {
        validate_bootstrap_state(&state)?;
        let owner = self.owner()?;
        owner.resources().atomic_result_transaction()?;
        let checkpoint = owner
            .resources()
            .checkpoint_store()
            .ok_or(IndexError::NotSupported)?;
        owner
            .run(async {
                checkpoint
                    .stage_checkpoint(
                        &drasi_core::interface::CheckpointKey::Metadata(BOOTSTRAP_STATE.to_owned()),
                        1,
                        Some(&state),
                    )
                    .await?;
                Ok(())
            })
            .await?;
        Ok(())
    }
}

/// A held provider lifecycle, not a sampled stop or a processing-state proof.
pub trait BootstrapRetirement: Send + Sync {
    /// Release only after confirmed configuration rejection.
    fn resume(self: Box<Self>);
    /// Permanently revoke the stopped provider. Unresolved drop must do the same.
    fn retire(self: Box<Self>);
}

/// A query-scoped snapshot provider. Dropping its stream must cancel its work;
/// the query awaits `stop` before releasing storage or deprovisioning its state.
/// Multiple initializers use [`crate::graph::CompositeBootstrapProvider`] without
/// widening the query's single bootstrap slot or its transaction authority.
#[async_trait]
pub trait SubscriberBootstrapProvider: Send + Sync {
    /// Host-local lazy trace for subscription-owned snapshot initialization.
    /// Start it only when actual snapshot work begins, never for replay alone.
    fn bind_bootstrap_trace(
        &self,
        _trace: crate::observability::BootstrapTrace,
    ) -> anyhow::Result<()> {
        Ok(())
    }

    /// Hold a positively stopped provider against reuse through configuration
    /// resolution. An opaque provider cannot infer this capability from `stop`.
    fn freeze_for_retirement(&self) -> anyhow::Result<Box<dyn BootstrapRetirement>> {
        anyhow::bail!("bootstrap provider does not support verified retirement")
    }
    /// Providers constructed for one query must reject other construction owners.
    fn validate_subscriber_scope(
        &self,
        _instance_id: &str,
        _graph_id: &str,
        _component_id: &crate::graph::ComponentId,
    ) -> anyhow::Result<()> {
        Ok(())
    }
    /// Declare a bound recovery reader, if used. The query validates the actual
    /// owner before preparation; equal graph/query names are not sufficient.
    fn recovery_reader(&self) -> Option<crate::graph::SourceProgressReader> {
        None
    }
    /// Finish asynchronous snapshot cleanup, including after cancelled startup.
    /// Retain unfinished workers on cancellation/error and reject another snapshot
    /// until cleanup succeeds. The default is for providers with no owned workers.
    async fn stop(&self) -> anyhow::Result<()> {
        Ok(())
    }
    /// Establish source subscription readiness before deciding whether persisted
    /// query state can be reused. This must not consume snapshot records.
    async fn prepare(&self) -> anyhow::Result<BootstrapPreparation> {
        Ok(BootstrapPreparation::Ready)
    }
    async fn prepare_with_state(
        &self,
        _state: &dyn BootstrapState,
    ) -> anyhow::Result<BootstrapPreparation> {
        self.prepare().await
    }
    /// Prepare a fresh, cut-bearing view after a retention gap without changing
    /// the installed handover. Only an authoritative output for this exact
    /// binding can offer this operation; custom seeds and paired readers cannot.
    /// `None` or an error must leave no active preparation to clean up.
    async fn prepare_gap_rebuild(
        &self,
        _state: &dyn BootstrapState,
        _binding: &crate::graph::InputBinding,
        _requested: u64,
    ) -> anyhow::Result<Option<crate::graph::OutputCursor>> {
        Ok(None)
    }
    /// Prepare the first read of a newly connected input for a subscriber whose
    /// completed view has never read any input. Same contract as a gap rebuild.
    async fn prepare_first_input_rebuild(
        &self,
        _state: &dyn BootstrapState,
        _binding: &crate::graph::InputBinding,
    ) -> anyhow::Result<bool> {
        Ok(false)
    }
    /// Whether preparation supplied a new snapshot even after completed bootstrap.
    /// Initial bootstrap and explicit reset request a snapshot regardless.
    fn has_pending_snapshot(&self) -> anyhow::Result<bool> {
        Ok(false)
    }
    async fn snapshot(&self) -> anyhow::Result<BootstrapSnapshot>;
    async fn snapshot_with_state(
        &self,
        _state: &dyn BootstrapState,
    ) -> anyhow::Result<BootstrapSnapshot> {
        self.snapshot().await
    }
    /// Open a subscriber's complete scan. Connectors borrow the checkpoint
    /// service only while opening their own read. A graph distributor may
    /// need the same service later, when it opens a second input.
    async fn open_snapshot(
        &self,
        state: Arc<dyn BootstrapState>,
    ) -> anyhow::Result<BootstrapSnapshot> {
        self.snapshot_with_state(state.as_ref()).await
    }
    /// Whether this provider answers a catch-up request: a returning
    /// subscriber's missed changes from the source's own history. A provider
    /// that does not is never prepared for one; the session fails with
    /// [`drasi_contracts::CatchUpFailure::Unsupported`].
    fn catches_up(&self) -> bool {
        false
    }
    /// Open the source's changes after `after`, up to the history head the
    /// provider reads now, which its watermarks (or
    /// [`Self::complete_snapshot`]) report as the handover. The records are
    /// the source's own changes with their positions, in the source's order;
    /// they reach the subscriber as input replay, never as a snapshot. A
    /// provider whose history no longer reaches `after` returns
    /// [`BootstrapPreparation::ResetRequired`] from preparation or fails with
    /// [`drasi_contracts::CatchUpFailure::PositionUnavailable`].
    async fn open_catch_up(
        &self,
        _after: &drasi_contracts::SourceCatchUp,
        _state: Arc<dyn BootstrapState>,
    ) -> anyhow::Result<BootstrapSnapshot> {
        Err(drasi_contracts::CatchUpFailure::Unsupported.into())
    }
    /// Boundaries that become available only after the snapshot stream closes.
    async fn complete_snapshot(&self) -> anyhow::Result<Vec<BootstrapWatermark>> {
        Ok(Vec::new())
    }
    /// Optional final handover state, committed atomically with all source
    /// watermarks and the completed-bootstrap marker, never before them.
    fn completion_state(&self) -> anyhow::Result<Option<Bytes>> {
        Ok(None)
    }
    /// A prepared history prefix to evaluate through the normal input path
    /// before reading already-bound live pipes. It is not snapshot data and
    /// must retain its producer epoch and logical positions.
    fn take_input_replay(&self) -> anyhow::Result<Vec<ChangeEnvelope>> {
        Ok(Vec::new())
    }
    /// Host-selected origin of a snapshot stream, for input-local processing.
    /// It does not rename records or claim that snapshot item ordinals are
    /// live producer positions. Providers without this metadata retain the
    /// existing record-namespace middleware selection.
    fn input_origin(
        &self,
        _stream: &StreamId,
    ) -> anyhow::Result<Option<crate::graph::OutputEndpoint>> {
        Ok(None)
    }
}

pub struct QueryBootstrapResource(pub Arc<dyn SubscriberBootstrapProvider>);

pub use drasi_contracts::{
    QueryOptions, QueryPublicationMode, QueryRecoveryError, QueryRecoveryPolicy,
};
