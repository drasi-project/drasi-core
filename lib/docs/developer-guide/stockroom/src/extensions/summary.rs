// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `stockroom.service/reorder-summary`: a service that reports how many reorders the
//! supplier's order file holds whenever the number changes.

use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{
    ChangeClass, ComponentDescriptor, ComponentRole, ConfigurationRefusal,
};
use drasi_plugin_sdk::lifecycle::{LifecycleResult, StartContext, StopContext};
use drasi_plugin_sdk::{
    wire::{CreateRequest, DeclareRequest},
    Capabilities, Component, ControlSender, CreatedComponent, CredentialRequest, CredentialService,
    Factory, FactoryMetadata, HostServices, PluginComponent, PluginService, ServiceBindings,
};
use serde::{Deserialize, Serialize};
use std::time::Duration;

const REORDER_SUMMARY: &str = "stockroom.service/reorder-summary";

fn interval_ms() -> u64 {
    2000
}

fn schema() -> drasi_plugin_sdk::config::Schema {
    use drasi_plugin_sdk::config::{Field, Schema, ValueType::*};
    Schema::new([
        Field::new(
            "path",
            String,
            true,
            "The supplier's order file the reorder notifier writes.",
        )
        .change(ChangeClass::Runtime),
        Field::new(
            "intervalMs",
            Integer,
            false,
            "How often the file is counted, in milliseconds.",
        )
        .default(interval_ms())
        .minimum(100)
        .change(ChangeClass::Runtime),
    ])
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Configuration {
    path: std::string::String,
    #[serde(default = "interval_ms")]
    interval_ms: u64,
}

impl Configuration {
    fn parse(value: &serde_json::Value) -> anyhow::Result<Self> {
        let configuration: Self = serde_json::from_value(value.clone())?;
        ConfigurationRefusal::ensure(
            !configuration.path.is_empty(),
            "path",
            "path must not be empty",
        )?;
        Ok(configuration)
    }
}

// ANCHOR: summary-factory
pub(crate) struct ReorderSummaryFactory;

impl Factory for ReorderSummaryFactory {
    /// A service has no data ports. It can take credentials from an
    /// identity provider, when its definition names one.
    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata {
            role: ComponentRole::Service,
            ports: Vec::new(),
            ..FactoryMetadata::source(REORDER_SUMMARY, &schema())
        }
        .with_capabilities(Capabilities {
            services: HostServices {
                credentials: true,
                ..HostServices::default()
            },
            ..Capabilities::default()
        })
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        schema()
    }

    /// It keeps nothing and publishes nothing, so it claims nothing.
    fn declare(
        &self,
        request: &DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        Configuration::parse(&request.request.configuration)?;
        Ok(request.declaration())
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let summary = ReorderSummary {
            descriptor: self.metadata().descriptor(request.id.clone())?,
            configuration: Configuration::parse(&request.configuration)?,
            credentials: services.credentials,
            reported: None,
            running: false,
        };
        Ok(Component::Service(Box::new(summary)).into())
    }
}
// ANCHOR_END: summary-factory

struct ReorderSummary {
    descriptor: ComponentDescriptor,
    configuration: Configuration,
    /// The credential service, when the definition names an identity.
    credentials: Option<CredentialService>,
    /// The count last reported; kept in the object, because a pause or stop
    /// can drop the `run` future.
    reported: Option<usize>,
    running: bool,
}

#[async_trait]
impl PluginComponent for ReorderSummary {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::to_value(&self.configuration)?)
    }

    // `run` is the service's only work; it holds nothing open between counts,
    // so a pause has nothing to gate.
    drasi_plugin_sdk::passive_lifecycle!(initialize, pause, resume, dispose);

    async fn start(&mut self, _context: &mut StartContext) -> LifecycleResult {
        if self.running {
            return Err(anyhow::anyhow!("the reorder summary is already running").into());
        }
        self.running = true;
        Ok(())
    }

    async fn stop(&mut self, _context: &StopContext) -> LifecycleResult {
        self.running = false;
        Ok(())
    }
}

// ANCHOR: summary-run
#[async_trait]
impl PluginService for ReorderSummary {
    /// Runs until the graph stops it; the graph drops this future at a pause
    /// or stop and calls `run` again when the service resumes or restarts.
    async fn run(&mut self) -> anyhow::Result<()> {
        if let (Some(service), None) = (&self.credentials, self.reported) {
            let request = CredentialRequest::new().with("hostname", "warehouse.internal");
            let (username, _token) = service.request(request).await?.try_into_auth_pair()?;
            println!("Reporting to warehouse.internal as {username}.");
        }
        loop {
            let text = tokio::fs::read_to_string(&self.configuration.path)
                .await
                .unwrap_or_default();
            let count = text
                .lines()
                .filter(|line| line.starts_with("reorder"))
                .count();
            if self.reported != Some(count) {
                println!("Reorders sent so far: {count}");
                self.reported = Some(count);
            }
            tokio::time::sleep(Duration::from_millis(self.configuration.interval_ms)).await;
        }
    }
}
// ANCHOR_END: summary-run
