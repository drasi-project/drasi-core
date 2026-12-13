// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Arithmetic transformer (`drasi.standard/arithmetic`, factory
//! [`ArithmeticTransformerFactory`]).
//!
//! Computes `(value + add) * multiply` on a configured integer property of
//! each changed element, with checked overflow and explicit type errors, and
//! writes the number of batches handled so far into `counterProperty`. Its
//! output is volatile unless it takes part in a host transaction, where the
//! host owns state and output commit, rollback and replay. See `README.md`
//! in this crate.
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

use drasi_plugin_sdk::contracts::GraphChangeCodec;
use drasi_plugin_sdk::{
    wire::CreateRequest, Capabilities, Component, ControlSender, CreatedComponent, Factory,
    FactoryMetadata, PluginDefinition,
};
use std::sync::Arc;

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The transformer's factory kind.
pub const STANDARD_ARITHMETIC: &str = "drasi.standard/arithmetic";

/// Creates [`STANDARD_ARITHMETIC`] transformers.
pub struct ArithmeticTransformerFactory;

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
        vec![Arc::new(ArithmeticTransformerFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

impl ArithmeticTransformerFactory {
    /// The factory's own rules that its schema cannot express.
    fn check(&self, request: &drasi_plugin_sdk::wire::DeclareRequest) -> anyhow::Result<()> {
        component::parse(request.request.configuration.clone()).map(drop)
    }
}

impl Factory for ArithmeticTransformerFactory {
    /// Describes a volatile transformer: outputs carry a new producer identity
    /// on every construction.
    fn declare(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        self.check(request)?;
        Ok(request.volatile_transformer())
    }
    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        config::definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::transformer(STANDARD_ARITHMETIC, &config::definition())
            .with_capabilities(Capabilities {
                transactional: true,
                // Outputs carry a producer identity that is new on every construction.
                ..Capabilities::default()
            })
            .with_record_namespace(
                drasi_plugin_sdk::contracts::definition::RecordNamespace::FromInput,
            )
            .with_kind_capabilities(drasi_plugin_sdk::wire::kind_lists::volatile_transformer())
    }
    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: drasi_plugin_sdk::ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        Ok(
            Component::Transactional(Box::new(component::ArithmeticTransformer::new(
                self.metadata().descriptor(request.id.clone())?,
                request.configuration.clone(),
            )?))
            .into(),
        )
    }
}
