// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `drasi.reaction/grpc-delivery`: the gRPC reaction with the host's delivery
//! tracking. The host `DeliveryRunner` hands it one operation at a time and
//! records each completed operation in its ledger, so a replayed input
//! repeats nothing that completed and only the operation in flight at a
//! failure can be sent again. Each operation is one `ProcessChanges` request
//! carrying one change and the operation's restart-stable delivery ID.

use crate::changes::{change_wire_size, request_overhead};
use crate::component::{self, Connection, Live};
use crate::config::GrpcDeliveryReactionConfig;
use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use drasi_network_common::config::DELIVERY_ID_HEADER;
use drasi_plugin_sdk::contracts::{
    ComponentDescriptor, DeliveryFailure, DeliveryFailureClass, DeliveryHandler, DeliveryItem,
    GraphChangeBatch, PermanentFailurePolicy, ReactionOutputs,
};
use drasi_plugin_sdk::lifecycle::{
    ApplyContext, ApplyError, Assessment, DisposeContext, LifecycleError, LifecycleResult,
    PauseContext, ResumeContext, StartContext, StopContext, UpdateBoundary,
};
use drasi_plugin_sdk::update_planning::{
    self, ensure_same_component, inputs_changed, InstanceBoundary,
};
use drasi_plugin_sdk::{
    wire::ApplyUpdateRequest, wire::UpdateRequest, PluginComponent, PluginManagement,
};

/// Upper bound on the protobuf framing of the delivery ID's metadata entry.
const METADATA_ENTRY_FRAMING_BYTES: usize = 8;

/// Assesses an update without side effects, as the gRPC reaction does; a
/// change to the bound inputs replaces the component.
pub(crate) fn assess(request: &UpdateRequest) -> Result<Assessment> {
    ensure_same_component(request)?;
    let current = GrpcDeliveryReactionConfig::parse(request.current.configuration.clone())
        .context("current configuration")?;
    let proposed = GrpcDeliveryReactionConfig::parse(request.proposed.configuration.clone())
        .context("proposed configuration")?;
    if !request.proposed.inputs.is_empty() {
        let outputs =
            ReactionOutputs::from_inputs(&request.proposed.inputs, &proposed.settings().outputs)?;
        proposed.settings().validate_outputs(&outputs)?;
    }
    if inputs_changed(request) {
        return Ok(Assessment::supported(
            UpdateBoundary::Replace,
            drasi_plugin_sdk::contracts::ComponentUpdateData::Preserve,
        ));
    }
    Ok(component::plan(current.settings(), proposed.settings()))
}

pub(crate) struct GrpcDeliveryReaction {
    descriptor: ComponentDescriptor,
    config: GrpcDeliveryReactionConfig,
    outputs: ReactionOutputs,
    live: Live,
    connection: Option<Connection>,
    paused: bool,
}

impl GrpcDeliveryReaction {
    pub(crate) fn new(
        descriptor: ComponentDescriptor,
        config: GrpcDeliveryReactionConfig,
        outputs: ReactionOutputs,
    ) -> Result<Self> {
        config.settings().validate_outputs(&outputs)?;
        crate::transport::endpoint(config.settings())?;
        Ok(Self {
            live: Live::new(config.settings())?,
            descriptor,
            config,
            outputs,
            connection: None,
            paused: false,
        })
    }

    async fn deliver(&mut self, item: &DeliveryItem<'_>) -> Result<()> {
        ensure!(
            item.port.as_str() == "in",
            "unknown gRPC delivery input port"
        );
        let output = self.outputs.output_for(item.envelope.system().stream())?;
        let notification =
            GraphChangeBatch::operation_notification(item.envelope, item.operation, output)?;
        let id = item.id.to_string();
        // The same operation projects the same way every time.
        let (key, change) = self
            .live
            .build(&notification)
            .and_then(|(key, change)| {
                ensure!(
                    request_overhead(&key)
                        + DELIVERY_ID_HEADER.len()
                        + id.len()
                        + METADATA_ENTRY_FRAMING_BYTES
                        + change_wire_size(&change)
                        <= self.live.max_request_bytes(),
                    "gRPC change exceeds maxRequestBytes"
                );
                Ok((key, change))
            })
            .map_err(|error| anyhow::Error::from(DeliveryFailure::permanent(error)))?;
        self.connection
            .as_mut()
            .context("gRPC delivery reaction is not started")?
            .send(&self.live, self.config.settings(), &key, vec![change], id)
            .await
    }
}

#[async_trait]
impl PluginComponent for GrpcDeliveryReaction {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> Result<serde_json::Value> {
        self.config.to_value()
    }
    fn management(&mut self) -> Option<&mut dyn PluginManagement> {
        Some(self)
    }
    drasi_plugin_sdk::passive_lifecycle!(initialize);
    /// Builds the channel, as the gRPC reaction does.
    async fn start(&mut self, ctx: &mut StartContext) -> LifecycleResult {
        if ctx.cancellation().is_cancelled() {
            return Err(LifecycleError::cancelled());
        }
        if self.connection.is_some() {
            return Err(anyhow::anyhow!("gRPC delivery reaction is already started").into());
        }
        self.connection = Some(Connection::open(self.config.settings(), ctx).await?);
        self.paused = false;
        Ok(())
    }
    /// Does nothing: the runner calls no handler while paused.
    async fn pause(&mut self, _ctx: &PauseContext) -> LifecycleResult {
        self.paused = self.connection.is_some();
        Ok(())
    }
    async fn resume(&mut self, _ctx: &ResumeContext) -> LifecycleResult {
        self.paused = false;
        Ok(())
    }
    async fn stop(&mut self, _ctx: &StopContext) -> LifecycleResult {
        self.connection = None;
        self.paused = false;
        Ok(())
    }
    /// Delivery progress belongs to the host runner and the reaction owns no
    /// destination-side state, so `Erase` is an idempotent no-op.
    async fn dispose(&mut self, _ctx: &DisposeContext) -> LifecycleResult {
        self.connection = None;
        Ok(())
    }
}

#[async_trait]
impl PluginManagement for GrpcDeliveryReaction {
    fn assess(&self, request: &UpdateRequest) -> Result<Assessment> {
        assess(request)
    }

    async fn apply(
        &mut self,
        ctx: &ApplyContext,
        update: &ApplyUpdateRequest,
    ) -> Result<(), ApplyError> {
        let current =
            GrpcDeliveryReactionConfig::parse(update.request.current.configuration.clone())
                .map_err(ApplyError::refused)?;
        let proposed =
            GrpcDeliveryReactionConfig::parse(update.request.proposed.configuration.clone())
                .map_err(ApplyError::refused)?;
        update_planning::confirm_update(
            update,
            "delivery reaction",
            current == self.config,
            || assess(&update.request).map_err(ApplyError::refused),
        )?;
        match update_planning::instance_boundary(
            ctx.boundary(),
            "delivery reaction",
            self.connection.is_some(),
            self.paused,
        )? {
            InstanceBoundary::Pause => {}
            InstanceBoundary::Stop => {
                crate::transport::endpoint(proposed.settings()).map_err(ApplyError::refused)?;
            }
        }
        proposed
            .settings()
            .validate_outputs(&self.outputs)
            .map_err(ApplyError::refused)?;
        self.live = Live::new(proposed.settings()).map_err(ApplyError::refused)?;
        self.config = proposed;
        Ok(())
    }
}

#[async_trait]
impl DeliveryHandler for GrpcDeliveryReaction {
    /// Delivers one operation. Under `onPermanentFailure: skip`, an
    /// operation that can never be delivered is settled as skipped: the
    /// runner's ledger, this reaction's only progress, records it as
    /// completed, so the skip is never repeated on replay.
    async fn handle(&mut self, item: DeliveryItem<'_>) -> Result<()> {
        let result = self.deliver(&item).await;
        match result {
            Err(error)
                if self.config.settings().on_permanent_failure == PermanentFailurePolicy::Skip
                    && drasi_plugin_sdk::contracts::delivery_failure_class(&error)
                        == Some(DeliveryFailureClass::Permanent) =>
            {
                Err(DeliveryFailure::skipped(error).into())
            }
            result => result,
        }
    }
}
