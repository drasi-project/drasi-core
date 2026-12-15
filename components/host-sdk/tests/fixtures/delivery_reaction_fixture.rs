// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Test-only completion handlers; not production plugin registration.

use async_trait::async_trait;
use drasi_core::models::ElementValue;
use drasi_lib::graph::*;
use drasi_plugin_sdk as sdk;
use std::sync::Mutex;

pub struct Factory(pub sdk::DeliveryReactionMode);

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
    /// Inputs deliver keyed on producer identity with the configured
    /// `deliveryGuarantee` (a transactional delivery reaction only exactly once).
    fn declare(
        &self,
        request: &sdk::wire::DeclareRequest,
    ) -> anyhow::Result<sdk::contracts::InstanceDeclaration> {
        let guarantee: sdk::contracts::DeliveryGuarantee = match self.0 {
            sdk::DeliveryReactionMode::Transactional => {
                sdk::contracts::DeliveryGuarantee::ExactlyOnce
            }
            sdk::DeliveryReactionMode::External => {
                serde_json::from_value(request.request.configuration["deliveryGuarantee"].clone())
                    .unwrap_or_default()
            }
        };
        let policy =
            serde_json::from_value(request.request.configuration["onPermanentFailure"].clone())
                .unwrap_or_default();
        Ok(request.delivery_reaction(guarantee, policy))
    }
    fn metadata(&self) -> sdk::FactoryMetadata {
        sdk::FactoryMetadata {
            implementation: ImplementationIdentity::try_new(
                match self.0 {
                    sdk::DeliveryReactionMode::External => "fixture.reaction/delivery-external",
                    sdk::DeliveryReactionMode::Transactional => {
                        "fixture.reaction/delivery-transactional"
                    }
                },
                "1",
            )
            .expect("constant fixture identity"),
            role: ComponentRole::Reaction,
            configuration_version: 1,
            configuration: sdk::config::PublishedSchema {
                fields: [
                    "path",
                    "mode",
                    "signal",
                    "deliveryGuarantee",
                    "onPermanentFailure",
                ]
                .into_iter()
                .map(|name| {
                    (
                        name.into(),
                        sdk::config::PublishedField {
                            constraint: None,
                            properties: None,
                            items: None,
                            derived: None,
                            location: false,
                            change: None,
                            value_type: sdk::config::ValueType::String,
                            required: false,
                            secret: false,
                        },
                    )
                })
                .collect(),
                allow_additional: false,
                conditions: Vec::new(),
            },
            ports: vec![PortDescriptor::new(
                PortId::try_new("in").expect("constant input port"),
                PortDirection::Input,
                GraphChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
            completion: Some(ReactionCompletion::Handled),
            capabilities: sdk::Capabilities {
                services: sdk::HostServices {
                    delivery_reaction: Some(self.0),
                    ..Default::default()
                },
                ..Default::default()
            },
            kind_capabilities: sdk::wire::kind_lists::delivery_reaction(),
            fingerprint_version: 1,
        }
    }
    fn create(
        &self,
        request: &sdk::wire::CreateRequest,
        _: sdk::ControlSender,
        _services: sdk::ServiceBindings,
    ) -> anyhow::Result<sdk::CreatedComponent> {
        let handler = Box::new(Handler {
            descriptor: self.metadata().descriptor(request.id.clone())?,
            configuration: request.configuration.clone(),
            connection: Mutex::new(None),
            attempts: 0,
        });
        Ok(match self.0 {
            sdk::DeliveryReactionMode::External => sdk::Component::DeliveryReaction(handler),
            sdk::DeliveryReactionMode::Transactional => {
                sdk::Component::TransactionalDeliveryReaction(handler)
            }
        }
        .into())
    }
}

struct Handler {
    descriptor: ComponentDescriptor,
    configuration: serde_json::Value,
    connection: Mutex<Option<rusqlite::Connection>>,
    attempts: usize,
}
impl Handler {
    fn mode(&self) -> &str {
        self.configuration["mode"].as_str().unwrap_or("normal")
    }
    async fn injected_failure(&self, operation: usize) -> anyhow::Result<()> {
        match self.mode() {
            "fail-second-once" if operation == 1 => {
                let path = self.configuration["signal"]
                    .as_str()
                    .ok_or_else(|| anyhow::anyhow!("one-shot fault requires a signal file"))?;
                match std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(path)
                {
                    // Permanent, so the graph stalls the delivery reaction with the
                    // operation prefix committed instead of retrying in
                    // place; only a later activation delivers the input.
                    Ok(_) => Err(drasi_contracts::DeliveryFailure::permanent(anyhow::anyhow!(
                        "fixture one-shot second operation failure"
                    ))
                    .into()),
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
                    Err(error) => Err(error.into()),
                }
            }
            "fail-second" if operation == 1 => {
                if let Some(path) = self.configuration["signal"].as_str() {
                    std::fs::write(path, b"failed")?;
                }
                // The destination rejects this operation every time.
                Err(drasi_contracts::DeliveryFailure::permanent(anyhow::anyhow!(
                    "fixture second operation failed"
                ))
                .into())
            }
            // The destination rejects this operation and the delivery reaction
            // records the skip with its own progress.
            "skip-second" if operation == 1 => Err(drasi_contracts::DeliveryFailure::skipped(
                anyhow::anyhow!("fixture second operation skipped"),
            )
            .into()),
            "pending" => {
                if let Some(path) = self.configuration["signal"].as_str() {
                    std::fs::write(path, b"entered")?;
                }
                std::future::pending().await
            }
            "panic" => panic!("fixture delivery reaction panic"),
            _ => Ok(()),
        }
    }
}
#[async_trait]
impl sdk::PluginComponent for Handler {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(self.configuration.clone())
    }
    async fn start(
        &mut self,
        _ctx: &mut drasi_plugin_sdk::lifecycle::StartContext,
    ) -> drasi_plugin_sdk::lifecycle::LifecycleResult {
        let result: anyhow::Result<()> = async {
            if let Some(path) = self.configuration["path"].as_str() {
                let connection = rusqlite::Connection::open(path)?;
                connection.execute_batch(
                    "CREATE TABLE IF NOT EXISTS effects(id TEXT PRIMARY KEY, operation INTEGER);
                 CREATE TABLE IF NOT EXISTS attempts(id TEXT, operation INTEGER);",
                )?;
                *self
                    .connection
                    .get_mut()
                    .map_err(|_| anyhow::anyhow!("fixture poisoned"))? = Some(connection);
            }
            Ok(())
        }
        .await;
        Ok(result?)
    }
    async fn stop(
        &mut self,
        _ctx: &drasi_plugin_sdk::lifecycle::StopContext,
    ) -> drasi_plugin_sdk::lifecycle::LifecycleResult {
        let result: anyhow::Result<()> = async {
            *self
                .connection
                .get_mut()
                .map_err(|_| anyhow::anyhow!("fixture poisoned"))? = None;
            Ok(())
        }
        .await;
        Ok(result?)
    }
    drasi_plugin_sdk::passive_lifecycle!(initialize, pause, resume, dispose);
}
#[derive(Debug)]
struct Retry;
impl std::fmt::Display for Retry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("fixture retry")
    }
}
impl std::error::Error for Retry {}

#[async_trait]
impl DeliveryHandler for Handler {
    fn delivery_guarantee(&self) -> drasi_contracts::DeliveryGuarantee {
        serde_json::from_value(self.configuration["deliveryGuarantee"].clone()).unwrap_or_default()
    }
    async fn handle(&mut self, item: DeliveryItem<'_>) -> anyhow::Result<()> {
        self.injected_failure(item.position.operation()).await?;
        let connection = self
            .connection
            .get_mut()
            .map_err(|_| anyhow::anyhow!("fixture poisoned"))?
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("fixture destination not open"))?;
        let transaction = connection.transaction()?;
        transaction.execute(
            "INSERT INTO attempts VALUES (?1, ?2)",
            rusqlite::params![item.id.as_str(), item.position.operation()],
        )?;
        transaction.execute(
            "INSERT OR IGNORE INTO effects VALUES (?1, ?2)",
            rusqlite::params![item.id.as_str(), item.position.operation()],
        )?;
        transaction.commit()?;
        self.attempts += 1;
        if self.mode() == "retry-once" && self.attempts == 1 {
            return Err(drasi_contracts::DeliveryFailure::transient(Retry).into());
        }
        Ok(())
    }
}
#[async_trait]
impl sdk::PluginTransactionalDeliveryReaction for Handler {
    async fn handle(
        &self,
        item: DeliveryItem<'_>,
        context: &sdk::HostTransactionContext<'_>,
    ) -> anyhow::Result<()> {
        let count = match context.get("count").await? {
            None => 0,
            Some(ElementValue::Integer(count)) => count,
            _ => anyhow::bail!("invalid fixture count"),
        };
        context
            .put("count", ElementValue::Integer(count + 1))
            .await?;
        if self.mode() == "ignore-state-error" {
            let _ = context.put("", ElementValue::Integer(0)).await;
        }
        self.injected_failure(item.position.operation()).await
    }
}
