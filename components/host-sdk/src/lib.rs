// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! The host side of Drasi plugins: loading plugin libraries and connecting them
//! to a [`drasi_lib::DrasiLib`] instance.
//!
//! A plugin is a shared library (cdylib) built with `drasi-plugin-sdk` that
//! exports the plugin ABI ([`loader::PLUGIN_ABI_VERSION`]). The Host SDK
//! validates the library, wraps its factories as graph component, bootstrap
//! and provider factories, and calls the plugin's operations through the ABI
//! on behalf of the graph. Loaded code is trusted and stays loaded for the
//! life of the process.
//!
//! # Loading plugins
//!
//! - [`PluginLoader`] scans a directory ([`PluginLoaderConfig`]) and loads
//!   each plugin library as a [`plugins::PluginLibrary`];
//!   [`loader::load_plugin_from_path`] loads one file. A library without the
//!   plugin ABI, or with a malformed or failed plugin definition, is refused.
//! - [`PluginRegistry`] holds the registered plugins and derives what a
//!   DrasiLib instance needs: [`PluginRegistry::factory_registry`] for
//!   [`drasi_lib::DrasiLibBuilder::with_component_factories`],
//!   [`PluginRegistry::query_factory`] for
//!   [`drasi_lib::DrasiLibBuilder::with_query_factory`], and the bootstrap
//!   and provider registries.
//! - [`management::HostManagementResources`] constructs the named provider
//!   instances (secret stores, identity providers, state stores) and
//!   resolves the resource recipes of managed definitions
//!   ([`drasi_lib::DrasiLibBuilder::with_management_resources`]).
//! - [`PluginLifecycleManager`] loads plugins at run time and broadcasts
//!   [`PluginEvent`]s.
//!
//! ```no_run
//! use drasi_host_sdk::{default_plugin_file_patterns, PluginLoader, PluginLoaderConfig, PluginRegistry};
//!
//! # async fn example() -> anyhow::Result<()> {
//! let batch = PluginLoader::new(PluginLoaderConfig {
//!     plugin_dir: "plugins".into(),
//!     file_patterns: default_plugin_file_patterns(),
//! })
//! .load_all()?;
//! let mut registry = PluginRegistry::new();
//! for loaded in batch.loaded {
//!     registry.register_plugin(loaded.plugin)?;
//! }
//! let mut builder = drasi_lib::DrasiLib::builder()
//!     .with_component_factories(registry.factory_registry()?);
//! if let Some(query_factory) = registry.query_factory()? {
//!     builder = builder.with_query_factory(query_factory);
//! }
//! let core = builder.build().await?;
//! # core.shutdown().await?;
//! # Ok(())
//! # }
//! ```
//!
//! # Optional features
//!
//! - `registry`: resolve, download and verify plugins from OCI registries
//!   (with cosign signature checks) in the `registry` module.
//! - `fetcher`: fetch plugin files from `file://` and HTTP(S) locations in the
//!   `fetcher` module, which classifies a bare reference as an OCI reference
//!   for the `registry` module to resolve.
//! - `watcher`: enables nothing; [`PluginWatcher`] always polls the directory.
//! - `otel-context`: carry OpenTelemetry context across the plugin ABI.
//! - `test-support`: test helpers shared with `drasi-lib` and the plugin SDK.
//!
//! [`lockfile`] records the resolved plugin versions, digests and file names
//! for reproducible installs.
//!
//! # Errors
//!
//! Loading, registry, fetch and lockfile operations return [`HostError`]:
//! [`HostError::kind`] ([`HostErrorKind`]) says which operation failed, its
//! text and source chain are the cause's, and [`HostError::downcast_ref`]
//! finds a typed cause. Factory and component operations return
//! `anyhow::Result`, keeping a plugin failure's
//! [`FailureKind`](drasi_contracts::FailureKind) as a typed cause.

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
mod error;
#[cfg(feature = "fetcher")]
pub mod fetcher;
pub mod lifecycle;
pub mod loader;
pub mod lockfile;
pub mod management;
pub mod plugin_registry;
pub mod plugin_types;
pub mod plugins;
#[cfg(feature = "registry")]
pub mod registry;
pub mod watcher;

pub use loader::{
    default_plugin_file_patterns, is_plugin_binary, plugin_reference_from_filename,
    scan_plugin_metadata, LoadedPlugin, PluginLoadBatch, PluginLoader, PluginLoaderConfig,
    PluginMetadataSummary, DEFAULT_PLUGIN_FILE_PATTERNS, PLUGIN_BINARY_EXTENSIONS,
};

pub use plugin_types::{PluginEvent, PluginFileEvent, PluginKindEntry, PluginStatus, Role};

pub use lockfile::{
    compute_file_hash, FileIntegrityStatus, LockedPlugin, PluginLockfile, PluginSignatureInfo,
};

pub use error::{HostError, HostErrorKind};

pub use plugin_registry::PluginRegistry;

pub use lifecycle::{LoadedPluginState, PluginLifecycleManager};

pub use watcher::{PluginWatcher, PluginWatcherConfig};
