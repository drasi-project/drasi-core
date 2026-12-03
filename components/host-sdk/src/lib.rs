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

//! Host-side SDK for loading and interacting with Drasi cdylib plugins.
//!
//! This crate provides:
//! - [`PluginLoader`] — scan directories and load plugin libraries of the
//!   plugin ABI ([`plugins::PluginLibrary`])
//! - [`PluginRegistry`] — the registered plugins and their factories
//! - [`PluginLifecycleManager`] — runtime loading with plugin events
//! - Host management resources, OCI registry resolution, fetching and lockfiles

// No panics in library code (see the root AGENTS.md); test code is exempt.
#![cfg_attr(
    not(test),
    warn(
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented,
        clippy::undocumented_unsafe_blocks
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
    default_plugin_file_patterns, is_plugin_binary, plugin_kind_from_filename,
    scan_plugin_metadata, LoadedPlugin, PluginLoadBatch, PluginLoader, PluginLoaderConfig,
    PluginMetadataSummary, DEFAULT_PLUGIN_FILE_PATTERNS, PLUGIN_BINARY_EXTENSIONS,
};

pub use plugin_types::{
    PluginCategory, PluginEvent, PluginFileEvent, PluginKindEntry, PluginStatus,
};

pub use lockfile::{
    compute_file_hash, FileIntegrityStatus, LockedPlugin, PluginLockfile, PluginSignatureInfo,
};

pub use error::{HostError, HostErrorKind};

pub use plugin_registry::PluginRegistry;

pub use lifecycle::{LoadedPluginState, PluginLifecycleManager};

pub use watcher::{PluginWatcher, PluginWatcherConfig};
