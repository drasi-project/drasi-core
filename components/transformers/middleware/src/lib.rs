// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Middleware transformers: the `drasi-middleware-common` pipeline of
//! middleware kinds (`decoder`, `map`, `parse_json`, `promote`, `relabel`)
//! as a stateless transformer (`drasi.standard/middleware`,
//! [`MiddlewareTransformerFactory`]) and as a stateful one that maintains
//! the transformed current state (`drasi.standard/stateful-middleware`,
//! [`StatefulMiddlewareTransformerFactory`]). See `README.md` in this crate.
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
mod stateful;
#[cfg(test)]
mod tests;

pub use stateful::{StatefulMiddlewareTransformerFactory, STANDARD_STATEFUL_MIDDLEWARE};

use drasi_plugin_sdk::contracts::{GraphChangeCodec, OutputProgress, PortId};
use drasi_plugin_sdk::{
    wire::CreateRequest, Capabilities, Component, ControlSender, CreatedComponent, Factory,
    FactoryMetadata, PluginDefinition,
};
use std::sync::Arc;

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// Factory kind of the stateless middleware transformer.
pub const STANDARD_MIDDLEWARE: &str = "drasi.standard/middleware";

/// The current state a transformer's `out` gives a new reader.
fn starting_state() -> drasi_plugin_sdk::contracts::Claim {
    drasi_plugin_sdk::contracts::Claim::output(
        drasi_plugin_sdk::contracts::Capability::StartingState,
        PortId::output(),
    )
}

/// Stateless middleware. Its current state is its input's current state,
/// transformed on read; [`StatefulMiddlewareTransformerFactory`] maintains that state.
pub struct MiddlewareTransformerFactory;

fn definition() -> drasi_plugin_sdk::config::Schema {
    drasi_plugin_sdk::config::Schema::new(drasi_middleware_common::Mode::Events.options())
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
        vec![
            Arc::new(MiddlewareTransformerFactory),
            Arc::new(StatefulMiddlewareTransformerFactory),
        ],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

impl MiddlewareTransformerFactory {
    /// The factory's own rules that its schema cannot express.
    fn check(&self, request: &drasi_plugin_sdk::wire::DeclareRequest) -> anyhow::Result<()> {
        component::parse(request.request.configuration.clone()).map(drop)
    }
}

impl Factory for MiddlewareTransformerFactory {
    /// Declares a volatile transformer: outputs carry a new producer
    /// identity on every construction, and give a new reader the current
    /// state, which is its input's, transformed on read.
    fn declare(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        self.check(request)?;
        Ok(request.volatile_transformer().providing(starting_state()))
    }
    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::transformer(STANDARD_MIDDLEWARE, &definition())
            .with_capabilities(Capabilities {
                output_snapshots: vec![PortId::output()],
                output_projections: [(PortId::output(), PortId::input())].into(),
                input_binding_updates: true,
                output_progress: Some(OutputProgress::Origin),
                ..Capabilities::default()
            })
            .with_record_namespace(
                drasi_plugin_sdk::contracts::definition::RecordNamespace::FromInput,
            )
            .with_kind_capabilities(
                drasi_plugin_sdk::wire::kind_lists::volatile_transformer()
                    .with_provides(starting_state()),
            )
    }
    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: drasi_plugin_sdk::ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        Ok(
            Component::Transformer(Box::new(component::MiddlewareTransformer::new(
                self.metadata().descriptor(request.id.clone())?,
                request.configuration.clone(),
                request.scope.as_ref(),
            )?))
            .into(),
        )
    }
}
