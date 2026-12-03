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
    pub loaded: Vec<LoadedPlugin>,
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
            std::fs::read_dir(&self.config.plugin_dir).map_err(|error| {
                anyhow::anyhow!(
                    "Cannot read plugin directory {}: {error}",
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
            Library::new(path)
                .map_err(|error| anyhow::anyhow!("Failed to load {}: {error}", path.display()))?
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
/// the filename with all known extensions stripped (e.g., "libdrasi_source_mock").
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
/// each plugin type. Every Drasi plugin follows the `drasi_<type>_<kind>`
/// naming convention (`libdrasi_source_postgres`, `libdrasi_secret_store_file`,
/// `libdrasi_identity_azure`, …), so any plugin — including types added in the
/// future — is discovered without ever revisiting this list. The final say on a
/// candidate's type comes from the FFI descriptors it registers at load time,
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

/// Extract a `"type/kind"` string from a Drasi plugin filename.
///
/// For example:
/// - `"libdrasi_source_postgres.so"` → `Some("source/postgres")`
/// - `"drasi_reaction_log.dll"` → `Some("reaction/log")`
/// - `"not_a_plugin.txt"` → `None`
///
/// Underscores in the kind portion are converted to hyphens.
pub fn plugin_kind_from_filename(filename: &str) -> Option<String> {
    let stem = if let Some(stem) = filename.strip_suffix(".so") {
        stem.strip_prefix("lib")?
    } else if let Some(stem) = filename.strip_suffix(".dll") {
        stem
    } else if let Some(stem) = filename.strip_suffix(".dylib") {
        stem.strip_prefix("lib")?
    } else {
        return None;
    };

    let stem = stem.strip_prefix("drasi_")?;
    let mut parts = stem.splitn(2, '_');
    let ptype = parts.next()?;
    let kind = parts.next()?.replace('_', "-");
    Some(format!("{ptype}/{kind}"))
}

/// Summary of a plugin's metadata read without full initialization.
///
/// Obtained from the plugin's metadata export without creating component
/// instances or calling its entry function.
#[derive(Debug, Clone)]
pub struct PluginMetadataSummary {
    pub plugin_id: String,
    pub version: String,
    /// The plugin SDK package version the library was built with, when it
    /// reports its build information.
    pub sdk_version: String,
    pub abi_version: String,
    pub core_version: String,
    pub target_triple: String,
    pub git_commit: String,
    pub build_timestamp: String,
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
            log::error!("Invalid plugin metadata in {}: {error:#}", path.display());
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn only_the_host_plugin_abi_is_supported() {
        assert!(supported_plugin_abi(PLUGIN_ABI_VERSION));
        assert!(!supported_plugin_abi("99.0.0"));
    }

    fn build_fixture_library(dir: &Path, source: &str) -> PathBuf {
        let input = dir.join("fixture.rs");
        let output = dir.join(format!(
            "{}fixture{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        ));
        fs::write(&input, source).unwrap();
        let build =
            std::process::Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
                .args(["--crate-type", "cdylib", "--edition", "2021", "-o"])
                .arg(&output)
                .arg(&input)
                .output()
                .unwrap();
        assert!(
            build.status.success(),
            "{}",
            String::from_utf8_lossy(&build.stderr)
        );
        output
    }

    fn assert_unsupported_plugin_abi(path: &Path) {
        let error = load_plugin_from_path(path)
            .err()
            .expect("a library of another ABI must be refused");
        assert!(
            error.to_string().starts_with("unsupported plugin ABI"),
            "{error:#}"
        );
        assert!(scan_plugin_metadata(path).is_none());
    }

    #[test]
    fn a_library_without_the_plugin_abi_is_an_unsupported_plugin_abi() {
        let dir = tempfile::tempdir().unwrap();
        let output = build_fixture_library(
            dir.path(),
            "#[no_mangle] pub extern \"C\" fn drasi_fixture() -> u32 { 7 }",
        );
        assert_unsupported_plugin_abi(&output);
    }

    /// Libraries of the retired plugin model export their own
    /// `drasi_plugin_metadata`, with another layout; the host must not call it.
    #[test]
    fn a_retired_model_library_is_an_unsupported_plugin_abi_without_calling_it() {
        let dir = tempfile::tempdir().unwrap();
        let output = build_fixture_library(
            dir.path(),
            "#[no_mangle] pub extern \"C\" fn drasi_plugin_metadata() -> *const u8 { std::process::abort() }\n\
             #[no_mangle] pub extern \"C\" fn drasi_plugin_init() -> *mut u8 { std::process::abort() }",
        );
        assert_unsupported_plugin_abi(&output);
    }

    /// Create a temp dir with the given filenames (empty files).
    fn setup_temp_dir(files: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for f in files {
            fs::write(dir.path().join(f), b"").unwrap();
        }
        dir
    }

    // ── matches_glob tests ──

    #[test]
    fn test_matches_glob_prefix_wildcard() {
        assert!(matches_glob("libdrasi_source_*", "libdrasi_source_mock"));
        assert!(matches_glob("libdrasi_source_*", "libdrasi_source_http"));
        assert!(!matches_glob("libdrasi_source_*", "libdrasi_reaction_log"));
    }

    #[test]
    fn test_matches_glob_exact() {
        assert!(matches_glob("libdrasi_source_mock", "libdrasi_source_mock"));
        assert!(!matches_glob(
            "libdrasi_source_mock",
            "libdrasi_source_http"
        ));
    }

    #[test]
    fn test_matches_glob_middle_wildcard() {
        assert!(matches_glob("lib*mock", "libdrasi_source_mock"));
        assert!(!matches_glob("lib*mock", "libdrasi_source_http"));
    }

    // ── discover_plugin_candidates tests ──

    #[test]
    fn test_discover_groups_by_base_name() {
        let dir = setup_temp_dir(&[
            "libdrasi_source_mock.dylib",
            "libdrasi_source_mock.rlib",
            "libdrasi_source_mock.d",
        ]);
        let patterns = vec!["libdrasi_source_*".to_string()];
        let groups = discover_plugin_candidates(dir.path(), &patterns);

        assert_eq!(groups.len(), 1);
        assert!(groups.contains_key("libdrasi_source_mock"));
        assert_eq!(groups["libdrasi_source_mock"].len(), 3);
    }

    #[test]
    fn test_discover_ignores_non_matching_files() {
        let dir = setup_temp_dir(&[
            "libdrasi_source_mock.dylib",
            "unrelated_file.txt",
            "libfoo.so",
        ]);
        let patterns = vec!["libdrasi_source_*".to_string()];
        let groups = discover_plugin_candidates(dir.path(), &patterns);

        assert_eq!(groups.len(), 1);
        assert!(groups.contains_key("libdrasi_source_mock"));
    }

    #[test]
    fn test_discover_multiple_plugins() {
        let dir = setup_temp_dir(&[
            "libdrasi_source_mock.dylib",
            "libdrasi_source_mock.rlib",
            "libdrasi_source_http.so",
            "libdrasi_source_http.rmeta",
        ]);
        let patterns = vec!["libdrasi_source_*".to_string()];
        let groups = discover_plugin_candidates(dir.path(), &patterns);

        assert_eq!(groups.len(), 2);
        assert!(groups.contains_key("libdrasi_source_mock"));
        assert!(groups.contains_key("libdrasi_source_http"));
    }

    #[test]
    fn test_discover_empty_dir() {
        let dir = tempfile::tempdir().unwrap();
        let patterns = vec!["libdrasi_source_*".to_string()];
        let groups = discover_plugin_candidates(dir.path(), &patterns);

        assert!(groups.is_empty());
    }

    #[test]
    fn test_discover_nonexistent_dir() {
        let groups = discover_plugin_candidates(Path::new("/nonexistent"), &["libdrasi_*".into()]);
        assert!(groups.is_empty());
    }

    // ── cdylib filtering tests ──

    #[test]
    fn test_cdylib_only_filtering() {
        let dir = setup_temp_dir(&[
            "libdrasi_source_mock.dylib",
            "libdrasi_source_mock.rlib",
            "libdrasi_source_mock.d",
        ]);
        let patterns = vec!["libdrasi_source_*".to_string()];
        let groups = discover_plugin_candidates(dir.path(), &patterns);
        let files = &groups["libdrasi_source_mock"];

        let cdylib_files: Vec<&PathBuf> = files
            .iter()
            .filter(|p| {
                CDYLIB_EXTENSIONS
                    .iter()
                    .any(|ext| p.to_string_lossy().ends_with(ext))
            })
            .collect();

        assert_eq!(cdylib_files.len(), 1);
        assert!(cdylib_files[0]
            .to_string_lossy()
            .ends_with("libdrasi_source_mock.dylib"));
    }

    #[test]
    fn test_ambiguous_cdylib_detected() {
        let dir = setup_temp_dir(&["libdrasi_source_mock.dylib", "libdrasi_source_mock.so"]);
        let patterns = vec!["libdrasi_source_*".to_string()];
        let groups = discover_plugin_candidates(dir.path(), &patterns);
        let files = &groups["libdrasi_source_mock"];

        let cdylib_files: Vec<&PathBuf> = files
            .iter()
            .filter(|p| {
                CDYLIB_EXTENSIONS
                    .iter()
                    .any(|ext| p.to_string_lossy().ends_with(ext))
            })
            .collect();

        assert_eq!(
            cdylib_files.len(),
            2,
            "Should detect 2 ambiguous cdylib files"
        );
    }

    #[test]
    fn test_no_cdylib_skips_silently() {
        let dir = setup_temp_dir(&["libdrasi_source_mock.rlib", "libdrasi_source_mock.d"]);
        let patterns = vec!["libdrasi_source_*".to_string()];
        let groups = discover_plugin_candidates(dir.path(), &patterns);
        let files = &groups["libdrasi_source_mock"];

        let cdylib_files: Vec<&PathBuf> = files
            .iter()
            .filter(|p| {
                CDYLIB_EXTENSIONS
                    .iter()
                    .any(|ext| p.to_string_lossy().ends_with(ext))
            })
            .collect();

        assert!(
            cdylib_files.is_empty(),
            "Should find no cdylib files when only .rlib and .d exist"
        );
    }

    #[test]
    fn test_discover_with_pattern_including_extension() {
        let dir = setup_temp_dir(&["libdrasi_source_mock.dylib", "libdrasi_source_mock.rlib"]);
        // Pattern includes an extension — should still match base name
        let patterns = vec!["libdrasi_source_*.dylib".to_string()];
        let groups = discover_plugin_candidates(dir.path(), &patterns);

        assert_eq!(groups.len(), 1);
        assert!(groups.contains_key("libdrasi_source_mock"));
        assert_eq!(groups["libdrasi_source_mock"].len(), 2);
    }

    #[test]
    fn test_discover_multiple_patterns() {
        let dir = setup_temp_dir(&[
            "libdrasi_source_mock.dylib",
            "libdrasi_reaction_log.so",
            "libdrasi_bootstrap_mock.dylib",
        ]);
        let patterns = vec![
            "libdrasi_source_*".to_string(),
            "libdrasi_reaction_*".to_string(),
        ];
        let groups = discover_plugin_candidates(dir.path(), &patterns);

        assert_eq!(groups.len(), 2);
        assert!(groups.contains_key("libdrasi_source_mock"));
        assert!(groups.contains_key("libdrasi_reaction_log"));
        assert!(!groups.contains_key("libdrasi_bootstrap_mock"));
    }

    #[test]
    fn test_default_patterns_discover_all_plugin_types() {
        // Regression test for #661: the default patterns must cover every
        // plugin type, not just source/reaction/bootstrap. The last two
        // entries here are types the loader does not model yet — they stand in
        // for "some future plugin type" and must be discovered without touching
        // DEFAULT_PLUGIN_FILE_PATTERNS, proving the defaults are future-proof.
        let dir = setup_temp_dir(&[
            "libdrasi_source_mock.dylib",
            "libdrasi_reaction_log.dylib",
            "libdrasi_bootstrap_postgres.dylib",
            "libdrasi_secret_store_file.dylib",
            "libdrasi_identity_test.dylib",
            "libdrasi_index_backend_rocksdb.dylib",
            "libdrasi_brand_new_type_example.dylib",
        ]);
        let patterns = default_plugin_file_patterns();
        let groups = discover_plugin_candidates(dir.path(), &patterns);

        assert_eq!(groups.len(), 7, "every drasi_* plugin must be discovered");
        assert!(groups.contains_key("libdrasi_source_mock"));
        assert!(groups.contains_key("libdrasi_reaction_log"));
        assert!(groups.contains_key("libdrasi_bootstrap_postgres"));
        assert!(groups.contains_key("libdrasi_secret_store_file"));
        assert!(groups.contains_key("libdrasi_identity_test"));
        assert!(groups.contains_key("libdrasi_index_backend_rocksdb"));
        assert!(groups.contains_key("libdrasi_brand_new_type_example"));
    }

    #[test]
    fn test_default_patterns_discover_windows_naming() {
        // Windows artifacts have no `lib` prefix; the `drasi_*` pattern must
        // cover every type there too, current and future.
        let dir = setup_temp_dir(&[
            "drasi_secret_store_file.dll",
            "drasi_identity_test.dll",
            "drasi_index_backend_rocksdb.dll",
        ]);
        let patterns = default_plugin_file_patterns();
        let groups = discover_plugin_candidates(dir.path(), &patterns);

        assert_eq!(groups.len(), 3);
        assert!(groups.contains_key("drasi_secret_store_file"));
        assert!(groups.contains_key("drasi_identity_test"));
        assert!(groups.contains_key("drasi_index_backend_rocksdb"));
    }

    #[test]
    fn test_default_patterns_ignore_non_drasi_libraries() {
        // The generic `drasi_` prefix must not sweep up unrelated shared
        // libraries that happen to sit alongside the plugins.
        let dir = setup_temp_dir(&[
            "libdrasi_source_mock.dylib",
            "libssl.dylib",
            "libcrypto.so",
            "my_helper.dll",
            "notes.txt",
        ]);
        let patterns = default_plugin_file_patterns();
        let groups = discover_plugin_candidates(dir.path(), &patterns);

        assert_eq!(groups.len(), 1);
        assert!(groups.contains_key("libdrasi_source_mock"));
    }

    #[test]
    fn test_matched_but_invalid_plugin_fails_to_load() {
        // Complements the discovery tests: a file whose name matches the
        // generic `drasi_` prefix but which is not a valid plugin binary must
        // fail to load with an error, not be silently ignored. Silent skips
        // are the failure mode #661 was about, so the error path matters.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("libdrasi_not_a_plugin.dylib");
        fs::write(&path, b"this is not a valid shared library").unwrap();

        let result = load_plugin_from_path(&path);

        assert!(
            result.is_err(),
            "a matched file that is not a valid plugin must fail to load, not be skipped silently"
        );
    }

    #[test]
    fn test_file_without_known_extension_matched_by_base() {
        let dir = setup_temp_dir(&["libdrasi_source_mock"]);
        let patterns = vec!["libdrasi_source_*".to_string()];
        let groups = discover_plugin_candidates(dir.path(), &patterns);

        // File has no known extension, so base_name == filename
        assert_eq!(groups.len(), 1);
        assert!(groups.contains_key("libdrasi_source_mock"));
    }

    // ── Naming / discovery helper tests ──

    #[test]
    fn test_plugin_kind_from_filename_unix() {
        assert_eq!(
            plugin_kind_from_filename("libdrasi_source_postgres.so"),
            Some("source/postgres".to_string())
        );
        assert_eq!(
            plugin_kind_from_filename("libdrasi_reaction_log.dylib"),
            Some("reaction/log".to_string())
        );
        assert_eq!(
            plugin_kind_from_filename("libdrasi_bootstrap_postgres.so"),
            Some("bootstrap/postgres".to_string())
        );
    }

    #[test]
    fn test_plugin_kind_from_filename_windows() {
        assert_eq!(
            plugin_kind_from_filename("drasi_source_postgres.dll"),
            Some("source/postgres".to_string())
        );
    }

    #[test]
    fn test_plugin_kind_from_filename_underscore_to_hyphen() {
        assert_eq!(
            plugin_kind_from_filename("libdrasi_source_postgres_replication.so"),
            Some("source/postgres-replication".to_string())
        );
    }

    #[test]
    fn test_plugin_kind_from_filename_not_a_plugin() {
        assert_eq!(plugin_kind_from_filename("random_lib.so"), None);
        assert_eq!(plugin_kind_from_filename("not_a_plugin.txt"), None);
    }

    #[test]
    fn test_is_plugin_binary() {
        assert!(is_plugin_binary("libdrasi_source_mock.so"));
        assert!(is_plugin_binary("drasi_reaction_log.dll"));
        assert!(is_plugin_binary("libdrasi_bootstrap_postgres.dylib"));
        assert!(!is_plugin_binary("plugin.rlib"));
        assert!(!is_plugin_binary("readme.md"));
    }

    #[test]
    #[allow(clippy::const_is_empty)]
    fn test_default_patterns_not_empty() {
        assert!(!DEFAULT_PLUGIN_FILE_PATTERNS.is_empty());
    }
}
