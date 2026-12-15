// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A Continuous Policy. Every input element is evaluated against
//! configured Rego modules and data, and its decision is maintained as an
//! output element. Factory: [`ContinuousPolicyFactory`]
//! (`drasi.continuous-model/policy`). See the crate README for configuration and
//! semantics.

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
mod decide;
mod digest;
mod output;
mod policy;
mod template;

use config::PolicyConfig;

use drasi_plugin_sdk::contracts::{ComponentUpdateMode, GraphChangeCodec, OutputProgress, PortId};
use drasi_plugin_sdk::{
    wire::CreateRequest, Capabilities, Component, ControlSender, CreatedComponent, Factory,
    FactoryMetadata, PluginDefinition, ServiceBindings,
};
use std::sync::Arc;

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The continuous model's factory kind.
pub const STANDARD_POLICY: &str = "drasi.continuous-model/policy";

/// The current decisions `out` gives a new subscriber.
fn starting_state() -> drasi_plugin_sdk::contracts::Claim {
    drasi_plugin_sdk::contracts::Claim::output(
        drasi_plugin_sdk::contracts::Capability::StartingState,
        PortId::output(),
    )
}

/// Constructs independent, initially empty Continuous Policies.
pub struct ContinuousPolicyFactory;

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
        vec![Arc::new(ContinuousPolicyFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
#[allow(missing_docs, reason = "The shared SDK macro emits ABI entry points.")]
mod plugin_exports {
    drasi_plugin_sdk::export_plugin!(super::plugin());
}

impl ContinuousPolicyFactory {
    /// The factory's own rules that its schema cannot express, and the
    /// Rego construction compiles.
    fn check(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<PolicyConfig> {
        let config = config::PolicyConfig::parse(request.request.configuration.clone())?;
        policy::CompiledPolicy::compile(&config)?;
        Ok(config)
    }
}

impl Factory for ContinuousPolicyFactory {
    /// Declares a volatile continuous model: outputs carry a new producer
    /// identity on every construction, and give a new subscriber the current
    /// decisions. With the derived `bootstrap` setting it takes its inputs'
    /// current state at every start.
    fn declare(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        let config = self.check(request)?;
        Ok(request
            .volatile_continuous_model()
            .with_relations(
                drasi_plugin_sdk::contracts::ComponentDescription::undeclared()
                    .with_upstream_initial_state(config.bootstrap),
            )
            .providing(starting_state()))
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        PolicyConfig::definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::continuous_model(STANDARD_POLICY, &PolicyConfig::definition())
            .with_capabilities(Capabilities {
                continuations: true,
                // Decisions that changed while the object was stopped are
                // emitted right after a start.
                startup_continuation: true,
                bounded_bootstrap: Some(PortId::input()),
                bootstrap_optional: true,
                output_snapshots: vec![PortId::output()],
                output_progress: Some(OutputProgress::Origin),
                erases_owned_state: true,
                management: true,
                update_modes: vec![ComponentUpdateMode::InPlace],
                ..Capabilities::default()
            })
            .with_record_namespace(
                drasi_plugin_sdk::contracts::definition::RecordNamespace::FromInput,
            )
            .with_kind_capabilities(
                drasi_plugin_sdk::wire::kind_lists::volatile_continuous_model()
                    .with_provides(starting_state()),
            )
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        Ok(
            Component::ContinuousModel(Box::new(component::ContinuousPolicy::new(
                self.metadata().descriptor(request.id.clone())?,
                request.configuration.clone(),
                request.scope.as_ref(),
            )?))
            .into(),
        )
    }
}
