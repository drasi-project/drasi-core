// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use anyhow::Context;
use async_trait::async_trait;
use drasi_contracts::{
    ComponentDescriptor, ComponentRole, GraphChangeCodec, ImplementationIdentity, InputEnvelope,
    OutputEnvelope, PipeRequirements, PortDescriptor, PortDirection, PortId, StreamId,
};
use drasi_core::models::{ElementReference, SourceChange};
use drasi_plugin_sdk as sdk;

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
                "fixture.continuous-model/indexed-processing",
                "1",
            )
            .expect("fixture identity"),
            role: ComponentRole::ContinuousModel,
            configuration_version: 1,
            configuration: sdk::config::PublishedSchema::from_fields([(
                "fail",
                sdk::config::ValueType::Boolean,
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
                indexed_processing: true,
                erases_owned_state: true,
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
        services: sdk::ServiceBindings,
    ) -> anyhow::Result<sdk::CreatedComponent> {
        let processing = services
            .processing
            .ok_or_else(|| anyhow::anyhow!("fixture requires its declared processing binding"))?;
        Ok(sdk::Component::ContinuousModel(Box::new(ContinuousModel {
            descriptor: self.metadata().descriptor(request.id.clone())?,
            configuration: request.configuration.clone(),
            fail: request.configuration["fail"]
                .as_bool()
                .context("missing fail configuration")?,
            processing,
        }))
        .into())
    }
}

struct ContinuousModel {
    descriptor: ComponentDescriptor,
    configuration: serde_json::Value,
    fail: bool,
    processing: sdk::HostProcessing,
}

#[async_trait]
impl sdk::PluginComponent for ContinuousModel {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(self.configuration.clone())
    }
    drasi_plugin_sdk::passive_lifecycle!(start, stop);
    async fn dispose(
        &mut self,
        ctx: &drasi_plugin_sdk::lifecycle::DisposeContext,
    ) -> drasi_plugin_sdk::lifecycle::LifecycleResult {
        if !ctx.erases_owned_state() {
            return Ok(());
        }
        let result: anyhow::Result<()> = async {
            self.processing
                .run(|context| async move {
                    context
                        .delete_element(&ElementReference::new("source", "1"))
                        .await?;
                    Ok(())
                })
                .await
        }
        .await;
        Ok(result?)
    }
    drasi_plugin_sdk::passive_lifecycle!(initialize, pause, resume);
}

#[async_trait]
impl sdk::PluginContinuousModel for ContinuousModel {
    async fn transform(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        let changes = GraphChangeCodec::decode_changes(&input.envelope)?;
        let [SourceChange::Insert { element }] = changes.as_slice() else {
            anyhow::bail!("fixture expects exactly one insertion");
        };
        let element = element.clone();
        let fail = self.fail;
        self.processing
            .run(move |context| async move {
                context.set_element(&element, &[0]).await?;
                anyhow::ensure!(
                    context.get_element(element.reference()).await? == Some(element.clone()),
                    "read-your-writes was not preserved"
                );
                anyhow::ensure!(
                    context
                        .get_slot_element(0, element.reference())
                        .await?
                        .is_some(),
                    "slot membership was not preserved"
                );
                anyhow::ensure!(!fail, "intentional fixture rollback");
                Ok(())
            })
            .await?;
        Ok(vec![OutputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("out")?,
            envelope: GraphChangeCodec::derive_changes(
                &input.envelope,
                &changes,
                StreamId::try_new(format!("{}/out", self.descriptor.id()))?,
                input.envelope.system().sequence(),
            )?,
        }])
    }
}
