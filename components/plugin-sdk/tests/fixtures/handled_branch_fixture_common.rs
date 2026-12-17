// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use async_trait::async_trait;
use drasi_contracts::{
    ComponentDescriptor, ComponentRole, ImplementationIdentity, InputEnvelope, OutputEnvelope,
    PortDescriptor, PortDirection, PortId, QueryChangeCodec, StreamId, SystemMetadata,
};
use drasi_plugin_sdk::{self as sdk, PluginComponent, PluginContinuations, PluginContinuousModel};
use std::sync::Arc;

struct Factory;
impl sdk::Factory for Factory {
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
        _: &sdk::wire::DeclareRequest,
    ) -> anyhow::Result<sdk::contracts::InstanceDeclaration> {
        Ok(sdk::contracts::InstanceDeclaration::undeclared())
    }
    fn metadata(&self) -> sdk::FactoryMetadata {
        sdk::FactoryMetadata {
            implementation: ImplementationIdentity::try_new(
                "test.continuous-model/handled-branch",
                "1",
            )
            .expect("literal"),
            role: ComponentRole::ContinuousModel,
            configuration_version: 1,
            configuration: sdk::config::PublishedSchema {
                fields: Default::default(),
                allow_additional: false,
                conditions: Vec::new(),
            },
            ports: [("in", PortDirection::Input), ("out", PortDirection::Output)]
                .into_iter()
                .map(|(id, direction)| {
                    PortDescriptor::new(
                        PortId::try_new(id).expect("literal"),
                        direction,
                        QueryChangeCodec::schema().descriptor().clone(),
                        Default::default(),
                    )
                })
                .collect(),
            completion: None,
            capabilities: sdk::Capabilities {
                continuations: true,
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
        _: sdk::ServiceBindings,
    ) -> anyhow::Result<sdk::CreatedComponent> {
        Ok(sdk::CreatedComponent {
            component: sdk::Component::ContinuousModel(Box::new(ContinuousModel {
                descriptor: self.metadata().descriptor(request.id.clone())?,
                input: None,
                sequence: 0,
            })),
            control_handler: None,
        })
    }
}

struct ContinuousModel {
    descriptor: ComponentDescriptor,
    input: Option<InputEnvelope>,
    sequence: u64,
}
#[async_trait]
impl PluginComponent for ContinuousModel {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::json!({}))
    }
    async fn start(
        &mut self,
        _: &mut sdk::lifecycle::StartContext,
    ) -> sdk::lifecycle::LifecycleResult {
        let result: anyhow::Result<()> = async { Ok(()) }.await;
        Ok(result?)
    }
    async fn stop(&mut self, _: &sdk::lifecycle::StopContext) -> sdk::lifecycle::LifecycleResult {
        let result: anyhow::Result<()> = async {
            self.input = None;
            Ok(())
        }
        .await;
        Ok(result?)
    }
    drasi_plugin_sdk::passive_lifecycle!(initialize, pause, resume, dispose);
}
#[async_trait]
impl PluginContinuousModel for ContinuousModel {
    async fn transform(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        anyhow::ensure!(self.input.is_none(), "fixture input already retained");
        self.input = Some(input);
        Ok(Vec::new())
    }

    fn continuations(&mut self) -> Option<&mut dyn PluginContinuations> {
        Some(self)
    }
}

#[async_trait]
impl PluginContinuations for ContinuousModel {
    fn has_pending_emissions(&self) -> bool {
        self.input.is_some()
    }

    async fn continue_transform(&mut self) -> anyhow::Result<Vec<OutputEnvelope>> {
        let input = self
            .input
            .take()
            .ok_or_else(|| anyhow::anyhow!("fixture input missing"))?;
        self.sequence += 1;
        let stream = StreamId::try_new("plugin/out")?;
        let envelope = input.envelope.derive(
            drasi_contracts::emission_id(&stream, self.sequence)?,
            input.envelope.changes().clone(),
            SystemMetadata::new(stream, self.sequence),
        );
        Ok(vec![OutputEnvelope::new(PortId::try_new("out")?, envelope)
            .with_execution_context(input.execution_context)])
    }
}

pub(crate) fn definition() -> anyhow::Result<sdk::PluginDefinition> {
    sdk::PluginDefinition::new(
        "test/handled-branch-fixture",
        "1",
        vec![Arc::new(Factory)],
        vec![QueryChangeCodec::schema()],
    )
}
