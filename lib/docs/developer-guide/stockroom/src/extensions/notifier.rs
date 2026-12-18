// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `stockroom.reaction/reorder-notifier`: a reaction that writes one reorder line per
//! change to a supplier's order file.

use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{
    ComponentDescriptor, ConfigurationRefusal, DeliveryFailure, GraphChange, GraphChangeBatch,
    InputEnvelope, PermanentFailurePolicy, ReactionCompletion,
};
use drasi_plugin_sdk::lifecycle::{LifecycleError, LifecycleResult, StartContext, StopContext};
use drasi_plugin_sdk::{
    wire::{CreateRequest, DeclareRequest},
    Component, ControlSender, CreatedComponent, Factory, FactoryMetadata, PluginComponent,
    PluginReaction, ServiceBindings,
};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;

const REORDER_NOTIFIER: &str = "stockroom.reaction/reorder-notifier";

// ANCHOR: notifier-configuration
pub(super) fn schema() -> drasi_plugin_sdk::config::Schema {
    use drasi_plugin_sdk::config::{Field, Schema, ValueType::*};
    use drasi_plugin_sdk::contracts::ChangeClass::Runtime;
    // The notifier keeps no state: it writes from where its input resumes,
    // so a changed file only rebuilds it.
    Schema::new([
        Field::new(
            "path",
            String,
            true,
            "The supplier's order file; each reorder is appended as one line.",
        )
        .change(Runtime),
        Field::on_permanent_failure(),
    ])
}
// ANCHOR_END: notifier-configuration

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Configuration {
    pub(super) path: String,
    #[serde(default)]
    pub(super) on_permanent_failure: PermanentFailurePolicy,
}

impl Configuration {
    pub(super) fn parse(value: serde_json::Value) -> anyhow::Result<Self> {
        let configuration: Self = serde_json::from_value(value)?;
        ConfigurationRefusal::ensure(
            !configuration.path.is_empty(),
            "path",
            "path must not be empty",
        )?;
        Ok(configuration)
    }
}

// ANCHOR: notifier-factory
pub(crate) struct ReorderNotifierFactory;

impl Factory for ReorderNotifierFactory {
    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::reaction(REORDER_NOTIFIER, &schema(), ReactionCompletion::Handled)
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        schema()
    }

    /// Deliveries are not keyed on the producer's identity, and the graph
    /// applies the configured policy to a change the supplier never accepts.
    fn declare(
        &self,
        request: &DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        let configuration = Configuration::parse(request.request.configuration.clone())?;
        Ok(request.unkeyed_reaction(configuration.on_permanent_failure))
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let notifier = ReorderNotifier {
            descriptor: self.metadata().descriptor(request.id.clone())?,
            configuration: Configuration::parse(request.configuration.clone())?,
            running: false,
        };
        Ok(Component::Reaction(Box::new(notifier)).into())
    }
}
// ANCHOR_END: notifier-factory

struct ReorderNotifier {
    descriptor: ComponentDescriptor,
    configuration: Configuration,
    running: bool,
}

#[async_trait]
impl PluginComponent for ReorderNotifier {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::to_value(&self.configuration)?)
    }

    drasi_plugin_sdk::passive_lifecycle!(initialize, pause, resume, dispose);

    async fn start(&mut self, context: &mut StartContext) -> LifecycleResult {
        // A Start cancelled before it runs starts nothing, so input stays refused.
        if context.cancellation().is_cancelled() {
            return Err(LifecycleError::cancelled());
        }
        // A second start while running is a host error, not a no-op.
        if self.running {
            return Err(anyhow::anyhow!("the reorder notifier is already running").into());
        }
        self.running = true;
        Ok(())
    }

    async fn stop(&mut self, _context: &StopContext) -> LifecycleResult {
        self.running = false;
        Ok(())
    }
}

// ANCHOR: notifier-handle
#[async_trait]
impl PluginReaction for ReorderNotifier {
    fn completion(&self) -> ReactionCompletion {
        // `handle` returns only after the line is in the supplier's file.
        ReactionCompletion::Handled
    }

    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        anyhow::ensure!(self.running, "the reorder notifier is not running");
        let batch = GraphChangeBatch::from_envelope(&input.envelope)?;
        let mut lines = String::new();
        for change in batch.changes() {
            // A change no retry can deliver: the graph applies onPermanentFailure.
            lines += &reorder_line(change).map_err(DeliveryFailure::permanent)?;
        }
        // The file may become writable again: the graph retries the same input.
        append(&self.configuration.path, &lines)
            .await
            .map_err(DeliveryFailure::transient)?;
        print!("{lines}");
        Ok(())
    }
}
// ANCHOR_END: notifier-handle

pub(super) async fn append(path: &str, lines: &str) -> anyhow::Result<()> {
    let mut file = tokio::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .await?;
    file.write_all(lines.as_bytes()).await?;
    file.flush().await?;
    Ok(())
}

/// One line for a change: a new reorder, a changed one or a cancelled one.
pub(super) fn reorder_line(change: &GraphChange) -> anyhow::Result<String> {
    let row = match change.operation() {
        "DELETE" => change.before_json()?,
        _ => change.after_json()?,
    }
    .unwrap_or_default();
    // A deletion may carry only the element's identity; the reorder-priority
    // model keys each Reorder node by its SKU.
    let sku = row["sku"]
        .as_str()
        .unwrap_or(&change.reference().element_id);
    if change.operation() == "DELETE" {
        return Ok(format!("cancel reorder {sku}\n"));
    }
    let quantity = row["quantity"].as_i64().unwrap_or_default();
    anyhow::ensure!(
        quantity >= 0,
        "refusing to reorder {sku}: quantity {quantity} is negative"
    );
    let priority = row["priority"]
        .as_str()
        .map(|priority| format!(" ({priority})"))
        .unwrap_or_default();
    Ok(format!("reorder {sku}: {quantity} on hand{priority}\n"))
}
