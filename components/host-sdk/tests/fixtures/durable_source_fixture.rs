// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A source that declares a restart-stable, replayable output and emits
//! nothing itself: hosts inject envelopes carrying a persistent producer
//! identity, so exactly-once consumers may be connected to it.

use async_trait::async_trait;
use drasi_contracts::{
    ComponentDescriptor, ComponentRole, GraphChangeCodec, ImplementationIdentity, OutputEnvelope,
    PipeRequirements, PortDescriptor, PortDirection, PortId,
};
use drasi_plugin_sdk as sdk;

pub struct Factory;

impl sdk::Factory for Factory {
    fn configuration(&self) -> sdk::config::Schema {
        sdk::config::Schema::from_published(
            <Self as drasi_plugin_sdk::Factory>::metadata(self).configuration,
            sdk::config::PublishedDetails {
                fields: [(
                    "stream".to_string(),
                    sdk::config::PublishedFieldDetails {
                        description: "Output stream.".into(),
                        ..Default::default()
                    },
                )]
                .into(),
            },
        )
    }
    fn describe(
        &self,
        request: &sdk::wire::DescribeRequest,
    ) -> anyhow::Result<sdk::contracts::ComponentDescription> {
        Ok(request.source_description(
            sdk::contracts::OutputDescription::DURABLE,
            sdk::contracts::ProgressPersistence::Durable,
        ))
    }
    fn metadata(&self) -> sdk::FactoryMetadata {
        sdk::FactoryMetadata {
            implementation: ImplementationIdentity::try_new("fixture/durable-source", "1")
                .expect("fixture identity"),
            role: ComponentRole::Source,
            configuration_version: 1,
            configuration: sdk::config::PublishedSchema {
                fields: [(
                    "stream".into(),
                    sdk::config::PublishedField {
                        constraint: None,
                        properties: None,
                        items: None,
                        derived: None,
                        location: false,
                        value_type: sdk::config::ValueType::String,
                        required: true,
                        secret: false,
                    },
                )]
                .into(),
                allow_additional: false,
                conditions: Vec::new(),
            },
            ports: vec![PortDescriptor::new(
                PortId::try_new("out").expect("fixture port"),
                PortDirection::Output,
                GraphChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
            completion: None,
            capabilities: sdk::Capabilities::default(),
        }
    }
    fn create(
        &self,
        request: &sdk::wire::CreateRequest,
        _: sdk::ControlSender,
        _: sdk::ServiceBindings,
    ) -> anyhow::Result<sdk::CreatedComponent> {
        Ok(sdk::Component::Source(Box::new(Source {
            descriptor: self.metadata().descriptor(request.id.clone())?,
            configuration: request.configuration.clone(),
        }))
        .into())
    }
}

struct Source {
    descriptor: ComponentDescriptor,
    configuration: serde_json::Value,
}

#[async_trait]
impl sdk::PluginComponent for Source {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(self.configuration.clone())
    }
    drasi_plugin_sdk::passive_lifecycle!();
}

#[async_trait]
impl sdk::PluginSource for Source {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        std::future::pending().await
    }
}
