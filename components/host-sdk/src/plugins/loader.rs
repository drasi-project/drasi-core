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
    ) -> anyhow::Result<Arc<Self>> {
        // Read before the split so index provider presentations are retained.
        let info = definition.info().clone();
        let index_providers: Vec<_> = definition
            .split_index_providers()
            .into_iter()
            .map(|(metadata, factory)| Arc::new(super::IndexProviderEntry::new(metadata, factory)))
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
        // Exported handles retain the definition; metadata is copied before the
        // temporary export backing is released. Statically linked code cannot unload.
        let plugin = unsafe {
            Self::from_exports(
                || exported.metadata(),
                |out| exported.entry(out),
                Extensions::exported(&exported),
            )?
        };
        let mut plugin = Arc::into_inner(plugin).expect("a new plugin has one owner");
        plugin.index_providers = index_providers;
        Ok(Arc::new(plugin.with_info(info)?))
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
    /// Presentation and build provenance from the optional `info-v1`
    /// extension; `None` when the library does not export it.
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
    pub fn register_factories(&self, registry: &mut FactoryRegistry) -> anyhow::Result<()> {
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
    }
    pub fn transactional_factories(&self) -> Vec<Arc<dyn TransactionalTransformerFactory>> {
        self.factories
            .iter()
            .filter(|factory| factory.metadata().capabilities.transactional)
            .map(|factory| factory.clone() as Arc<dyn TransactionalTransformerFactory>)
            .collect()
    }

    /// Host an explicitly supplied plugin ABI implementation (also useful to test
    /// foreign producers). Production discovery should use load/try_load.
    ///
    /// # Safety
    /// Both functions and every returned pointer must obey ABI 0.1. Their code and
    /// metadata must be pinned for process lifetime. This is not a plugin sandbox.
    pub unsafe fn from_entry_points(
        metadata: abi::MetadataFn,
        entry: abi::EntryFn,
    ) -> anyhow::Result<Arc<Self>> {
        unsafe { Self::from_entry_points_with(metadata, entry, EntryPoints::default()) }
    }

    /// Host a plugin ABI implementation together with the optional extension
    /// entry points it exports.
    ///
    /// # Safety
    /// All entry points must belong to the same process-pinned binary and obey
    /// their versioned ownership and callback contracts.
    pub unsafe fn from_entry_points_with(
        metadata: abi::MetadataFn,
        entry: abi::EntryFn,
        extensions: EntryPoints,
    ) -> anyhow::Result<Arc<Self>> {
        unsafe {
            Self::from_exports(
                || metadata(),
                |out| take_status(entry(out)),
                extensions.resolve(),
            )
        }
    }

    unsafe fn from_exports(
        metadata: impl FnOnce() -> *const abi::Metadata,
        entry: impl FnOnce(
            *mut abi::PluginHandle,
        ) -> Result<(), drasi_plugin_sdk::__host::transport::Failure>,
        extensions: Extensions,
    ) -> anyhow::Result<Arc<Self>> {
        let manifest = unsafe { read_metadata(metadata())? };
        let tables = unsafe { extensions.read(&manifest)? };
        let mut configurations = unsafe { read_configuration(tables.configuration, &manifest)? };
        let info = unsafe { read_info(tables.info)? };
        let telemetry_v2 = tables.telemetry_v2;
        let telemetry = tables.telemetry.or_else(|| {
            telemetry_v2.map(|extension| abi::telemetry::PluginTelemetryV1 {
                header: abi::Header::new::<abi::telemetry::PluginTelemetryV1>(),
                version: abi::telemetry::VERSION,
                capabilities: abi::telemetry::CONTEXT,
                reserved: 0,
                begin: extension.begin,
                begin_delivery_reaction: extension.begin_delivery_reaction,
            })
        });
        let coordination = tables.bootstrap_coordination;
        let mut handle = abi::PluginHandle::null();
        entry(&mut handle)?;
        let plugin = Arc::new(unsafe { PluginOwner::new(handle)? });
        let providers = tables
            .providers
            .map(|table| super::providers::read_factories(table, &plugin, &manifest.plugin))
            .transpose()?
            .unwrap_or_default();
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
            unsafe {
                take_status(plugin.table().factory.expect("validated")(
                    plugin.raw.state,
                    index,
                    &mut handle,
                ))?
            };
            // Every service the factory is constructed with comes from its
            // declaration; the extension tables were required at load.
            let services = &metadata.capabilities.services;
            factories.push(Arc::new(unsafe {
                PluginComponentFactory::new(
                    metadata.clone(),
                    handle,
                    plugin.clone(),
                    codec.clone(),
                    schemas.clone(),
                    super::factory::FactoryExtensions {
                        recovery: tables.recovery.filter(|_| services.source_progress),
                        position_policy: tables.position_policy,
                        delivery_reaction: tables
                            .delivery_reaction
                            .filter(|_| services.delivery_reaction.is_some()),
                        batching: tables.batching.filter(|_| services.reaction_batching),
                        coordination: coordination.filter(|_| services.bootstrap_coordination),
                        activation_credentials: tables
                            .activation_credentials
                            .filter(|_| services.activation_credentials),
                        source_schema: tables.source_schema,
                        output_reads: tables.output_reads,
                        output_follow: tables.output_follow,
                        management: tables.management,
                    },
                )?
                .with_telemetry(telemetry)
                .with_telemetry_v2(telemetry_v2)
                .with_telemetry_v3(tables.telemetry_v3)
                .with_telemetry_v4(tables.telemetry_v4)?
                .with_configuration_details(configurations.remove(&metadata.implementation))
            }));
        }
        let mut bootstrap_factories = Vec::new();
        if let Some(extension) = tables.bootstrap {
            use drasi_plugin_sdk::__host::bootstrap;
            let bytes = unsafe {
                drasi_plugin_sdk::__host::transport::take_reply(extension
                    .factories
                    .expect("validated")(
                    plugin.raw.state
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
                let pairing = if let Some(extension) = coordination {
                    let response = unsafe {
                        drasi_plugin_sdk::__host::transport::take_reply(extension
                            .bootstrap_factory
                            .expect("validated")(
                            plugin.raw.state, index
                        ))?
                    };
                    wire::decode::<bool>(&response)?.then_some(extension)
                } else {
                    None
                };
                bootstrap_factories.push(Arc::new(
                    PluginBootstrapFactory::new(
                        metadata,
                        index,
                        extension,
                        plugin.clone(),
                        codec.clone(),
                    )
                    .with_coordination(pairing)?
                    .with_telemetry(telemetry_v2),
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
        Ok(Arc::new(match info {
            Some(info) => plugin.with_info(info)?,
            None => plugin,
        }))
    }
}

macro_rules! extension_tables {
    ($($name:ident: $symbol:ident => $table:ty),* $(,)?) => {
        /// Optional extension entry points of an explicitly hosted plugin library.
        #[derive(Default, Clone, Copy)]
        pub struct EntryPoints {
            $(pub $name: Option<abi::ExtensionFn<$table>>,)*
        }

        impl EntryPoints {
            /// The entry points `library` exports.
            fn exported_by(library: &Library) -> Self {
                Self {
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

            /// Validate every exported table and require the tables the
            /// manifest's declared services need, before any plugin entry.
            unsafe fn read(self, manifest: &PluginMetadata) -> anyhow::Result<Tables> {
                let tables = Tables {
                    $($name: unsafe { read_extension(self.$name)? },)*
                };
                tables.require_declared(manifest)?;
                Ok(tables)
            }
        }

        /// The validated extension tables.
        struct Tables {
            $($name: Option<$table>,)*
        }
    };
}
abi::extensions!(extension_tables);

impl Tables {
    fn require_declared(&self, manifest: &PluginMetadata) -> anyhow::Result<()> {
        let declared = |declares: fn(&drasi_plugin_sdk::Capabilities) -> bool| {
            manifest
                .factories
                .iter()
                .any(|factory| declares(&factory.capabilities))
        };
        anyhow::ensure!(
            self.telemetry_v4.is_none() || self.telemetry_v2.is_some(),
            "telemetry V4 requires the shared telemetry V2 extension"
        );
        for (exported, declares, refusal) in [
            (
                self.management.is_some(),
                declared(|capabilities| capabilities.management),
                "factory declares management without the negotiated extension",
            ),
            (
                self.output_reads.is_some(),
                declared(|capabilities| capabilities.declares_output_reads()),
                "factory declares output reads without the negotiated extension",
            ),
            (
                self.output_follow.is_some(),
                declared(|capabilities| capabilities.declares_output_follows()),
                "factory declares output follows without the negotiated extension",
            ),
            (
                self.batching.is_some(),
                declared(|capabilities| capabilities.services.reaction_batching),
                "factory declares Host-owned batching without its extension",
            ),
            (
                self.bootstrap_coordination.is_some(),
                declared(|capabilities| capabilities.services.bootstrap_coordination),
                "factory declares bootstrap coordination without its extension",
            ),
            (
                self.activation_credentials.is_some(),
                declared(|capabilities| capabilities.services.activation_credentials),
                "factory declares activation credentials without its extension",
            ),
            (
                self.delivery_reaction.is_some(),
                declared(|capabilities| capabilities.services.delivery_reaction.is_some()),
                "factory declares a Host-owned consumer without its extension",
            ),
            (
                self.recovery.is_some(),
                declared(|capabilities| capabilities.services.source_progress),
                "factory declares source progress without its extension",
            ),
        ] {
            anyhow::ensure!(exported || !declares, "{refusal}");
        }
        Ok(())
    }
}

/// Validate an exported extension table; `None` when it is not exported.
pub(super) unsafe fn read_extension<T: abi::Extension>(
    entry: Option<*const T>,
) -> anyhow::Result<Option<T>> {
    entry
        .map(|entry| {
            let table = *unsafe { checked_table(entry) }
                .with_context(|| format!("invalid {} extension", T::NAME))?;
            anyhow::ensure!(
                table.is_well_formed(),
                "incompatible or incomplete {} extension",
                T::NAME
            );
            Ok(table)
        })
        .transpose()
}

/// Load a plugin library. Accepted and rejected native candidates are pinned once
/// identified; user code/OS loader initializers are trusted in-process code.
pub fn load(path: impl AsRef<Path>) -> anyhow::Result<Arc<PluginLibrary>> {
    try_load(path)?.ok_or_else(|| anyhow::anyhow!("library does not export the Drasi plugin ABI"))
}

/// None means the library exports neither the plugin entry point nor an
/// extension, including a library of the retired plugin model, whose own
/// `drasi_plugin_metadata` symbol is never called. A partial/malformed plugin
/// returns Err and must never be interpreted as a legacy plugin registration.
pub fn try_load(path: impl AsRef<Path>) -> anyhow::Result<Option<Arc<PluginLibrary>>> {
    let library = Arc::new(
        unsafe { Library::new(path.as_ref()) }
            .with_context(|| format!("load plugin candidate {}", path.as_ref().display()))?,
    );
    try_load_library(library)
}

pub(crate) fn try_load_library(
    library: Arc<Library>,
) -> anyhow::Result<Option<Arc<PluginLibrary>>> {
    let extensions = EntryPoints::exported_by(&library);
    let metadata = unsafe { library.get::<abi::MetadataFn>(abi::METADATA_SYMBOL) }
        .ok()
        .map(|symbol| *symbol);
    let entry = unsafe { library.get::<abi::EntryFn>(abi::ENTRY_SYMBOL) }
        .ok()
        .map(|symbol| *symbol);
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
        super::logging::install(install)?;
    }
    let metadata = metadata.ok_or_else(|| anyhow::anyhow!("plugin metadata symbol is missing"))?;
    let entry = entry.ok_or_else(|| anyhow::anyhow!("plugin entry symbol is missing"))?;
    Ok(Some(unsafe {
        PluginLibrary::from_entry_points_with(metadata, entry, extensions)?
    }))
}

unsafe fn read_metadata(metadata: *const abi::Metadata) -> anyhow::Result<PluginMetadata> {
    let metadata = unsafe { checked_table(metadata)? };
    let target = std::str::from_utf8(unsafe { borrowed_bytes(metadata.target, 4096)? })?;
    anyhow::ensure!(
        target == TARGET,
        "plugin target mismatch: expected {TARGET}, got {target}"
    );
    let manifest: PluginMetadata = serde_json::from_slice(unsafe {
        borrowed_bytes(metadata.manifest, abi::MAX_METADATA_BYTES)?
    })
    .context("invalid plugin metadata")?;
    manifest.validate()?;
    Ok(manifest)
}

/// The configuration descriptions of a validated `configuration-v1` table.
unsafe fn read_configuration(
    table: Option<abi::configuration::ConfigurationMetadataV1>,
    manifest: &PluginMetadata,
) -> anyhow::Result<
    std::collections::BTreeMap<
        drasi_lib::graph::ImplementationIdentity,
        drasi_plugin_sdk::config::PublishedDetails,
    >,
> {
    let Some(table) = table else {
        return Ok(Default::default());
    };
    let details: drasi_plugin_sdk::config::DetailsManifest =
        serde_json::from_slice(unsafe { borrowed_bytes(table.manifest, abi::MAX_METADATA_BYTES)? })
            .context("invalid configuration descriptions")?;
    details.validate(manifest)?;
    Ok(details
        .factories
        .into_iter()
        .map(|factory| (factory.implementation, factory.details))
        .collect())
}

/// Validate the optional `info-v1` manifest on its own; its factory entries are
/// checked against the plugin's factories once those are known.
unsafe fn read_info(
    table: Option<abi::info::PluginInfoV1>,
) -> anyhow::Result<Option<drasi_plugin_sdk::PluginInfo>> {
    let Some(table) = table else {
        return Ok(None);
    };
    let bytes = unsafe { borrowed_bytes(table.manifest, abi::MAX_METADATA_BYTES)? };
    drasi_plugin_sdk::PluginInfo::decode(bytes).map(Some)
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
        _: *const abi::telemetry::HostTelemetryV2,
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

    #[test]
    fn query_telemetry_v4_rejects_malformed_advertised_tables() {
        unsafe extern "C" fn supports(_: *mut std::ffi::c_void, _: *mut u32) -> abi::Status {
            drasi_plugin_sdk::__host::transport::status_result(Err(
                drasi_plugin_sdk::__host::transport::Failure::protocol(
                    "validation must not invoke a factory",
                ),
            ))
        }
        let valid = abi::telemetry::PluginTelemetryV4 {
            header: abi::Header::new::<abi::telemetry::PluginTelemetryV4>(),
            version: abi::telemetry::VERSION_V4,
            capabilities: abi::telemetry::CONTEXT | abi::telemetry::QUERY_OBSERVATIONS,
            reserved: 0,
            supports_factory: Some(supports),
            with_scope: Some(drasi_plugin_sdk::__host::telemetry_bridge::with_query_scope),
        };
        assert!(
            unsafe { read_extension::<abi::telemetry::PluginTelemetryV4>(None) }
                .unwrap()
                .is_none()
        );
        assert!(
            unsafe { read_extension::<abi::telemetry::PluginTelemetryV4>(Some(&valid)) }
                .unwrap()
                .is_some()
        );
        for fault in 0..7 {
            let mut invalid = valid;
            match fault {
                0 => invalid.header.size += 1,
                1 => invalid.version += 1,
                2 => invalid.capabilities |= abi::telemetry::METRICS,
                3 => invalid.capabilities &= !abi::telemetry::QUERY_OBSERVATIONS,
                4 => invalid.reserved = 1,
                5 => invalid.with_scope = None,
                _ => invalid.supports_factory = None,
            }
            assert!(
                unsafe { read_extension::<abi::telemetry::PluginTelemetryV4>(Some(&invalid)) }
                    .is_err()
            );
        }
    }

    #[test]
    fn shared_telemetry_negotiation_rejects_malformed_advertised_v2() {
        let valid = abi::telemetry::PluginTelemetryV2 {
            header: abi::Header::new::<abi::telemetry::PluginTelemetryV2>(),
            version: abi::telemetry::VERSION_V2,
            capabilities: abi::telemetry::ALL,
            reserved: 0,
            begin: Some(unused),
            begin_delivery_reaction: Some(unused),
            with_scope: Some(unused_scope),
        };
        assert!(
            unsafe { read_extension::<abi::telemetry::PluginTelemetryV2>(None) }
                .unwrap()
                .is_none()
        );
        assert!(
            unsafe { read_extension::<abi::telemetry::PluginTelemetryV2>(Some(&valid)) }
                .unwrap()
                .is_some()
        );
        for fault in 0..8 {
            let mut invalid = valid;
            match fault {
                0 => invalid.header.size += 1,
                1 => invalid.version += 1,
                2 => invalid.capabilities |= 16,
                3 => invalid.reserved = 1,
                4 => invalid.begin = None,
                5 => invalid.begin_delivery_reaction = None,
                6 => invalid.with_scope = None,
                _ => invalid.capabilities &= !abi::telemetry::CONTEXT,
            }
            assert!(
                unsafe { read_extension::<abi::telemetry::PluginTelemetryV2>(Some(&invalid)) }
                    .is_err()
            );
        }
    }

    #[test]
    fn optional_context_extension_rejects_malformed_advertised_capabilities() {
        let valid = abi::telemetry::PluginTelemetryV1 {
            header: abi::Header::new::<abi::telemetry::PluginTelemetryV1>(),
            version: abi::telemetry::VERSION,
            capabilities: abi::telemetry::CONTEXT,
            reserved: 0,
            begin: Some(unused),
            begin_delivery_reaction: Some(unused),
        };
        assert!(
            unsafe { read_extension::<abi::telemetry::PluginTelemetryV1>(None) }
                .unwrap()
                .is_none()
        );
        assert!(
            unsafe { read_extension::<abi::telemetry::PluginTelemetryV1>(Some(&valid)) }
                .unwrap()
                .is_some()
        );
        for fault in 0..6 {
            let mut invalid = valid;
            match fault {
                0 => invalid.header.size += 1,
                1 => invalid.version += 1,
                2 => invalid.capabilities |= 2,
                3 => invalid.reserved = 1,
                4 => invalid.begin = None,
                _ => invalid.begin_delivery_reaction = None,
            }
            assert!(
                unsafe { read_extension::<abi::telemetry::PluginTelemetryV1>(Some(&invalid)) }
                    .is_err()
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
    let metadata = unsafe { library.get::<abi::MetadataFn>(abi::METADATA_SYMBOL) }
        .ok()
        .map(|symbol| *symbol);
    let has_entry = unsafe { library.get::<abi::EntryFn>(abi::ENTRY_SYMBOL) }.is_ok();
    if !has_entry && extensions.is_empty() {
        return Ok(None);
    }
    std::mem::forget(library);
    anyhow::ensure!(has_entry, "plugin entry symbol is missing");
    let metadata = metadata.ok_or_else(|| anyhow::anyhow!("plugin metadata symbol is missing"))?;
    let manifest = unsafe { read_metadata(metadata())? };
    let tables = unsafe { extensions.resolve().read(&manifest)? };
    unsafe { read_configuration(tables.configuration, &manifest)? };
    let info = unsafe { read_info(tables.info)? };
    anyhow::ensure!(
        !manifest.factories.is_empty() || tables.bootstrap.is_some() || tables.providers.is_some(),
        "plugin has no component factories, bootstrap or providers extension"
    );
    Ok(Some((manifest, info)))
}

pub(super) struct PluginOwner {
    raw: abi::PluginHandle,
}
// ABI factories/validators are thread-safe; handle release runs only after the
// last local owner. The producer alone dereferences its opaque state.
unsafe impl Send for PluginOwner {}
unsafe impl Sync for PluginOwner {}
impl PluginOwner {
    pub(super) fn state(&self) -> *mut std::ffi::c_void {
        self.raw.state
    }
    unsafe fn new(raw: abi::PluginHandle) -> anyhow::Result<Self> {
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
        unsafe { &*self.raw.vtable }
    }
}
impl Drop for PluginOwner {
    fn drop(&mut self) {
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
            unsafe {
                take_status(self.plugin.table().validate_record.expect("validated")(
                    self.plugin.raw.state,
                    abi::BorrowedBytes::new(&bytes),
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
    use super::super::identity_tests::fixture;
    use super::*;
    use drasi_plugin_sdk as sdk;

    #[test]
    fn activation_credentials_extension_rejects_malformed_tables_before_entry() -> anyhow::Result<()>
    {
        let export = sdk::__host::ExportedPlugin::new(fixture::definition()?)?;
        let manifest = unsafe { read_metadata(export.metadata())? };
        let table = unsafe { *export.activation_credentials() };
        assert!(
            unsafe { Extensions::default().read(&manifest) }.is_err(),
            "a declared service requires its extension"
        );
        assert!(unsafe {
            read_extension::<abi::activation_credentials::PluginActivationCredentialsV1>(Some(
                std::ptr::null(),
            ))
        }
        .is_err());
        let prefix = abi::Header::new::<abi::Header>();
        assert!(unsafe {
            read_extension::<abi::activation_credentials::PluginActivationCredentialsV1>(Some(
                (&prefix as *const abi::Header).cast(),
            ))
        }
        .is_err());
        assert!(unsafe {
            read_extension::<abi::activation_credentials::PluginActivationCredentialsV1>(Some(
                (&table as *const abi::activation_credentials::PluginActivationCredentialsV1)
                    .cast::<u8>()
                    .wrapping_add(1)
                    .cast(),
            ))
        }
        .is_err());
        for variant in 0..5 {
            let invalid = (variant < 4).then(|| {
                let mut invalid = table;
                match variant {
                    0 => invalid.version += 1,
                    1 => invalid.reserved = 1,
                    2 => invalid.context = None,
                    _ => invalid.header.size -= 1,
                }
                invalid
            });
            let entered = std::cell::Cell::new(false);
            let result = unsafe {
                PluginLibrary::from_exports(
                    || export.metadata(),
                    |out| {
                        entered.set(true);
                        export.entry(out)
                    },
                    Extensions {
                        activation_credentials: invalid.as_ref().map(|table| table as *const _),
                        ..Default::default()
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
        assert!(error
            .to_string()
            .contains("bootstrap coordination extension"));
        assert!(try_load_library(library.clone())
            .err()
            .unwrap()
            .to_string()
            .contains("bootstrap coordination extension"));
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
                super::super::tests::position_policy_fixture::factories(),
                vec![drasi_lib::graph::GraphChangeCodec::schema()],
            )?,
        )?;
        let table = unsafe { *export.bootstrap_coordination() };
        assert!(unsafe {
            read_extension::<abi::bootstrap_coordination::PluginBootstrapCoordinationV1>(None)?
        }
        .is_none());
        assert!(unsafe {
            read_extension::<abi::bootstrap_coordination::PluginBootstrapCoordinationV1>(Some(
                std::ptr::null(),
            ))
        }
        .is_err());
        assert!(unsafe {
            read_extension::<abi::bootstrap_coordination::PluginBootstrapCoordinationV1>(Some(
                (&table as *const abi::bootstrap_coordination::PluginBootstrapCoordinationV1)
                    .cast::<u8>()
                    .wrapping_add(1)
                    .cast(),
            ))
        }
        .is_err());
        let prefix = abi::Header::new::<abi::Header>();
        assert!(unsafe {
            read_extension::<abi::bootstrap_coordination::PluginBootstrapCoordinationV1>(Some(
                (&prefix as *const abi::Header).cast(),
            ))
        }
        .is_err());
        assert!(unsafe {
            read_extension::<abi::bootstrap_coordination::PluginBootstrapCoordinationV1>(Some(
                &table,
            ))?
        }
        .is_some());
        for field in 0..9 {
            let mut invalid = table;
            match field {
                0 => invalid.header.magic ^= 1,
                1 => invalid.header.major += 1,
                2 => invalid.header.minor += 1,
                3 => invalid.header.size += 1,
                4 => invalid.version += 1,
                5 => invalid.reserved = 1,
                6 => invalid.bootstrap_factory = None,
                7 => invalid.create = None,
                _ => invalid.create_bootstrap = None,
            }
            // Metadata-only and actual load deliberately share this validator.
            assert!(unsafe {
                read_extension::<abi::bootstrap_coordination::PluginBootstrapCoordinationV1>(Some(
                    &invalid,
                ))
            }
            .is_err());
            let entered = std::cell::Cell::new(false);
            let result = unsafe {
                PluginLibrary::from_exports(
                    || export.metadata(),
                    |out| {
                        entered.set(true);
                        export.entry(out)
                    },
                    Extensions {
                        bootstrap_coordination: Some(&invalid),
                        ..Default::default()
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

    /// A factory's declared services require their extension tables when the
    /// library loads; nothing is probed or discovered at construction.
    #[test]
    fn declared_services_require_their_extension_before_entry() -> anyhow::Result<()> {
        let export = drasi_plugin_sdk::__host::ExportedPlugin::new(
            drasi_plugin_sdk::PluginDefinition::new(
                "fixture/declared-extension",
                "1",
                vec![Arc::new(
                    super::super::factory::recovery_tests::ProbeFactory(true),
                )],
                vec![drasi_lib::graph::GraphChangeCodec::schema()],
            )?,
        )?;
        let entered = std::cell::Cell::new(false);
        let error = unsafe {
            PluginLibrary::from_exports(
                || export.metadata(),
                |out| {
                    entered.set(true);
                    export.entry(out)
                },
                Extensions::default(),
            )
        }
        .err()
        .expect("source progress is declared without its extension");
        assert!(
            error.to_string().contains("declares source progress"),
            "{error:#}"
        );
        assert!(!entered.get());
        let plugin = unsafe {
            PluginLibrary::from_exports(
                || export.metadata(),
                |out| export.entry(out),
                Extensions {
                    recovery: Some(export.recovery()),
                    ..Default::default()
                },
            )?
        };
        assert!(!plugin.factories().is_empty());
        Ok(())
    }
}

#[cfg(test)]
mod position_policy_tests {
    use super::super::tests::position_policy_fixture;
    use super::*;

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
            unsafe { read_extension::<abi::position_policy::PluginPositionPolicyV1>(None)? }
                .is_none()
        );
        assert!(unsafe {
            read_extension::<abi::position_policy::PluginPositionPolicyV1>(Some(std::ptr::null()))
        }
        .is_err());
        assert!(unsafe {
            read_extension::<abi::position_policy::PluginPositionPolicyV1>(Some(&table))?
        }
        .is_some());
        for field in 0..5 {
            let mut invalid = table;
            match field {
                0 => invalid.header.size += 1,
                1 => invalid.version += 1,
                2 => invalid.reserved = 1,
                3 => invalid.inspect = None,
                _ => invalid.position_policy = None,
            }
            assert!(unsafe {
                read_extension::<abi::position_policy::PluginPositionPolicyV1>(Some(&invalid))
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
        assert!(error.to_string().contains("position policy extension"));
        assert_eq!(unsafe { entered() }, 0);
        assert!(try_load_library(library.clone()).is_err());
        assert_eq!(unsafe { entered() }, 0);
        Ok(())
    }
}
