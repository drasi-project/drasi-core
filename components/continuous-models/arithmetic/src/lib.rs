// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Continuous Arithmetic (`drasi.continuous-model/arithmetic`, factory
//! [`ContinuousArithmeticFactory`]).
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

use drasi_plugin_sdk::contracts::{GraphChangeCodec, OutputProgress};
use drasi_plugin_sdk::{
    wire::CreateRequest, Capabilities, Component, ControlSender, CreatedComponent, Factory,
    FactoryMetadata, PluginDefinition,
};
use std::sync::Arc;

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The continuous model's factory kind.
pub const ARITHMETIC_KIND: &str = "drasi.continuous-model/arithmetic";

/// Creates [`ARITHMETIC_KIND`] continuous models.
pub struct ContinuousArithmeticFactory;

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
        vec![Arc::new(ContinuousArithmeticFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

impl ContinuousArithmeticFactory {
    /// The factory's own rules that its schema cannot express.
    fn check(&self, request: &drasi_plugin_sdk::wire::DeclareRequest) -> anyhow::Result<()> {
        config::ArithmeticConfig::parse(request.request.configuration.clone()).map(drop)
    }
}

impl Factory for ContinuousArithmeticFactory {
    /// Describes a volatile continuous model: outputs carry a new producer identity
    /// on every construction, scoped to the constructing instance and graph.
    fn declare(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        self.check(request)?;
        Ok(request.volatile_continuous_model())
    }
    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        config::definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::continuous_model(ARITHMETIC_KIND, &config::definition())
            .with_capabilities(Capabilities {
                transactional: true,
                // Each output is a record this model computes and numbers:
                // it carries the model's own producer identity, new on every
                // construction, and owns its progress boundary.
                output_progress: Some(OutputProgress::Origin),
                ..Capabilities::default()
            })
            .with_record_namespace(
                drasi_plugin_sdk::contracts::definition::RecordNamespace::FromInput,
            )
            .with_kind_capabilities(drasi_plugin_sdk::wire::kind_lists::volatile_continuous_model())
    }
    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: drasi_plugin_sdk::ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        Ok(
            Component::Transactional(Box::new(component::ContinuousArithmetic::new(
                self.metadata().descriptor(request.id.clone())?,
                request.configuration.clone(),
                request.scope.as_ref(),
            )?))
            .into(),
        )
    }
}
