// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::PluginComponent;
use crate::{abi, transport::Failure, wire, Component, HostTransactionContext};
use anyhow::Context as _;
use async_trait::async_trait;
use drasi_contracts::sync::MutexExt;
use drasi_contracts::{
    BinaryEnvelopeCodec, DeliveryBatch, DeliveryBatchIdentity, DeliveryGuarantee, DeliveryHandler,
    DeliveryItem, DeliveryScope, EnvelopeCodec, InputEnvelope, PortId, Schema,
};
use serde::{Deserialize, Serialize};
use std::{
    num::NonZeroUsize,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

/// How a delivery reaction makes its effects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryReactionMode {
    /// Through external effects ([`PluginDeliveryReaction`]).
    External,
    /// Only through the Host's transaction ([`PluginTransactionalDeliveryReaction`]).
    Transactional,
}

impl DeliveryReactionMode {
    /// Checks that a factory's declarations allow this mode.
    ///
    /// # Errors
    ///
    /// Returns an error unless the factory declares a reaction with `Handled`
    /// completion and no snapshot inputs, or, for `Transactional`, when it also
    /// declares control or readiness.
    pub fn validate_factory(self, metadata: &crate::FactoryMetadata) -> anyhow::Result<()> {
        anyhow::ensure!(
            metadata.role == drasi_contracts::ComponentRole::Reaction
                && metadata.completion == Some(drasi_contracts::ReactionCompletion::Handled)
                && metadata.capabilities.snapshot_inputs.is_empty(),
            "delivery reaction requires a handled, non-snapshot reaction"
        );
        anyhow::ensure!(
            self != Self::Transactional
                || (!metadata.capabilities.control && !metadata.capabilities.readiness),
            "transactional delivery reactions cannot expose independent control or readiness"
        );
        Ok(())
    }
}

/// A constructed reaction's delivery mode, as reported to the Host.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FactoryDeliveryReaction {
    /// The mode, or `None` for an ordinary reaction.
    pub mode: Option<DeliveryReactionMode>,
}

/// A reaction that reports the delivery of each operation of its input
/// batches through [`DeliveryHandler`].
///
/// Implemented for every component that implements both traits.
pub trait PluginDeliveryReaction: PluginComponent + DeliveryHandler {}
impl<T: PluginComponent + DeliveryHandler> PluginDeliveryReaction for T {}

/// A reaction whose effects are writes in the Host's transaction.
///
/// Only the borrowed host context may hold commit-sensitive business state.
/// No independent writes, external effects, workers or commit operation.
#[async_trait]
pub trait PluginTransactionalDeliveryReaction: PluginComponent {
    /// Handles one operation of a delivery batch, writing its effects only
    /// through `context`.
    ///
    /// # Errors
    ///
    /// Returns an error when the operation cannot be handled.
    async fn handle(
        &self,
        item: DeliveryItem<'_>,
        context: &HostTransactionContext<'_>,
    ) -> anyhow::Result<()>;
}

/// The payload that starts a delivery batch.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BeginBatch {
    /// The input port.
    pub port: PortId,
    /// The binary-encoded input envelope.
    pub envelope: serde_bytes::ByteBuf,
    /// The batch's identity.
    pub identity: DeliveryBatchIdentity,
}
/// The payload that handles one operation of the current batch.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HandleOperation {
    /// The batch generation; a stale generation is refused.
    pub generation: u64,
    /// The operation's index in the batch.
    pub index: usize,
    /// The operation's identifier, checked against the batch.
    pub id: String,
}

struct BatchSlot {
    generation: u64,
    batch: Option<Arc<DeliveryBatch>>,
}
pub(crate) struct DeliveryReactionState {
    pub(crate) mode: DeliveryReactionMode,
    scope: DeliveryScope,
    codec: EnvelopeCodec,
    batch: Mutex<BatchSlot>,
    interrupted: AtomicBool,
    damaged: AtomicBool,
}
struct CallGuard<'a> {
    state: &'a DeliveryReactionState,
    completed: bool,
}
impl Drop for CallGuard<'_> {
    fn drop(&mut self) {
        if !self.completed {
            self.state.interrupted.store(true, Ordering::Release);
        }
        if std::thread::panicking() {
            self.state.damaged.store(true, Ordering::Release);
        }
    }
}

impl DeliveryReactionState {
    pub(crate) fn new(
        mode: DeliveryReactionMode,
        request: &crate::wire::CreateRequest,
        schemas: &[Arc<Schema>],
    ) -> anyhow::Result<Self> {
        let scope = request
            .scope
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("delivery reaction requires graph scope"))?;
        let scope = DeliveryScope::new(
            scope.instance_id.clone(),
            scope.graph_id.clone(),
            request.id.clone(),
        )?;
        let mut codec =
            EnvelopeCodec::new(NonZeroUsize::new(abi::MAX_MESSAGE_BYTES).context("wire bound")?);
        for schema in schemas {
            codec.register_schema(schema.clone())?;
        }
        Ok(Self {
            mode,
            scope,
            codec,
            batch: Mutex::new(BatchSlot {
                generation: 0,
                batch: None,
            }),
            interrupted: AtomicBool::new(false),
            damaged: AtomicBool::new(false),
        })
    }
    pub(crate) fn check_ready(&self) -> Result<(), Failure> {
        if self.damaged.load(Ordering::Acquire) {
            return Err(Failure::failed(
                "delivery reaction panicked; reconstruct the component",
            ));
        }
        if self.interrupted.load(Ordering::Acquire) {
            // Closed, not failed: the activation must be restarted before it
            // can deliver again, so the graph fails the node instead of
            // retrying the input.
            return Err(Failure::new(
                abi::status::CLOSED,
                "delivery reaction requires completed cleanup",
            ));
        }
        Ok(())
    }
    pub(crate) async fn run(
        &self,
        work: impl std::future::Future<Output = Result<Vec<u8>, Failure>> + Send,
    ) -> Result<Vec<u8>, Failure> {
        let mut guard = CallGuard {
            state: self,
            completed: false,
        };
        tokio::pin!(work);
        let result = std::future::poll_fn(|context| {
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                work.as_mut().poll(context)
            })) {
                Ok(result) => result,
                Err(_) => {
                    self.damaged.store(true, Ordering::Release);
                    std::task::Poll::Ready(Err(Failure::panicked()))
                }
            }
        })
        .await;
        guard.completed = true;
        result
    }
    pub(crate) fn begin_batch(
        &self,
        input: &[u8],
        codec: &BinaryEnvelopeCodec,
        descriptor: &drasi_contracts::ComponentDescriptor,
        guarantee: DeliveryGuarantee,
        execution_context: crate::telemetry::ExecutionContext,
    ) -> anyhow::Result<Vec<u8>> {
        let input: BeginBatch = wire::decode(input)?;
        let envelope = codec.decode(&input.envelope)?;
        wire::check_port(
            descriptor,
            &input.port,
            &envelope,
            drasi_contracts::PortDirection::Input,
        )?;
        // The delivery reaction re-derives identity itself and accepts a volatile
        // (in-memory query) producer only when it is configured at-least-once.
        let batch = DeliveryBatch::new_with_guarantee(
            self.scope.clone(),
            InputEnvelope {
                execution_context,
                port: input.port,
                envelope,
            },
            &self.codec,
            guarantee,
        )?;
        anyhow::ensure!(
            batch.identity() == &input.identity,
            "delivery reaction batch identity/content mismatch"
        );
        let mut slot = self.batch.lock_checked("delivery reaction batch")?;
        anyhow::ensure!(
            slot.batch.is_none(),
            "delivery reaction has an unreleased batch"
        );
        slot.generation = slot
            .generation
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("delivery reaction batch generation exhausted"))?;
        slot.batch = Some(Arc::new(batch));
        wire::encode(&slot.generation)
    }
    pub(crate) fn end_batch(&self, generation: u64) -> anyhow::Result<()> {
        let mut slot = self.batch.lock_checked("delivery reaction batch")?;
        anyhow::ensure!(
            generation != 0 && generation == slot.generation && slot.batch.is_some(),
            "delivery reaction batch is stale"
        );
        slot.batch = None;
        Ok(())
    }
    pub(crate) fn clear(&self) -> anyhow::Result<()> {
        self.batch.lock_checked("delivery reaction batch")?.batch = None;
        self.interrupted.store(false, Ordering::Release);
        Ok(())
    }

    pub(crate) async fn handle(
        &self,
        component: &mut Component,
        input: &[u8],
        context: Option<&HostTransactionContext<'_>>,
    ) -> Result<Vec<u8>, Failure> {
        let request: HandleOperation = wire::decode(input).map_err(Failure::from)?;
        let batch = {
            let slot = self
                .batch
                .lock_checked("delivery reaction batch")
                .map_err(|poisoned| Failure::failed(poisoned.to_string()))?;
            if request.generation == 0 || request.generation != slot.generation {
                return Err(Failure::closed());
            }
            slot.batch.clone().ok_or_else(Failure::closed)?
        };
        let item = batch.item(request.index).map_err(Failure::from)?;
        if item.id.as_str() != request.id {
            return Err(Failure::protocol(
                "delivery reaction operation identity mismatch",
            ));
        }
        let result = match component {
            Component::DeliveryReaction(handler)
                if self.mode == DeliveryReactionMode::External && context.is_none() =>
            {
                handler.handle(item).await
            }
            Component::TransactionalDeliveryReaction(handler)
                if self.mode == DeliveryReactionMode::Transactional =>
            {
                let context = context.ok_or_else(|| {
                    Failure::protocol("delivery reaction requires the host transaction")
                })?;
                handler.handle(item, context).await
            }
            _ => {
                return Err(Failure::protocol(
                    "delivery reaction handling mode mismatch",
                ))
            }
        };
        // A `DeliveryFailure` in the error keeps its class across the ABI.
        result.map(|()| Vec::new()).map_err(Failure::from)
    }
}
