// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The bridge source (`drasi.source/bridge`, factory
//! [`BridgeSourceFactory`]): the receiving endpoint of a bridge link. A
//! volatile link admits frames into a bounded queue drained through `next`;
//! a durable link admits them through the Host's source admission service
//! into a dedicated admission journal. A volatile link carries the
//! producer's current contents too, which the source serves as its readers'
//! starting state (its output snapshot).
//!
//! Seal and drain are served on the link's own control lane
//! ([`BridgeEndpointControl`](crate::BridgeEndpointControl)), not through a
//! Host resource.
mod component;

use crate::{config, definition};
use drasi_plugin_sdk::contracts::ComponentRole;
use drasi_plugin_sdk::{
    contracts::InstanceDeclaration, wire::CreateRequest, wire::DeclareRequest, Capabilities,
    Component, ControlSender, CreatedComponent, Factory, FactoryMetadata, HostServices,
    ServiceBindings,
};

pub use component::BridgeSource;

/// Creates [`BRIDGE_SOURCE_KIND`](crate::BRIDGE_SOURCE_KIND) sources.
pub struct BridgeSourceFactory;

impl Factory for BridgeSourceFactory {
    /// Declares the output: a durable link publishes through its admission
    /// journal, of which it requires `persistence`, under a restart-stable
    /// producer identity; a volatile link under a new volatile identity on
    /// every construction, and serves the producer's current contents as
    /// its subscribers' starting state.
    fn declare(&self, request: &DeclareRequest) -> anyhow::Result<InstanceDeclaration> {
        let config = definition::parse(
            &request.request,
            ComponentRole::Source,
            request.bound("admission"),
        )?;
        Ok(config::receiver_declaration(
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
        .with_kind_capabilities(config::receiver_kind_capabilities())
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
mod tests;
