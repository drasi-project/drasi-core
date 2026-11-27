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

//! Plugin loader — discovers, validates, and loads cdylib plugins.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use indexmap::IndexMap;
use libloading::{Library, Symbol};

use drasi_plugin_sdk::ffi::{
    ConfigResolverFn, FfiLogLevelFilter, FfiPluginRegistration, LifecycleCallbackFn, LogCallbackFn,
    PluginMetadata,
};

use crate::proxies::bootstrap_provider::BootstrapPluginProxy;
use crate::proxies::identity_provider::IdentityProviderPluginProxy;
use crate::proxies::reaction::ReactionPluginProxy;
use crate::proxies::secret_store::SecretStorePluginProxy;
use crate::proxies::source::SourcePluginProxy;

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

/// A loaded plugin with its metadata and factory proxies.
pub struct LoadedPlugin {
    /// Source plugin factories (descriptor proxies).
    pub source_plugins: Vec<SourcePluginProxy>,
    /// Reaction plugin factories (descriptor proxies).
    pub reaction_plugins: Vec<ReactionPluginProxy>,
    /// Bootstrap plugin factories (descriptor proxies).
    pub bootstrap_plugins: Vec<BootstrapPluginProxy>,
    /// Identity provider plugin factories (descriptor proxies).
    pub identity_provider_plugins: Vec<IdentityProviderPluginProxy>,
    /// Secret store plugin factories (descriptor proxies).
    pub secret_store_plugins: Vec<SecretStorePluginProxy>,
    /// Plugin metadata string for diagnostics.
    pub metadata_info: Option<String>,
    /// Path to the loaded plugin file.
    pub file_path: PathBuf,
    /// Config resolver injection function pointer (saved from FfiPluginRegistration).
    set_config_resolver_fn: extern "C" fn(*mut c_void, ConfigResolverFn),
    /// Log level injection function pointer (saved from FfiPluginRegistration).
    /// `None` for plugins built against an SDK older than 0.12.0.
    log_forwarding: Arc<crate::callbacks::PluginLogForwarding>,
    /// Keep the library loaded.
    _library: Arc<Library>,
}

impl LoadedPlugin {
    /// The package version exported by this loaded library, not its config version.
    pub fn plugin_version(&self) -> Option<String> {
        crate::proxies::source::read_plugin_version(&self._library)
    }

    /// Inject a config value resolver callback into this plugin.
    ///
    /// The plugin will use this callback (via `DtoMapper`) to resolve
    /// `ConfigValue::Secret` and other reference types back through the host.
    /// The `ctx` pointer is an opaque host-owned context passed back to the
    /// callback on every invocation.
    pub fn inject_config_resolver(&self, ctx: *mut c_void, callback: ConfigResolverFn) {
        (self.set_config_resolver_fn)(ctx, callback);
    }

    /// Return the raw config resolver injection function pointer.
    ///
    /// This is the `set_config_resolver` extern "C" function from the plugin's
    /// `FfiPluginRegistration`. Callers can save this fn ptr and invoke it later
    /// even after the `LoadedPlugin` is consumed.
    pub fn config_resolver_injection_fn(&self) -> extern "C" fn(*mut c_void, ConfigResolverFn) {
        self.set_config_resolver_fn
    }

    /// Report a log level to the plugin. Records more verbose than this level
    /// are dropped inside the plugin before formatting or crossing the FFI.
    ///
    /// The loader already reports [`crate::callbacks::effective_host_log_level`]
    /// at load time; hosts can call this to override it or to re-apply after
    /// their logging setup changes. No-op for plugins built against an SDK
    /// older than 0.12.0.
    pub fn set_log_level(&self, level: FfiLogLevelFilter) {
        if let Err(error) = self.try_set_log_level(level) {
            eprintln!("drasi-host-sdk: failed to set plugin log policy: {error:#}");
        }
    }

    /// Explicit host override for all scopes using this loaded library.
    pub fn try_set_log_level(&self, level: FfiLogLevelFilter) -> anyhow::Result<()> {
        self.log_forwarding.set(level)
    }
}

impl Drop for LoadedPlugin {
    fn drop(&mut self) {
        // 1. Drop all plugin proxies (calls FFI drop functions on plugin state).
        self.source_plugins.clear();
        self.reaction_plugins.clear();
        self.bootstrap_plugins.clear();

        // 2. Leak the library so dlclose is never called.
        //    Plugin runtime worker threads may still be executing library code;
        //    calling dlclose while worker threads run is UB on macOS.
        //    Bumping the Arc refcount prevents Library::drop → dlclose when
        //    Rust drops the `_library` field after this method returns.
        //
        //    Note: we intentionally do NOT call drasi_plugin_shutdown() because
        //    dlopen returns the same library handle for the same dylib path,
        //    so all LoadedPlugin instances share the same process-global statics.
        //    Calling shutdown() from one instance would null the runtime pointer
        //    for all instances, causing null pointer dereferences.
        std::mem::forget(self._library.clone());
    }
}

/// Known cdylib shared library extensions, in preference order.
const CDYLIB_EXTENSIONS: &[&str] = &[".dylib", ".so", ".dll"];

/// All extensions we might encounter (cdylib + Cargo build artifacts).
const ALL_KNOWN_EXTENSIONS: &[&str] = &[".dylib", ".so", ".dll", ".rlib", ".rmeta", ".d"];

/// Loads cdylib plugins from a directory.
pub struct PluginLoader {
    config: PluginLoaderConfig,
}

pub enum LoadedPluginFamily {
    Legacy(LoadedPlugin),
    Computation {
        file_path: PathBuf,
        plugin: Arc<crate::computation::NativePlugin>,
    },
}

#[derive(Default)]
pub struct PluginLoadBatch {
    pub loaded: Vec<LoadedPluginFamily>,
    pub failures: Vec<(PathBuf, String)>,
}

impl PluginLoader {
    pub fn new(config: PluginLoaderConfig) -> Self {
        Self { config }
    }

    /// Shared candidate discovery with explicit ABI-family dispatch. Native
    /// admission errors never fall through to the legacy registration layout.
    pub fn load_all_families(
        &self,
        log_ctx: *mut c_void,
        log_callback: LogCallbackFn,
        lifecycle_ctx: *mut c_void,
        lifecycle_callback: LifecycleCallbackFn,
    ) -> anyhow::Result<PluginLoadBatch> {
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
            match load_plugin_family_from_path(
                path,
                log_ctx,
                log_callback,
                lifecycle_ctx,
                lifecycle_callback,
            ) {
                Ok(plugin) => batch.loaded.push(plugin),
                Err(error) => {
                    log::error!("Failed to load plugin {}: {error:#}", path.display());
                    batch.failures.push((path.clone(), format!("{error:#}")));
                }
            }
        }
        Ok(batch)
    }

    /// Load all plugins matching the configured patterns.
    ///
    /// Discovers candidate files, groups them by plugin base name, then loads
    /// exactly one cdylib per plugin. Non-cdylib artifacts (.rlib, .d, .rmeta)
    /// are silently ignored. An error is logged if multiple cdylib extensions
    /// exist for the same plugin (ambiguous).
    pub fn load_all(
        &self,
        log_ctx: *mut c_void,
        log_callback: LogCallbackFn,
        lifecycle_ctx: *mut c_void,
        lifecycle_callback: LifecycleCallbackFn,
    ) -> anyhow::Result<Vec<LoadedPlugin>> {
        let mut plugins = Vec::new();
        let plugin_dir = &self.config.plugin_dir;

        if !plugin_dir.exists() {
            log::warn!("Plugin directory does not exist: {}", plugin_dir.display());
            return Ok(plugins);
        }

        // Phase 1: Discover all candidate files and group by plugin name
        let candidates = discover_plugin_candidates(plugin_dir, &self.config.file_patterns);

        // Phase 2: For each plugin name, try loading from cdylib extensions
        for (plugin_name, files) in &candidates {
            let cdylib_files: Vec<&PathBuf> = files
                .iter()
                .filter(|p| {
                    CDYLIB_EXTENSIONS
                        .iter()
                        .any(|ext| p.to_string_lossy().ends_with(ext))
                })
                .collect();

            if cdylib_files.is_empty() {
                log::debug!(
                    "Plugin '{}': no cdylib files found (skipping {} non-cdylib file(s))",
                    plugin_name,
                    files.len()
                );
                continue;
            }

            if cdylib_files.len() > 1 {
                log::error!(
                    "Plugin '{}': found {} cdylib files — ambiguous. \
                     Remove duplicates and keep only one: {:?}",
                    plugin_name,
                    cdylib_files.len(),
                    cdylib_files
                );
                continue;
            }

            // Exactly one cdylib file — load it
            let path = cdylib_files[0];
            match self.load_plugin(
                path,
                log_ctx,
                log_callback,
                lifecycle_ctx,
                lifecycle_callback,
            ) {
                Ok(plugin) => {
                    log::info!(
                        "Loaded plugin: {} ({})",
                        path.display(),
                        plugin.metadata_info.as_deref().unwrap_or("no metadata")
                    );
                    plugins.push(plugin);
                }
                Err(e) => {
                    log::error!("Failed to load plugin {}: {}", path.display(), e);
                }
            }
        }

        Ok(plugins)
    }

    /// Load a single plugin from a path.
    pub fn load_plugin(
        &self,
        path: &Path,
        log_ctx: *mut c_void,
        log_callback: LogCallbackFn,
        lifecycle_ctx: *mut c_void,
        lifecycle_callback: LifecycleCallbackFn,
    ) -> anyhow::Result<LoadedPlugin> {
        load_plugin_from_path(
            path,
            log_ctx,
            log_callback,
            lifecycle_ctx,
            lifecycle_callback,
        )
    }
}

/// Load a single plugin from a shared library path.
///
/// This function:
/// 1. Opens the shared library
/// 2. Resolves and validates `drasi_plugin_metadata()`
/// 3. Calls `drasi_plugin_init()` to get the registration
/// 4. Wires log and lifecycle callbacks
/// 5. Extracts factory vtables into proxy types
pub fn load_plugin_from_path(
    path: &Path,
    log_ctx: *mut c_void,
    log_callback: LogCallbackFn,
    lifecycle_ctx: *mut c_void,
    lifecycle_callback: LifecycleCallbackFn,
) -> anyhow::Result<LoadedPlugin> {
    let lib = Arc::new(unsafe {
        Library::new(path)
            .map_err(|e| anyhow::anyhow!("Failed to load {}: {}", path.display(), e))?
    });
    load_legacy_plugin_from_library(
        path,
        lib,
        log_ctx,
        log_callback,
        lifecycle_ctx,
        lifecycle_callback,
        None,
    )
}

/// Load a legacy plugin with an explicit log-only policy, independent of trace
/// layers. Later component bindings may raise the shared forwarding ceiling.
pub fn load_plugin_from_path_with_log_policy(
    path: &Path,
    log_ctx: *mut c_void,
    log_callback: LogCallbackFn,
    lifecycle_ctx: *mut c_void,
    lifecycle_callback: LifecycleCallbackFn,
    policy: &drasi_lib::observability::LogPolicy,
) -> anyhow::Result<LoadedPlugin> {
    let library = Arc::new(unsafe { Library::new(path)? });
    load_legacy_plugin_from_library(
        path,
        library,
        log_ctx,
        log_callback,
        lifecycle_ctx,
        lifecycle_callback,
        Some(policy.legacy_max_level()?),
    )
}

pub fn load_plugin_family_from_path(
    path: &Path,
    log_ctx: *mut c_void,
    log_callback: LogCallbackFn,
    lifecycle_ctx: *mut c_void,
    lifecycle_callback: LifecycleCallbackFn,
) -> anyhow::Result<LoadedPluginFamily> {
    let library = Arc::new(unsafe {
        Library::new(path)
            .map_err(|error| anyhow::anyhow!("Failed to load {}: {error}", path.display()))?
    });
    if let Some(plugin) = crate::computation::try_load_library(library.clone())? {
        return Ok(LoadedPluginFamily::Computation {
            file_path: path.to_path_buf(),
            plugin,
        });
    }
    load_legacy_plugin_from_library(
        path,
        library,
        log_ctx,
        log_callback,
        lifecycle_ctx,
        lifecycle_callback,
        None,
    )
    .map(LoadedPluginFamily::Legacy)
}

fn load_legacy_plugin_from_library(
    path: &Path,
    lib: Arc<Library>,
    log_ctx: *mut c_void,
    log_callback: LogCallbackFn,
    lifecycle_ctx: *mut c_void,
    lifecycle_callback: LifecycleCallbackFn,
    log_policy: Option<log::LevelFilter>,
) -> anyhow::Result<LoadedPlugin> {
    let log_policy = match log_policy {
        Some(policy) => Some(policy),
        None => crate::callbacks::configured_host_log_level()?,
    };
    // Step 1: Read and validate metadata
    let metadata_info = read_plugin_metadata(&lib);
    let plugin_sdk_version = validate_plugin_metadata(&lib, path)?;

    // Step 2: Call drasi_plugin_init()
    let init_fn: Symbol<unsafe extern "C" fn() -> *mut FfiPluginRegistration> = unsafe {
        lib.get(b"drasi_plugin_init").map_err(|e| {
            anyhow::anyhow!("Missing drasi_plugin_init in {}: {}", path.display(), e)
        })?
    };

    let reg_ptr = unsafe { init_fn() };
    if reg_ptr.is_null() {
        return Err(anyhow::anyhow!(
            "drasi_plugin_init returned null (init panicked?) in {}",
            path.display()
        ));
    }

    let registration = unsafe { Box::from_raw(reg_ptr) };

    // Step 3: Wire callbacks (with host-owned context pointers)
    (registration.set_log_callback)(log_ctx, log_callback);
    (registration.set_lifecycle_callback)(lifecycle_ctx, lifecycle_callback);

    // Save config resolver injection fn ptr for later use
    let set_config_resolver_fn = registration.set_config_resolver;

    // Step 4: Extract factory vtables into proxies
    // Take ownership of ALL arrays upfront before processing, so if any
    // proxy construction panics, remaining arrays are still dropped correctly.
    //
    // ABI contract: the plugin SDK's `register_plugin!` macro converts each
    // descriptor `Vec` into a boxed slice (via `Vec::into_boxed_slice`) before
    // exposing the raw pointer. This guarantees the underlying allocation has
    // capacity == length, which makes `Vec::from_raw_parts(ptr, len, len)`
    // sound here. Plugins built without that macro must uphold the same
    // capacity-equals-length invariant.
    let source_vtables =
        if !registration.source_plugins.is_null() && registration.source_plugin_count > 0 {
            Some(unsafe {
                Vec::from_raw_parts(
                    registration.source_plugins,
                    registration.source_plugin_count,
                    registration.source_plugin_count,
                )
            })
        } else {
            None
        };

    let reaction_vtables =
        if !registration.reaction_plugins.is_null() && registration.reaction_plugin_count > 0 {
            Some(unsafe {
                Vec::from_raw_parts(
                    registration.reaction_plugins,
                    registration.reaction_plugin_count,
                    registration.reaction_plugin_count,
                )
            })
        } else {
            None
        };

    let bootstrap_vtables =
        if !registration.bootstrap_plugins.is_null() && registration.bootstrap_plugin_count > 0 {
            Some(unsafe {
                Vec::from_raw_parts(
                    registration.bootstrap_plugins,
                    registration.bootstrap_plugin_count,
                    registration.bootstrap_plugin_count,
                )
            })
        } else {
            None
        };

    // NOTE: `identity_provider_plugins` / `identity_provider_plugin_count` are
    // trailing fields appended to `FfiPluginRegistration` after the initial ABI.
    // Plugins built against an older SDK allocate the previous (smaller) struct
    // layout, so reading these fields for such plugins would read past the end
    // of the allocation (undefined behavior). We therefore gate access on the
    // plugin's reported `sdk_version` from `drasi_plugin_metadata()`. Only when
    // that version is at least `MIN_SDK_VERSION_WITH_IDENTITY_PROVIDERS` can we
    // safely read the trailing fields.
    let identity_provider_vtables: Option<
        Vec<drasi_plugin_sdk::ffi::IdentityProviderPluginVtable>,
    > = if plugin_sdk_version
        .as_deref()
        .and_then(parse_semver)
        .map(|v| v >= MIN_SDK_VERSION_WITH_IDENTITY_PROVIDERS)
        .unwrap_or(false)
        && !registration.identity_provider_plugins.is_null()
        && registration.identity_provider_plugin_count > 0
    {
        Some(unsafe {
            Vec::from_raw_parts(
                registration.identity_provider_plugins,
                registration.identity_provider_plugin_count,
                registration.identity_provider_plugin_count,
            )
        })
    } else {
        None
    };

    // Read secret store vtables from the registration.
    let secret_store_vtables = if !registration.secret_store_plugins.is_null()
        && registration.secret_store_plugin_count > 0
    {
        Some(unsafe {
            Vec::from_raw_parts(
                registration.secret_store_plugins,
                registration.secret_store_plugin_count,
                registration.secret_store_plugin_count,
            )
        })
    } else {
        None
    };

    // NOTE: `set_log_level` is a trailing field appended for SDK 0.12.0; gate
    // access on the plugin's reported `sdk_version` like the identity fields
    // above, since reading it from an older (smaller) layout is UB.
    let set_log_level_fn: Option<extern "C" fn(FfiLogLevelFilter)> = if plugin_sdk_version
        .as_deref()
        .and_then(parse_semver)
        .map(|v| v >= MIN_SDK_VERSION_WITH_SET_LOG_LEVEL)
        .unwrap_or(false)
    {
        Some(registration.set_log_level)
    } else {
        None
    };

    // Report the host's effective log level so the plugin can drop
    // filtered-out records before formatting or crossing the FFI.
    let log_forwarding =
        crate::callbacks::PluginLogForwarding::shared(set_log_level_fn, log_policy)?;

    // Now safe to forget the registration — we own all arrays
    std::mem::forget(registration);

    // Process vtables into proxies
    let mut source_plugins = Vec::new();
    let mut reaction_plugins = Vec::new();
    let mut bootstrap_plugins = Vec::new();
    let mut identity_provider_plugins = Vec::new();
    let mut secret_store_plugins = Vec::new();

    for v in source_vtables.into_iter().flatten() {
        source_plugins.push(
            SourcePluginProxy::new(v, lib.clone()).with_log_forwarding(log_forwarding.clone()),
        );
    }

    for v in reaction_vtables.into_iter().flatten() {
        reaction_plugins.push(
            ReactionPluginProxy::new(v, lib.clone()).with_log_forwarding(log_forwarding.clone()),
        );
    }

    for v in bootstrap_vtables.into_iter().flatten() {
        bootstrap_plugins.push(BootstrapPluginProxy::new(v, lib.clone()));
    }

    for v in identity_provider_vtables.into_iter().flatten() {
        identity_provider_plugins.push(IdentityProviderPluginProxy::new(v, lib.clone()));
    }

    for v in secret_store_vtables.into_iter().flatten() {
        secret_store_plugins.push(SecretStorePluginProxy::new(v, lib.clone()));
    }

    Ok(LoadedPlugin {
        source_plugins,
        reaction_plugins,
        bootstrap_plugins,
        identity_provider_plugins,
        secret_store_plugins,
        metadata_info,
        file_path: path.to_path_buf(),
        set_config_resolver_fn,
        log_forwarding,
        _library: lib,
    })
}

/// Read plugin metadata from the shared library.
fn read_plugin_metadata(lib: &Library) -> Option<String> {
    unsafe {
        if let Ok(meta_fn) =
            lib.get::<unsafe extern "C" fn() -> *const PluginMetadata>(b"drasi_plugin_metadata")
        {
            let meta_ptr = meta_fn();
            if !meta_ptr.is_null() {
                let meta = &*meta_ptr;
                let sdk_ver = meta.sdk_version.to_string();
                let core_ver = meta.core_version.to_string();
                let lib_ver = meta.lib_version.to_string();
                let plugin_ver = meta.plugin_version.to_string();
                let target = meta.target_triple.to_string();
                let commit = meta.git_commit.to_string();
                let built = meta.build_timestamp.to_string();
                Some(format!(
                    "abi={sdk_ver} core={core_ver} lib={lib_ver} plugin={plugin_ver} target={target} commit={commit} built={built}"
                ))
            } else {
                None
            }
        } else {
            None
        }
    }
}

/// Minimum plugin SDK version that is guaranteed to include the
/// `identity_provider_plugins` / `identity_provider_plugin_count` trailing
/// fields in `FfiPluginRegistration`. Plugins reporting an older `sdk_version`
/// in `drasi_plugin_metadata()` allocated the previous (smaller) struct layout
/// — reading those trailing fields for such plugins would be undefined
/// behavior, so the loader treats identity provider plugins as absent.
const MIN_SDK_VERSION_WITH_IDENTITY_PROVIDERS: (u32, u32, u32) = (0, 6, 0);

/// Minimum plugin SDK version whose `FfiPluginRegistration` carries the
/// trailing `set_log_level` field.
const MIN_SDK_VERSION_WITH_SET_LOG_LEVEL: (u32, u32, u32) = (0, 12, 0);

/// Parse a SemVer version string into `(major, minor, patch)`, ignoring any
/// pre-release / build metadata. Returns `None` on malformed input.
///
/// Backed by the `semver` crate so behaviour matches the SemVer 2.0 spec
/// (e.g. correct pre-release ordering, strict `MAJOR.MINOR.PATCH` form).
fn parse_semver(s: &str) -> Option<(u32, u32, u32)> {
    let v = semver::Version::parse(s).ok()?;
    Some((v.major as u32, v.minor as u32, v.patch as u32))
}

/// Declared ABI family of the ordinary Source/Reaction plugins.
pub const ORDINARY_ABI_FAMILY: &str = "ordinary";
pub use crate::abi_families::COMPUTATION_ABI_FAMILY;

/// The descriptor loader's ABI family entry (see [`crate::abi_families`]).
pub fn ordinary_abi_family() -> crate::abi_families::AbiFamily {
    crate::abi_families::AbiFamily {
        name: ORDINARY_ABI_FAMILY,
        abi_version: drasi_plugin_sdk::ffi::metadata::FFI_SDK_VERSION,
        accepts: ordinary_abi_compatible,
    }
}

/// The ordinary ABI rule shared by registry resolution and binary loading: a
/// valid semantic version with the host's major.minor (patch may differ).
/// SDK Cargo package compatibility never implies ABI compatibility.
pub(crate) fn ordinary_abi_compatible(plugin: &str) -> bool {
    let host = drasi_plugin_sdk::ffi::metadata::FFI_SDK_VERSION;
    match (semver::Version::parse(host), semver::Version::parse(plugin)) {
        (Ok(host), Ok(plugin)) => host.major == plugin.major && host.minor == plugin.minor,
        _ => false,
    }
}

fn supported_legacy_abi(version: &str) -> bool {
    ordinary_abi_compatible(version)
}

/// Validate plugin metadata against the host SDK version.
///
/// Checks that the plugin's SDK version is compatible with the host.
/// Only ABI 0.19 component layouts and identity payloads are supported.
/// Patch differences are allowed; earlier layouts are rejected.
///
/// Metadata is mandatory: an unknown ABI cannot safely use the current vtables.
/// On success returns the plugin's reported `sdk_version` string.
fn validate_plugin_metadata(lib: &Library, path: &Path) -> anyhow::Result<Option<String>> {
    let meta_fn = unsafe {
        match lib.get::<unsafe extern "C" fn() -> *const PluginMetadata>(b"drasi_plugin_metadata") {
            Ok(f) => f,
            Err(_) => {
                anyhow::bail!(
                    "Plugin '{}' does not export drasi_plugin_metadata; rebuild it with the current SDK",
                    path.display()
                );
            }
        }
    };

    let meta_ptr = unsafe { meta_fn() };
    if meta_ptr.is_null() {
        anyhow::bail!(
            "Plugin '{}' returned null metadata; cannot establish ABI compatibility",
            path.display()
        );
    }

    let meta = unsafe { &*meta_ptr };
    let plugin_sdk_version = unsafe { meta.sdk_version.to_string() };
    let host_sdk_version = drasi_plugin_sdk::ffi::metadata::FFI_SDK_VERSION;

    if !supported_legacy_abi(&plugin_sdk_version) {
        anyhow::bail!(
            "Plugin '{}' FFI ABI version mismatch: plugin={}, host={}. \
             Only the host's ordinary ABI major.minor is supported; SDK Cargo package \
             compatibility does not imply ABI compatibility. Rebuild older plugins with the current SDK.",
            path.display(),
            plugin_sdk_version,
            host_sdk_version,
        );
    }

    // Check target triple compatibility
    let plugin_target = unsafe { meta.target_triple.to_string() };
    let host_target = drasi_plugin_sdk::ffi::metadata::TARGET_TRIPLE;
    if plugin_target != host_target {
        anyhow::bail!(
            "Plugin '{}' target mismatch: plugin={}, host={}. \
             Plugins must be built for the same target platform.",
            path.display(),
            plugin_target,
            host_target,
        );
    }

    log::debug!(
        "Plugin '{}' version check passed: abi={} target={}",
        path.display(),
        plugin_sdk_version,
        plugin_target
    );

    Ok(Some(plugin_sdk_version))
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
/// Obtained from the selected family's metadata export without creating
/// component instances or calling a plugin entry/initialization function.
#[derive(Debug, Clone)]
pub struct PluginMetadataSummary {
    pub plugin_id: String,
    pub version: String,
    /// ABI version reported by the binary; for the ordinary family this legacy
    /// field name means the FFI ABI, not the SDK Cargo package version.
    pub sdk_version: String,
    pub abi_family: Option<String>,
    pub abi_version: Option<String>,
    pub core_version: String,
    pub target_triple: String,
    pub git_commit: String,
    pub build_timestamp: String,
    pub file_path: PathBuf,
}

/// Read a plugin's metadata without fully initializing it.
///
/// This calls the selected family's metadata export via `dlopen` and symbol
/// lookup, never its entry/initialization function. Library constructors and
/// metadata code are still trusted executable code. Identified native libraries
/// remain process-pinned even if their metadata is invalid.
///
/// Returns `None` if the library cannot be loaded or does not export metadata.
pub fn scan_plugin_metadata(path: &Path) -> Option<PluginMetadataSummary> {
    let lib = Arc::new(unsafe { Library::new(path).ok()? });
    match crate::computation::try_read_metadata(lib.clone()) {
        Ok(Some((metadata, info))) => {
            let build = info.map(|info| info.build);
            return Some(PluginMetadataSummary {
                plugin_id: crate::plugin_registry::computation_plugin_id(&metadata),
                version: metadata.plugin.version.to_string(),
                sdk_version: metadata.abi_version.clone(),
                abi_family: Some(COMPUTATION_ABI_FAMILY.into()),
                abi_version: Some(metadata.abi_version),
                core_version: build
                    .as_ref()
                    .and_then(|build| build.core_version.clone())
                    .unwrap_or_default(),
                target_triple: drasi_computation_plugin_sdk::metadata::TARGET.to_owned(),
                git_commit: build
                    .as_ref()
                    .map(|build| build.git_commit.clone())
                    .unwrap_or_default(),
                build_timestamp: build.map(|build| build.build_timestamp).unwrap_or_default(),
                file_path: path.to_path_buf(),
            });
        }
        Ok(None) => {}
        Err(error) => {
            log::error!(
                "Invalid native plugin metadata in {}: {error:#}",
                path.display()
            );
            return None;
        }
    }
    let meta_fn = unsafe {
        lib.get::<unsafe extern "C" fn() -> *const PluginMetadata>(b"drasi_plugin_metadata")
            .ok()?
    };
    let meta_ptr = unsafe { meta_fn() };
    if meta_ptr.is_null() {
        return None;
    }
    let meta = unsafe { &*meta_ptr };
    let sdk_version = unsafe { meta.sdk_version.to_string() };
    let core_version = unsafe { meta.core_version.to_string() };
    let plugin_version = unsafe { meta.plugin_version.to_string() };
    let target_triple = unsafe { meta.target_triple.to_string() };
    let git_commit = unsafe { meta.git_commit.to_string() };
    let build_timestamp = unsafe { meta.build_timestamp.to_string() };

    // Derive a plugin_id from the filename using the naming convention.
    let plugin_id = path
        .file_name()
        .and_then(|f| f.to_str())
        .and_then(plugin_kind_from_filename)
        .unwrap_or_default();

    // Close the library — we only needed the metadata strings (already copied).
    // Unlike LoadedPlugin (which keeps vtable pointers alive), scan_plugin_metadata
    // has no dangling references after the strings are copied above.
    drop(lib);

    Some(PluginMetadataSummary {
        plugin_id,
        version: plugin_version,
        abi_family: Some(ORDINARY_ABI_FAMILY.into()),
        abi_version: Some(sdk_version.clone()),
        sdk_version,
        core_version,
        target_triple,
        git_commit,
        build_timestamp,
        file_path: path.to_path_buf(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn only_current_ordinary_component_layout_is_accepted() {
        assert!(supported_legacy_abi(drasi_plugin_sdk::ffi::FFI_SDK_VERSION));
        for version in ["0.19.0", "0.19.3", "0.19.99"] {
            assert!(supported_legacy_abi(version), "{version}");
        }
        for version in [
            "0.15.0",
            "0.16.0",
            "0.16.99",
            "0.17.0",
            "0.17.99",
            "0.18.0",
            "0.18.99",
            "0.20.0",
            "1.0.0",
            "0.16",
            "0.16.invalid",
            "4294967296.16.0",
        ] {
            assert!(!supported_legacy_abi(version), "{version}");
        }
    }

    #[test]
    fn incompatible_or_missing_metadata_is_rejected_before_initialization() {
        fn metadata(version: &str, target: &str) -> String {
            format!(
                r#"
                #[repr(C)]
                #[derive(Clone, Copy)]
                struct Str {{ ptr: *const u8, len: usize }}
                unsafe impl Sync for Str {{}}
                const fn text(s: &'static str) -> Str {{ Str {{ ptr: s.as_ptr(), len: s.len() }} }}
                static METADATA: [Str; 7] = [
                    text({version:?}), text("0"), text("0"), text("0"),
                    text({target:?}), text("test"), text("test")
                ];
                #[no_mangle]
                pub extern "C" fn drasi_plugin_metadata() -> *const u8 {{
                    METADATA.as_ptr().cast()
                }}
                "#
            )
        }
        let target = drasi_plugin_sdk::ffi::TARGET_TRIPLE;
        for (name, source, expected) in [
            (
                "missing",
                "pub fn fixture() {}".to_string(),
                "does not export drasi_plugin_metadata",
            ),
            (
                "null",
                "#[no_mangle] pub extern \"C\" fn drasi_plugin_metadata() -> *const u8 { std::ptr::null() }".to_string(),
                "returned null metadata",
            ),
            (
                "old",
                metadata("0.15.0", target),
                "FFI ABI version mismatch",
            ),
            ("old_016", metadata("0.16.0", target), "FFI ABI version mismatch"),
            ("old_017", metadata("0.17.0", target), "FFI ABI version mismatch"),
            ("old_018", metadata("0.18.0", target), "FFI ABI version mismatch"),
            ("future", metadata("0.20.0", target), "FFI ABI version mismatch"),
            ("malformed", metadata("0.16.invalid", target), "FFI ABI version mismatch"),
            ("oversized", metadata("4294967296.16.0", target), "FFI ABI version mismatch"),
            ("wrong_target", metadata("0.19.0", "incompatible-target"), "target mismatch"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let input = dir.path().join("fixture.rs");
            let output = dir.path().join(format!(
                "{}fixture{}",
                std::env::consts::DLL_PREFIX,
                std::env::consts::DLL_SUFFIX
            ));
            // Any accidental initialization aborts the test process.
            fs::write(
                &input,
                format!("{source}\n#[no_mangle] pub extern \"C\" fn drasi_plugin_init() -> *mut u8 {{ std::process::abort() }}"),
            )
            .unwrap();
            let build = std::process::Command::new(
                std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()),
            )
            .args(["--crate-type", "cdylib", "--edition", "2021", "-o"])
            .arg(&output)
            .arg(&input)
            .output()
            .unwrap();
            assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
            let error = load_plugin_from_path(
                &output,
                std::ptr::null_mut(),
                crate::callbacks::default_log_callback_fn(),
                std::ptr::null_mut(),
                crate::callbacks::default_lifecycle_callback_fn(),
            )
            .err()
            .expect("unsafe ABI must be rejected");
            assert!(error.to_string().contains(expected), "{name}: {error:#}");
        }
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

        let result = load_plugin_from_path(
            &path,
            std::ptr::null_mut(),
            crate::callbacks::default_log_callback_fn(),
            std::ptr::null_mut(),
            crate::callbacks::default_lifecycle_callback_fn(),
        );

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

    // ── parse_semver tests ──

    #[test]
    fn test_parse_semver_canonical() {
        assert_eq!(parse_semver("0.6.0"), Some((0, 6, 0)));
        assert_eq!(parse_semver("1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_semver("10.20.30"), Some((10, 20, 30)));
    }

    #[test]
    fn test_parse_semver_strips_prerelease() {
        assert_eq!(parse_semver("0.6.0-rc.1"), Some((0, 6, 0)));
        assert_eq!(parse_semver("1.2.3-alpha"), Some((1, 2, 3)));
    }

    #[test]
    fn test_parse_semver_strips_build_metadata() {
        assert_eq!(parse_semver("0.6.0+abc"), Some((0, 6, 0)));
        assert_eq!(parse_semver("1.2.3+build.42"), Some((1, 2, 3)));
    }

    #[test]
    fn test_parse_semver_requires_full_form() {
        // Strict SemVer 2.0 requires MAJOR.MINOR.PATCH.
        assert_eq!(parse_semver("0.6"), None);
        assert_eq!(parse_semver("1"), None);
    }

    #[test]
    fn test_parse_semver_malformed_returns_none() {
        assert_eq!(parse_semver(""), None);
        assert_eq!(parse_semver("not-a-version"), None);
        assert_eq!(parse_semver("0.x.0"), None);
        assert_eq!(parse_semver("0"), None);
    }

    #[test]
    fn test_parse_semver_against_min_identity_provider_version() {
        // Below the threshold
        assert!(parse_semver("0.5.9").unwrap() < MIN_SDK_VERSION_WITH_IDENTITY_PROVIDERS);
        // Exactly meets the threshold
        assert!(parse_semver("0.6.0").unwrap() >= MIN_SDK_VERSION_WITH_IDENTITY_PROVIDERS);
        // Above the threshold
        assert!(parse_semver("0.6.1").unwrap() > MIN_SDK_VERSION_WITH_IDENTITY_PROVIDERS);
        assert!(parse_semver("1.0.0").unwrap() > MIN_SDK_VERSION_WITH_IDENTITY_PROVIDERS);
    }
}
