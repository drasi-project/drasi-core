// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `stockroom.reaction/reorder-list`: a reaction that keeps a file listing the
//! current reorders. Its input is a snapshot input, so at every start the
//! Host gives it the query's current results before any change.

use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{
    ComponentDescriptor, ConfigurationRefusal, DeliveryFailure, GraphChangeBatch, InputEnvelope,
    PortId, ReactionCompletion, SnapshotReader,
};
use drasi_plugin_sdk::lifecycle::{LifecycleResult, StartContext, StopContext};
use drasi_plugin_sdk::{
    wire::{CreateRequest, DeclareRequest},
    Capabilities, Component, ControlSender, CreatedComponent, Factory, FactoryMetadata,
    PluginComponent, PluginReaction, ServiceBindings,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const REORDER_LIST: &str = "stockroom.reaction/reorder-list";

fn schema() -> drasi_plugin_sdk::config::Schema {
    use drasi_plugin_sdk::config::{Field, Schema, ValueType::*};
    use drasi_plugin_sdk::contracts::ChangeClass::Runtime;
    // The list is rewritten from the starting state at every start, so a
    // changed file only rebuilds the reaction.
    Schema::new([Field::new(
        "path",
        String,
        true,
        "The file that lists the current reorders, one per line.",
    )
    .change(Runtime)])
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Configuration {
    path: String,
}

impl Configuration {
    fn parse(value: serde_json::Value) -> anyhow::Result<Self> {
        let configuration: Self = serde_json::from_value(value)?;
        ConfigurationRefusal::ensure(
            !configuration.path.is_empty(),
            "path",
            "path must not be empty",
        )?;
        Ok(configuration)
    }
}

// ANCHOR: reorder-list-factory
pub(crate) struct ReorderListFactory;

impl Factory for ReorderListFactory {
    /// The `in` port is a snapshot input: the reaction keeps its current results.
    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::reaction(REORDER_LIST, &schema(), ReactionCompletion::Handled)
            .with_capabilities(Capabilities {
                snapshot_inputs: vec![PortId::input()],
                ..Capabilities::default()
            })
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        schema()
    }

    fn declare(
        &self,
        request: &DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        Configuration::parse(request.request.configuration.clone())?;
        Ok(request.unkeyed_reaction(Default::default()))
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let list = ReorderList {
            descriptor: self.metadata().descriptor(request.id.clone())?,
            configuration: Configuration::parse(request.configuration.clone())?,
            reorders: BTreeMap::new(),
            starting: false,
            running: false,
        };
        Ok(Component::Reaction(Box::new(list)).into())
    }
}
// ANCHOR_END: reorder-list-factory

struct ReorderList {
    descriptor: ComponentDescriptor,
    configuration: Configuration,
    /// Each current reorder's line, by the result row's identity.
    reorders: BTreeMap<String, String>,
    /// Whether this start's starting state has begun to arrive.
    starting: bool,
    running: bool,
}

#[async_trait]
impl PluginComponent for ReorderList {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::to_value(&self.configuration)?)
    }

    drasi_plugin_sdk::passive_lifecycle!(initialize, pause, resume, dispose);

    async fn start(&mut self, _context: &mut StartContext) -> LifecycleResult {
        if self.running {
            return Err(anyhow::anyhow!("the reorder list is already running").into());
        }
        self.running = true;
        Ok(())
    }

    async fn stop(&mut self, _context: &StopContext) -> LifecycleResult {
        self.running = false;
        Ok(())
    }
}

// ANCHOR: reorder-list-snapshot
#[async_trait]
impl SnapshotReader for ReorderList {
    /// One envelope of the input's current results: the first of a start
    /// replaces what the list held.
    async fn replace_snapshot(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        if !std::mem::replace(&mut self.starting, true) {
            self.reorders.clear();
        }
        self.apply(&input)
    }

    /// The starting state is complete, even when the query gave none.
    async fn complete_starting_state(&mut self, _port: &PortId) -> anyhow::Result<()> {
        if !std::mem::replace(&mut self.starting, false) {
            self.reorders.clear();
        }
        self.write().await?;
        println!("Reorder list restored: {}.", self.count());
        Ok(())
    }
}
// ANCHOR_END: reorder-list-snapshot

// ANCHOR: reorder-list-handle
#[async_trait]
impl PluginReaction for ReorderList {
    fn snapshot_reader(&mut self, port: &PortId) -> Option<&mut dyn SnapshotReader> {
        (port == &PortId::input()).then_some(self as &mut dyn SnapshotReader)
    }

    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }

    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        anyhow::ensure!(self.running, "the reorder list is not running");
        self.apply(&input).map_err(DeliveryFailure::permanent)?;
        self.write().await.map_err(DeliveryFailure::transient)?;
        println!("Reorder list updated: {}.", self.count());
        Ok(())
    }
}
// ANCHOR_END: reorder-list-handle

impl ReorderList {
    fn count(&self) -> String {
        match self.reorders.len() {
            1 => "1 reorder".to_owned(),
            count => format!("{count} reorders"),
        }
    }

    /// Applies the changes of one envelope to the list.
    fn apply(&mut self, input: &InputEnvelope) -> anyhow::Result<()> {
        for change in GraphChangeBatch::from_envelope(&input.envelope)?.changes() {
            let reference = change.reference();
            let key = format!("{}/{}", reference.namespace, reference.element_id);
            match change.after_json()? {
                Some(row) if change.operation() != "DELETE" => {
                    let sku = row["sku"].as_str().unwrap_or(&reference.element_id);
                    let quantity = row["quantity"].as_i64().unwrap_or_default();
                    let priority = row["priority"]
                        .as_str()
                        .map(|priority| format!(" ({priority})"))
                        .unwrap_or_default();
                    self.reorders
                        .insert(key, format!("{sku}: {quantity} on hand{priority}\n"));
                }
                _ => {
                    self.reorders.remove(&key);
                }
            }
        }
        Ok(())
    }

    /// Replaces the file with the current list.
    async fn write(&self) -> anyhow::Result<()> {
        let mut lines: Vec<&String> = self.reorders.values().collect();
        lines.sort();
        let text: String = lines.into_iter().map(String::as_str).collect();
        tokio::fs::write(&self.configuration.path, text).await?;
        Ok(())
    }
}
