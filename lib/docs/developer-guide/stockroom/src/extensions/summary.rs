// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `stockroom.service/reorder-summary`: a service that reports how many reorders the
//! supplier's order file holds whenever the number changes.

use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{
    Capability, ChangeClass, Claim, ComponentDescriptor, ConfigurationRefusal, KindCapabilities,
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

/// The published configuration; [`ReorderSummaryServiceConfig`] parses it.
fn definition() -> drasi_plugin_sdk::config::Schema {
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

/// The parsed configuration; [`definition`] publishes its schema.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReorderSummaryServiceConfig {
    path: std::string::String,
    #[serde(default = "interval_ms")]
    interval_ms: u64,
}

impl ReorderSummaryServiceConfig {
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
pub(crate) struct ReorderSummaryServiceFactory;

impl Factory for ReorderSummaryServiceFactory {
    /// A service has no data ports. It can take credentials from an
    /// identity provider, when its definition names one, so an instance may
    /// require `identity`.
    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::service(REORDER_SUMMARY, &definition())
            .with_capabilities(Capabilities {
                services: HostServices {
                    credentials: true,
                    ..HostServices::default()
                },
                ..Capabilities::default()
            })
            .with_kind_capabilities(
                KindCapabilities::new().with_may_require(Claim::component(Capability::Identity)),
            )
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        definition()
    }

    /// It keeps nothing and publishes nothing. With an identity bound, it
    /// requires `identity` of it.
    fn declare(
        &self,
        request: &DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        ReorderSummaryServiceConfig::parse(&request.request.configuration)?;
        let declaration = request.declaration();
        Ok(if request.bound("identity") {
            declaration.requiring(Claim::component(Capability::Identity))
        } else {
            declaration
        })
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let service = ReorderSummaryService {
            descriptor: self.metadata().descriptor(request.id.clone())?,
            configuration: ReorderSummaryServiceConfig::parse(&request.configuration)?,
            credentials: services.credentials,
            reported: None,
            running: false,
        };
        Ok(Component::Service(Box::new(service)).into())
    }
}
// ANCHOR_END: summary-factory

struct ReorderSummaryService {
    descriptor: ComponentDescriptor,
    configuration: ReorderSummaryServiceConfig,
    /// The credential service, when the definition names an identity.
    credentials: Option<CredentialService>,
    /// The count last reported; kept in the object, because a pause or stop
    /// can drop the `run` future.
    reported: Option<usize>,
    running: bool,
}

#[async_trait]
impl PluginComponent for ReorderSummaryService {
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
impl PluginService for ReorderSummaryService {
    /// Runs until the graph stops it or reading the file fails; the graph
    /// drops this future at a pause or stop and calls `run` again when the
    /// service resumes or restarts.
    async fn run(&mut self) -> anyhow::Result<()> {
        if let (Some(service), None) = (&self.credentials, self.reported) {
            let request = CredentialRequest::new().with("hostname", "warehouse.internal");
            let (username, _token) = service.request(request).await?.try_into_auth_pair()?;
            drasi_plugin_sdk::log::info!("Reporting to warehouse.internal as {username}.");
        }
        loop {
            let count = self.count_reorders().await?;
            if self.reported != Some(count) {
                drasi_plugin_sdk::log::info!("Reorders sent so far: {count}");
                self.reported = Some(count);
            }
            tokio::time::sleep(Duration::from_millis(self.configuration.interval_ms)).await;
        }
    }
}

impl ReorderSummaryService {
    /// Counts the reorder lines in the file. A missing file holds none: the
    /// notifier has sent nothing yet. Any other failure to read it fails
    /// `run`; the I/O error stays in the chain and gives the failure its kind.
    async fn count_reorders(&self) -> anyhow::Result<usize> {
        let path = &self.configuration.path;
        match tokio::fs::read_to_string(path).await {
            Ok(text) => Ok(text
                .lines()
                .filter(|line| line.starts_with("reorder"))
                .count()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
            Err(error) => Err(anyhow::Error::new(error).context(format!("cannot read {path}"))),
        }
    }
}
// ANCHOR_END: summary-run
