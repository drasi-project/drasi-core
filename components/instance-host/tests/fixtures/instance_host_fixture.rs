// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `fixture.service/instance-host`: the service the child-instance tests load
//! into an isolation group. Its `mode` injects faults on purpose (a `create`
//! or `start` that fails, a `run` that never yields, a `stop` that never
//! returns); do not copy those.

use std::{io::Write, sync::Arc, time::Duration};

use anyhow::{ensure, Result};
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{
    ChangeClass, ComponentDescriptor, ComponentRole, ConfigurationRefusal, InstanceDeclaration,
};
use drasi_plugin_sdk::lifecycle::{LifecycleResult, StartContext, StopContext};
use drasi_plugin_sdk::wire::{CreateRequest, DeclareRequest};
use drasi_plugin_sdk::{
    Component, ControlSender, CreatedComponent, Factory, FactoryMetadata, PluginComponent,
    PluginDefinition, PluginService, ServiceBindings,
};
use serde::{Deserialize, Serialize};

const INSTANCE_HOST_KIND: &str = "fixture.service/instance-host";

/// The fault each mode injects.
const MODES: [&str; 5] = [
    "healthy",
    "create-error",
    "start-error",
    "block",
    "pending-stop",
];

/// The published configuration; [`InstanceHostServiceConfig`] parses it.
fn definition() -> drasi_plugin_sdk::config::Schema {
    use drasi_plugin_sdk::config::{Field, Schema, ValueType::*};
    Schema::new([
        Field::new(
            "mode",
            String,
            false,
            "The fault the service injects: none (`healthy`), a failing create or start, a `run` that never yields, or a stop that never returns.",
        )
        .default("healthy")
        .allowed(MODES.map(serde_json::Value::from))
        .change(ChangeClass::Runtime),
        Field::new(
            "marker",
            String,
            false,
            "A file the service writes its process ID to at start, and beside which it marks a stop or a blocked run; empty writes none.",
        )
        .default("")
        .change(ChangeClass::Runtime),
        Field::new(
            "startDelayMs",
            Integer,
            false,
            "How long start waits before it completes, in milliseconds.",
        )
        .default(0)
        .minimum(0)
        .change(ChangeClass::Runtime),
        Field::new(
            "stopDelayMs",
            Integer,
            false,
            "How long stop waits before it completes, in milliseconds.",
        )
        .default(0)
        .minimum(0)
        .change(ChangeClass::Runtime),
    ])
}

/// The parsed configuration; [`definition`] publishes its schema.
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct InstanceHostServiceConfig {
    mode: String,
    marker: String,
    start_delay_ms: u64,
    stop_delay_ms: u64,
}

impl Default for InstanceHostServiceConfig {
    fn default() -> Self {
        Self {
            mode: "healthy".into(),
            marker: String::new(),
            start_delay_ms: 0,
            stop_delay_ms: 0,
        }
    }
}

impl InstanceHostServiceConfig {
    fn parse(value: &serde_json::Value) -> Result<Self> {
        let configuration: Self = serde_json::from_value(value.clone())?;
        ConfigurationRefusal::ensure(
            MODES.contains(&configuration.mode.as_str()),
            "mode",
            format!("unknown fixture mode `{}`", configuration.mode),
        )?;
        Ok(configuration)
    }
}

struct InstanceHostServiceFactory;

impl Factory for InstanceHostServiceFactory {
    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata {
            role: ComponentRole::Service,
            ports: Vec::new(),
            ..FactoryMetadata::source(INSTANCE_HOST_KIND, &definition())
        }
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        definition()
    }

    /// It keeps and requires nothing.
    fn declare(&self, request: &DeclareRequest) -> Result<InstanceDeclaration> {
        InstanceHostServiceConfig::parse(&request.request.configuration)?;
        Ok(request.declaration())
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: ServiceBindings,
    ) -> Result<CreatedComponent> {
        let configuration = InstanceHostServiceConfig::parse(&request.configuration)?;
        ensure!(
            configuration.mode != "create-error",
            "deliberate construction failure"
        );
        Ok(Component::Service(Box::new(InstanceHostService {
            descriptor: self.metadata().descriptor(request.id.clone())?,
            configuration,
        }))
        .into())
    }
}

struct InstanceHostService {
    descriptor: ComponentDescriptor,
    configuration: InstanceHostServiceConfig,
}

#[async_trait]
impl PluginComponent for InstanceHostService {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    fn configuration(&self) -> Result<serde_json::Value> {
        Ok(serde_json::to_value(&self.configuration)?)
    }

    drasi_plugin_sdk::passive_lifecycle!(initialize, pause, resume, dispose);

    async fn start(&mut self, _: &mut StartContext) -> LifecycleResult {
        Ok(self.start_service().await?)
    }

    async fn stop(&mut self, _: &StopContext) -> LifecycleResult {
        Ok(self.stop_service().await?)
    }
}

impl InstanceHostService {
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
impl PluginService for InstanceHostService {
    async fn run(&mut self) -> Result<()> {
        if self.configuration.mode == "block" {
            if !self.configuration.marker.is_empty() {
                std::fs::write(
                    format!("{}.blocked", self.configuration.marker),
                    std::process::id().to_string(),
                )?;
            }
            // Blocks its thread on purpose: the parent must end the child.
            loop {
                std::hint::spin_loop();
            }
        }
        std::future::pending().await
    }
}

fn plugin() -> Result<PluginDefinition> {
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
    PluginDefinition::new(
        "instance-host-fixture",
        env!("CARGO_PKG_VERSION"),
        vec![Arc::new(InstanceHostServiceFactory)],
        Vec::new(),
    )
}

drasi_plugin_sdk::export_plugin!(plugin());
