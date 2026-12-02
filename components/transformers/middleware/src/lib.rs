// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.
#![warn(unreachable_pub)]

mod component;
mod stateful;

pub use stateful::{StatefulMiddlewareTransformerFactory, STANDARD_STATEFUL_MIDDLEWARE};

use drasi_contracts::{GraphChangeCodec, OutputProgress, PortId};
use drasi_plugin_sdk::{
    Capabilities, Component, ControlSender, CreateRequest, CreatedComponent, Factory,
    FactoryMetadata, PluginDefinition,
};
use std::sync::Arc;

pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
pub const STANDARD_MIDDLEWARE: &str = "drasi.standard/middleware";

/// Stateless middleware. Its current state is its input's current state,
/// transformed on read; [`StatefulMiddlewareTransformerFactory`] maintains that state.
pub struct MiddlewareTransformerFactory;

fn configuration_definition() -> drasi_plugin_sdk::ConfigDefinition {
    drasi_plugin_sdk::ConfigDefinition::try_new(drasi_middleware_common::Mode::Events.options())
        .expect("constant middleware configuration")
}

pub fn plugin() -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        vec![
            Arc::new(MiddlewareTransformerFactory),
            Arc::new(StatefulMiddlewareTransformerFactory),
        ],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

impl Factory for MiddlewareTransformerFactory {
    /// Outputs carry a new volatile producer identity on every construction.
    fn describe(
        &self,
        request: &drasi_plugin_sdk::wire::DescribeRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::ComponentDescription> {
        serde_json::from_value::<component::Configuration>(request.request.configuration.clone())?;
        Ok(request.volatile_transformer())
    }
    fn configuration_details(&self) -> drasi_plugin_sdk::ConfigDetails {
        configuration_definition().details()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::transformer(STANDARD_MIDDLEWARE, configuration_definition().schema())
            .with_capabilities(Capabilities {
                output_snapshots: vec![PortId::output()],
                output_projections: [(PortId::output(), PortId::input())].into(),
                input_binding_updates: true,
                output_progress: Some(OutputProgress::Origin),
                ..Capabilities::default()
            })
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: drasi_plugin_sdk::ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        Ok(Component::Transformer(Box::new(component::Middleware::new(
            self.metadata().descriptor(request.id.clone())?,
            request.configuration.clone(),
            request.scope.as_ref(),
        )?))
        .into())
    }
}
