// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A stateful view of complete input elements, distinct from stateless event
//! middleware. The view is one implementation of the shared stateful-transformer
//! runtime: its retained inputs, the outputs each input produced and its output
//! are durable, and it bootstraps, follows, replays and rebuilds like any other
//! stateful transformer. See the crate README for mapping semantics.

#![deny(unused, missing_docs)]
#![warn(unreachable_pub)]

mod logic;
mod mapping;
mod state;
#[cfg(test)]
mod tests;

use anyhow::Context;
use drasi_contracts::GraphChangeCodec;
use drasi_middleware_common::Mode;
use drasi_plugin_sdk::{
    transformer::{self, StatefulTransformer},
    Component, ConfigDefinition, ControlSender, CreateRequest, CreatedComponent, Factory,
    FactoryMetadata, PluginDefinition, ServiceBindings,
};
use std::sync::Arc;

/// Plugin library identity.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The stateful view's implementation name.
pub const STANDARD_VIEW: &str = "drasi.standard/view";

/// Constructs stateful view transformers.
pub struct ViewTransformerFactory;

fn configuration_definition() -> ConfigDefinition {
    ConfigDefinition::try_new(
        Mode::Images
            .options()
            .into_iter()
            .chain(transformer::configuration_options()),
    )
    .expect("constant view configuration")
}

/// The plugin definition, suitable for static registration or native export.
pub fn plugin() -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        vec![Arc::new(ViewTransformerFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
#[allow(missing_docs, reason = "The shared SDK macro emits ABI entry points.")]
mod plugin_exports {
    drasi_plugin_sdk::export_plugin!(super::plugin());
}

impl Factory for ViewTransformerFactory {
    fn describe(
        &self,
        request: &drasi_plugin_sdk::wire::DescribeRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::ComponentDescription> {
        transformer::describe(request)
    }

    fn configuration_details(&self) -> drasi_plugin_sdk::ConfigDetails {
        configuration_definition().details()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::transformer(STANDARD_VIEW, configuration_definition().schema())
            .with_capabilities(transformer::capabilities(false))
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let (logic, settings) = logic::ViewLogic::create(request)?;
        Ok(Component::Transformer(Box::new(StatefulTransformer::new(
            request,
            self.metadata().descriptor(request.id.clone())?,
            services
                .processing
                .context("the view requires host-owned processing")?,
            logic,
            settings,
        )?))
        .into())
    }
}
