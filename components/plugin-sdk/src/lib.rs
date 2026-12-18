// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The Drasi plugin SDK: everything a plugin crate needs to implement Drasi
//! components and providers, build statically linked or as a dynamically loaded
//! library.
//!
//! # What a plugin is
//!
//! A plugin is a crate that publishes one [`PluginDefinition`]: a set of
//! factories. A component [`Factory`] constructs sources, continuous models
//! (including queries), reactions or services; a [`BootstrapFactory`]
//! constructs bootstrap providers; a [`ProviderFactory`] constructs secret
//! stores, identity providers or state stores. A plugin depends on this SDK
//! alone: shared messages and codecs are [`contracts`], graph and result values
//! are [`types`]. `use drasi_plugin_sdk::prelude::*;` imports the items most
//! plugins use ([`prelude`]).
//!
//! # Factories, components and the definition
//!
//! - [`Factory`] declares its [`FactoryMetadata`] (implementation identity,
//!   configuration, ports and [`Capabilities`], including the
//!   [`HostServices`] its components are constructed with, and its kind's
//!   capability lists), declares an instance purely with [`Factory::declare`]
//!   (its claims, relational facts and fingerprints), and constructs it with the
//!   configuration-only [`Factory::create`], which receives every bound Host
//!   service together in [`ServiceBindings`] and returns a
//!   [`CreatedComponent`].
//! - A component implements [`PluginComponent`] (the lifecycle hooks and its
//!   configuration) and one role trait: [`PluginSource`],
//!   [`PluginContinuousModel`], [`PluginReaction`] or [`PluginService`]. Bootstrap
//!   providers implement [`QuiescentBootstrapProvider`] or
//!   [`DurableBootstrapProvider`]. Capability hooks live in handlers that exist
//!   exactly when the capability is declared ([`PluginDurableOutput`],
//!   [`PluginBootstrapInput`], [`PluginInputBindings`], [`PluginManagement`]).
//! - [`PluginDefinition::new`] checks every declaration once and refuses a
//!   contradictory one, a declared capability without its implementation, and
//!   an undescribed configuration field.
//!
//! # Exporting a library
//!
//! [`export_plugin!`] exports a definition as a dynamically loaded library
//! through the plugin ABI ([`abi`]). Invoke it only under the plugin crate's
//! `dynamic-plugin` feature, so static builds have no duplicate symbols.
//!
//! # Configuration schemas
//!
//! A component's configuration is declared once as a [`config::Schema`] of
//! [`config::Field`]s, returned by [`Factory::configuration`] and published in
//! the factory metadata; hosts enforce its published form and never interpret
//! plugin configuration otherwise. [`PluginComponent::configuration`] returns a
//! component's current configuration value, which must satisfy the schema.
//!
//! # Lifecycle and failures
//!
//! Every component implements six hooks: Initialize, Start, Pause, Resume, Stop
//! and Dispose, each with a typed context from [`lifecycle`] carrying the
//! operation's identity, deadline and cancellation. The SDK refuses invalid
//! sequences before plugin code runs, including disposing a running component.
//! A hook fails with a [`lifecycle::LifecycleError`] whose
//! [`lifecycle::FailureKind`] travels across the plugin boundary; only
//! `transient` and `cancelled` failures are retried on the same owner.
//! The Host plans a configuration change from the fingerprints `declare`
//! returns; a live component's [`PluginManagement`] may lower its boundary
//! and applies it ([`update_planning`]).
//!
//! # Diagnostics and telemetry
//!
//! Plugins log through the [`log`] facade ([`diagnostics`]) and record spans
//! and metrics through [`telemetry`]; a loaded library forwards both to the
//! Host.
//!
//! # Testing
//!
//! With the `test-support` feature, `testing` provides conformance suites
//! (`SourceConformance`, `ReactionConformance`) that drive a factory through the
//! lifecycle scenarios every production component must pass, statically linked
//! or, with the Host SDK's loaded-library driver, through the exported ABI.

#![warn(unreachable_pub)]
#![warn(missing_docs)]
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
// The generated settings structs name the SDK by its crate name; the tests
// compile one (`settings/tests/sample.rs`).
#[cfg(test)]
extern crate self as drasi_plugin_sdk;

/// The shared contracts every plugin uses: envelopes, codecs, identities,
/// descriptions, delivery and the worker primitives, re-exported so a
/// plugin depends on this SDK alone.
pub use drasi_contracts as contracts;
/// The shared graph and result values (elements, variable values,
/// provider descriptions), re-exported so a plugin depends on this SDK alone.
pub use drasi_core_types as types;
pub use drasi_plugin_abi as abi;
/// The facade plugins write diagnostics and operator output through; see
/// [`diagnostics`].
pub use log;
/// Declares a callback table whose required callbacks were checked once,
/// when it was bound: they are plain function-pointer fields, so calls need
/// no further check, and the table's other fields (context, header) are
/// reached through `Deref` to the raw table.
macro_rules! checked_table {
    ($(#[$meta:meta])* $vis:vis struct $name:ident($raw:ty) { $($field:ident: $ty:ty),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy)]
        $vis struct $name {
            raw: $raw,
            $($field: $ty,)*
        }
        impl $name {
            /// Returns the checked table, or `None` when a required callback is missing.
            fn check(raw: $raw) -> Option<Self> {
                Some(Self {
                    $($field: raw.$field?,)*
                    raw,
                })
            }
        }
        impl std::ops::Deref for $name {
            type Target = $raw;
            fn deref(&self) -> &$raw {
                &self.raw
            }
        }
    };
}

mod bootstrap;
mod component;
pub mod config;
pub mod continuous_model;
mod definition;
pub mod diagnostics;
mod export;
pub mod input_position;
pub mod io_runtime;
pub mod lifecycle;
mod metadata;
pub mod output_reads;
pub mod prelude;
mod providers;
pub mod query_telemetry;
mod services;
pub mod settings;
/// Shared scoped telemetry APIs for static and components.
pub mod telemetry;
// Test support: a failed expectation is an assertion that fails the test.
#[cfg(feature = "test-support")]
#[allow(clippy::expect_used, clippy::panic, clippy::unreachable)]
pub mod testing;
mod transport;
pub mod update_planning;
pub mod wire;

/// Host SDK internals: the ABI marshalling, the telemetry and timing wire
/// forms and the Host side of the Host services, by SDK module. Not plugin
/// API; the Host SDK and `export_plugin!` use it.
#[doc(hidden)]
pub mod __host {
    pub mod transport {
        pub use crate::transport::*;
    }
    pub mod query_transport {
        pub use crate::transport::query::*;
    }
    pub mod telemetry_transport {
        pub use crate::transport::telemetry::*;
    }
    pub mod timing_transport {
        pub use crate::transport::timing::*;
    }
    pub mod telemetry_bridge {
        pub use crate::telemetry::bridge::*;
    }
    pub mod processing {
        pub use crate::services::processing::{
            index_error_from_failure, index_error_to_failure, AtomicStateInfo,
            InputProgressDecision, ProcessingResetInfo, ProcessingStateInfo,
        };
    }
    pub mod activation_credentials {
        pub use crate::providers::activation_credentials::*;
    }
    pub mod admission {
        pub use crate::services::admission::*;
    }
    pub mod bootstrap {
        pub use crate::bootstrap::*;
    }
    pub mod bootstrap_coordination {
        pub use crate::bootstrap::coordination::*;
    }
    pub mod component_state {
        pub use crate::services::component_state::*;
    }
    pub mod delivery_reaction {
        pub use crate::component::delivery_reaction::*;
    }
    pub mod identity {
        pub use crate::providers::identity::*;
    }
    pub mod info {
        pub use crate::metadata::info::*;
    }
    pub mod metadata {
        pub use crate::metadata::*;
    }
    pub mod output_snapshots {
        pub use crate::services::output_snapshots::*;
    }
    pub mod progress {
        pub use crate::services::progress::*;
    }
    pub mod providers {
        pub use crate::providers::*;
    }
    pub mod scheduling {
        pub use crate::services::scheduling::*;
    }
    pub mod secret_store {
        pub use crate::providers::secret_store::*;
    }
    pub use crate::export::ExportedPlugin;
}

pub use bootstrap::bounded::BoundedBootstrapCuts;
pub use bootstrap::coordination::{
    ensure_coordinated_request, CoordinatorDescription, LiveStartProvider, PairedBootstrapProvider,
    PluginSourceBootstrapCoordinator, SourceBootstrapLiveProgress, SourceBootstrapMetadata,
    SourceBootstrapPairing, SourceBootstrapProgress,
};
pub use bootstrap::{
    BootstrapCompletionKind, BootstrapCreateRequest, BootstrapFactory, BootstrapFactoryEntry,
    BootstrapFactoryMetadata, BootstrapLabels, BootstrapOutputDescription, BootstrapProtocol,
    BootstrapSession, DurableBootstrapProvider, ElementIdentity, ElementNamespace,
    PairedBootstrapFactory, PluginBootstrapProvider, QuiescentBootstrapProvider, ServedSource,
    SourceBootstrapOpen, SubscriberScope,
};
pub use component::control::{
    ControlDirection, ControlMessage, ControlNotification, ControlSender, ControlTarget,
    PluginControlHandler, SendControl,
};
pub use component::delivery_reaction::{
    DeliveryReactionMode, PluginDeliveryReaction, PluginTransactionalDeliveryReaction,
};
pub use component::{
    BootstrapInput, PluginBootstrapInput, PluginComponent, PluginContinuations,
    PluginContinuousModel, PluginDurableBootstrapInput, PluginDurableOutput, PluginInputBindings,
    PluginManagement, PluginReaction, PluginReactionBatching, PluginService, PluginSource,
    PluginWakeups, SourceRereadCheck,
};
pub use definition::{
    checked_declaration, ActivationCredentialEndpoint, Component, CreatedComponent, Factory,
    OwnedStateInventory, PluginDefinition, ServiceBindings, SourceBootstrapCoordination,
};
pub use metadata::info::{
    BuildInfo, FactoryPresentation, FactoryReference, PluginInfo, Presentation,
};
pub use metadata::{
    implementation, Capabilities, FactoryMetadata, HostServices, PluginMetadata,
    ProviderFactoryMetadata, ResourceRole,
};
pub use providers::activation_credentials::ActivationCredentialContext;
pub use providers::identity::{
    property as credential_property, CredentialError, CredentialErrorKind, CredentialRequest,
    CredentialService, Credentials, IdentityProvider, IdentityProviderFactory,
};
pub use providers::secret_store::{SecretStore, SecretStoreFactory, SecretValue};
pub use providers::{
    ProviderCreateRequest, ProviderError, ProviderErrorReason, ProviderFactory, ProviderScope,
};
#[cfg(feature = "state-stores")]
pub use providers::{StateStoreFactory, StateStoreRequest};
pub use services::admission::{AdmissionError, AdmissionErrorKind, HostAdmission};
pub use services::component_state::{
    ComponentStateService, StateFailure, StateFailureKind, StateMutation,
};
pub use services::output_snapshots::{
    HostOutputSnapshot, HostOutputSnapshots, OutputSnapshotHeader, SnapshotOpen,
};
pub use services::processing::{HostProcessing, HostProcessingContext};
pub use services::progress::HostSourceProgress;
pub use services::scheduling::HostScheduling;
pub use services::transaction::{HostTransactionContext, TransactionalComponent};

/// Exports a [`PluginDefinition`] as a dynamic library's C entry points.
///
/// Use it only under a plugin crate's `dynamic-plugin` feature. The
/// expression is evaluated once, on first use, and must return
/// `anyhow::Result<PluginDefinition>`. It must be configuration-only: no I/O,
/// processing tasks or graph scheduling. An error or panic is reported to the
/// Host when it loads the library.
#[macro_export]
macro_rules! export_plugin {
    ($definition:expr) => {
        /// Binary-inspectable plugin ABI declaration (read without loading).
        #[used]
        static __DRASI_PLUGIN_ABI_VERSION_MARKER: [u8; $crate::abi::ABI_VERSION_MARKER.len()] =
            $crate::abi::ABI_VERSION_MARKER;
        fn __drasi_plugin_export(
        ) -> &'static std::result::Result<$crate::__host::ExportedPlugin, String> {
            static EXPORT: std::sync::OnceLock<
                std::result::Result<$crate::__host::ExportedPlugin, String>,
            > = std::sync::OnceLock::new();
            EXPORT.get_or_init(|| {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    ($definition)
                        .and_then($crate::__host::ExportedPlugin::new)
                        .map_err(|error| format!("{error:#}"))
                }))
                .unwrap_or_else(|_| Err("plugin definition panicked".into()))
            })
        }
        /// Writes a pointer to the plugin's metadata table to `out`.
        ///
        /// # Safety
        ///
        /// `out` must be valid for writes.
        #[no_mangle]
        pub unsafe extern "C" fn drasi_plugin_metadata(
            out: *mut *const $crate::abi::Metadata,
        ) -> $crate::abi::Status {
            $crate::__host::transport::status_boundary(|| match __drasi_plugin_export() {
                Ok(export) => unsafe {
                    $crate::__host::transport::write_out(out, export.metadata())
                },
                Err(error) => Err($crate::__host::transport::Failure::failed(error.clone())),
            })
        }
        $crate::abi::extensions!($crate::__export_extensions);
        /// Installs the Host's logger and writes the plugin's logger table to
        /// `out`.
        ///
        /// # Safety
        ///
        /// `table` must point to a valid Host logger table that stays valid for
        /// the process lifetime, and `out` must be valid for writes.
        #[no_mangle]
        pub unsafe extern "C" fn drasi_plugin_logging(
            table: *const $crate::abi::logging::HostLogger,
            out: *mut $crate::abi::logging::PluginLogger,
        ) -> $crate::abi::Status {
            $crate::__host::transport::status_boundary(|| unsafe {
                $crate::diagnostics::install_host_logger(table, out)
            })
        }
        /// Writes a new plugin handle to `out`.
        ///
        /// # Safety
        ///
        /// `out` must be a writable, unowned plugin handle; the caller
        /// releases the handle only through its release callback.
        #[no_mangle]
        pub unsafe extern "C" fn drasi_plugin_entry(
            out: *mut $crate::abi::PluginHandle,
        ) -> $crate::abi::Status {
            $crate::__host::transport::status_boundary(|| match __drasi_plugin_export() {
                Ok(export) => unsafe { export.entry(out) },
                Err(error) => Err($crate::__host::transport::Failure::failed(error.clone())),
            })
        }
    };
}

/// The exported entry point of every optional extension `abi::extensions!`
/// lists; the telemetry table first starts the plugin's own logging.
#[doc(hidden)]
#[macro_export]
macro_rules! __export_extensions {
    () => {};
    (telemetry: $symbol:ident => $table:ty $(, $($rest:tt)*)?) => {
        $crate::__export_extensions!(@entry telemetry $symbol $table {
            if let Err(error) = $crate::__host::telemetry_bridge::initialize_plugin_logging() {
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
                match __drasi_plugin_export() {
                    Ok(export) => export.$name(),
                    Err(_) => std::ptr::null(),
                }
            }))
            .unwrap_or(std::ptr::null())
        }
    };
}
