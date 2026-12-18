// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `stockroom.reaction/tracked-notifier`: the reorder notifier as a delivery
//! reaction. The Host's delivery runner records each completed operation in
//! the store bound to the reaction's `delivery` slot.

use super::notifier::{append, reorder_line, schema, Configuration};
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{
    ComponentDescriptor, DeliveryFailure, DeliveryGuarantee, DeliveryHandler, DeliveryItem,
    GraphChangeBatch, PermanentFailurePolicy, ReactionCompletion,
};
use drasi_plugin_sdk::lifecycle::{LifecycleResult, StartContext, StopContext};
use drasi_plugin_sdk::{
    wire::{kind_lists, CreateRequest, DeclareRequest},
    Capabilities, Component, ControlSender, CreatedComponent, DeliveryReactionMode, Factory,
    FactoryMetadata, HostServices, PluginComponent, ServiceBindings,
};

const TRACKED_NOTIFIER: &str = "stockroom.reaction/tracked-notifier";

// ANCHOR: tracked-factory
pub(crate) struct TrackedNotifierFactory;

impl Factory for TrackedNotifierFactory {
    /// The Host's delivery runner tracks this reaction's operations.
    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::reaction(TRACKED_NOTIFIER, &schema(), ReactionCompletion::Handled)
            .with_capabilities(Capabilities {
                services: HostServices {
                    delivery_reaction: Some(DeliveryReactionMode::External),
                    ..HostServices::default()
                },
                ..Capabilities::default()
            })
            .with_kind_capabilities(kind_lists::delivery_reaction())
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        schema()
    }

    /// Exactly once: each input must carry a durable producer identity,
    /// from which the runner derives every operation's delivery ID.
    fn declare(
        &self,
        request: &DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        let configuration = Configuration::parse(request.request.configuration.clone())?;
        Ok(request.delivery_reaction(
            DeliveryGuarantee::ExactlyOnce,
            configuration.on_permanent_failure,
        ))
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let notifier = TrackedNotifier {
            descriptor: self.metadata().descriptor(request.id.clone())?,
            configuration: Configuration::parse(request.configuration.clone())?,
        };
        Ok(Component::DeliveryReaction(Box::new(notifier)).into())
    }
}
// ANCHOR_END: tracked-factory

struct TrackedNotifier {
    descriptor: ComponentDescriptor,
    configuration: Configuration,
}

#[async_trait]
impl PluginComponent for TrackedNotifier {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::to_value(&self.configuration)?)
    }

    drasi_plugin_sdk::passive_lifecycle!(initialize, pause, resume, dispose);

    async fn start(&mut self, _context: &mut StartContext) -> LifecycleResult {
        Ok(())
    }

    async fn stop(&mut self, _context: &StopContext) -> LifecycleResult {
        Ok(())
    }
}

// ANCHOR: tracked-handle
#[async_trait]
impl DeliveryHandler for TrackedNotifier {
    /// One operation: one change of the input envelope.
    async fn handle(&mut self, item: DeliveryItem<'_>) -> anyhow::Result<()> {
        let batch = GraphChangeBatch::from_envelope(item.envelope)?;
        let change = batch
            .changes()
            .get(item.position.operation())
            .ok_or_else(|| anyhow::anyhow!("the operation is not in its envelope"))?;
        let line = reorder_line(change).map_err(|error| self.undeliverable(error))?;
        // The ID is the same on every attempt, so the supplier can skip a repeat.
        let line = format!("{} {line}", item.id);
        append(&self.configuration.path, &line)
            .await
            .map_err(DeliveryFailure::transient)?;
        print!("{line}");
        Ok(())
    }
}
// ANCHOR_END: tracked-handle

// ANCHOR: tracked-skip
impl TrackedNotifier {
    /// A change no retry can deliver. Under `skip` the notifier settles it
    /// itself: the supplier's file keeps no progress to record the skip in,
    /// so the failure reports the operation as skipped, and the runner
    /// records it as completed.
    fn undeliverable(&self, error: anyhow::Error) -> DeliveryFailure {
        match self.configuration.on_permanent_failure {
            PermanentFailurePolicy::Skip => DeliveryFailure::skipped(error),
            PermanentFailurePolicy::Stall => DeliveryFailure::permanent(error),
        }
    }
}
// ANCHOR_END: tracked-skip
