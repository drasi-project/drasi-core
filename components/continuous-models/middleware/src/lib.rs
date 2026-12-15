// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Continuous Middleware: the `drasi-middleware-common` pipeline of
//! middleware kinds (`decoder`, `map`, `parse_json`, `promote`, `relabel`)
//! as a stateless continuous model (`drasi.continuous-model/middleware`,
//! [`ContinuousMiddlewareFactory`]) and as a stateful one that maintains
//! the transformed current state (`drasi.continuous-model/stateful-middleware`,
//! [`StatefulContinuousMiddlewareFactory`]). See `README.md` in this crate.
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

pub use stateful::{StatefulContinuousMiddlewareFactory, STANDARD_STATEFUL_MIDDLEWARE};

use drasi_plugin_sdk::contracts::{GraphChangeCodec, OutputProgress, PortId};
use drasi_plugin_sdk::{
    wire::CreateRequest, Capabilities, Component, ControlSender, CreatedComponent, Factory,
    FactoryMetadata, PluginDefinition,
};
use std::sync::Arc;

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// Factory kind of the stateless Continuous Middleware.
pub const STANDARD_MIDDLEWARE: &str = "drasi.continuous-model/middleware";

/// The current state a continuous model's `out` gives a new subscriber.
fn starting_state() -> drasi_plugin_sdk::contracts::Claim {
    drasi_plugin_sdk::contracts::Claim::output(
        drasi_plugin_sdk::contracts::Capability::StartingState,
        PortId::output(),
    )
}

/// Stateless middleware. Its current state is its input's current state,
/// transformed on read; [`StatefulContinuousMiddlewareFactory`] maintains that state.
pub struct ContinuousMiddlewareFactory;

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
            Arc::new(ContinuousMiddlewareFactory),
            Arc::new(StatefulContinuousMiddlewareFactory),
        ],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

impl Factory for ContinuousMiddlewareFactory {
    /// Declares a volatile continuous model: outputs carry a new producer
    /// identity on every construction. A pipeline without an event map
    /// gives a new subscriber the current state, which is its input's,
    /// transformed on read: it relays its input's starting state, so it
    /// gives it only when its input's producer does.
    fn declare(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        let configuration = component::parse(request.request.configuration.clone())?;
        let declaration = request.volatile_continuous_model();
        Ok(if configuration.projectable() {
            let relations = declaration
                .relations
                .clone()
                .with_relayed_starting_state(PortId::output(), PortId::input());
            declaration
                .with_relations(relations)
                .providing(starting_state())
        } else {
            declaration
        })
    }
    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::continuous_model(STANDARD_MIDDLEWARE, &definition())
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
                drasi_plugin_sdk::wire::kind_lists::volatile_continuous_model()
                    .with_may_provide(starting_state()),
            )
    }
    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: drasi_plugin_sdk::ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        Ok(
            Component::ContinuousModel(Box::new(component::ContinuousMiddleware::new(
                self.metadata().descriptor(request.id.clone())?,
                request.configuration.clone(),
                request.scope.as_ref(),
            )?))
            .into(),
        )
    }
}
