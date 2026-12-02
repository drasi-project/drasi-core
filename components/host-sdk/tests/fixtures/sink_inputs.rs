// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Test-only stand-in for the graph's declared incoming edges. A sink created
//! outside a graph receives one binding per `outputs` alias, carried on the
//! stream `<component>/<port>`.

use anyhow::Result;
use drasi_contracts::{ComponentId, InputBinding, OutputEndpoint, PortId, StreamId};
use drasi_host_sdk::computation::{PluginComponentFactory, PluginComponentProxy};
use serde_json::Value;

#[allow(dead_code)]
pub fn inputs_for(configuration: &Value) -> Vec<InputBinding> {
    let outputs = configuration
        .get("outputs")
        .or_else(|| configuration.pointer("/settings/outputs"))
        .and_then(Value::as_object);
    outputs
        .into_iter()
        .flatten()
        .map(|(_, alias)| {
            let component = alias["component"].as_str().expect("alias component");
            let port = alias["port"].as_str().expect("alias port");
            InputBinding {
                input_port: PortId::try_new("in").expect("port"),
                output: OutputEndpoint::new(
                    ComponentId::try_new(component).expect("component"),
                    PortId::try_new(port).expect("port"),
                ),
                stream: StreamId::try_new(format!("{component}/{port}")).expect("stream"),
            }
        })
        .collect()
}

#[allow(dead_code)]
pub fn create(
    factory: &PluginComponentFactory,
    id: ComponentId,
    configuration: Value,
) -> Result<PluginComponentProxy> {
    let inputs = if factory.metadata().capabilities.binds_inputs {
        inputs_for(&configuration)
    } else {
        Vec::new()
    };
    factory.create_component_with_inputs(id, configuration, inputs)
}

#[allow(dead_code)]
pub fn create_with_identity(
    factory: &PluginComponentFactory,
    id: ComponentId,
    configuration: Value,
    identity: std::sync::Arc<drasi_host_sdk::computation::IdentityResource>,
) -> Result<PluginComponentProxy> {
    let inputs = inputs_for(&configuration);
    factory.create_component_with_services(
        id,
        configuration,
        None,
        drasi_host_sdk::computation::PluginServices {
            identity: Some(identity),
            ..Default::default()
        },
        inputs,
    )
}

/// An identity resource over the statically linked test identity provider
/// with `configuration`.
#[allow(dead_code)]
pub async fn test_identity(
    configuration: Value,
) -> Result<std::sync::Arc<drasi_host_sdk::computation::IdentityResource>> {
    use drasi_host_sdk::computation::{IdentityResource, PluginLibrary};
    let plugin = PluginLibrary::from_definition(drasi_identity_test_fixture::plugin()?)?;
    let factory = &plugin.provider_factories()[0];
    let provider = factory
        .create(drasi_plugin_sdk::ProviderCreateRequest {
            implementation: factory.metadata().implementation.clone(),
            configuration_version: factory.metadata().configuration_version,
            configuration,
            scope: drasi_plugin_sdk::ProviderScope {
                instance: "test".into(),
                graph: None,
                resource: "identity".into(),
            },
        })
        .await?;
    Ok(std::sync::Arc::new(IdentityResource::new(
        provider,
        Default::default(),
    )?))
}
