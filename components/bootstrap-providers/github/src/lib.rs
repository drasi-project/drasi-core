// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! GitHub bootstrap provider (`drasi.bootstrap-provider/github-coordinated`).
//!
//! The provider is opened from the coordinator of the GitHub source
//! (`drasi-source-github`) whose bootstrap input it is connected to: a new
//! subscriber's snapshot is the source's state of every served repository
//! (the repository, its open issues and pull requests with what they link
//! to, their comments, and its latest release; see `drasi-github-common`'s
//! `DOMAIN-MODEL.md`), read again from GitHub while the source runs, at the
//! source's journal
//! head; its live stream starts after that head, so no delivery during the
//! snapshot is lost or applied out of order. A returning subscriber catches
//! up from the source's journal after its saved position instead.
//!
//! It takes no configuration: the graph pairs it with the source and refuses
//! the edge unless the source declares the same coordination protocol. See
//! `README.md` and `CONFIGURATION.md` in this crate.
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

use anyhow::Result;
use drasi_plugin_sdk::contracts::GraphChangeCodec;
use drasi_plugin_sdk::{PairedBootstrapFactory, PluginDefinition};
use std::sync::Arc;

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// Factory kind of the provider paired with a `drasi.source/github`.
pub const GITHUB_COORDINATED_KIND: &str = "drasi.bootstrap-provider/github-coordinated";

/// Returns the [`GITHUB_COORDINATED_KIND`] factory, paired with a
/// `drasi.source/github`.
pub fn coordinated_factory() -> PairedBootstrapFactory {
    PairedBootstrapFactory::new(
        GITHUB_COORDINATED_KIND,
        drasi_github_common::coordination_protocol(),
    )
}

/// Returns the plugin definition, linked statically or exported by the
/// dynamic library.
///
/// # Errors
///
/// Returns an error if the SDK refuses the definition.
pub fn plugin() -> Result<PluginDefinition> {
    PluginDefinition::new_with_bootstrap(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        Vec::new(),
        vec![Arc::new(coordinated_factory())],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_plugin_sdk::{BootstrapCompletionKind, ElementNamespace};
    use serde_json::json;

    #[test]
    fn the_provider_takes_no_configuration_and_requires_the_source_protocol() -> Result<()> {
        let factory = coordinated_factory();
        let metadata = factory.metadata();
        assert_eq!(
            metadata.pairing,
            Some(drasi_github_common::coordination_protocol())
        );
        assert!(metadata.source_progress);
        assert!(metadata.configuration.fields.is_empty());
        let description = factory.describe(&json!({}))?;
        metadata.validate_description(&description)?;
        assert_eq!(description.completion, BootstrapCompletionKind::Durable);
        assert_eq!(description.namespace, ElementNamespace::ServedSource);
        // What the graph relation supplies, and what the paired source owns,
        // is never configured here.
        for key in ["source", "stream", "settings", "repositories", "path"] {
            assert!(
                factory.describe(&json!({key: "x"})).is_err(),
                "{key} is refused"
            );
        }
        Ok(())
    }

    #[test]
    fn the_plugin_exports_only_the_paired_provider() -> Result<()> {
        drasi_plugin_sdk::__host::ExportedPlugin::new(plugin()?)?;
        #[cfg(feature = "dynamic-plugin")]
        drasi_plugin_sdk::testing::exported_metadata(drasi_plugin_metadata)?;
        Ok(())
    }
}
