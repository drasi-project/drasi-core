// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use anyhow::Context;
use drasi_lib::graph::{
    FactoryRegistry, RecordId, RecordImage, RecordValidationError, RecordValidator, Schema,
    SchemaDescriptor, TransactionalTransformerFactory,
};
use drasi_plugin_abi as abi;
use drasi_plugin_sdk::{
    __host::metadata::{PluginMetadata, TARGET},
    __host::transport::{borrowed_bytes, checked_table, take_status},
    wire,
};
use libloading::Library;
use std::{path::Path, sync::Arc};

use super::{PluginBootstrapFactory, PluginComponentFactory};

pub struct PluginLibrary {
    metadata: PluginMetadata,
    factories: Vec<Arc<PluginComponentFactory>>,
    bootstrap_factories: Vec<Arc<PluginBootstrapFactory>>,
    providers: Vec<Arc<super::ProviderFactoryProxy>>,
    index_providers: Vec<Arc<super::IndexProviderEntry>>,
    info: Option<drasi_plugin_sdk::PluginInfo>,
}
impl PluginLibrary {
    /// Link an in-process SDK plugin through the same validated catalogue and
    /// operation tables used for a separately loaded plugin library. Index
    /// providers, which are static-only, are linked directly.
    pub fn from_definition(
        mut definition: drasi_plugin_sdk::PluginDefinition,
    ) -> Result<Arc<Self>, crate::HostError> {
        let result: anyhow::Result<Arc<Self>> = (move || {
            // Read before the split so index provider presentations are retained.
            let info = definition.info().clone();
            let index_providers: Vec<_> = definition
                .split_index_providers()
                .into_iter()
                .map(|(metadata, factory)| {
                    Arc::new(super::IndexProviderEntry::new(metadata, factory))
                })
                .collect();
            if definition.is_empty() {
                definition.metadata().validate()?;
                return Ok(Arc::new(
                    Self {
                        metadata: definition.metadata().clone(),
                        factories: Vec::new(),
                        bootstrap_factories: Vec::new(),
                        providers: Vec::new(),
                        index_providers,
                        info: None,
                    }
                    .with_info(info)?,
                ));
            }
            let exported = drasi_plugin_sdk::__host::ExportedPlugin::new(definition)?;
            // SAFETY: Exported handles retain the definition; metadata is copied before the
            // temporary export backing is released. Statically linked code cannot unload.
            let plugin = unsafe {
                Self::from_exports(
                    || Ok(exported.metadata()),
                    |out| exported.entry(out),
                    Extensions::exported(&exported),
                )?
            };
            let mut plugin = Arc::into_inner(plugin).context("a new plugin has one owner")?;
            plugin.index_providers = index_providers;
            Ok(Arc::new(plugin.with_info(info)?))
        })();
        result.map_err(crate::HostError::load)
    }

    /// Adopt plugin information after checking it names only this plugin's
    /// declared factories.
    fn with_info(mut self, info: drasi_plugin_sdk::PluginInfo) -> anyhow::Result<Self> {
        let declared: Vec<_> = self
            .factories
            .iter()
            .map(|factory| factory.metadata().implementation.clone())
            .chain(
                self.bootstrap_factories
                    .iter()
                    .map(|factory| factory.metadata().implementation.clone()),
            )
            .chain(
                self.provider_entries()
                    .iter()
                    .map(|entry| entry.metadata().implementation.clone()),
            )
            .collect();
        info.validate_factories(&declared)
            .context("invalid plugin information")?;
        self.info = Some(info);
        Ok(self)
    }

    pub fn metadata(&self) -> &PluginMetadata {
        &self.metadata
    }
    /// Returns the plugin's presentation and build provenance from its info table.
    ///
    /// Every loaded library has one, so this is always `Some`.
    pub fn info(&self) -> Option<&drasi_plugin_sdk::PluginInfo> {
        self.info.as_ref()
    }
    /// The plugin's own presentation (display name, description, icon).
    pub fn presentation(&self) -> Option<&drasi_plugin_sdk::Presentation> {
        self.info.as_ref()?.presentation.as_ref()
    }
    /// The presentation declared for one of this plugin's factories.
    pub fn factory_presentation(
        &self,
        implementation: &drasi_lib::graph::ImplementationIdentity,
    ) -> Option<&drasi_plugin_sdk::Presentation> {
        self.info.as_ref()?.factory_presentation(implementation)
    }
    /// The library's build provenance (SDK and core versions, commit, time).
    pub fn build_info(&self) -> Option<&drasi_plugin_sdk::BuildInfo> {
        Some(&self.info.as_ref()?.build)
    }
    pub fn factories(&self) -> &[Arc<PluginComponentFactory>] {
        &self.factories
    }
    pub fn bootstrap_factories(&self) -> &[Arc<PluginBootstrapFactory>] {
        &self.bootstrap_factories
    }
    /// Secret-store and identity provider factories.
    pub fn provider_factories(&self) -> &[Arc<super::ProviderFactoryProxy>] {
        &self.providers
    }
    /// Statically linked index provider factories.
    pub fn index_providers(&self) -> &[Arc<super::IndexProviderEntry>] {
        &self.index_providers
    }
    /// Every provider factory, as registry entries.
    pub fn provider_entries(&self) -> Vec<super::ProviderEntry> {
        self.providers
            .iter()
            .cloned()
            .map(super::ProviderEntry::Plugin)
            .chain(
                self.index_providers
                    .iter()
                    .cloned()
                    .map(super::ProviderEntry::Indexes),
            )
            .collect()
    }

    /// Register factories and their supported query-authoring recipe identities.
    /// This does not select an instance's default query factory. Registration is
    /// atomic: failures leave the registry unchanged.
    pub fn register_factories(
        &self,
        registry: &mut FactoryRegistry,
    ) -> Result<(), crate::HostError> {
        let result: anyhow::Result<()> = (move || {
            let mut next = registry.clone();
            for factory in &self.factories {
                next.register(factory.clone())?;
                if factory.supports_query_authoring() {
                    next.register(factory.query_authoring_factory()?)?;
                }
            }
            for factory in &self.bootstrap_factories {
                next.register(Arc::new(super::PluginBootstrapNodeFactory::new(
                    factory.clone(),
                )))?;
            }
            *registry = next;
            Ok(())
        })();
        result.map_err(crate::HostError::load)
    }
    pub fn transactional_factories(&self) -> Vec<Arc<dyn TransactionalTransformerFactory>> {
        self.factories
            .iter()
            .filter(|factory| factory.metadata().capabilities.transactional)
            .map(|factory| factory.clone() as Arc<dyn TransactionalTransformerFactory>)
            .collect()
    }

    /// Host an explicitly supplied plugin ABI implementation with the
    /// extension entry points it exports (also useful to test foreign
    /// producers); every extension table is required. Production discovery
    /// should use load/try_load.
    ///
    /// # Safety
    /// All entry points must belong to the same process-pinned binary and obey
    /// ABI 0.1 and its ownership and callback contracts. Their code and
    /// metadata must be pinned for process lifetime. This is not a plugin
    /// sandbox.
    pub unsafe fn from_entry_points(
        metadata: abi::MetadataFn,
        entry: abi::EntryFn,
        extensions: EntryPoints,
    ) -> Result<Arc<Self>, crate::HostError> {
        // SAFETY: the entry points come from a loaded plugin library, which the plugin ABI
        // requires to export these tables with their declared layouts and lifetimes.
        unsafe {
            Self::from_exports(
                || exported_metadata(metadata),
                |out| take_status(entry(out)),
                extensions.resolve(),
            )
        }
        .map_err(crate::HostError::load)
    }

    unsafe fn from_exports(
        metadata: impl FnOnce() -> anyhow::Result<*const abi::Metadata>,
        entry: impl FnOnce(
            *mut abi::PluginHandle,
        ) -> Result<(), drasi_plugin_sdk::__host::transport::Failure>,
        extensions: Extensions,
    ) -> anyhow::Result<Arc<Self>> {
        // SAFETY: the entry points come from a loaded plugin library, which the plugin ABI
        // requires to export these tables with their declared layouts and lifetimes.
        let manifest = unsafe { read_metadata(metadata()?)? };
        // SAFETY: the entry points come from a loaded plugin library, which the plugin ABI
        // requires to export these tables with their declared layouts and lifetimes.
        let tables = unsafe { extensions.read()? };
        // SAFETY: the entry points come from a loaded plugin library, which the plugin ABI
        // requires to export these tables with their declared layouts and lifetimes.
        let mut configurations = unsafe { read_configuration(tables.configuration, &manifest)? };
        // SAFETY: the entry points come from a loaded plugin library, which the plugin ABI
        // requires to export these tables with their declared layouts and lifetimes.
        let info = unsafe { read_info(tables.info)? };
        let telemetry = tables.telemetry;
        let coordination = tables.bootstrap_coordination;
        let mut handle = abi::PluginHandle::null();
        entry(&mut handle)?;
        // SAFETY: the other side supplied this pointer for the binding, and the ABI requires it
        // to obey that table's contract (the callee's `# Safety`).
        let plugin = Arc::new(unsafe { PluginOwner::new(handle)? });
        let providers = super::services::providers::read_factories(
            tables.providers,
            &plugin,
            &manifest.plugin,
        )?;
        let schemas: Vec<_> = manifest
            .schemas
            .iter()
            .map(|descriptor| {
                Arc::new(Schema::new(
                    descriptor.clone(),
                    Arc::new(RemoteValidator {
                        plugin: plugin.clone(),
                    }),
                ))
            })
            .collect();
        let codec = Arc::new(wire::codec(&schemas)?);
        let mut factories = Vec::new();
        for (index, metadata) in manifest.factories.iter().enumerate() {
            let mut handle = abi::FactoryHandle::null();
            let index = u32::try_from(index).context("too many factories")?;
            // SAFETY: the table was checked when the handle was adopted and stays valid while
            // the handle is owned.
            unsafe {
                take_status(plugin.table().factory.context(
                    "plugin callback table lacks an entry it was validated to have",
                )?(plugin.raw.state, index, &mut handle))?
            };
            // Every service the factory is constructed with comes from its
            // declaration; the extension tables were required at load.
            let services = &metadata.capabilities.services;
            // SAFETY: the other side supplied this pointer for the binding, and the ABI
            // requires it to obey that table's contract (the callee's `# Safety`).
            factories.push(Arc::new(unsafe {
                PluginComponentFactory::new(
                    metadata.clone(),
                    handle,
                    plugin.clone(),
                    codec.clone(),
                    schemas.clone(),
                    super::factory::FactoryExtensions {
                        recovery: services.source_progress.then_some(tables.recovery),
                        position_policy: Some(tables.position_policy),
                        delivery_reaction: services
                            .delivery_reaction
                            .is_some()
                            .then_some(tables.delivery_reaction),
                        batching: services.reaction_batching.then_some(tables.batching),
                        coordination: services.bootstrap_coordination.then_some(coordination),
                        activation_credentials: services
                            .activation_credentials
                            .then_some(tables.activation_credentials),
                        source_schema: Some(tables.source_schema),
                        output_reads: Some(tables.output_reads),
                        output_follow: Some(tables.output_follow),
                        management: Some(tables.management),
                    },
                )?
                .with_telemetry(telemetry)?
                .with_configuration_details(configurations.remove(&metadata.implementation))
            }));
        }
        let mut bootstrap_factories = Vec::new();
        {
            let extension = tables.bootstrap;
            use drasi_plugin_sdk::__host::bootstrap;
            // SAFETY: the callback table was validated when it was bound and its context stays
            // retained until release; the call follows the callback's ABI contract.
            let bytes = unsafe {
                drasi_plugin_sdk::__host::transport::take_reply(extension
                    .factories
                    .context("plugin callback table lacks an entry it was validated to have")?(
                    plugin.raw.state,
                ))?
            };
            let metadata: Vec<bootstrap::BootstrapFactoryMetadata> = bootstrap::decode(&bytes)?;
            let mut identities = std::collections::BTreeSet::new();
            for (index, metadata) in metadata.into_iter().enumerate() {
                metadata.validate(&manifest.plugin)?;
                anyhow::ensure!(
                    identities.insert((
                        metadata.implementation.name.clone(),
                        metadata.implementation.version.clone()
                    )),
                    "duplicate bootstrap factory"
                );
                let index = u32::try_from(index)?;
                // SAFETY: the callback table was validated when it was bound and its context
                // stays retained until release; the call follows the callback's ABI contract.
                let response = unsafe {
                    drasi_plugin_sdk::__host::transport::take_reply(coordination
                        .bootstrap_factory
                        .context(
                            "plugin callback table lacks an entry it was validated to have",
                        )?(
                        plugin.raw.state, index
                    ))?
                };
                let pairing = wire::decode::<bool>(&response)?.then_some(coordination);
                bootstrap_factories.push(Arc::new(
                    PluginBootstrapFactory::new(
                        metadata,
                        index,
                        extension,
                        plugin.clone(),
                        codec.clone(),
                    )
                    .with_coordination(pairing)?
                    .with_telemetry(telemetry),
                ));
            }
        }
        anyhow::ensure!(
            !factories.is_empty() || !bootstrap_factories.is_empty() || !providers.is_empty(),
            "plugin has no component or bootstrap factories and no provider factories"
        );
        let plugin = Self {
            metadata: manifest,
            factories,
            bootstrap_factories,
            providers,
            index_providers: Vec::new(),
            info: None,
        };
        Ok(Arc::new(plugin.with_info(info)?))
    }
}

macro_rules! extension_tables {
    ($($name:ident: $symbol:ident => $table:ty),* $(,)?) => {
        /// The extension entry points of an explicitly hosted plugin library.
        /// A library exports every one; `None` is a missing symbol, which
        /// the Host refuses.
        #[derive(Default, Clone, Copy)]
        pub struct EntryPoints {
            $(pub $name: Option<abi::ExtensionFn<$table>>,)*
        }

        impl EntryPoints {
            /// The entry points `library` exports.
            fn exported_by(library: &Library) -> Self {
                Self {
                    // SAFETY: the symbol's type is the one the plugin ABI declares for this
                    // name.
                    $($name: unsafe {
                        library.get::<abi::ExtensionFn<$table>>(
                            concat!(stringify!($symbol), "\0").as_bytes(),
                        )
                    }
                    .ok()
                    .map(|symbol| *symbol),)*
                }
            }

            fn is_empty(&self) -> bool {
                true $(&& self.$name.is_none())*
            }

            unsafe fn resolve(self) -> Extensions {
                Extensions {
                    // SAFETY: the entry points come from a loaded plugin library, which the
                    // plugin ABI requires to export these tables with their declared layouts
                    // and lifetimes.
                    $($name: self.$name.map(|entry| unsafe { entry() }),)*
                }
            }
        }

        /// The extension tables a library exported, before validation.
        #[derive(Default)]
        struct Extensions {
            $($name: Option<*const $table>,)*
        }

        impl Extensions {
            fn exported(export: &drasi_plugin_sdk::__host::ExportedPlugin) -> Self {
                Self {
                    $($name: Some(export.$name()),)*
                }
            }

            /// Require and validate every table, before any plugin entry.
            unsafe fn read(self) -> anyhow::Result<Tables> {
                Ok(Tables {
                    // SAFETY: the entry points come from a loaded plugin library, which the
                    // plugin ABI requires to export these tables with their declared layouts
                    // and lifetimes.
                    $($name: unsafe { read_extension(self.$name)? },)*
                })
            }
        }

        /// The validated extension tables.
        struct Tables {
            $($name: $table,)*
        }
    };
}
abi::extensions!(extension_tables);

/// Validate an exported extension table; a library that does not export it
/// is refused.
pub(super) unsafe fn read_extension<T: abi::Extension>(
    entry: Option<*const T>,
) -> anyhow::Result<T> {
    let entry =
        entry.ok_or_else(|| anyhow::anyhow!("library does not export the {} table", T::NAME))?;
    // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
    // unaligned pointers and reads only the header until it matches.
    let table = *unsafe { checked_table(entry) }
        .with_context(|| format!("invalid {} extension", T::NAME))?;
    anyhow::ensure!(
        table.is_well_formed(),
        "incompatible or incomplete {} extension",
        T::NAME
    );
    Ok(table)
}

/// Load a plugin library. Accepted and rejected native candidates are pinned once
/// identified; user code/OS loader initializers are trusted in-process code.
pub fn load(path: impl AsRef<Path>) -> Result<Arc<PluginLibrary>, crate::HostError> {
    let result: anyhow::Result<Arc<PluginLibrary>> = (move || {
        try_load(path)?
            .ok_or_else(|| anyhow::anyhow!("library does not export the Drasi plugin ABI"))
    })();
    result.map_err(crate::HostError::load)
}

/// Loads the plugin library at `path`, or returns `None` if it is not a plugin.
///
/// `None` means the library exports neither the plugin entry point nor any
/// plugin table. A library of the retired plugin model is also `None`: its
/// own `drasi_plugin_metadata` symbol is never called.
///
/// # Errors
///
/// Returns a [`crate::HostError`] for a partial or malformed plugin, an
/// unsupported ABI version, or a plugin whose definition failed.
pub fn try_load(path: impl AsRef<Path>) -> Result<Option<Arc<PluginLibrary>>, crate::HostError> {
    let result: anyhow::Result<Option<Arc<PluginLibrary>>> = (move || {
        let library = Arc::new(
            // SAFETY: loading runs the library's initializers; plugin libraries are trusted
            // in-process code, pinned for the process lifetime.
            unsafe { Library::new(path.as_ref()) }
                .with_context(|| format!("load plugin candidate {}", path.as_ref().display()))?,
        );
        try_load_library(library)
    })();
    result.map_err(crate::HostError::load)
}

pub(crate) fn try_load_library(
    library: Arc<Library>,
) -> anyhow::Result<Option<Arc<PluginLibrary>>> {
    let extensions = EntryPoints::exported_by(&library);
    // SAFETY: the symbol's type is the one the plugin ABI declares for this name.
    let metadata = unsafe { library.get::<abi::MetadataFn>(abi::METADATA_SYMBOL) }
        .ok()
        .map(|symbol| *symbol);
    // SAFETY: the symbol's type is the one the plugin ABI declares for this name.
    let entry = unsafe { library.get::<abi::EntryFn>(abi::ENTRY_SYMBOL) }
        .ok()
        .map(|symbol| *symbol);
    // SAFETY: the symbol's type is the one the plugin ABI declares for this name.
    let logging = unsafe { library.get::<abi::logging::InstallFn>(abi::logging::SYMBOL) }
        .ok()
        .map(|symbol| *symbol);
    if entry.is_none() && logging.is_none() && extensions.is_empty() {
        return Ok(None);
    }

    // Retaining only successful handles is insufficient: metadata/entry code can
    // have retained callbacks or initialized I/O before reporting an error.
    std::mem::forget(library);
    // Before any other plugin code runs, so its diagnostics reach this host.
    if let Some(install) = logging {
        super::telemetry::logging::install(install)?;
    }
    let metadata = metadata.ok_or_else(|| anyhow::anyhow!("plugin metadata symbol is missing"))?;
    let entry = entry.ok_or_else(|| anyhow::anyhow!("plugin entry symbol is missing"))?;
    // SAFETY: the entry points come from a loaded plugin library, which the plugin ABI requires
    // to export these tables with their declared layouts and lifetimes.
    Ok(Some(unsafe {
        PluginLibrary::from_entry_points(metadata, entry, extensions)?
    }))
}

/// Calls a plugin's metadata symbol. A plugin whose definition failed says
/// why; the loader's callers log the error with the library they loaded.
unsafe fn exported_metadata(metadata: abi::MetadataFn) -> anyhow::Result<*const abi::Metadata> {
    let mut out = std::ptr::null();
    // SAFETY: the callback table was validated when it was bound and its context stays retained
    // until release; the call follows the callback's ABI contract.
    unsafe { take_status(metadata(&mut out)) }
        .map_err(|failure| anyhow::anyhow!("plugin definition failed: {}", failure.message))?;
    Ok(out)
}

unsafe fn read_metadata(metadata: *const abi::Metadata) -> anyhow::Result<PluginMetadata> {
    // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
    // unaligned pointers and reads only the header until it matches.
    let metadata = unsafe { checked_table(metadata)? };
    // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
    // `borrowed_bytes` enforces the size bound.
    let target = std::str::from_utf8(unsafe { borrowed_bytes(metadata.target, 4096)? })?;
    anyhow::ensure!(
        target == TARGET,
        "plugin target mismatch: expected {TARGET}, got {target}"
    );
    // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
    // `borrowed_bytes` enforces the size bound.
    let manifest: PluginMetadata = serde_json::from_slice(unsafe {
        borrowed_bytes(metadata.manifest, abi::MAX_METADATA_BYTES)?
    })
    .context("invalid plugin metadata")?;
    manifest.validate()?;
    Ok(manifest)
}

/// The configuration descriptions of a validated configuration table.
unsafe fn read_configuration(
    table: abi::configuration::ConfigurationMetadata,
    manifest: &PluginMetadata,
) -> anyhow::Result<
    std::collections::BTreeMap<
        drasi_lib::graph::ImplementationIdentity,
        drasi_plugin_sdk::config::PublishedDetails,
    >,
> {
    let details: drasi_plugin_sdk::config::DetailsManifest =
        // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
        // `borrowed_bytes` enforces the size bound.
        serde_json::from_slice(unsafe { borrowed_bytes(table.manifest, abi::MAX_METADATA_BYTES)? })
            .context("invalid configuration descriptions")?;
    details.validate(manifest)?;
    Ok(details
        .factories
        .into_iter()
        .map(|factory| (factory.implementation, factory.details))
        .collect())
}

/// Validate the info manifest on its own; its factory entries are checked
/// against the plugin's factories once those are known.
unsafe fn read_info(table: abi::info::PluginInfo) -> anyhow::Result<drasi_plugin_sdk::PluginInfo> {
    // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
    // `borrowed_bytes` enforces the size bound.
    let bytes = unsafe { borrowed_bytes(table.manifest, abi::MAX_METADATA_BYTES)? };
    drasi_plugin_sdk::PluginInfo::decode(bytes)
}

#[cfg(test)]
mod telemetry_tests {
    use super::*;

    unsafe extern "C" fn unused(
        _: *mut std::ffi::c_void,
        _: u32,
        _: abi::BorrowedBytes,
        _: *const abi::Transaction,
        _: *mut abi::OperationHandle,
    ) -> abi::Status {
        drasi_plugin_sdk::__host::transport::status_boundary(|| {
            Err(drasi_plugin_sdk::__host::transport::Failure::protocol(
                "validation must not invoke callbacks",
            ))
        })
    }

    unsafe extern "C" fn unused_scope(
        _: *const abi::telemetry::HostTelemetry,
        _: abi::BorrowedBytes,
        _: abi::telemetry::ScopedCall,
        _: *mut std::ffi::c_void,
    ) -> abi::Status {
        drasi_plugin_sdk::__host::transport::status_result(Err(
            drasi_plugin_sdk::__host::transport::Failure::protocol(
                "validation must not invoke scoped construction",
            ),
        ))
    }

    unsafe extern "C" fn unused_timing(
        _: *mut std::ffi::c_void,
        _: u32,
        _: abi::BorrowedBytes,
        _: *const abi::Transaction,
        _: *const abi::telemetry::HostTiming,
        _: *mut abi::OperationHandle,
    ) -> abi::Status {
        drasi_plugin_sdk::__host::transport::status_result(Err(
            drasi_plugin_sdk::__host::transport::Failure::protocol(
                "validation must not begin timed operations",
            ),
        ))
    }

    unsafe extern "C" fn unused_supports(_: *mut std::ffi::c_void, _: *mut u32) -> abi::Status {
        drasi_plugin_sdk::__host::transport::status_result(Err(
            drasi_plugin_sdk::__host::transport::Failure::protocol(
                "validation must not invoke a factory",
            ),
        ))
    }

    #[test]
    fn telemetry_table_is_required_and_rejects_malformed_capabilities_or_callbacks() {
        let valid = abi::telemetry::PluginTelemetry {
            header: abi::Header::new::<abi::telemetry::PluginTelemetry>(),
            capabilities: abi::telemetry::ALL
                | abi::telemetry::HANDLED_TIMING
                | abi::telemetry::QUERY_OBSERVATIONS,
            begin: Some(unused),
            begin_delivery_reaction: Some(unused),
            with_scope: Some(unused_scope),
            begin_timing: Some(unused_timing),
            supports_query_factory: Some(unused_supports),
            with_query_scope: Some(drasi_plugin_sdk::__host::telemetry_bridge::with_query_scope),
        };
        let missing = unsafe { read_extension::<abi::telemetry::PluginTelemetry>(None) }
            .unwrap_err()
            .to_string();
        assert!(
            missing.contains("does not export the telemetry table"),
            "{missing}"
        );
        unsafe { read_extension::<abi::telemetry::PluginTelemetry>(Some(&valid)) }.unwrap();
        for fault in 0..9 {
            let mut invalid = valid;
            match fault {
                0 => invalid.header.size += 1,
                1 => invalid.capabilities |= 64,
                2 => invalid.capabilities &= !abi::telemetry::CONTEXT,
                3 => invalid.begin = None,
                4 => invalid.begin_delivery_reaction = None,
                5 => invalid.with_scope = None,
                6 => invalid.begin_timing = None,
                7 => invalid.supports_query_factory = None,
                _ => invalid.with_query_scope = None,
            }
            assert!(
                unsafe { read_extension::<abi::telemetry::PluginTelemetry>(Some(&invalid)) }
                    .is_err(),
                "fault {fault}"
            );
        }
    }
}

/// Inspect without calling the plugin entry or creating factory handles, and
/// return the base metadata with the optional presentation and build
/// provenance. Extension factory catalogues, and the presentation entries
/// naming them, are validated when the plugin is loaded.
pub(crate) fn try_read_metadata(
    library: Arc<Library>,
) -> anyhow::Result<Option<(PluginMetadata, Option<drasi_plugin_sdk::PluginInfo>)>> {
    let extensions = EntryPoints::exported_by(&library);
    // SAFETY: the symbol's type is the one the plugin ABI declares for this name.
    let metadata = unsafe { library.get::<abi::MetadataFn>(abi::METADATA_SYMBOL) }
        .ok()
        .map(|symbol| *symbol);
    // SAFETY: the symbol's type is the one the plugin ABI declares for this name.
    let has_entry = unsafe { library.get::<abi::EntryFn>(abi::ENTRY_SYMBOL) }.is_ok();
    if !has_entry && extensions.is_empty() {
        return Ok(None);
    }
    std::mem::forget(library);
    anyhow::ensure!(has_entry, "plugin entry symbol is missing");
    let metadata = metadata.ok_or_else(|| anyhow::anyhow!("plugin metadata symbol is missing"))?;
    // SAFETY: the entry points come from a loaded plugin library, which the plugin ABI requires
    // to export these tables with their declared layouts and lifetimes.
    let manifest = unsafe { read_metadata(exported_metadata(metadata)?)? };
    // SAFETY: the entry points come from a loaded plugin library, which the plugin ABI requires
    // to export these tables with their declared layouts and lifetimes.
    let tables = unsafe { extensions.resolve().read()? };
    // SAFETY: the entry points come from a loaded plugin library, which the plugin ABI requires
    // to export these tables with their declared layouts and lifetimes.
    unsafe { read_configuration(tables.configuration, &manifest)? };
    // SAFETY: the entry points come from a loaded plugin library, which the plugin ABI requires
    // to export these tables with their declared layouts and lifetimes.
    let info = unsafe { read_info(tables.info)? };
    Ok(Some((manifest, Some(info))))
}

pub(super) struct PluginOwner {
    raw: abi::PluginHandle,
}
// SAFETY: ABI factories/validators are thread-safe; handle release runs only after the
// last local owner. The producer alone dereferences its opaque state.
unsafe impl Send for PluginOwner {}
// SAFETY: as for `Send` above.
unsafe impl Sync for PluginOwner {}
impl PluginOwner {
    pub(super) fn state(&self) -> *mut std::ffi::c_void {
        self.raw.state
    }
    unsafe fn new(raw: abi::PluginHandle) -> anyhow::Result<Self> {
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        let table = unsafe { checked_table(raw.vtable)? };
        anyhow::ensure!(
            !raw.state.is_null()
                && table.release.is_some()
                && table.factory.is_some()
                && table.validate_record.is_some(),
            "incomplete plugin table"
        );
        Ok(Self { raw })
    }
    fn table(&self) -> &abi::PluginVtable {
        // SAFETY: the table was checked when the handle was adopted and stays valid while the
        // handle is owned.
        unsafe { &*self.raw.vtable }
    }
}
impl Drop for PluginOwner {
    // INVARIANT: the plugin's callback table was validated to have this entry when it
    // was bound, and `Drop` cannot return an error.
    #[allow(clippy::expect_used)]
    fn drop(&mut self) {
        // SAFETY: the table was checked when the handle was adopted and stays valid while the
        // handle is owned.
        unsafe { self.table().release.expect("validated")(self.raw.state) };
    }
}

struct RemoteValidator {
    plugin: Arc<PluginOwner>,
}
impl RemoteValidator {
    fn validate(&self, request: wire::RecordValidation<'_>) -> Result<(), RecordValidationError> {
        let execute = || -> anyhow::Result<()> {
            let bytes = wire::encode(&request)?;
            // SAFETY: the table was checked when the handle was adopted and stays valid while
            // the handle is owned.
            unsafe {
                take_status(self.plugin.table().validate_record.context(
                    "plugin callback table lacks an entry it was validated to have",
                )?(
                    self.plugin.raw.state, abi::BorrowedBytes::new(&bytes)
                ))?
            };
            Ok(())
        };
        execute().map_err(|error| RecordValidationError::new("plugin-schema", error.to_string()))
    }
}
impl RecordValidator for RemoteValidator {
    fn validate_identity(
        &self,
        schema: &SchemaDescriptor,
        identity: &RecordId,
    ) -> Result<(), RecordValidationError> {
        self.validate(wire::RecordValidation {
            schema: schema.clone(),
            namespace: std::borrow::Cow::Borrowed(identity.namespace()),
            identity: std::borrow::Cow::Borrowed(identity.value()),
            image: None,
            payload: std::borrow::Cow::Borrowed(&[]),
        })
    }

    fn validate(
        &self,
        schema: &SchemaDescriptor,
        identity: &RecordId,
        image: RecordImage,
        payload: &[u8],
    ) -> Result<(), RecordValidationError> {
        self.validate(wire::RecordValidation {
            schema: schema.clone(),
            namespace: std::borrow::Cow::Borrowed(identity.namespace()),
            identity: std::borrow::Cow::Borrowed(identity.value()),
            image: Some(match image {
                RecordImage::Full => 0,
                RecordImage::Patch => 1,
                RecordImage::Partial => 2,
            }),
            payload: std::borrow::Cow::Borrowed(payload),
        })
    }
}

#[cfg(test)]
mod activation_credentials_tests {
    use super::*;
    use crate::plugins::services::identity::tests::fixture;
    use drasi_plugin_sdk as sdk;

    #[test]
    fn activation_credentials_extension_rejects_malformed_tables_before_entry() -> anyhow::Result<()>
    {
        let export = sdk::__host::ExportedPlugin::new(fixture::definition()?)?;
        let table = unsafe { *export.activation_credentials() };
        assert!(
            unsafe { Extensions::default().read() }.is_err(),
            "a library must export every table"
        );
        assert!(unsafe {
            read_extension::<abi::activation_credentials::PluginActivationCredentials>(Some(
                std::ptr::null(),
            ))
        }
        .is_err());
        let prefix = abi::Header::new::<abi::Header>();
        assert!(unsafe {
            read_extension::<abi::activation_credentials::PluginActivationCredentials>(Some(
                (&prefix as *const abi::Header).cast(),
            ))
        }
        .is_err());
        assert!(unsafe {
            read_extension::<abi::activation_credentials::PluginActivationCredentials>(Some(
                (&table as *const abi::activation_credentials::PluginActivationCredentials)
                    .cast::<u8>()
                    .wrapping_add(1)
                    .cast(),
            ))
        }
        .is_err());
        for variant in 0..3 {
            let invalid = (variant < 2).then(|| {
                let mut invalid = table;
                match variant {
                    0 => invalid.context = None,
                    _ => invalid.header.size -= 1,
                }
                invalid
            });
            let entered = std::cell::Cell::new(false);
            let result = unsafe {
                PluginLibrary::from_exports(
                    || Ok(export.metadata()),
                    |out| {
                        entered.set(true);
                        export.entry(out)
                    },
                    Extensions {
                        activation_credentials: invalid.as_ref().map(|table| table as *const _),
                        ..Extensions::exported(&export)
                    },
                )
            };
            assert!(result.is_err(), "variant {variant}");
            assert!(!entered.get(), "malformed extension entered code");
        }
        Ok(())
    }
}

#[cfg(test)]
mod bootstrap_coordination_tests {
    use super::*;

    fn fixture(name: &str) -> anyhow::Result<Arc<Library>> {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let target = std::env::var_os("CARGO_TARGET_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| workspace.join("target"));
        let target = if target.is_absolute() {
            target
        } else {
            workspace.join(target)
        };
        let directory = std::env::var_os("DRASI_PLUGIN_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| target.join("debug/plugins"));
        let path = directory.join("examples").join(format!(
            "{}{name}{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX,
        ));
        anyhow::ensure!(
            path.is_file(),
            "first run make build-test-plugins (missing fixture {name})"
        );
        Ok(Arc::new(unsafe { Library::new(path)? }))
    }

    #[test]
    fn bootstrap_coordination_real_discovery_rejects_malformed_without_entry() -> anyhow::Result<()>
    {
        let library = fixture("bootstrap_coordination_metadata_fixture")?;
        let entered =
            unsafe { library.get::<unsafe extern "C" fn() -> u8>(b"drasi_fixture_entered\0")? };
        assert_eq!(unsafe { entered() }, 0);
        let error = try_read_metadata(library.clone()).expect_err("reject malformed metadata");
        assert!(error.to_string().contains("does not export the"));
        assert!(try_load_library(library.clone())
            .err()
            .unwrap()
            .to_string()
            .contains("does not export the"));
        assert_eq!(unsafe { entered() }, 0);
        Ok(())
    }

    #[test]
    fn bootstrap_coordination_partial_family_never_falls_back() -> anyhow::Result<()> {
        let library = fixture("bootstrap_coordination_partial_fixture")?;
        assert!(try_read_metadata(library.clone()).is_err());
        assert!(try_load_library(library).is_err());
        Ok(())
    }

    #[test]
    fn bootstrap_coordination_foreign_tables_validate_before_entry() -> anyhow::Result<()> {
        let export = drasi_plugin_sdk::__host::ExportedPlugin::new(
            drasi_plugin_sdk::PluginDefinition::new(
                "fixture/coordination-shape",
                "1",
                crate::plugins::tests::position_policy_fixture::factories(),
                vec![drasi_lib::graph::GraphChangeCodec::schema()],
            )?,
        )?;
        let table = unsafe { *export.bootstrap_coordination() };
        assert!(unsafe {
            read_extension::<abi::bootstrap_coordination::PluginBootstrapCoordination>(None)
        }
        .is_err());
        assert!(unsafe {
            read_extension::<abi::bootstrap_coordination::PluginBootstrapCoordination>(Some(
                std::ptr::null(),
            ))
        }
        .is_err());
        assert!(unsafe {
            read_extension::<abi::bootstrap_coordination::PluginBootstrapCoordination>(Some(
                (&table as *const abi::bootstrap_coordination::PluginBootstrapCoordination)
                    .cast::<u8>()
                    .wrapping_add(1)
                    .cast(),
            ))
        }
        .is_err());
        let prefix = abi::Header::new::<abi::Header>();
        assert!(unsafe {
            read_extension::<abi::bootstrap_coordination::PluginBootstrapCoordination>(Some(
                (&prefix as *const abi::Header).cast(),
            ))
        }
        .is_err());
        assert!(unsafe {
            read_extension::<abi::bootstrap_coordination::PluginBootstrapCoordination>(Some(&table))
        }
        .is_ok());
        for field in 0..7 {
            let mut invalid = table;
            match field {
                0 => invalid.header.magic ^= 1,
                1 => invalid.header.major += 1,
                2 => invalid.header.minor += 1,
                3 => invalid.header.size += 1,
                4 => invalid.bootstrap_factory = None,
                7 => invalid.create = None,
                _ => invalid.create_bootstrap = None,
            }
            // Metadata-only and actual load deliberately share this validator.
            assert!(unsafe {
                read_extension::<abi::bootstrap_coordination::PluginBootstrapCoordination>(Some(
                    &invalid,
                ))
            }
            .is_err());
            let entered = std::cell::Cell::new(false);
            let result = unsafe {
                PluginLibrary::from_exports(
                    || Ok(export.metadata()),
                    |out| {
                        entered.set(true);
                        export.entry(out)
                    },
                    Extensions {
                        bootstrap_coordination: Some(&invalid),
                        ..Extensions::exported(&export)
                    },
                )
            };
            assert!(result.is_err());
            assert!(
                !entered.get(),
                "invalid coordination extension entered the plugin"
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod declared_extension_tests {
    use super::*;

    /// A library exports every table; one that lacks any is refused when it
    /// loads, before the plugin entry runs.
    #[test]
    fn every_table_is_required_before_entry() -> anyhow::Result<()> {
        let export = drasi_plugin_sdk::__host::ExportedPlugin::new(
            drasi_plugin_sdk::PluginDefinition::new(
                "fixture/declared-extension",
                "1",
                vec![Arc::new(crate::plugins::factory::tests::ProbeFactory(true))],
                vec![drasi_lib::graph::GraphChangeCodec::schema()],
            )?,
        )?;
        let entered = std::cell::Cell::new(false);
        let error = unsafe {
            PluginLibrary::from_exports(
                || Ok(export.metadata()),
                |out| {
                    entered.set(true);
                    export.entry(out)
                },
                Extensions {
                    recovery: None,
                    ..Extensions::exported(&export)
                },
            )
        }
        .err()
        .expect("a library without its recovery table is refused");
        assert!(
            error
                .to_string()
                .contains("does not export the recovery table"),
            "{error:#}"
        );
        assert!(!entered.get());
        let plugin = unsafe {
            PluginLibrary::from_exports(
                || Ok(export.metadata()),
                |out| export.entry(out),
                Extensions::exported(&export),
            )?
        };
        assert!(!plugin.factories().is_empty());
        Ok(())
    }
}

#[cfg(test)]
mod position_policy_tests {
    use super::*;
    use crate::plugins::tests::position_policy_fixture;

    #[test]
    fn position_policy_extension_shape_validates_every_required_field() -> anyhow::Result<()> {
        let export = drasi_plugin_sdk::__host::ExportedPlugin::new(
            drasi_plugin_sdk::PluginDefinition::new(
                "fixture/position-policy-shape",
                "1",
                position_policy_fixture::factories(),
                vec![drasi_lib::graph::GraphChangeCodec::schema()],
            )?,
        )?;
        let table = unsafe { *export.position_policy() };
        assert!(
            unsafe { read_extension::<abi::position_policy::PluginPositionPolicy>(None) }.is_err()
        );
        assert!(unsafe {
            read_extension::<abi::position_policy::PluginPositionPolicy>(Some(std::ptr::null()))
        }
        .is_err());
        assert!(unsafe {
            read_extension::<abi::position_policy::PluginPositionPolicy>(Some(&table))
        }
        .is_ok());
        for field in 0..3 {
            let mut invalid = table;
            match field {
                0 => invalid.header.size += 1,
                1 => invalid.inspect = None,
                _ => invalid.position_policy = None,
            }
            assert!(unsafe {
                read_extension::<abi::position_policy::PluginPositionPolicy>(Some(&invalid))
            }
            .is_err());
        }
        Ok(())
    }
    #[test]
    fn position_policy_metadata_only_rejects_a_real_malformed_library_without_entry(
    ) -> anyhow::Result<()> {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let target = std::env::var_os("CARGO_TARGET_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| workspace.join("target"));
        let target = if target.is_absolute() {
            target
        } else {
            workspace.join(target)
        };
        let directory = std::env::var_os("DRASI_PLUGIN_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| target.join("debug/plugins"));
        let path = directory.join("examples").join(format!(
            "{}position_policy_metadata_fixture{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX,
        ));
        anyhow::ensure!(
            path.is_file(),
            "first run make build-test-plugins (missing position_policy_metadata_fixture fixture)"
        );
        let library = Arc::new(unsafe { Library::new(path)? });
        let entered =
            unsafe { library.get::<unsafe extern "C" fn() -> u8>(b"drasi_fixture_entered\0")? };
        assert_eq!(unsafe { entered() }, 0);
        let error = try_read_metadata(library.clone()).expect_err("metadata-only scan must reject");
        assert!(error.to_string().contains("does not export the"));
        assert_eq!(unsafe { entered() }, 0);
        assert!(try_load_library(library.clone()).is_err());
        assert_eq!(unsafe { entered() }, 0);
        Ok(())
    }
}
