// Copyright 2025 The Drasi Authors.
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

//! Plugin loader — discovers and loads plugin libraries.
//!
//! The host loads libraries exporting the Drasi plugin ABI
//! ([`PLUGIN_ABI_VERSION`], [`crate::plugins::PluginLibrary`]).
//! Any other library fails with an "unsupported plugin ABI" error.

use anyhow::Context as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use indexmap::IndexMap;
use libloading::Library;

/// The plugin ABI version this host implements.
pub const PLUGIN_ABI_VERSION: &str = drasi_plugin_abi::ABI_VERSION;

/// Whether this host loads a plugin declaring this ABI version.
/// Registry resolution, artifact validation and binary loading share this rule.
pub fn supported_plugin_abi(abi_version: &str) -> bool {
    drasi_plugin_abi::accepts_abi_version(abi_version)
}

/// Configuration for the plugin loader.
#[derive(Debug, Clone)]
pub struct PluginLoaderConfig {
    /// Directory to scan for plugin shared libraries.
    pub plugin_dir: PathBuf,
    /// File glob patterns to match.
    ///
    /// For the common "discover every plugin" case, use
    /// [`default_plugin_file_patterns`] (or the [`DEFAULT_PLUGIN_FILE_PATTERNS`]
    /// constant). Supply a narrower list only to deliberately load a subset,
    /// e.g. `vec!["libdrasi_source_*".to_string()]`.
    pub file_patterns: Vec<String>,
}

/// A loaded plugin library.
pub struct LoadedPlugin {
    /// Path to the loaded plugin file.
    pub file_path: PathBuf,
    /// The plugin. Its library stays loaded for the process lifetime.
    pub plugin: Arc<crate::plugins::PluginLibrary>,
}

/// The plugins one directory scan loaded, and the candidates that failed.
#[derive(Default)]
pub struct PluginLoadBatch {
    /// The plugins that loaded.
    pub loaded: Vec<LoadedPlugin>,
    /// The files that failed to load, with the failure message.
    pub failures: Vec<(PathBuf, String)>,
}

/// Known cdylib shared library extensions, in preference order.
const CDYLIB_EXTENSIONS: &[&str] = &[".dylib", ".so", ".dll"];

/// All extensions we might encounter (cdylib + Cargo build artifacts).
const ALL_KNOWN_EXTENSIONS: &[&str] = &[".dylib", ".so", ".dll", ".rlib", ".rmeta", ".d"];

/// Loads cdylib plugins from a directory.
pub struct PluginLoader {
    config: PluginLoaderConfig,
}

impl PluginLoader {
    /// Returns a loader for this directory and file patterns.
    pub fn new(config: PluginLoaderConfig) -> Self {
        Self { config }
    }

    /// Load all plugins matching the configured patterns.
    ///
    /// Discovers candidate files, groups them by plugin base name, then loads
    /// exactly one cdylib per plugin. Non-cdylib artifacts (.rlib, .d, .rmeta)
    /// are ignored. A plugin with several cdylib candidates, or a library that
    /// fails to load, is reported in [`PluginLoadBatch::failures`].
    pub fn load_all(&self) -> Result<PluginLoadBatch, crate::HostError> {
        let result: anyhow::Result<PluginLoadBatch> = (move || {
            let mut batch = PluginLoadBatch::default();
            if !self.config.plugin_dir.exists() {
                log::warn!(
                    "Plugin directory does not exist: {}",
                    self.config.plugin_dir.display()
                );
                return Ok(batch);
            }
            std::fs::read_dir(&self.config.plugin_dir).with_context(|| {
                format!(
                    "Cannot read plugin directory {}",
                    self.config.plugin_dir.display()
                )
            })?;
            for (name, files) in
                discover_plugin_candidates(&self.config.plugin_dir, &self.config.file_patterns)
            {
                let candidates: Vec<_> = files
                    .into_iter()
                    .filter(|path| {
                        CDYLIB_EXTENSIONS
                            .iter()
                            .any(|extension| path.to_string_lossy().ends_with(extension))
                    })
                    .collect();
                if candidates.is_empty() {
                    continue;
                }
                if candidates.len() != 1 {
                    let message = format!(
                        "Plugin {name} has ambiguous shared-library candidates: {candidates:?}"
                    );
                    log::error!("{message}");
                    batch
                        .failures
                        .push((self.config.plugin_dir.join(name), message));
                    continue;
                }
                let path = &candidates[0];
                match load_plugin_from_path(path) {
                    Ok(plugin) => batch.loaded.push(plugin),
                    Err(error) => {
                        log::error!("Failed to load plugin {}: {error:#}", path.display());
                        batch.failures.push((path.clone(), format!("{error:#}")));
                    }
                }
            }
            Ok(batch)
        })();
        result.map_err(crate::HostError::load)
    }

    /// Load a single plugin from a path.
    pub fn load_plugin(&self, path: &Path) -> Result<LoadedPlugin, crate::HostError> {
        load_plugin_from_path(path)
    }
}

/// Load a single plugin library. A library that does not export the
/// plugin ABI is refused as an unsupported plugin ABI.
pub fn load_plugin_from_path(path: &Path) -> Result<LoadedPlugin, crate::HostError> {
    let result: anyhow::Result<LoadedPlugin> = (move || {
        // SAFETY: loading runs the library's initializers; plugin libraries are trusted
        // in-process code, pinned for the process lifetime.
        let library = Arc::new(unsafe {
            Library::new(path).with_context(|| format!("Failed to load {}", path.display()))?
        });
        match crate::plugins::try_load_library(library)? {
            Some(plugin) => Ok(LoadedPlugin {
                file_path: path.to_path_buf(),
                plugin,
            }),
            None => Err(unsupported_plugin_abi(path)),
        }
    })();
    result.map_err(crate::HostError::load)
}

fn unsupported_plugin_abi(path: &Path) -> anyhow::Error {
    anyhow::anyhow!(
        "unsupported plugin ABI: {} does not export the Drasi plugin ABI {PLUGIN_ABI_VERSION}",
        path.display()
    )
}

/// Scan the plugin directory and group files by plugin base name.
///
/// Returns an ordered map of plugin_name → Vec<PathBuf> where plugin_name is
/// the filename with all known extensions stripped (e.g., "libdrasi_mock").
fn discover_plugin_candidates(dir: &Path, patterns: &[String]) -> IndexMap<String, Vec<PathBuf>> {
    let mut groups: IndexMap<String, Vec<PathBuf>> = IndexMap::new();

    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return groups,
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();

        // Strip any known extension to get the base name
        let base_name = ALL_KNOWN_EXTENSIONS
            .iter()
            .find_map(|ext| file_name.strip_suffix(ext))
            .unwrap_or(&file_name)
            .to_string();

        // Check if the base name matches any of the configured patterns
        let matched = patterns.iter().any(|pattern| {
            let pat = ALL_KNOWN_EXTENSIONS
                .iter()
                .find_map(|ext| pattern.strip_suffix(ext))
                .unwrap_or(pattern);
            matches_glob(pat, &base_name)
        });

        if matched {
            groups.entry(base_name).or_default().push(path);
        }
    }

    groups
}

/// Simple glob matching: supports trailing `*` and middle `*`.
fn matches_glob(pattern: &str, name: &str) -> bool {
    if let Some(prefix) = pattern.strip_suffix('*') {
        name.starts_with(prefix)
    } else if let Some((prefix, suffix)) = pattern.split_once('*') {
        name.starts_with(prefix) && name.ends_with(suffix)
    } else {
        name == pattern
    }
}

/// Helper to get the platform-specific plugin file path.
pub fn plugin_path(dir: &Path, name: &str) -> PathBuf {
    if cfg!(target_os = "macos") {
        dir.join(format!("lib{name}.dylib"))
    } else if cfg!(target_os = "windows") {
        dir.join(format!("{name}.dll"))
    } else {
        dir.join(format!("lib{name}.so"))
    }
}

// ── Shared naming / discovery helpers ──

/// Default file patterns for discovering Drasi cdylib plugins.
///
/// These match the shared `drasi_` prefix generically rather than enumerating
/// each plugin role. Drasi plugin packages share the `drasi-` prefix
/// (`libdrasi_mock`, `libdrasi_source_postgres`, `libdrasi_secret_store_file`,
/// `libdrasi_identity_provider_test_fixture`, …), so future plugins are
/// discovered without revisiting this list. The final say on a
/// candidate's roles comes from the FFI descriptors it registers at load time,
/// not from its filename; a file that matches but does not export the plugin
/// ABI fails to load with a logged error rather than being silently skipped.
///
/// Both naming conventions are covered: Unix artifacts carry a `lib` prefix
/// (`libdrasi_*`) while Windows artifacts do not (`drasi_*`).
pub const DEFAULT_PLUGIN_FILE_PATTERNS: &[&str] = &["libdrasi_*", "drasi_*"];

/// The default plugin discovery patterns as an owned `Vec<String>`, ready to
/// drop straight into [`PluginLoaderConfig::file_patterns`].
///
/// [`DEFAULT_PLUGIN_FILE_PATTERNS`] is a `&[&str]` while `file_patterns` is a
/// `Vec<String>`, so this helper saves every call site from repeating the
/// `.iter().map(|p| p.to_string()).collect()` conversion.
pub fn default_plugin_file_patterns() -> Vec<String> {
    DEFAULT_PLUGIN_FILE_PATTERNS
        .iter()
        .map(|p| p.to_string())
        .collect()
}

/// Known shared library extensions for cdylib plugins.
pub const PLUGIN_BINARY_EXTENSIONS: &[&str] = CDYLIB_EXTENSIONS;

/// Check whether a filename looks like a Drasi plugin binary.
pub fn is_plugin_binary(name: &str) -> bool {
    CDYLIB_EXTENSIONS.iter().any(|ext| name.ends_with(ext))
}

/// Derive a canonical `plugin/<metadata.name>` reference from a package filename.
///
/// For example:
/// - `"libdrasi_source_postgres.so"` → `Some("plugin/source-postgres")`
/// - `"drasi_reaction_log.dll"` → `Some("plugin/reaction-log")`
/// - `"libdrasi_mock.dylib"` → `Some("plugin/mock")`
/// - `"not_a_plugin.txt"` → `None`
///
/// The complete package suffix is preserved; no role or component kind is
/// inferred from it.
pub fn plugin_reference_from_filename(filename: &str) -> Option<String> {
    let stem = if let Some(stem) = filename.strip_suffix(".so") {
        stem.strip_prefix("lib")?
    } else if let Some(stem) = filename.strip_suffix(".dll") {
        stem
    } else if let Some(stem) = filename.strip_suffix(".dylib") {
        stem.strip_prefix("lib")?
    } else {
        return None;
    };

    let name = stem.strip_prefix("drasi_")?;
    if name.is_empty() {
        return None;
    }
    Some(format!("plugin/{}", name.replace('_', "-")))
}

/// Summary of a plugin's metadata read without full initialization.
///
/// Obtained from the plugin's metadata export without creating component
/// instances or calling its entry function.
#[derive(Debug, Clone)]
pub struct PluginMetadataSummary {
    /// The plugin's ID.
    pub plugin_id: String,
    /// The plugin's version.
    pub version: String,
    /// The plugin SDK package version the library was built with, when it
    /// reports its build information.
    pub sdk_version: String,
    /// The plugin ABI version the library exports.
    pub abi_version: String,
    /// The drasi-core version the library was built with.
    pub core_version: String,
    /// The target triple the library was built for.
    pub target_triple: String,
    /// The git commit the library was built from; empty when not reported.
    pub git_commit: String,
    /// When the library was built; empty when not reported.
    pub build_timestamp: String,
    /// The library's path.
    pub file_path: PathBuf,
}

/// Read a plugin's metadata without fully initializing it.
///
/// This calls the plugin's metadata export via `dlopen` and symbol lookup,
/// never its entry function. Library constructors and metadata code are still
/// trusted executable code. Identified plugin libraries remain process-pinned
/// even if their metadata is invalid.
///
/// Returns `None` if the library cannot be loaded, has an unsupported plugin
/// ABI, or its metadata is invalid.
pub fn scan_plugin_metadata(path: &Path) -> Option<PluginMetadataSummary> {
    // SAFETY: loading runs the library's initializers; plugin libraries are trusted in-process
    // code, pinned for the process lifetime.
    let lib = Arc::new(unsafe { Library::new(path).ok()? });
    match crate::plugins::try_read_metadata(lib) {
        Ok(Some((metadata, info))) => {
            let build = info.map(|info| info.build);
            Some(PluginMetadataSummary {
                plugin_id: crate::plugin_registry::plugin_id(&metadata),
                version: metadata.plugin.version.to_string(),
                sdk_version: build
                    .as_ref()
                    .map(|build| build.sdk_version.clone())
                    .unwrap_or_default(),
                abi_version: metadata.abi_version,
                core_version: build
                    .as_ref()
                    .and_then(|build| build.core_version.clone())
                    .unwrap_or_default(),
                target_triple: drasi_plugin_sdk::__host::metadata::TARGET.to_owned(),
                git_commit: build
                    .as_ref()
                    .map(|build| build.git_commit.clone())
                    .unwrap_or_default(),
                build_timestamp: build.map(|build| build.build_timestamp).unwrap_or_default(),
                file_path: path.to_path_buf(),
            })
        }
        Ok(None) => {
            log::debug!("{:#}", unsupported_plugin_abi(path));
            None
        }
        Err(error) => {
            log::error!(
                "Invalid plugin metadata in {}: {chain_error}",
                path.display(),
                chain_error = drasi_contracts::ErrorChain(&error)
            );
            None
        }
    }
}

#[cfg(test)]
mod tests;
