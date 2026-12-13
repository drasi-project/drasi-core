// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A Rego policy transformer. Every input element is evaluated against
//! configured Rego modules and data, and its decision is maintained as an
//! output element. Factory: [`PolicyTransformerFactory`]
//! (`drasi.standard/policy`). See the crate README for configuration and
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
    lifecycle::Assessment, wire::CreateRequest, wire::UpdateRequest, Capabilities, Component,
    ControlSender, CreatedComponent, Factory, FactoryMetadata, PluginDefinition, ServiceBindings,
    UpdatePlanner,
};
use std::sync::Arc;

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The transformer's factory kind.
pub const STANDARD_POLICY: &str = "drasi.standard/policy";

/// The current decisions `out` gives a new reader.
fn starting_state() -> drasi_plugin_sdk::contracts::Claim {
    drasi_plugin_sdk::contracts::Claim::output(
        drasi_plugin_sdk::contracts::Capability::StartingState,
        PortId::output(),
    )
}

/// Constructs independent, initially empty policy transformers.
pub struct PolicyTransformerFactory;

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
        vec![Arc::new(PolicyTransformerFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
#[allow(missing_docs, reason = "The shared SDK macro emits ABI entry points.")]
mod plugin_exports {
    drasi_plugin_sdk::export_plugin!(super::plugin());
}

impl PolicyTransformerFactory {
    /// The factory's own rules that its schema cannot express, and the
    /// Rego construction compiles.
    fn check(&self, request: &drasi_plugin_sdk::wire::DeclareRequest) -> anyhow::Result<()> {
        let config = config::PolicyConfig::parse(request.request.configuration.clone())?;
        policy::CompiledPolicy::compile(&config).map(drop)
    }
}

impl Factory for PolicyTransformerFactory {
    /// Declares a volatile transformer: outputs carry a new producer
    /// identity on every construction, and give a new reader the current
    /// decisions.
    fn declare(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        self.check(request)?;
        Ok(request.volatile_transformer().providing(starting_state()))
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        PolicyConfig::definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::transformer(STANDARD_POLICY, &PolicyConfig::definition())
            .with_capabilities(Capabilities {
                continuations: true,
                output_snapshots: vec![PortId::output()],
                output_progress: Some(OutputProgress::Origin),
                erases_owned_state: true,
                management: true,
                update_modes: vec![ComponentUpdateMode::InPlace, ComponentUpdateMode::Recreate],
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

    fn update_planner(&self) -> Option<&dyn UpdatePlanner> {
        Some(self)
    }
    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        Ok(
            Component::Transformer(Box::new(component::PolicyTransformer::new(
                self.metadata().descriptor(request.id.clone())?,
                request.configuration.clone(),
                request.scope.as_ref(),
            )?))
            .into(),
        )
    }
}

impl UpdatePlanner for PolicyTransformerFactory {
    fn assess(&self, request: &UpdateRequest) -> anyhow::Result<Assessment> {
        component::assess(request)
    }
}
