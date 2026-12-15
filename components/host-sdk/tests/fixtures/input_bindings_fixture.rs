// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use anyhow::Context;
use async_trait::async_trait;
use drasi_contracts::{
    ChangeEnvelope, ComponentDescriptor, ComponentRole, DeliveryHandler, DeliveryItem,
    GraphChangeCodec, ImplementationIdentity, InputBinding, InputEnvelope, OutputEnvelope,
    PipeRequirements, PortDescriptor, PortDirection, PortId, ReactionCompletion, Schema,
};
use drasi_plugin_sdk as sdk;
use std::{io::Write, path::PathBuf, sync::Arc};

pub struct Factory;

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
            implementation: ImplementationIdentity::try_new(
                "fixture.continuous-model/input-bindings",
                "1",
            )
            .expect("fixture identity"),
            role: ComponentRole::ContinuousModel,
            configuration_version: 1,
            configuration: sdk::config::PublishedSchema::from_fields([(
                "observations",
                sdk::config::ValueType::String,
                true,
            )]),
            ports: [("in", PortDirection::Input), ("out", PortDirection::Output)]
                .into_iter()
                .map(|(name, direction)| {
                    PortDescriptor::new(
                        PortId::try_new(name).expect("fixture port"),
                        direction,
                        GraphChangeCodec::schema().descriptor().clone(),
                        PipeRequirements::default(),
                    )
                })
                .collect(),
            completion: None,
            capabilities: sdk::Capabilities {
                input_binding_updates: true,
                ..Default::default()
            },
            kind_capabilities: Default::default(),
            fingerprint_version: 1,
        }
    }

    fn create(
        &self,
        request: &sdk::wire::CreateRequest,
        _: sdk::ControlSender,
        _services: sdk::ServiceBindings,
    ) -> anyhow::Result<sdk::CreatedComponent> {
        Ok(
            sdk::Component::ContinuousModel(Box::new(ContinuousModel::new(
                request,
                self.metadata(),
            )?))
            .into(),
        )
    }
}

pub struct TransactionalFactory;

impl sdk::Factory for TransactionalFactory {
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
        let mut metadata = Factory.metadata();
        metadata.implementation = ImplementationIdentity::try_new(
            "fixture.continuous-model/input-binding-transactional",
            "1",
        )
        .expect("fixture identity");
        metadata.capabilities.transactional = true;
        metadata
    }

    fn create(
        &self,
        request: &sdk::wire::CreateRequest,
        _: sdk::ControlSender,
        _services: sdk::ServiceBindings,
    ) -> anyhow::Result<sdk::CreatedComponent> {
        Ok(
            sdk::Component::Transactional(Box::new(ContinuousModel::new(
                request,
                self.metadata(),
            )?))
            .into(),
        )
    }
}

struct ContinuousModel {
    descriptor: ComponentDescriptor,
    configuration: serde_json::Value,
    observations: PathBuf,
    bindings: Option<Vec<InputBinding>>,
}

impl ContinuousModel {
    fn new(
        request: &sdk::wire::CreateRequest,
        metadata: sdk::FactoryMetadata,
    ) -> anyhow::Result<Self> {
        let observations = request
            .configuration
            .get("observations")
            .and_then(serde_json::Value::as_str)
            .context("missing observations file")?;
        Ok(Self {
            descriptor: metadata.descriptor(request.id.clone())?,
            configuration: request.configuration.clone(),
            observations: PathBuf::from(observations),
            bindings: None,
        })
    }
}

#[async_trait]
impl sdk::PluginComponent for ContinuousModel {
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
            anyhow::ensure!(
                self.bindings.is_some(),
                "inputs were not bound before start"
            );
            Ok(())
        }
        .await;
        Ok(result?)
    }

    drasi_plugin_sdk::passive_lifecycle!(initialize, pause, resume, stop, dispose);
    fn input_bindings(&mut self) -> Option<&mut dyn sdk::PluginInputBindings> {
        Some(self)
    }
}

#[async_trait]
impl sdk::PluginInputBindings for ContinuousModel {
    async fn bind_inputs(&mut self, bindings: &[InputBinding]) -> anyhow::Result<()> {
        self.bindings = Some(bindings.to_vec());
        Ok(())
    }
}

#[async_trait]
impl sdk::PluginContinuousModel for ContinuousModel {
    async fn transform(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        let observation = serde_json::json!({
            "stream": input.envelope.system().stream().as_str(),
            "bindings": self.bindings.as_ref().context("missing input bindings")?,
        });
        let mut line = serde_json::to_vec(&observation)?;
        line.push(b'\n');
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.observations)?
            .write_all(&line)?;
        Ok(Vec::new())
    }
}

#[async_trait]
impl sdk::TransactionalComponent for ContinuousModel {
    fn transaction_input_schema(&self) -> Arc<Schema> {
        GraphChangeCodec::schema()
    }

    fn transaction_output_schema(&self) -> Arc<Schema> {
        GraphChangeCodec::schema()
    }

    async fn transform_in_transaction(
        &self,
        input: ChangeEnvelope,
        _: &sdk::HostTransactionContext<'_>,
    ) -> anyhow::Result<ChangeEnvelope> {
        Ok(input)
    }
}

pub struct SubscriberFactory;

impl sdk::Factory for SubscriberFactory {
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
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        Ok(request.delivery_reaction(
            drasi_plugin_sdk::contracts::DeliveryGuarantee::ExactlyOnce,
            drasi_contracts::PermanentFailurePolicy::Stall,
        ))
    }
    fn metadata(&self) -> sdk::FactoryMetadata {
        sdk::FactoryMetadata {
            implementation: ImplementationIdentity::try_new(
                "fixture.reaction/input-binding-subscriber",
                "1",
            )
            .expect("fixture identity"),
            role: ComponentRole::Reaction,
            configuration_version: 1,
            configuration: sdk::config::PublishedSchema::from_fields([(
                "observations",
                sdk::config::ValueType::String,
                true,
            )]),
            ports: vec![PortDescriptor::new(
                PortId::try_new("in").expect("fixture port"),
                PortDirection::Input,
                GraphChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
            completion: Some(ReactionCompletion::Handled),
            capabilities: sdk::Capabilities {
                input_binding_updates: true,
                services: sdk::HostServices {
                    delivery_reaction: Some(sdk::DeliveryReactionMode::External),
                    ..Default::default()
                },
                ..Default::default()
            },
            kind_capabilities: drasi_plugin_sdk::wire::kind_lists::delivery_reaction(),
            fingerprint_version: 1,
        }
    }

    fn create(
        &self,
        request: &sdk::wire::CreateRequest,
        _: sdk::ControlSender,
        _services: sdk::ServiceBindings,
    ) -> anyhow::Result<sdk::CreatedComponent> {
        let observations = request
            .configuration
            .get("observations")
            .and_then(serde_json::Value::as_str)
            .context("missing observations file")?;
        Ok(sdk::Component::DeliveryReaction(Box::new(Subscriber {
            descriptor: self.metadata().descriptor(request.id.clone())?,
            configuration: request.configuration.clone(),
            observations: PathBuf::from(observations),
            bound: false,
        }))
        .into())
    }
}

struct Subscriber {
    descriptor: ComponentDescriptor,
    configuration: serde_json::Value,
    observations: PathBuf,
    bound: bool,
}

#[async_trait]
impl sdk::PluginComponent for Subscriber {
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
            anyhow::ensure!(self.bound, "inputs were not bound before start");
            Ok(())
        }
        .await;
        Ok(result?)
    }

    drasi_plugin_sdk::passive_lifecycle!(initialize, pause, resume, stop, dispose);
    fn input_bindings(&mut self) -> Option<&mut dyn sdk::PluginInputBindings> {
        Some(self)
    }
}

#[async_trait]
impl sdk::PluginInputBindings for Subscriber {
    async fn bind_inputs(&mut self, bindings: &[InputBinding]) -> anyhow::Result<()> {
        std::fs::write(&self.observations, serde_json::to_vec(bindings)?)?;
        self.bound = true;
        Ok(())
    }
}

#[async_trait]
impl DeliveryHandler for Subscriber {
    async fn handle(&mut self, _: DeliveryItem<'_>) -> anyhow::Result<()> {
        Ok(())
    }
}
