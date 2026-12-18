// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The exported plugin: its state, the plugin vtable and the plugin-level extension tables.

use super::*;

pub(super) struct PluginState {
    pub(super) definition: PluginDefinition,
    pub(super) codec: Arc<BinaryEnvelopeCodec>,
    pub(super) io: Arc<crate::io_runtime::PluginIo>,
}

/// Immutable export backing. Keep it alive while metadata pointers or plugin
/// handles are in use; `export_plugin!` pins it for process lifetime.
pub struct ExportedPlugin {
    pub(super) metadata: abi::Metadata,
    pub(super) _manifest: Box<[u8]>,
    pub(super) configuration: abi::configuration::ConfigurationMetadata,
    pub(super) _configuration_manifest: Box<[u8]>,
    pub(super) info: abi::info::PluginInfo,
    pub(super) _info_manifest: Box<[u8]>,
    pub(super) state: Arc<PluginState>,
}
// SAFETY: Metadata borrows immutable allocations owned by this object/static TARGET.
unsafe impl Send for ExportedPlugin {}
// SAFETY: as for `Send` above.
unsafe impl Sync for ExportedPlugin {}
impl ExportedPlugin {
    /// Validates a plugin definition and builds its export tables.
    ///
    /// # Errors
    ///
    /// Returns an error when the metadata is invalid or too large, the plugin
    /// publishes a state store (which cannot be loaded dynamically), the
    /// data schemas cannot form a codec, or the configuration descriptions or
    /// presentation do not match the factories.
    pub fn new(definition: PluginDefinition) -> anyhow::Result<Self> {
        definition.metadata.validate()?;
        anyhow::ensure!(
            definition
                .provider_metadata
                .iter()
                .all(|provider| crate::metadata::provider_abi_category(provider.role).is_some()),
            "state stores are static-only; register the plugin in process"
        );
        let manifest = serde_json::to_vec(&definition.metadata)?.into_boxed_slice();
        anyhow::ensure!(
            manifest.len() <= abi::MAX_METADATA_BYTES,
            "metadata exceeds size limit"
        );
        let codec = Arc::new(wire::codec(&definition.schemas)?);
        definition.configurations.validate(&definition.metadata)?;
        let configuration_manifest =
            serde_json::to_vec(&definition.configurations)?.into_boxed_slice();
        anyhow::ensure!(
            configuration_manifest.len() <= abi::MAX_METADATA_BYTES,
            "configuration descriptions exceed size limit"
        );
        definition
            .info
            .validate_factories(definition.declared_implementations())?;
        let info_manifest = definition.info.encode()?.into_boxed_slice();
        Ok(Self {
            metadata: abi::Metadata {
                header: Header::new::<abi::Metadata>(),
                target: BorrowedBytes::new(TARGET.as_bytes()),
                manifest: BorrowedBytes::new(&manifest),
            },
            _manifest: manifest,
            configuration: abi::configuration::ConfigurationMetadata {
                header: Header::new::<abi::configuration::ConfigurationMetadata>(),
                manifest: BorrowedBytes::new(&configuration_manifest),
            },
            _configuration_manifest: configuration_manifest,
            info: abi::info::PluginInfo {
                header: Header::new::<abi::info::PluginInfo>(),
                manifest: BorrowedBytes::new(&info_manifest),
            },
            _info_manifest: info_manifest,
            state: Arc::new(PluginState {
                io: Arc::new(crate::io_runtime::PluginIo::new(
                    definition.metadata.plugin.id.clone(),
                    crate::io_runtime::resolve_io_workers(
                        &definition.metadata.plugin.id,
                        definition.io_workers,
                        |name| std::env::var_os(name),
                    ),
                )),
                definition,
                codec,
            }),
        })
    }
    /// Returns the worker threads of this plugin's I/O runtime, as resolved when it
    /// was exported; see [`crate::io_runtime`].
    pub fn io_workers(&self) -> std::num::NonZeroUsize {
        self.state.io.workers()
    }
    /// Returns the plugin's metadata table.
    pub fn metadata(&self) -> *const abi::Metadata {
        &self.metadata
    }
    /// Returns the configuration description table.
    pub fn configuration(&self) -> *const abi::configuration::ConfigurationMetadata {
        &self.configuration
    }
    /// Returns the optional presentation and build provenance (`info-v1`).
    pub fn info(&self) -> *const abi::info::PluginInfo {
        &self.info
    }
    /// Returns the reaction batching extension table.
    pub fn batching(&self) -> *const abi::batching::PluginBatching {
        &PLUGIN_BATCHING
    }
    /// Returns the telemetry extension table.
    pub fn telemetry(&self) -> *const abi::telemetry::PluginTelemetry {
        &PLUGIN_TELEMETRY
    }
    /// Returns the source recovery extension table.
    pub fn recovery(&self) -> *const abi::recovery::PluginRecovery {
        &PLUGIN_RECOVERY
    }
    /// Returns the input position policy extension table.
    pub fn position_policy(&self) -> *const abi::position_policy::PluginPositionPolicy {
        &PLUGIN_POSITION_POLICY
    }
    /// Returns the source schema extension table.
    pub fn source_schema(&self) -> *const abi::source_schema::PluginSourceSchema {
        &source_schema::EXTENSION
    }
    /// Returns the output snapshot and replay extension table.
    pub fn output_reads(&self) -> *const abi::output_reads::PluginOutputReads {
        &output_reads::EXTENSION
    }
    /// Returns the output follow extension table.
    pub fn output_follow(&self) -> *const abi::output_follow::PluginOutputFollow {
        &output_follow::EXTENSION
    }
    /// Returns the instance management extension table.
    pub fn management(&self) -> *const abi::management::PluginManagement {
        &management::MANAGEMENT_V1
    }
    /// Returns the activation credentials extension table.
    pub fn activation_credentials(
        &self,
    ) -> *const abi::activation_credentials::PluginActivationCredentials {
        &activation_credentials::EXTENSION
    }
    /// Returns the bootstrap coordination extension table.
    pub fn bootstrap_coordination(
        &self,
    ) -> *const abi::bootstrap_coordination::PluginBootstrapCoordination {
        &bootstrap_coordination::EXTENSION
    }
    /// Returns the bootstrap extension table.
    pub fn bootstrap(&self) -> *const abi::bootstrap::PluginBootstrap {
        &PLUGIN_BOOTSTRAP
    }
    /// Returns the delivery reaction extension table.
    pub fn delivery_reaction(&self) -> *const abi::delivery_reaction::PluginDeliveryReaction {
        &PLUGIN_DELIVERY_REACTION
    }
    /// Returns the provider extension table.
    pub fn providers(&self) -> *const abi::providers::PluginProviders {
        &providers::EXTENSION
    }
    /// Returns the owned-state inventory extension table.
    pub fn owned_state(&self) -> *const abi::owned_state::PluginOwnedState {
        &owned_state::EXTENSION
    }
    /// Writes a new plugin handle to `out`.
    ///
    /// # Errors
    ///
    /// Returns a `PROTOCOL` failure for a null `out`.
    ///
    /// # Safety
    ///
    /// `out` must be a writable, unowned PluginHandle. The caller must release the
    /// returned handle only via its producer-side release callback.
    pub unsafe fn entry(&self, out: *mut abi::PluginHandle) -> Result<(), Failure> {
        require_output(out)?;
        // SAFETY: `out` is the output slot passed for this call; the ABI requires it to be
        // writable and unowned, and `write_out` refuses null.
        unsafe {
            transport::write_out(
                out,
                abi::PluginHandle {
                    state: Box::into_raw(Box::new(self.state.clone())).cast(),
                    vtable: &PLUGIN_VTABLE,
                },
            )
        }
    }
}

pub(super) static PLUGIN_VTABLE: abi::PluginVtable = abi::PluginVtable {
    header: Header::new::<abi::PluginVtable>(),
    release: Some(release_plugin),
    factory: Some(get_factory),
    validate_record: Some(validate_record),
};

pub(super) static PLUGIN_TELEMETRY: abi::telemetry::PluginTelemetry =
    abi::telemetry::PluginTelemetry {
        header: Header::new::<abi::telemetry::PluginTelemetry>(),
        capabilities: abi::telemetry::ALL
            | abi::telemetry::HANDLED_TIMING
            | abi::telemetry::QUERY_OBSERVATIONS,
        begin: Some(begin_context),
        begin_delivery_reaction: Some(begin_delivery_reaction_context),
        with_scope: Some(crate::telemetry::bridge::with_scope),
        begin_timing: Some(begin_timing),
        supports_query_factory: Some(supports_query_factory),
        with_query_scope: Some(crate::telemetry::bridge::with_query_scope),
    };

pub(super) static PLUGIN_BATCHING: abi::batching::PluginBatching = abi::batching::PluginBatching {
    header: Header::new::<abi::batching::PluginBatching>(),
    policy: Some(batching_policy),
};

pub(super) unsafe extern "C" fn batching_policy(state: *mut c_void) -> Reply {
    transport::reply_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let instance = unsafe { state_ref::<Arc<Instance>>(state)? };
        if instance.damaged.is_damaged() {
            return Err(Failure::panicked());
        }
        if !instance.batching {
            return Err(Failure::new(
                abi::status::UNSUPPORTED,
                "reaction batching not declared",
            ));
        }
        let mut component = instance.component.try_lock().map_err(|_| {
            Failure::new(
                abi::status::BUSY,
                "batch policy requires an operation boundary",
            )
        })?;
        let Component::Reaction(reaction) = &mut *component else {
            return Err(Failure::protocol("batching requires a plain reaction"));
        };
        let Some(handler) = reaction.batching() else {
            return Err(Failure::protocol(
                "reaction declares no host-owned batching",
            ));
        };
        let policy =
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handler.policy())) {
                Ok(policy) => policy.map_err(Failure::from)?,
                Err(_) => {
                    instance.damaged.quarantine();
                    return Err(Failure::panicked());
                }
            };
        if let Some(policy) = policy {
            policy.validate().map_err(Failure::from)?;
        }
        wire::encode(&policy).map_err(Failure::from)
    })
}

pub(super) static PLUGIN_RECOVERY: abi::recovery::PluginRecovery = abi::recovery::PluginRecovery {
    header: Header::new::<abi::recovery::PluginRecovery>(),
    inspect: Some(inspect_recovery),
};

pub(super) static PLUGIN_POSITION_POLICY: abi::position_policy::PluginPositionPolicy =
    abi::position_policy::PluginPositionPolicy {
        header: Header::new::<abi::position_policy::PluginPositionPolicy>(),
        inspect: Some(inspect_position_policy),
        position_policy: Some(input_position_policy),
    };

pub(super) static PLUGIN_BOOTSTRAP: abi::bootstrap::PluginBootstrap =
    abi::bootstrap::PluginBootstrap {
        header: Header::new::<abi::bootstrap::PluginBootstrap>(),
        factories: Some(bootstrap_factories),
        describe: Some(describe_bootstrap),
        create: Some(create_bootstrap),
    };

pub(super) static PLUGIN_DELIVERY_REACTION: abi::delivery_reaction::PluginDeliveryReaction =
    abi::delivery_reaction::PluginDeliveryReaction {
        header: Header::new::<abi::delivery_reaction::PluginDeliveryReaction>(),
        inspect: Some(inspect_delivery_reaction),
        begin: Some(begin_delivery_reaction),
        end_batch: Some(end_delivery_reaction_batch),
    };

pub(super) unsafe extern "C" fn release_plugin(state: *mut c_void) {
    // SAFETY: the pointer came from `Box::into_raw` when this side handed out the state, and
    // the ABI calls release exactly once.
    transport::drop_boundary(|| unsafe { drop(Box::from_raw(state.cast::<Arc<PluginState>>())) });
}
