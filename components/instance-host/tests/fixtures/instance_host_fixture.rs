// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

#![allow(clippy::unwrap_used)]

use std::{collections::BTreeMap, io::Write, sync::Arc, time::Duration};

use anyhow::{ensure, Result};
use async_trait::async_trait;
use drasi_lib::graph::*;
use drasi_plugin_sdk as sdk;
use serde::Deserialize;

struct Factory;

impl sdk::Factory for Factory {
    /// Every field described (fixture).
    fn configuration(&self) -> sdk::config::Schema {
        sdk::config::Schema::from_published(
            <Self as drasi_plugin_sdk::Factory>::metadata(self).configuration,
            {
                sdk::config::PublishedDetails {
                    fields: sdk::Factory::metadata(self)
                        .configuration
                        .fields
                        .into_keys()
                        .map(|name| {
                            let details = sdk::config::PublishedFieldDetails {
                                description: format!("Fixture field {name}."),
                                ..Default::default()
                            };
                            (name, details)
                        })
                        .collect(),
                }
            },
        )
    }
    fn declare(
        &self,
        _request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        Ok(drasi_plugin_sdk::contracts::InstanceDeclaration::undeclared())
    }
    fn metadata(&self) -> sdk::FactoryMetadata {
        sdk::FactoryMetadata {
            implementation: ImplementationIdentity::try_new("fixture.service/instance-host", "1")
                .unwrap(),
            role: ComponentRole::Service,
            configuration_version: 1,
            configuration: sdk::config::PublishedSchema {
                fields: BTreeMap::from([
                    ("mode".into(), field(sdk::config::ValueType::String)),
                    ("marker".into(), field(sdk::config::ValueType::String)),
                    (
                        "start_delay_ms".into(),
                        field(sdk::config::ValueType::Integer),
                    ),
                    (
                        "stop_delay_ms".into(),
                        field(sdk::config::ValueType::Integer),
                    ),
                ]),
                allow_additional: false,
                conditions: Vec::new(),
            },
            ports: Vec::new(),
            completion: None,
            capabilities: sdk::Capabilities::default(),
            kind_capabilities: Default::default(),
            fingerprint_version: 1,
        }
    }

    fn create(
        &self,
        request: &sdk::wire::CreateRequest,
        _: sdk::ControlSender,
        _services: sdk::ServiceBindings,
    ) -> Result<sdk::CreatedComponent> {
        let configuration: Configuration = serde_json::from_value(request.configuration.clone())?;
        ensure!(
            matches!(
                configuration.mode.as_str(),
                "healthy" | "start-error" | "block" | "pending-stop"
            ),
            "unknown fixture mode"
        );
        Ok(sdk::Component::Service(Box::new(Service {
            descriptor: self.metadata().descriptor(request.id.clone())?,
            values: request.configuration.clone(),
            configuration,
        }))
        .into())
    }
}

fn field(value_type: sdk::config::ValueType) -> sdk::config::PublishedField {
    sdk::config::PublishedField {
        constraint: None,
        properties: None,
        items: None,
        derived: None,
        location: false,
        change: None,
        value_type,
        required: false,
        secret: false,
    }
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Configuration {
    mode: String,
    marker: String,
    start_delay_ms: u64,
    stop_delay_ms: u64,
}

impl Default for Configuration {
    fn default() -> Self {
        Self {
            mode: "healthy".into(),
            marker: String::new(),
            start_delay_ms: 0,
            stop_delay_ms: 0,
        }
    }
}

struct Service {
    descriptor: ComponentDescriptor,
    values: serde_json::Value,
    configuration: Configuration,
}

#[async_trait]
impl drasi_plugin_sdk::PluginComponent for Service {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> Result<serde_json::Value> {
        Ok(self.values.clone())
    }
    drasi_plugin_sdk::passive_lifecycle!(initialize, pause, resume, dispose);
    async fn start(
        &mut self,
        _: &mut drasi_plugin_sdk::lifecycle::StartContext,
    ) -> drasi_plugin_sdk::lifecycle::LifecycleResult {
        Ok(self.start_service().await?)
    }
    async fn stop(
        &mut self,
        _: &drasi_plugin_sdk::lifecycle::StopContext,
    ) -> drasi_plugin_sdk::lifecycle::LifecycleResult {
        Ok(self.stop_service().await?)
    }
}

impl Service {
    async fn start_service(&mut self) -> Result<()> {
        if !self.configuration.marker.is_empty() {
            std::fs::write(&self.configuration.marker, std::process::id().to_string())?;
        }
        if self.configuration.start_delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(self.configuration.start_delay_ms)).await;
        }
        ensure!(
            self.configuration.mode != "start-error",
            "deliberate initialization failure"
        );
        Ok(())
    }
    async fn stop_service(&mut self) -> Result<()> {
        if self.configuration.mode == "pending-stop" {
            std::future::pending::<()>().await;
        }
        if self.configuration.stop_delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(self.configuration.stop_delay_ms)).await;
        }
        if !self.configuration.marker.is_empty() {
            std::fs::write(
                format!("{}.stopped", self.configuration.marker),
                std::process::id().to_string(),
            )?;
        }
        Ok(())
    }
}

#[async_trait]
impl drasi_plugin_sdk::PluginService for Service {
    async fn run(&mut self) -> Result<()> {
        if self.configuration.mode == "block" {
            if !self.configuration.marker.is_empty() {
                std::fs::write(
                    format!("{}.blocked", self.configuration.marker),
                    std::process::id().to_string(),
                )?;
            }
            loop {
                std::hint::spin_loop();
            }
        }
        std::future::pending().await
    }
}

fn plugin() -> Result<sdk::PluginDefinition> {
    if let Ok(path) = std::env::var("DRASI_INSTANCE_FIXTURE_LOAD_LOG") {
        writeln!(
            std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(path)?,
            "{}",
            std::process::id()
        )?;
    }
    sdk::PluginDefinition::new(
        "instance-host-fixture",
        env!("CARGO_PKG_VERSION"),
        vec![Arc::new(Factory)],
        Vec::new(),
    )
}

sdk::export_plugin!(plugin());
