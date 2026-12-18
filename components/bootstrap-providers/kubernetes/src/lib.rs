// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Standalone Kubernetes snapshots (`drasi.bootstrap-provider/kubernetes-snapshot`).
//!
//! Independent, paged lists emit objects and optional `OWNS` relations using
//! the shared Kubernetes mapping. This unpaired provider is exact only while
//! writers are quiescent; it establishes no live handover or replay boundary.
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

mod config;
mod snapshot;
#[cfg(test)]
mod tests;

use anyhow::Result;
use drasi_kubernetes_common::{DefaultClientProvider, SharedClientProvider};
use drasi_plugin_sdk::contracts::GraphChangeCodec;
use drasi_plugin_sdk::{
    wire::CreateRequest, BootstrapCompletionKind, BootstrapFactory, BootstrapFactoryMetadata,
    BootstrapOutputDescription, BootstrapSession, ElementNamespace, HostSourceProgress,
    PluginBootstrapProvider, PluginDefinition, SubscriberScope,
};
use std::sync::Arc;

pub use config::{definition, KubernetesBootstrapConfig};
pub use snapshot::KubernetesSnapshot;

/// The plugin identity: the Cargo package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The standalone Kubernetes snapshot kind.
pub const KUBERNETES_SNAPSHOT_KIND: &str = "drasi.bootstrap-provider/kubernetes-snapshot";

/// Creates quiescent Kubernetes snapshot sessions without performing I/O.
pub struct KubernetesSnapshotFactory {
    client: SharedClientProvider,
}

impl Default for KubernetesSnapshotFactory {
    fn default() -> Self {
        Self::with_client_provider(Arc::new(DefaultClientProvider))
    }
}

impl KubernetesSnapshotFactory {
    /// Uses an injected client provider; clients are requested only at snapshot time.
    pub fn with_client_provider(client: SharedClientProvider) -> Self {
        Self { client }
    }
}

/// Returns the statically linked or dynamically exported plugin definition.
///
/// # Errors
///
/// Returns an error if the SDK refuses the definition.
pub fn plugin() -> Result<PluginDefinition> {
    PluginDefinition::new_with_bootstrap(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        Vec::new(),
        vec![Arc::new(KubernetesSnapshotFactory::default())],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

impl BootstrapFactory for KubernetesSnapshotFactory {
    fn metadata(&self) -> BootstrapFactoryMetadata {
        BootstrapFactoryMetadata {
            independent_state: true,
            ..BootstrapFactoryMetadata::new(KUBERNETES_SNAPSHOT_KIND, &definition())
        }
    }

    fn describe(&self, configuration: &serde_json::Value) -> Result<BootstrapOutputDescription> {
        let config = KubernetesBootstrapConfig::from_value(configuration)?;
        Ok(BootstrapOutputDescription {
            completion: BootstrapCompletionKind::Quiescent,
            pairing: None,
            namespace: ElementNamespace::ServedSource,
            identity: Some(config.selection.element_identity_for(&config.connection)),
        })
    }

    fn create(
        &self,
        request: &CreateRequest,
        session: &BootstrapSession,
        progress: Option<HostSourceProgress>,
    ) -> Result<PluginBootstrapProvider> {
        anyhow::ensure!(
            progress.is_none(),
            "Kubernetes snapshot binds no source progress"
        );
        let config = KubernetesBootstrapConfig::from_value(&request.configuration)?;
        SubscriberScope::of_request(request, "Kubernetes snapshot")?;
        Ok(PluginBootstrapProvider::Quiescent(Arc::new(
            KubernetesSnapshot::with_client_provider(
                config,
                session.served()?.clone(),
                session.labels.clone(),
                self.client.clone(),
            )?,
        )))
    }
}
