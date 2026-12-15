// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A stateful view of complete input elements, distinct from stateless event
//! middleware. The view is one implementation of the shared stateful continuous model
//! runtime: its retained inputs, the outputs each input produced and its output
//! are durable, and it bootstraps, follows, replays and rebuilds like any other
//! stateful continuous model. Factory: [`ContinuousViewFactory`]
//! (`drasi.continuous-model/view`). See the crate README for mapping semantics.

#![deny(unused, missing_docs)]
#![warn(unreachable_pub)]
// No panics in library code (see the root AGENTS.md); test code is exempt.
#![cfg_attr(
    not(test),
    warn(
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented,
        clippy::undocumented_unsafe_blocks,
        clippy::print_stderr
    )
)]
mod component;
mod config;
mod mapping;
mod state;
#[cfg(test)]
mod tests;

use anyhow::Context;
use drasi_middleware_common::Mode;
use drasi_plugin_sdk::contracts::GraphChangeCodec;
use drasi_plugin_sdk::{
    config::Schema,
    continuous_model::{self, StatefulContinuousModel},
    wire::CreateRequest,
    Component, ControlSender, CreatedComponent, Factory, FactoryMetadata, PluginDefinition,
    ServiceBindings,
};
use std::sync::Arc;

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The view's factory kind.
pub const STANDARD_VIEW: &str = "drasi.continuous-model/view";

/// Constructs stateful Continuous Views.
pub struct ContinuousViewFactory;

fn definition() -> Schema {
    Schema::new(
        Mode::Images
            .options()
            .into_iter()
            .chain(continuous_model::configuration_fields()),
    )
}

/// Returns the plugin definition, linked statically or exported by the
/// dynamic library.
///
/// # Errors
///
/// Returns an error if the SDK refuses the definition.
pub fn plugin() -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        vec![Arc::new(ContinuousViewFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
#[allow(missing_docs, reason = "The shared SDK macro emits ABI entry points.")]
mod plugin_exports {
    drasi_plugin_sdk::export_plugin!(super::plugin());
}

impl ContinuousViewFactory {
    /// The factory's own rules that its schema cannot express.
    fn check(&self, request: &drasi_plugin_sdk::wire::DeclareRequest) -> anyhow::Result<()> {
        component::ViewLogic::check(&request.request)
    }
}

impl Factory for ContinuousViewFactory {
    fn declare(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        self.check(request)?;
        continuous_model::declare(request)
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::continuous_model(STANDARD_VIEW, &definition())
            .with_capabilities(continuous_model::capabilities(false))
            .with_record_namespace(
                drasi_plugin_sdk::contracts::definition::RecordNamespace::FromInput,
            )
            .with_kind_capabilities(continuous_model::kind_capabilities())
    }
    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let (logic, settings) = component::ViewLogic::create(request)?;
        Ok(
            Component::ContinuousModel(Box::new(StatefulContinuousModel::new(
                request,
                self.metadata().descriptor(request.id.clone())?,
                services
                    .processing
                    .context("the view requires host-owned processing")?,
                logic,
                settings,
            )?))
            .into(),
        )
    }
}
