// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Native ComputationGraph SDK. See the crate README for the ownership, scheduling
//! and capability contracts. No legacy Source/Reaction interfaces are involved.

pub use drasi_computation_contracts::{
    BootstrapCoordination, ComponentDescription, ComponentUpdateData, ComponentUpdateMode,
    ComponentUpdatePlan, DeliveryFailure, DeliveryFailureClass, DeliveryGuarantee,
    DependencyCapabilities, DependencyRequirement, DurabilityRequirement, InputDelivery,
    OutputDescription, PermanentFailurePolicy, PortFormatAlternative, PortFormatCatalogue,
    ProgressPersistence, ResourceCapabilities, ResourceDurability, SinkBatching,
};
pub use drasi_computation_plugin_abi as abi;
/// The facade plugins write diagnostics and operator output through; see
/// [`diagnostics`].
pub use log;
/// Shared scoped telemetry APIs for static and native components.
pub mod telemetry {
    pub use drasi_computation_contracts::telemetry::facade::*;
    pub use drasi_computation_contracts::telemetry::*;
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
pub mod consumer_progress;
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

pub use activation_credentials::{ActivationCredentialContext, ActivationCredentials};
pub use admission::{AdmissionError, AdmissionErrorKind, NativeAdmission};
pub use bootstrap::{
    BootstrapCompletionKind, BootstrapCreateRequest, BootstrapFactory, BootstrapFactoryMetadata,
    BootstrapLabels, BootstrapOutputDescription, BootstrapProtocol, BootstrapSession,
    DurableBootstrapProvider, ElementIdentity, ElementNamespace, NativeBootstrapProvider,
    PairedBootstrapFactory, QuiescentBootstrapProvider, ServedSource, SourceBootstrapOpen,
};
pub use bootstrap_coordination::{
    CoordinatorDescription, LinkedBootstrapProvider, NativeSourceBootstrap,
    NativeSourceBootstrapCoordinator, SourceBootstrapLiveProgress, SourceBootstrapMetadata,
    SourceBootstrapProgress,
};
pub use bounded_bootstrap::BoundedBootstrapCuts;
pub use component::{
    BootstrapInput, NativeBootstrapInput, NativeComponent, NativeDurableBootstrapInput,
    NativeDurableOutput, NativeInputBindings, NativeManagement, NativeService, NativeSink,
    NativeSource, NativeTransformer,
};
pub use component_state::{ComponentStateService, StateFailure, StateFailureKind, StateMutation};
pub use configuration::{ConfigDefinition, ConfigDetails, ConfigOption};
pub use consumer::{ConsumerMode, NativeConsumer, NativeTransactionalConsumer};
pub use consumer_progress::NativeConsumerProgress;
pub use control::{
    ControlDirection, ControlMessage, ControlNotification, ControlSender, ControlTarget,
    NativeControlHandler, SendControl,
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
    NativeOutputSnapshot, NativeOutputSnapshots, OutputSnapshotHeader, SnapshotOpen,
};
pub use processing::{NativeProcessing, NativeProcessingContext};
pub use progress::NativeSourceProgress;
#[cfg(feature = "indexes")]
pub use providers::{IndexProviderFactory, IndexProviderRequest};
pub use providers::{
    ProviderCreateRequest, ProviderError, ProviderErrorReason, ProviderFactory, ProviderScope,
};
pub use scheduling::NativeScheduling;
pub use secret_store::{SecretStore, SecretStoreFactory, SecretValue};
pub use transaction::{NativeTransactionContext, TransactionalComponent};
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
        /// Binary-inspectable native ABI declaration (read without loading).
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
                .unwrap_or_else(|_| Err("native plugin definition panicked".into()))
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
        #[no_mangle]
        pub extern "C" fn drasi_computation_plugin_configuration_v1(
        ) -> *const $crate::abi::configuration::ConfigurationMetadataV1 {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                match __drasi_computation_export() {
                    Ok(export) => export.configuration(),
                    Err(_) => std::ptr::null(),
                }
            }))
            .unwrap_or(std::ptr::null())
        }
        #[no_mangle]
        pub extern "C" fn drasi_computation_plugin_info_v1(
        ) -> *const $crate::abi::info::PluginInfoV1 {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                match __drasi_computation_export() {
                    Ok(export) => export.info(),
                    Err(_) => std::ptr::null(),
                }
            }))
            .unwrap_or(std::ptr::null())
        }
        #[no_mangle]
        pub extern "C" fn drasi_computation_plugin_telemetry_v1(
        ) -> *const $crate::abi::telemetry::PluginTelemetryV1 {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                match __drasi_computation_export() {
                    Ok(export) => export.telemetry(),
                    Err(_) => std::ptr::null(),
                }
            }))
            .unwrap_or(std::ptr::null())
        }
        #[no_mangle]
        pub extern "C" fn drasi_computation_plugin_telemetry_v2(
        ) -> *const $crate::abi::telemetry::PluginTelemetryV2 {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if let Err(error) = $crate::telemetry_bridge::initialize_native_logging() {
                    eprintln!("native telemetry initialization failed: {error}");
                    return std::ptr::null();
                }
                match __drasi_computation_export() {
                    Ok(export) => export.telemetry_v2(),
                    Err(_) => std::ptr::null(),
                }
            }))
            .unwrap_or(std::ptr::null())
        }
        #[no_mangle]
        pub extern "C" fn drasi_computation_plugin_batching_v1(
        ) -> *const $crate::abi::batching::PluginBatchingV1 {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                match __drasi_computation_export() {
                    Ok(export) => export.batching(),
                    Err(_) => std::ptr::null(),
                }
            }))
            .unwrap_or(std::ptr::null())
        }
        #[no_mangle]
        pub extern "C" fn drasi_computation_plugin_recovery_v1(
        ) -> *const $crate::abi::recovery::PluginRecoveryV1 {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                match __drasi_computation_export() {
                    Ok(export) => export.recovery(),
                    Err(_) => std::ptr::null(),
                }
            }))
            .unwrap_or(std::ptr::null())
        }
        #[no_mangle]
        pub extern "C" fn drasi_computation_plugin_consumer_progress_v1(
        ) -> *const $crate::abi::consumer_progress::PluginConsumerProgressV1 {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                match __drasi_computation_export() {
                    Ok(export) => export.consumer_progress(),
                    Err(_) => std::ptr::null(),
                }
            }))
            .unwrap_or(std::ptr::null())
        }
        #[no_mangle]
        pub extern "C" fn drasi_computation_plugin_activation_credentials_v1(
        ) -> *const $crate::abi::activation_credentials::PluginActivationCredentialsV1 {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                match __drasi_computation_export() {
                    Ok(export) => export.activation_credentials(),
                    Err(_) => std::ptr::null(),
                }
            }))
            .unwrap_or(std::ptr::null())
        }
        #[no_mangle]
        pub extern "C" fn drasi_computation_plugin_source_schema_v1(
        ) -> *const $crate::abi::source_schema::PluginSourceSchemaV1 {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                match __drasi_computation_export() {
                    Ok(export) => export.source_schema(),
                    Err(_) => std::ptr::null(),
                }
            }))
            .unwrap_or(std::ptr::null())
        }
        #[no_mangle]
        pub extern "C" fn drasi_computation_plugin_output_reads_v2(
        ) -> *const $crate::abi::output_reads::PluginOutputReadsV2 {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                match __drasi_computation_export() {
                    Ok(export) => export.output_reads(),
                    Err(_) => std::ptr::null(),
                }
            }))
            .unwrap_or(std::ptr::null())
        }
        #[no_mangle]
        pub extern "C" fn drasi_computation_plugin_management_v1(
        ) -> *const $crate::abi::management::PluginManagementV1 {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                match __drasi_computation_export() {
                    Ok(export) => export.management(),
                    Err(_) => std::ptr::null(),
                }
            }))
            .unwrap_or(std::ptr::null())
        }
        #[no_mangle]
        pub extern "C" fn drasi_computation_plugin_output_follow_v2(
        ) -> *const $crate::abi::output_follow::PluginOutputFollowV2 {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                match __drasi_computation_export() {
                    Ok(export) => export.output_follow(),
                    Err(_) => std::ptr::null(),
                }
            }))
            .unwrap_or(std::ptr::null())
        }
        #[no_mangle]
        pub extern "C" fn drasi_computation_plugin_bootstrap_coordination_v1(
        ) -> *const $crate::abi::bootstrap_coordination::PluginBootstrapCoordinationV1 {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                match __drasi_computation_export() {
                    Ok(export) => export.bootstrap_coordination(),
                    Err(_) => std::ptr::null(),
                }
            }))
            .unwrap_or(std::ptr::null())
        }
        #[no_mangle]
        pub extern "C" fn drasi_computation_plugin_bootstrap_v1(
        ) -> *const $crate::abi::bootstrap::PluginBootstrapV1 {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                match __drasi_computation_export() {
                    Ok(export) => export.bootstrap(),
                    Err(_) => std::ptr::null(),
                }
            }))
            .unwrap_or(std::ptr::null())
        }
        #[no_mangle]
        pub extern "C" fn drasi_computation_plugin_providers_v1(
        ) -> *const $crate::abi::providers::PluginProvidersV1 {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                match __drasi_computation_export() {
                    Ok(export) => export.providers(),
                    Err(_) => std::ptr::null(),
                }
            }))
            .unwrap_or(std::ptr::null())
        }
        #[no_mangle]
        pub extern "C" fn drasi_computation_plugin_consumer_v1(
        ) -> *const $crate::abi::consumer::PluginConsumerV1 {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                match __drasi_computation_export() {
                    Ok(export) => export.consumer(),
                    Err(_) => std::ptr::null(),
                }
            }))
            .unwrap_or(std::ptr::null())
        }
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
        #[no_mangle]
        pub extern "C" fn drasi_computation_plugin_telemetry_v3(
        ) -> *const $crate::abi::telemetry::PluginTelemetryV3 {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                match __drasi_computation_export() {
                    Ok(export) => export.telemetry_v3(),
                    Err(_) => std::ptr::null(),
                }
            }))
            .unwrap_or(std::ptr::null())
        }
        #[no_mangle]
        pub extern "C" fn drasi_computation_plugin_telemetry_v4(
        ) -> *const $crate::abi::telemetry::PluginTelemetryV4 {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                match __drasi_computation_export() {
                    Ok(export) => export.telemetry_v4(),
                    Err(_) => std::ptr::null(),
                }
            }))
            .unwrap_or(std::ptr::null())
        }
    };
}
