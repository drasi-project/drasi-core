// Copyright 2026 The Drasi Authors.
// SPDX-License-Identifier: Apache-2.0

//! Kubernetes list/watch source (`drasi.source/kubernetes`).
//!
//! Arbitrary discoverable kinds, including CRDs, become nodes with stable
//! UID-based keys and optional OWNS relations. Output is volatile, not replay.
//! See DESIGN.md and CONFIGURATION.md for recovery and connection semantics.
#![warn(unreachable_pub)]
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
pub mod config;
mod credentials;
mod worker;

use drasi_kubernetes_common::{DefaultClientProvider, SharedClientProvider};
use drasi_plugin_sdk::contracts::{
    definition::RecordNamespace, Capability, Claim, ComponentDescription, GraphChangeCodec,
    IdentityGrade, InstanceDeclaration, KindCapabilities, PortId,
};
use drasi_plugin_sdk::{
    wire::{CreateRequest, DeclareRequest},
    ActivationCredentialContext, ActivationCredentialEndpoint, Capabilities, Component,
    ControlSender, CreatedComponent, Factory, FactoryMetadata, HostServices, PluginDefinition,
    ServiceBindings,
};
use std::sync::Arc;

pub use config::KubernetesSourceConfig;

pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
pub const KUBERNETES_KIND: &str = "drasi.source/kubernetes";

/// Creates Kubernetes sources without performing I/O.
pub struct KubernetesSourceFactory {
    client: SharedClientProvider,
}

impl Default for KubernetesSourceFactory {
    fn default() -> Self {
        Self::with_client_provider(Arc::new(DefaultClientProvider))
    }
}

impl KubernetesSourceFactory {
    pub fn with_client_provider(client: SharedClientProvider) -> Self {
        Self { client }
    }
}

pub fn plugin() -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        vec![Arc::new(KubernetesSourceFactory::default())],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

impl Factory for KubernetesSourceFactory {
    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::source(KUBERNETES_KIND, &config::definition())
            .with_record_namespace(RecordNamespace::ComponentId)
            .with_capabilities(Capabilities {
                services: HostServices {
                    activation_credentials: true,
                    credentials: true,
                    ..Default::default()
                },
                output_snapshots: vec![PortId::output()],
                ..Default::default()
            })
            .with_kind_capabilities(
                KindCapabilities::new()
                    .with_provides(Claim::any_output(Capability::OutputIdentity(
                        IdentityGrade::Volatile,
                    )))
                    .with_provides(Claim::any_output(Capability::StartingState))
                    .with_may_require(Claim::component(Capability::Identity)),
            )
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        config::definition()
    }

    fn declare(&self, request: &DeclareRequest) -> anyhow::Result<InstanceDeclaration> {
        let config = KubernetesSourceConfig::from_value(&request.request.configuration)?;
        let mut declaration =
            request
                .volatile_outputs()
                .with_relations(ComponentDescription::undeclared().with_element_identity(
                    config.selection.element_identity_for(&config.connection),
                ))
                .providing(Claim::output(Capability::StartingState, PortId::output()));
        if request.bound("identity") {
            config.connection.endpoint()?;
            declaration = declaration.requiring(Claim::component(Capability::Identity));
        }
        Ok(declaration)
    }

    fn create(
        &self,
        request: &CreateRequest,
        _: ControlSender,
        services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        Ok(Component::Source(Box::new(component::KubernetesSource::new(
            self.metadata().descriptor(request.id.clone())?,
            KubernetesSourceConfig::from_value(&request.configuration)?,
            request.scope.as_ref(),
            self.client.clone(),
            services.credentials,
        )))
        .into())
    }

    fn activation_credentials(&self) -> Option<&dyn ActivationCredentialEndpoint> {
        Some(self)
    }
}

impl ActivationCredentialEndpoint for KubernetesSourceFactory {
    fn activation_credential_context(
        &self,
        request: &CreateRequest,
    ) -> anyhow::Result<ActivationCredentialContext> {
        let (host, port) = KubernetesSourceConfig::from_value(&request.configuration)?
            .connection
            .endpoint()?;
        ActivationCredentialContext::new(host, port)
    }
}

#[cfg(test)]
mod tests;
