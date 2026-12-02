// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The Drasi plugin SDK. See the crate README for the ownership, scheduling
//! and capability contracts.

pub use drasi_contracts::{
    BootstrapCoordination, ComponentDescription, ComponentUpdateData, ComponentUpdateMode,
    ComponentUpdatePlan, DeliveryFailure, DeliveryFailureClass, DeliveryGuarantee,
    DependencyCapabilities, DependencyRequirement, DurabilityRequirement, InputDelivery,
    OutputDescription, PermanentFailurePolicy, PortFormatAlternative, PortFormatCatalogue,
    ProgressPersistence, ResourceCapabilities, ResourceDurability, SinkBatching,
};
pub use drasi_plugin_abi as abi;
/// The facade plugins write diagnostics and operator output through; see
/// [`diagnostics`].
pub use log;
/// Shared scoped telemetry APIs for static and components.
pub mod telemetry {
    pub use drasi_contracts::telemetry::facade::*;
    pub use drasi_contracts::telemetry::*;
    pub use metrics::{Counter, Gauge, Histogram, Recorder};
}
pub mod activation_credentials;
pub mod admission;
pub mod bootstrap;
pub mod bootstrap_coordination;
mod bounded_bootstrap;
mod component;
pub mod component_state;
pub mod configuration;
pub mod consumer;
mod control;
pub mod diagnostics;
mod export;
pub mod identity;
pub mod info;
pub mod input_position;
pub mod io_runtime;
pub mod lifecycle;
pub mod metadata;
pub mod output_reads;
pub mod output_snapshots;
mod port_formats;
pub mod processing;
pub mod progress;
pub mod providers;
pub mod query_telemetry;
pub mod query_transport;
pub mod scheduling;
pub mod secret_store;
#[doc(hidden)]
pub mod telemetry_bridge;
mod telemetry_capture;
pub mod telemetry_transport;
#[cfg(feature = "test-support")]
pub mod testing;
pub mod timing_transport;
mod transaction;
pub mod transformer;
pub mod transport;
pub mod update_planning;
pub mod wire;

pub use activation_credentials::ActivationCredentialContext;
pub use admission::{AdmissionError, AdmissionErrorKind, HostAdmission};
pub use bootstrap::{
    BootstrapCompletionKind, BootstrapCreateRequest, BootstrapFactory, BootstrapFactoryMetadata,
    BootstrapLabels, BootstrapOutputDescription, BootstrapProtocol, BootstrapSession,
    DurableBootstrapProvider, ElementIdentity, ElementNamespace, PairedBootstrapFactory,
    PluginBootstrapProvider, QueryScope, QuiescentBootstrapProvider, ServedSource,
    SourceBootstrapOpen,
};
pub use bootstrap_coordination::{
    ensure_coordinated_request, CoordinatorDescription, LinkedBootstrapProvider, LiveStartProvider,
    PluginSourceBootstrapCoordinator, SourceBootstrapLiveProgress, SourceBootstrapMetadata,
    SourceBootstrapPairing, SourceBootstrapProgress,
};
pub use bounded_bootstrap::BoundedBootstrapCuts;
pub use component::{
    BootstrapInput, PluginBootstrapInput, PluginComponent, PluginDurableBootstrapInput,
    PluginDurableOutput, PluginInputBindings, PluginManagement, PluginService, PluginSink,
    PluginSource, PluginTransformer, SourceRereadCheck,
};
pub use component_state::{ComponentStateService, StateFailure, StateFailureKind, StateMutation};
pub use configuration::{ConfigDefinition, ConfigDetails, ConfigOption};
pub use consumer::{ConsumerMode, PluginConsumer, PluginTransactionalConsumer};
pub use control::{
    ControlDirection, ControlMessage, ControlNotification, ControlSender, ControlTarget,
    PluginControlHandler, SendControl,
};
pub use export::{
    ActivationCredentialEndpoint, Component, CreatedComponent, ExportedPlugin, Factory,
    PluginDefinition, ServiceBindings, SourceBootstrapCoordination, UpdatePlanner,
};
pub use identity::{
    CredentialError, CredentialErrorKind, CredentialRequest, CredentialService, Credentials,
    IdentityProvider, IdentityProviderFactory,
};
pub use info::{BuildInfo, FactoryPresentation, FactoryReference, PluginInfo, Presentation};
pub use metadata::{
    Capabilities, ConfigCondition, ConfigField, ConfigSchema, ConfigType, FactoryMetadata,
    HostServices, PluginMetadata, ProviderCategory, ProviderFactoryMetadata,
};
pub use output_snapshots::{
    HostOutputSnapshot, HostOutputSnapshots, OutputSnapshotHeader, SnapshotOpen,
};
pub use processing::{HostProcessing, HostProcessingContext};
pub use progress::HostSourceProgress;
#[cfg(feature = "indexes")]
pub use providers::{IndexProviderFactory, IndexProviderRequest};
pub use providers::{
    ProviderCreateRequest, ProviderError, ProviderErrorReason, ProviderFactory, ProviderScope,
};
pub use scheduling::HostScheduling;
pub use secret_store::{SecretStore, SecretStoreFactory, SecretValue};
pub use transaction::{HostTransactionContext, TransactionalComponent};
pub use wire::{
    ApplyUpdateRequest, CreateRequest, DisposeRequest, LifecycleRequest, Scope, UpdateDirective,
    UpdateRequest,
};

/// Export only under a plugin crate's `dynamic-plugin` feature. The expression is
/// evaluated once and must return `anyhow::Result<PluginDefinition>`. It must be
/// configuration-only: no I/O, processing tasks or graph scheduling.
#[macro_export]
macro_rules! export_computation_plugin {
    ($definition:expr) => {
        /// Binary-inspectable plugin ABI declaration (read without loading).
        #[used]
        static __DRASI_COMPUTATION_ABI_VERSION_MARKER: [u8; $crate::abi::ABI_VERSION_MARKER.len()] =
            $crate::abi::ABI_VERSION_MARKER;
        fn __drasi_computation_export(
        ) -> &'static std::result::Result<$crate::ExportedPlugin, String> {
            static EXPORT: std::sync::OnceLock<
                std::result::Result<$crate::ExportedPlugin, String>,
            > = std::sync::OnceLock::new();
            EXPORT.get_or_init(|| {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    ($definition)
                        .and_then($crate::ExportedPlugin::new)
                        .map_err(|error| format!("{error:#}"))
                }))
                .unwrap_or_else(|_| Err("plugin definition panicked".into()))
            })
        }
        #[no_mangle]
        pub extern "C" fn drasi_computation_plugin_metadata() -> *const $crate::abi::Metadata {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                match __drasi_computation_export() {
                    Ok(export) => export.metadata(),
                    Err(_) => std::ptr::null(),
                }
            }))
            .unwrap_or(std::ptr::null())
        }
        $crate::abi::extensions!($crate::__export_extensions);
        #[no_mangle]
        pub unsafe extern "C" fn drasi_computation_plugin_logging_v1(
            table: *const $crate::abi::logging::HostLoggerV1,
            out: *mut $crate::abi::logging::PluginLoggerV1,
        ) -> $crate::abi::Status {
            $crate::transport::status_boundary(|| unsafe {
                $crate::diagnostics::install_host_logger(table, out)
            })
        }
        #[no_mangle]
        pub unsafe extern "C" fn drasi_computation_plugin_entry(
            out: *mut $crate::abi::PluginHandle,
        ) -> $crate::abi::Status {
            $crate::transport::status_boundary(|| match __drasi_computation_export() {
                Ok(export) => unsafe { export.entry(out) },
                Err(error) => Err($crate::transport::Failure::failed(error.clone())),
            })
        }
    };
}

/// The exported entry point of every optional extension `abi::extensions!`
/// lists; telemetry V2 first starts the plugin's own logging.
#[doc(hidden)]
#[macro_export]
macro_rules! __export_extensions {
    () => {};
    (telemetry_v2: $symbol:ident => $table:ty $(, $($rest:tt)*)?) => {
        $crate::__export_extensions!(@entry telemetry_v2 $symbol $table {
            if let Err(error) = $crate::telemetry_bridge::initialize_plugin_logging() {
                // Logging itself failed to start, so standard error is the only channel.
                eprintln!("telemetry initialization failed: {error}");
                return std::ptr::null();
            }
        });
        $crate::__export_extensions!($($($rest)*)?);
    };
    ($name:ident: $symbol:ident => $table:ty $(, $($rest:tt)*)?) => {
        $crate::__export_extensions!(@entry $name $symbol $table {});
        $crate::__export_extensions!($($($rest)*)?);
    };
    (@entry $name:ident $symbol:ident $table:ty { $($prelude:tt)* }) => {
        #[no_mangle]
        pub extern "C" fn $symbol() -> *const $table {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                $($prelude)*
                match __drasi_computation_export() {
                    Ok(export) => export.$name(),
                    Err(_) => std::ptr::null(),
                }
            }))
            .unwrap_or(std::ptr::null())
        }
    };
}
