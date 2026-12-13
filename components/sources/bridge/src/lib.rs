// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Bridge source plugin (`drasi.bridge/source`, factory
//! [`BridgeSourceFactory`]): the receiving endpoint of an inter-instance
//! bridge link. A volatile link admits frames into a bounded queue drained
//! through `next`; a durable link admits them through the Host's source
//! admission service into a dedicated admission journal. A volatile link
//! carries the producer's current contents too, which the source serves as
//! its readers' starting state (its output snapshot).
//!
//! Seal and drain are served on the link's own control lane
//! ([`BridgeEndpointControl`]), not through a Host resource. See `README.md`
//! in this crate; configuration, transports and TLS are described in
//! `drasi-bridge-common`.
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

use drasi_bridge_common::{config, definition};
use drasi_plugin_sdk::contracts::{ComponentRole, GraphChangeCodec};
use drasi_plugin_sdk::{
    contracts::ComponentDescription, wire::CreateRequest, wire::DescribeRequest, Capabilities,
    Component, ControlSender, CreatedComponent, Factory, FactoryMetadata, HostServices,
    PluginDefinition, ServiceBindings,
};
use std::sync::Arc;

pub use component::BridgeSource;
pub use drasi_bridge_common::{
    BridgeConfig, BridgeEndpointControl, BridgeError, ErrorCode, IngressCut, IngressDrainStatus,
    Limits, LinkStatus, Namespace, PortableDelivery, Profile, TlsRecipeKind, TlsResourceRecipe,
    TlsRole, Transport, BRIDGE_SOURCE,
};

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");

/// Creates [`BRIDGE_SOURCE`] sources.
pub struct BridgeSourceFactory;

/// Returns the plugin definition, linked statically or exported by the
/// library.
///
/// # Errors
///
/// Returns an error if the SDK refuses the definition.
pub fn plugin() -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        vec![Arc::new(BridgeSourceFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

impl Factory for BridgeSourceFactory {
    /// Describes the output: a durable link publishes through its required
    /// durable admission journal under a restart-stable producer identity; a
    /// volatile link under a new volatile identity on every construction.
    fn describe(&self, request: &DescribeRequest) -> anyhow::Result<ComponentDescription> {
        let config = definition::parse(
            &request.request,
            ComponentRole::Source,
            request.bound_durability("admission").is_some(),
        )?;
        Ok(config::receiver_description(
            &request.descriptor,
            config.profile,
        ))
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        definition::definition(ComponentRole::Source)
    }

    fn metadata(&self) -> FactoryMetadata {
        definition::metadata(
            ComponentRole::Source,
            Capabilities {
                services: HostServices {
                    source_admission: true,
                    ..Default::default()
                },
                output_snapshots: vec![drasi_plugin_sdk::contracts::PortId::output()],
                ..Capabilities::default()
            },
        )
        .with_record_namespace(drasi_plugin_sdk::contracts::definition::RecordNamespace::FromInput)
    }

    fn validate(&self, request: &drasi_plugin_sdk::wire::ValidateRequest) -> anyhow::Result<()> {
        definition::parse(
            &request.request,
            ComponentRole::Source,
            request.bound("admission"),
        )
        .map(drop)
    }
    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let config =
            definition::parse(request, ComponentRole::Source, services.admission.is_some())?;
        let scope = request
            .scope
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("the bridge source requires its graph scope"))?;
        Ok(Component::Source(Box::new(BridgeSource::new(
            config,
            scope.graph_id.clone(),
            services.admission,
        )?))
        .into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_definition_is_valid() {
        plugin().expect("valid bridge source plugin");
    }
}
