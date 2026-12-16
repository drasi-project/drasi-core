// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Bridge reaction plugin (`drasi.reaction/bridge`, factory
//! [`BridgeReactionFactory`]): the sending endpoint of an inter-instance
//! bridge link. Each input is one admission at the receiver. A durable sender
//! keeps its sender mapping in a synced file it owns under
//! `mappingDirectory`, so a replayed input resolves to the same receiver
//! sequence and is never admitted twice. A volatile sender carries the
//! producer's current contents too: its input is a snapshot input, and it
//! sends them at the start of each receiver session, before any change. See
//! `DESIGN.md` and `CONFIGURATION.md` in this crate;
//! configuration, transports and TLS are described in `drasi-bridge-common`.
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
    contracts::InstanceDeclaration, wire::CreateRequest, wire::DeclareRequest, Capabilities,
    Component, ControlSender, CreatedComponent, Factory, FactoryMetadata, PluginDefinition,
    ServiceBindings,
};
use std::sync::Arc;

pub use component::BridgeReaction;
pub use drasi_bridge_common::{
    AcceptanceBoundary, BridgeConfig, BridgeControl, BridgeEndpointControl, BridgeError, ErrorCode,
    IngressCut, Limits, LinkStatus, Namespace, PortableDelivery, PortableEnvelopeCodec, Profile,
    Receipt, TlsRecipeKind, TlsResourceRecipe, TlsRole, Transport, BRIDGE_REACTION,
};

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");

/// Creates [`BRIDGE_REACTION`] reactions.
pub struct BridgeReactionFactory;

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
        vec![Arc::new(BridgeReactionFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

impl Factory for BridgeReactionFactory {
    /// Declares the input: a durable sender keys its mapping on the
    /// producer's restart-stable identity and requires exactly-once delivery;
    /// a volatile sender is unkeyed.
    fn declare(&self, request: &DeclareRequest) -> anyhow::Result<InstanceDeclaration> {
        let config = definition::parse(&request.request, ComponentRole::Reaction, false)?;
        Ok(config::sender_declaration(&request.descriptor, &config))
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        definition::definition(ComponentRole::Reaction)
    }

    fn metadata(&self) -> FactoryMetadata {
        definition::metadata(
            ComponentRole::Reaction,
            Capabilities {
                // A durable sender removes its own mapping file.
                erases_owned_state: true,
                // It lists mappings of senders that no longer exist.
                owned_state_inventory: true,
                // Its stream is its one input connection's.
                binds_inputs: true,
                // It carries the producer's current contents to the source.
                snapshot_inputs: vec![drasi_plugin_sdk::contracts::PortId::input()],
                ..Capabilities::default()
            },
        )
        .with_kind_capabilities(config::sender_kind_capabilities())
    }
    fn owned_state_inventory(&self) -> Option<&dyn drasi_plugin_sdk::OwnedStateInventory> {
        Some(self)
    }
    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let config = definition::parse(request, ComponentRole::Reaction, false)?;
        let scope = request
            .scope
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("the bridge reaction requires its graph scope"))?;
        Ok(Component::Reaction(Box::new(BridgeReaction::new(
            config,
            scope.graph_id.clone(),
        )?))
        .into())
    }
}

/// The live sender's mapping directory: the one setting its inventory
/// reads; its connection is not needed to reach local files.
fn mapping_directory(component: &CreateRequest) -> anyhow::Result<Option<String>> {
    match component.configuration.get("mappingDirectory") {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(directory)) if !directory.is_empty() => {
            Ok(Some(directory.clone()))
        }
        Some(_) => anyhow::bail!("mappingDirectory must be a nonempty path"),
    }
}

/// Orphan pruning: the mappings in the live sender's mapping directory
/// that record a component which no longer exists.
#[async_trait::async_trait]
impl drasi_plugin_sdk::OwnedStateInventory for BridgeReactionFactory {
    async fn list(
        &self,
        component: &CreateRequest,
        query: &drasi_plugin_sdk::contracts::OwnedStateQuery,
    ) -> anyhow::Result<Vec<drasi_plugin_sdk::contracts::OwnedStateEntry>> {
        let Some(directory) = mapping_directory(component)? else {
            return Ok(Vec::new());
        };
        let mappings = tokio::task::spawn_blocking(move || {
            drasi_bridge_common::state::MappingFile::components(std::path::Path::new(&directory))
        })
        .await??;
        Ok(mappings
            .into_iter()
            .filter_map(|(name, owner)| {
                let owner = owner?;
                (!query.live.contains(&owner))
                    .then(|| drasi_plugin_sdk::contracts::OwnedStateEntry::owned(name, owner))
            })
            .collect())
    }

    /// Removes the mapping as its sender's erasing disposal would, once no
    /// sender holds it.
    async fn erase(
        &self,
        component: &CreateRequest,
        entry: &drasi_plugin_sdk::contracts::OwnedStateEntry,
    ) -> anyhow::Result<()> {
        let directory = mapping_directory(component)?
            .ok_or_else(|| anyhow::anyhow!("the live sender keeps no mapping directory"))?;
        let name = entry.key.clone();
        tokio::task::spawn_blocking(move || {
            drasi_bridge_common::state::MappingFile::named(std::path::Path::new(&directory), &name)?
                .erase_unowned()
        })
        .await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod declaration;
    mod lifecycle;
    mod owned_state;

    /// A directory of its own under the workspace's `target/`, removed when
    /// the test ends.
    pub(crate) struct Directory(std::path::PathBuf);

    impl Directory {
        pub(crate) fn new(name: &str) -> anyhow::Result<Self> {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../target/test-scratch/drasi-reaction-bridge")
                .join(format!(
                    "{name}-{}",
                    drasi_plugin_sdk::contracts::ComponentId::generate()
                ));
            std::fs::create_dir_all(&path)?;
            // Bridge paths may not traverse a parent directory.
            let path = std::fs::canonicalize(path)?;
            // A mapping directory must be private to its owner.
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))?;
            }
            Ok(Self(path))
        }

        pub(crate) fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn plugin_definition_is_valid() {
        plugin().expect("valid bridge reaction plugin");
    }
}
