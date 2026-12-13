// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at http://www.apache.org/licenses/LICENSE-2.0
// Unless required by applicable law or agreed to in writing, software distributed
// under the License is distributed on an "AS IS" BASIS, WITHOUT WARRANTIES OR
// CONDITIONS OF ANY KIND, either express or implied.

//! The Drasi plugin ABI: the C layouts a host and a dynamically loaded plugin
//! library exchange.
//!
//! A library exports two symbols, [`METADATA_SYMBOL`] ([`MetadataFn`]) and
//! [`ENTRY_SYMBOL`] ([`EntryFn`]), and the extension tables listed once in
//! [`extensions!`]. Plugin authors do not use this crate directly: the plugin
//! SDK's `export_plugin!` generates every export, and the Host SDK loads them.
//!
//! # Version rule
//!
//! The ABI version is [`ABI_VERSION`] (0.1.0), independent of crate versions.
//! Every table starts with a [`Header`]; read and validate it before reading
//! any other field. While the major is 0 every minor is breaking, so a host
//! accepts only its own major and exactly its own minor, and the table size
//! must match that minor's layout. From 1.0 a host accepts the same major with
//! an older or equal minor, and tables grow only by appending fields in a
//! later minor. Anything else is rejected before any callback runs.
//! [`accepts_abi_version`] applies the same rule to a version string, and
//! [`read_abi_version_marker`] reads the version a library declares without
//! loading it.
//!
//! # Ownership and threading
//!
//! - Every pointer is either borrowed for the duration of one call
//!   ([`BorrowedBytes`], borrowed tables) or an opaque, producer-owned handle.
//!   Only the producer dereferences a handle's state or releases it.
//! - Owned buffers ([`OwnedBytes`]) are released exactly once through their
//!   own `release`, which is callable on any thread. A table with `retain` and
//!   `release` is retained by a receiver that keeps it beyond the call.
//! - No Rust allocator, future, trait object, task-local, `Arc`, `Bytes` or
//!   container layout crosses the ABI; payloads are bounded MessagePack or
//!   JSON.
//! - Calls on one operation are serialized by its owner; `wake`, `retain` and
//!   `release` may be called concurrently from any thread. A poll is
//!   cooperative and never waits for I/O. Cancellation is not rollback.
//! - Every entry point and callback contains panics (reporting
//!   [`status::PANICKED`]).
//! - Metadata and tables stay valid until their owning handle is released.
//!   Libraries are pinned for the process lifetime; hot unloading is not
//!   supported. Plugin code is trusted in-process code, not a sandbox.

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
use std::{ffi::c_void, fmt, mem::size_of, ptr};

/// The plugin ABI version this crate defines, as `major.minor.patch`.
pub const ABI_VERSION: &str = "0.1.0";
/// The major component of [`ABI_VERSION`].
pub const ABI_MAJOR: u16 = 0;
/// The minor component of [`ABI_VERSION`].
pub const ABI_MINOR: u16 = 1;
/// The family magic every [`Header`] carries (`DRASICG0` in ASCII).
pub const ABI_MAGIC: u64 = 0x4452_4153_4943_4730; // DRASICG0
/// The payload wire version a plugin's metadata must declare; other versions
/// are rejected.
pub const WIRE_VERSION: u32 = 1;
/// The NUL-terminated name of the exported [`MetadataFn`].
pub const METADATA_SYMBOL: &[u8] = b"drasi_plugin_metadata\0";
/// The NUL-terminated name of the exported [`EntryFn`].
pub const ENTRY_SYMBOL: &[u8] = b"drasi_plugin_entry\0";
/// The largest metadata, manifest, description or assessment payload, in bytes.
pub const MAX_METADATA_BYTES: usize = 1024 * 1024;
/// The largest message crossing the ABI in one call, in bytes.
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024 * 1024;

/// The prefix of the NUL-terminated ABI version marker that `export_plugin!`
/// embeds in every plugin library.
///
/// Build, publication and registry tools read it to identify a binary's ABI
/// without loading it.
pub const ABI_VERSION_MARKER_PREFIX: &[u8] = b"drasi-plugin-abi=";

const ABI_VERSION_MARKER_LEN: usize = ABI_VERSION_MARKER_PREFIX.len() + ABI_VERSION.len() + 1;

/// The marker `export_plugin!` embeds: [`ABI_VERSION_MARKER_PREFIX`],
/// [`ABI_VERSION`] and a terminating NUL.
pub const ABI_VERSION_MARKER: [u8; ABI_VERSION_MARKER_LEN] = {
    let mut marker = [0; ABI_VERSION_MARKER_LEN];
    let mut index = 0;
    while index < ABI_VERSION_MARKER_PREFIX.len() {
        marker[index] = ABI_VERSION_MARKER_PREFIX[index];
        index += 1;
    }
    let mut index = 0;
    while index < ABI_VERSION.len() {
        marker[ABI_VERSION_MARKER_PREFIX.len() + index] = ABI_VERSION.as_bytes()[index];
        index += 1;
    }
    marker
};

/// Returns the ABI version a library binary declares through its
/// [`ABI_VERSION_MARKER`], without loading it.
///
/// # Errors
///
/// Returns a description when the binary does not carry exactly one
/// non-empty, NUL-terminated UTF-8 marker.
pub fn read_abi_version_marker(binary: &[u8]) -> Result<&str, &'static str> {
    let prefix = ABI_VERSION_MARKER_PREFIX;
    let mut version = None;
    for (offset, window) in binary.windows(prefix.len()).enumerate() {
        if window != prefix {
            continue;
        }
        if version.is_some() {
            return Err("multiple plugin ABI version markers");
        }
        let value = &binary[offset + prefix.len()..];
        let end = value
            .iter()
            .position(|byte| *byte == 0)
            .ok_or("unterminated plugin ABI version marker")?;
        let value =
            std::str::from_utf8(&value[..end]).map_err(|_| "plugin ABI version is not UTF-8")?;
        if value.is_empty() {
            return Err("empty plugin ABI version marker");
        }
        version = Some(value);
    }
    version.ok_or("missing plugin ABI version marker")
}

/// Returns whether a `major.minor.patch` version is compatible with this
/// build: the same major and an accepted minor (exactly [`ABI_MINOR`] while
/// the major is 0).
///
/// Metadata validation at load time and registry resolution before download
/// share this rule.
pub fn accepts_abi_version(version: &str) -> bool {
    let mut parts = version.split('.').map(str::parse::<u16>);
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(Ok(major)), Some(Ok(minor)), Some(Ok(_)), None) => {
            major == ABI_MAJOR && accepts_minor(minor)
        }
        _ => false,
    }
}

/// Before 1.0 every minor is breaking, so only this minor is accepted.
#[allow(clippy::absurd_extreme_comparisons)]
const fn accepts_minor(minor: u16) -> bool {
    if ABI_MAJOR == 0 {
        minor == ABI_MINOR
    } else {
        minor <= ABI_MINOR
    }
}

pub mod activation_credentials;
pub mod batching;
pub mod bootstrap;
pub mod bootstrap_coordination;
pub mod component_state;
pub mod configuration;
pub mod delivery_reaction;
pub mod identity;
pub mod info;
pub mod logging;
pub mod management;
pub mod output_follow;
pub mod output_reads;
pub mod output_snapshots;
pub mod position_policy;
pub mod processing;
pub mod providers;
pub mod recovery;
pub mod secret_store;
pub mod services;
pub mod source_schema;
pub mod telemetry;

/// The exported function of an extension table; it returns the table, valid
/// for the lifetime of the library.
pub type ExtensionFn<T> = unsafe extern "C" fn() -> *const T;

/// An extension table, exported through an [`ExtensionFn`] named in
/// [`extensions!`].
pub trait Extension: Copy {
    /// The extension's name, used in errors.
    const NAME: &'static str;
    /// Returns whether the fields after the header carry valid capabilities
    /// and every required callback; validate the header first.
    fn is_well_formed(&self) -> bool;
}

/// Invokes a callback macro with the one list of extension tables.
///
/// The plugin SDK generates its exported entry points from it, and the Host
/// its symbol resolution and table validation. Together with the base `metadata` and `entry` symbols they
/// are one table set, versioned by the ABI version in each table's
/// [`Header`]: a library exports every table, and a Host refuses a library
/// that lacks one. `extensions!(callback)` invokes `callback! { name: symbol
/// => Table, .. }`: the name of the table's SDK accessor and Host field, its
/// exported symbol and its table type. The logging installer is not a table
/// of this shape.
#[macro_export]
macro_rules! extensions {
    ($($callback:tt)+) => {
        $($callback)+! {
            configuration: drasi_plugin_configuration
                => $crate::configuration::ConfigurationMetadata,
            info: drasi_plugin_info => $crate::info::PluginInfo,
            telemetry: drasi_plugin_telemetry => $crate::telemetry::PluginTelemetry,
            batching: drasi_plugin_batching => $crate::batching::PluginBatching,
            recovery: drasi_plugin_recovery => $crate::recovery::PluginRecovery,
            position_policy: drasi_plugin_position_policy
                => $crate::position_policy::PluginPositionPolicy,
            activation_credentials: drasi_plugin_activation_credentials
                => $crate::activation_credentials::PluginActivationCredentials,
            source_schema: drasi_plugin_source_schema
                => $crate::source_schema::PluginSourceSchema,
            output_reads: drasi_plugin_output_reads
                => $crate::output_reads::PluginOutputReads,
            output_follow: drasi_plugin_output_follow
                => $crate::output_follow::PluginOutputFollow,
            management: drasi_plugin_management
                => $crate::management::PluginManagement,
            bootstrap_coordination: drasi_plugin_bootstrap_coordination
                => $crate::bootstrap_coordination::PluginBootstrapCoordination,
            bootstrap: drasi_plugin_bootstrap
                => $crate::bootstrap::PluginBootstrap,
            providers: drasi_plugin_providers
                => $crate::providers::PluginProviders,
            delivery_reaction: drasi_plugin_delivery_reaction
                => $crate::delivery_reaction::PluginDeliveryReaction,
        }
    };
}

/// The version header at the start of every table and metadata record.
///
/// Read and validate it (see [`Header::validate`]) before reading any other
/// field of the table.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    /// The family magic, [`ABI_MAGIC`].
    pub magic: u64,
    /// The ABI major version of the producer.
    pub major: u16,
    /// The ABI minor version of the producer.
    pub minor: u16,
    /// The size of the table in bytes, including this header.
    pub size: u32,
}

impl Header {
    /// Returns the header of this build for a table of type `T`.
    pub const fn new<T>() -> Self {
        Self {
            magic: ABI_MAGIC,
            major: ABI_MAJOR,
            minor: ABI_MINOR,
            size: size_of::<T>() as u32,
        }
    }

    /// Checks that this header, read from a table of type `T`, is accepted by
    /// this build.
    ///
    /// The header must carry the same family magic and major, an accepted
    /// minor and the layout size of `T` for that minor. A pre-1.0 build
    /// supports only its current layout.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidHeader`] with the found and expected headers.
    pub fn validate<T>(&self) -> Result<(), InvalidHeader> {
        let current = Self::new::<T>();
        if self.magic == current.magic
            && self.major == current.major
            && accepts_minor(self.minor)
            && self.size == Self::size_for_minor::<T>(self.minor)
        {
            Ok(())
        } else {
            Err(InvalidHeader {
                found: *self,
                expected: current,
            })
        }
    }

    const fn size_for_minor<T>(_minor: u16) -> u32 {
        size_of::<T>() as u32
    }
}

/// The error [`Header::validate`] returns for a header this build does not
/// accept.
#[derive(Debug)]
pub struct InvalidHeader {
    /// The header that was read.
    pub found: Header,
    /// The header this build expects for the table.
    pub expected: Header,
}

impl fmt::Display for InvalidHeader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { found, expected } = self;
        if found.magic == expected.magic
            && found.major == expected.major
            && found.minor == expected.minor
        {
            write!(
                f,
                "incompatible plugin ABI header: table size {} does not match \
                 this build's {} for ABI {ABI_VERSION}; the plugin was built from a different \
                 revision of the ABI and must be rebuilt",
                found.size, expected.size
            )
        } else {
            write!(
                f,
                "incompatible plugin ABI header: found {found:?}, expected \
                 {expected:?} (ABI {ABI_VERSION}); rebuild the plugin against this host's ABI"
            )
        }
    }
}
impl std::error::Error for InvalidHeader {}

/// Bytes borrowed for the duration of one call.
///
/// Null is allowed only for length zero. A callee that needs the bytes after
/// returning, including in an operation it begins, copies them first.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct BorrowedBytes {
    /// Start of the bytes; null only when `len` is zero.
    pub data: *const u8,
    /// Number of bytes.
    pub len: usize,
}
impl BorrowedBytes {
    /// Returns an empty borrow with a null pointer.
    pub const fn empty() -> Self {
        Self {
            data: ptr::null(),
            len: 0,
        }
    }
    /// Returns a borrow of `bytes`, valid while `bytes` is.
    pub fn new(bytes: &[u8]) -> Self {
        Self {
            data: bytes.as_ptr(),
            len: bytes.len(),
        }
    }
}

/// A producer-owned buffer whose ownership is transferred to the receiver.
///
/// The receiver invokes `release(context)` exactly once, even for an error or
/// an unread payload, and never frees `data` itself. The canonical empty
/// buffer has null data and context and no release function. Nonempty data
/// stays immutable and valid until release. The receiver may decode directly
/// from it and move ownership between threads; `release` is callable on any
/// thread, independently of the operation that produced the buffer.
#[repr(C)]
pub struct OwnedBytes {
    /// Start of the immutable bytes; null for the canonical empty buffer.
    pub data: *const u8,
    /// Number of bytes.
    pub len: usize,
    /// Producer-owned state passed to `release`.
    pub context: *mut c_void,
    /// Releases the buffer; called exactly once with `context`, on any thread.
    /// `None` only for the canonical empty buffer.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
}
impl OwnedBytes {
    /// Returns the canonical empty buffer: null data and context, no release
    /// function.
    pub const fn empty() -> Self {
        Self {
            data: ptr::null(),
            len: 0,
            context: ptr::null_mut(),
            release: None,
        }
    }
}

/// Status codes of [`Status::code`].
pub mod status {
    /// Success; the error buffer is empty.
    pub const OK: u32 = 0;
    /// An argument was null, malformed, oversized or out of range.
    pub const INVALID_ARGUMENT: u32 = 1;
    /// The callee does not support the operation or capability.
    pub const UNSUPPORTED: u32 = 2;
    /// The operation failed; the error buffer says why.
    pub const FAILED: u32 = 3;
    /// A panic was contained at the boundary; the callee may be damaged.
    pub const PANICKED: u32 = 4;
    /// The operation was cancelled before it completed. Cancellation is not
    /// rollback.
    pub const CANCELLED: u32 = 5;
    /// The callee, handle or capability has been stopped, revoked or released.
    pub const CLOSED: u32 = 6;
    /// Another operation holds the callee's slot or a concurrency limit is reached.
    pub const BUSY: u32 = 7;
    /// The caller broke the call protocol (wrong order, state or payload shape).
    pub const PROTOCOL: u32 = 8;
}

/// The outcome of a call: a [`status`] code and, for a failure, its details.
///
/// A nonzero code carries a UTF-8 JSON failure in `error`: code, message,
/// `retryable`, optional `data`, the failure kind and, for a reaction, its
/// delivery-failure class. Success has an empty error buffer. An unrecognized
/// code is a failure, never success.
#[repr(C)]
pub struct Status {
    /// A [`status`] code; nonzero is a failure.
    pub code: u32,
    /// The UTF-8 JSON failure for a nonzero code; empty on success.
    pub error: OwnedBytes,
}
impl Status {
    /// Returns a success status with an empty error buffer.
    pub const fn ok() -> Self {
        Self {
            code: status::OK,
            error: OwnedBytes::empty(),
        }
    }
}

/// A status together with a payload; the payload is empty unless the status is
/// a success.
#[repr(C)]
pub struct Reply {
    /// Whether the call succeeded.
    pub status: Status,
    /// The reply payload, owned by the receiver until released.
    pub payload: OwnedBytes,
}
impl Reply {
    /// Returns a successful reply with an empty payload.
    pub const fn empty() -> Self {
        Self {
            status: Status::ok(),
            payload: OwnedBytes::empty(),
        }
    }
}

/// The plugin's metadata record, returned by [`MetadataFn`].
///
/// Both byte strings are immutable for the lifetime of the loaded library.
/// The manifest is the required UTF-8 JSON plugin metadata, whose wire version
/// must be [`WIRE_VERSION`].
#[repr(C)]
pub struct Metadata {
    /// The record's version header.
    pub header: Header,
    /// The UTF-8 target triple the library was built for.
    pub target: BorrowedBytes,
    /// The UTF-8 JSON plugin metadata.
    pub manifest: BorrowedBytes,
}

macro_rules! handle {
    ($name:ident, $table:ident) => {
        #[doc = concat!("A producer-owned handle: state and its [`", stringify!($table), "`].")]
        ///
        /// Only the producer dereferences `state`.
        #[repr(C)]
        pub struct $name {
            /// Producer-owned state, passed to every function of `vtable`.
            pub state: *mut c_void,
            /// The producer's functions for `state`.
            pub vtable: *const $table,
        }
        impl $name {
            /// Returns a null handle, the value an out parameter holds until a
            /// call succeeds.
            pub const fn null() -> Self {
                Self {
                    state: ptr::null_mut(),
                    vtable: ptr::null(),
                }
            }
        }
    };
}
handle!(PluginHandle, PluginVtable);
handle!(FactoryHandle, FactoryVtable);
handle!(ComponentHandle, ComponentVtable);
handle!(OperationHandle, OperationVtable);

/// The exported metadata function ([`METADATA_SYMBOL`]).
///
/// On success `out` receives the plugin's process-lifetime [`Metadata`]. When
/// the plugin's definition failed, the status is a failure whose message says
/// why and `out` stays null.
pub type MetadataFn = unsafe extern "C" fn(out: *mut *const Metadata) -> Status;
/// The exported entry function ([`ENTRY_SYMBOL`]).
///
/// On success `out` owns one plugin reference; on failure it stays null.
pub type EntryFn = unsafe extern "C" fn(out: *mut PluginHandle) -> Status;

/// The functions of a [`PluginHandle`], returned by the library's [`EntryFn`].
#[repr(C)]
pub struct PluginVtable {
    /// The table's version header.
    pub header: Header,
    /// Releases the plugin reference the entry point transferred.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Opens the factory at the given index of the metadata's factory list; on
    /// success the out handle owns one factory reference.
    pub factory: Option<unsafe extern "C" fn(*mut c_void, u32, *mut FactoryHandle) -> Status>,
    /// Validates a record against a schema of the manifest; pure and
    /// synchronous.
    pub validate_record: Option<unsafe extern "C" fn(*mut c_void, BorrowedBytes) -> Status>,
}

/// The functions of a [`FactoryHandle`].
#[repr(C)]
pub struct FactoryVtable {
    /// The table's version header.
    pub header: Header,
    /// Releases the factory reference.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Constructs a component from a creation request; the only constructor.
    ///
    /// Construction is configuration-only: no I/O, activation, workers or
    /// blocking. The non-null `ServiceBindings` carries every Host service
    /// bound to this construction together; the Host binds only services the
    /// factory's manifest declares.
    pub create: Option<
        unsafe extern "C" fn(
            *mut c_void,
            BorrowedBytes,
            *const services::ServiceBindings,
            *mut ComponentHandle,
        ) -> Status,
    >,
    /// Assesses a proposed configuration change; the pure factory planner.
    ///
    /// Input is a JSON UpdateRequest and success returns a
    /// JSON Assessment, each bounded by MAX_METADATA_BYTES. No construction, I/O,
    /// activation or inspection of mutable external state. An unsupported change
    /// is an `unsupported` Assessment; a failure to assess is an error, never an
    /// implicit Replace.
    pub assess: Option<unsafe extern "C" fn(*mut c_void, BorrowedBytes) -> Reply>,
    /// Describes the instance a creation request would construct; required
    /// and pure.
    ///
    /// Input is a JSON DescribeRequest (the creation
    /// request, the component descriptor and the declared capabilities of the
    /// resources bound to each dependency); success returns a JSON
    /// ComponentDescription, each bounded by MAX_METADATA_BYTES. No
    /// construction, I/O or inspection of external state.
    pub describe: Option<unsafe extern "C" fn(*mut c_void, BorrowedBytes) -> Reply>,
    /// Checks a component's configuration by the factory's own rules that
    /// its schema cannot express, without constructing it; required and
    /// pure.
    ///
    /// Input is a JSON ValidateRequest (the creation request, with the
    /// secret values the host leaves unresolved as placeholders, and their
    /// places); success returns JSON: `null` when the configuration is
    /// accepted, else the ConfigurationRefusal naming the refused setting.
    /// Each is bounded by MAX_METADATA_BYTES. No construction, I/O or
    /// inspection of external state.
    pub validate: Option<unsafe extern "C" fn(*mut c_void, BorrowedBytes) -> Reply>,
}

/// The functions of a constructed component's [`ComponentHandle`].
#[repr(C)]
pub struct ComponentVtable {
    /// The table's version header.
    pub header: Header,
    /// Releases the final component reference.
    ///
    /// The owner first awaits DISPOSE; this synchronous function neither
    /// replaces nor acknowledges asynchronous cleanup.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Returns the component's runtime inspection as bounded MessagePack, without
    /// taking its operation slot.
    pub inspect: Option<unsafe extern "C" fn(*mut c_void) -> Reply>,
    /// Returns the component's effective configuration as bounded MessagePack.
    pub configuration: Option<unsafe extern "C" fn(*mut c_void) -> Reply>,
    /// Binds the Host's control table, borrowed for the call.
    ///
    /// The component retains a table it stores and releases the one it
    /// replaces.
    pub bind_control: Option<unsafe extern "C" fn(*mut c_void, *const Control) -> Status>,
    /// Begins an [`operation`] with its input and an optional borrowed
    /// transaction; on success the out handle owns the operation.
    ///
    /// The component copies the input and retains the transaction before
    /// returning. Data and lifecycle calls are serialized; control and wakeup
    /// calls use independent shared state.
    pub begin: Option<
        unsafe extern "C" fn(
            *mut c_void,
            u32,
            BorrowedBytes,
            *const Transaction,
            *mut OperationHandle,
        ) -> Status,
    >,
}

/// Operation codes of [`ComponentVtable::begin`].
///
/// Lifecycle operations (INITIALIZE, START, PAUSE, RESUME, STOP, DISPOSE)
/// carry a MessagePack lifecycle request; other operations carry their
/// role-specific payloads.
pub mod operation {
    /// Begins an activation after a successful INITIALIZE; a successful repeat
    /// does not reactivate.
    pub const START: u32 = 1;
    /// Ends an activation, including a partial START or a paused activation.
    ///
    /// A repeat retries incomplete cleanup. The request selects drain or
    /// abort.
    pub const STOP: u32 = 2;
    /// Pulls the next output envelope from a source.
    pub const NEXT: u32 = 3;
    /// Transforms one input envelope into output envelopes.
    pub const TRANSFORM: u32 = 4;
    /// Delivers one input envelope to a reaction.
    pub const HANDLE: u32 = 5;
    /// Runs a service until it stops.
    pub const RUN: u32 = 6;
    /// Pauses the activation temporarily, retaining it.
    ///
    /// An unsupported pause fails UNSUPPORTED; it never succeeds as a no-op.
    pub const PAUSE: u32 = 7;
    /// Reports that the Host durably delivered the given outputs.
    pub const DELIVERY_COMPLETED: u32 = 8;
    /// Continues a transform that returned part of its outputs.
    pub const CONTINUE: u32 = 9;
    /// Waits until the component asks to be woken; independent of data and
    /// lifecycle calls.
    pub const WAKE_WAIT: u32 = 10;
    /// Returns, as a MessagePack bool, whether a wakeup is pending.
    pub const WAKE_PENDING: u32 = 11;
    /// Runs the component's wakeup work and returns its outputs.
    pub const ON_WAKEUP: u32 = 12;
    /// Replaces a snapshot consumer's state with one snapshot envelope.
    pub const SNAPSHOT: u32 = 13;
    /// Delivers a control message; independent of data and lifecycle calls.
    pub const CONTROL: u32 = 14;
    /// Runs one transactional step with a borrowed [`Transaction`](crate::Transaction).
    pub const TRANSACT: u32 = 15;
    /// Delivers a batch of input envelopes to a reaction; available only after
    /// negotiating [`batching::PluginBatching`](crate::batching::PluginBatching).
    pub const HANDLE_BATCH: u32 = 16;
    /// Updates the component's input bindings; available only when the
    /// component declares input-binding updates.
    pub const BIND_INPUTS: u32 = 18;
    /// Delivers one bootstrap envelope on the declared bootstrap input.
    pub const BOOTSTRAP_INPUT: u32 = 19;
    /// Completes bootstrap and enables live processing and reads.
    pub const BOOTSTRAP_COMPLETE: u32 = 20;
    /// Returns the recovered bootstrap state of a declared durable-bootstrap
    /// consumer.
    pub const BOOTSTRAP_STATUS: u32 = 21;
    /// Resets bootstrap under the component's explicit recovery policy.
    pub const BOOTSTRAP_RESET: u32 = 22;
    /// Reschedules retained output after the Host validates the actual
    /// destinations.
    pub const DELIVERY_RESUME: u32 = 23;
    /// Initializes a constructed component, once, before its first START.
    ///
    /// After a failure or cancellation the owner disposes the component; it
    /// never initializes the same object again.
    pub const INITIALIZE: u32 = 24;
    /// Retires the component after STOP, including after a partial
    /// initialization.
    ///
    /// The request carries the reason, state intent and attempt; a retry
    /// repeats the reason and intent. A successful repeat acknowledges
    /// completion; releasing the handle is not a substitute.
    pub const DISPOSE: u32 = 25;
    /// Resumes a successfully paused activation; it is not another START.
    pub const RESUME: u32 = 26;
    /// Applies an accepted update at a Pause or Stop boundary.
    ///
    /// Begun only through
    /// [`PluginManagement::apply`](crate::management::PluginManagement::apply).
    pub const APPLY: u32 = 28;
    /// Waits for a failure of the activation's owned workers.
    ///
    /// Independent of data and lifecycle calls, like WAKE_WAIT: completes with
    /// a retryable failure once work the current activation registered outside
    /// its operations (an owned worker) has failed, for example by panicking.
    /// It stays pending while that work is healthy and never succeeds. Begun
    /// only while the component runs; STOP and PAUSE end it with CLOSED.
    pub const WORKER_FAILURE: u32 = 29;
    /// Offers a same-epoch rebuild without resetting the installed output view.
    ///
    /// The payload is the installed input cursor, or none for a first input.
    pub const BOOTSTRAP_REBUILD: u32 = 30;
    /// Asks whether a running source can still re-read its live stream after a
    /// returning subscriber's saved position.
    ///
    /// Independent of data and lifecycle calls, like CONTROL. The payload is a MessagePack
    /// `SourceCatchUp`; the reply is a MessagePack bool. Available only when
    /// the source declares the re-read check capability.
    pub const REREAD_CHECK: u32 = 31;
    /// Ends a reaction's starting state of one snapshot input, after its
    /// SNAPSHOT envelopes, if any, and before any change.
    ///
    /// The payload is the input port ID as MessagePack text. Available only
    /// when the reaction declares snapshot inputs.
    pub const SNAPSHOT_COMPLETE: u32 = 32;
}

/// [`PollResult::state`] when the operation has not completed; its reply is
/// empty.
pub const POLL_PENDING: u32 = 0;
/// [`PollResult::state`] when the operation has completed; its reply is
/// transferred.
pub const POLL_READY: u32 = 1;

/// The result of one [`OperationVtable::poll`].
#[repr(C)]
pub struct PollResult {
    /// [`POLL_PENDING`] or [`POLL_READY`].
    pub state: u32,
    /// The operation's reply once ready; empty while pending.
    pub reply: Reply,
}

/// The functions of an [`OperationHandle`], a producer-owned operation the
/// caller polls.
#[repr(C)]
pub struct OperationVtable {
    /// The table's version header.
    pub header: Header,
    /// Polls the operation once, with a [`Wake`] borrowed for the call.
    ///
    /// The producer retains any copy of the wake it stores. READY transfers
    /// the reply once; later polls report an error.
    pub poll: Option<unsafe extern "C" fn(*mut c_void, *const Wake) -> PollResult>,
    /// Revokes and drops pending work, without waiting for I/O.
    ///
    /// Later polls of a cancelled operation report CANCELLED. Cancellation is
    /// not rollback.
    pub cancel: Option<unsafe extern "C" fn(*mut c_void) -> Status>,
    /// Cancels pending work and releases the owner's reference.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
}

/// The caller's waker, borrowed by [`OperationVtable::poll`].
///
/// Reference counting runs on the side that produced the wake. A retained
/// wake can outlive cancellation and release of the operation; its context
/// stays callable until its last release.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Wake {
    /// The table's version header.
    pub header: Header,
    /// Producer-owned wake state passed to every callback.
    pub context: *mut c_void,
    /// Adds a reference to `context`, for a copy kept after the call.
    pub retain: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Releases a reference taken with `retain`.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Wakes the task that polled the operation; callable from any thread.
    pub wake: Option<unsafe extern "C" fn(*mut c_void)>,
}

/// The Host's control table, bound through [`ComponentVtable::bind_control`].
///
/// A dedicated, nonblocking control plane: sending never waits for data
/// capacity.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Control {
    /// The table's version header.
    pub header: Header,
    /// Host-owned state passed to every callback.
    pub context: *mut c_void,
    /// Adds a reference to `context`, for a copy kept after the call.
    pub retain: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Releases a reference taken with `retain`.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Sends one bounded MessagePack control message without waiting.
    pub send: Option<unsafe extern "C" fn(*mut c_void, BorrowedBytes) -> Status>,
}

/// A revocable, step-scoped state capability the Host lends to one operation.
///
/// The context never contains a borrowed Rust transaction. Host-owned
/// requests are polled inside the borrow's scope; after the step completes or
/// is cancelled every new request fails CLOSED. There is deliberately no
/// commit, storage reconfiguration or cross-step access.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Transaction {
    /// The table's version header.
    pub header: Header,
    /// Host-owned state passed to every callback.
    pub context: *mut c_void,
    /// Adds a reference to `context`, for a copy kept after the call.
    pub retain: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Releases a reference taken with `retain`.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Begins one state request (a [`transaction`] code with its MessagePack
    /// input); on success the out handle owns the operation.
    pub request: Option<
        unsafe extern "C" fn(*mut c_void, u32, BorrowedBytes, *mut OperationHandle) -> Status,
    >,
}

/// Request codes of [`Transaction::request`].
pub mod transaction {
    /// Reads a component-scoped value by key.
    pub const GET: u32 = 1;
    /// Writes a component-scoped value.
    pub const PUT: u32 = 2;
    /// Removes a component-scoped value.
    pub const REMOVE: u32 = 3;
    /// Reads an element by reference.
    pub const GET_ELEMENT: u32 = 4;
    /// Writes an element.
    pub const PUT_ELEMENT: u32 = 5;
    /// Removes an element by reference.
    pub const REMOVE_ELEMENT: u32 = 6;
    /// Derives an output envelope from the step's input, with the Host-assigned
    /// intermediate identity.
    pub const DERIVE: u32 = 7;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{align_of, offset_of};

    #[test]
    fn frozen_headers_and_pointer_layouts() {
        assert_eq!(size_of::<Header>(), 16);
        assert_eq!(offset_of!(Header, magic), 0);
        assert_eq!(offset_of!(Header, major), 8);
        assert_eq!(offset_of!(Header, minor), 10);
        assert_eq!(offset_of!(Header, size), 12);
        let p = size_of::<usize>();
        assert_eq!(size_of::<BorrowedBytes>(), 2 * p);
        assert_eq!(size_of::<OwnedBytes>(), 4 * p);
        assert_eq!(offset_of!(OwnedBytes, data), 0);
        assert_eq!(offset_of!(OwnedBytes, len), p);
        assert_eq!(offset_of!(OwnedBytes, context), 2 * p);
        assert_eq!(offset_of!(OwnedBytes, release), 3 * p);
        assert_eq!(size_of::<OperationHandle>(), 2 * p);
        assert_eq!(offset_of!(OperationHandle, state), 0);
        assert_eq!(offset_of!(OperationHandle, vtable), p);
        assert_eq!(offset_of!(Metadata, header), 0);
        assert_eq!(offset_of!(Metadata, target), 16);
        assert_eq!(size_of::<Metadata>(), 16 + 4 * p);
        assert_eq!(size_of::<PluginVtable>(), 16 + 3 * p);
        assert_eq!(size_of::<FactoryVtable>(), 16 + 5 * p);
        assert_eq!(offset_of!(FactoryVtable, assess), 16 + 2 * p);
        assert_eq!(offset_of!(FactoryVtable, describe), 16 + 3 * p);
        assert_eq!(offset_of!(FactoryVtable, validate), 16 + 4 * p);
        assert_eq!(size_of::<ComponentVtable>(), 16 + 5 * p);
        assert_eq!(size_of::<OperationVtable>(), 16 + 3 * p);
        assert_eq!(size_of::<Wake>(), 16 + 4 * p);
        assert_eq!(size_of::<Control>(), 16 + 4 * p);
        assert_eq!(size_of::<Transaction>(), 16 + 4 * p);
        assert_eq!(offset_of!(OperationVtable, poll), 16);
        assert_eq!(offset_of!(OperationVtable, cancel), 16 + p);
        assert_eq!(offset_of!(OperationVtable, release), 16 + 2 * p);
        assert_eq!(size_of::<Option<MetadataFn>>(), p);
        assert_eq!(size_of::<Option<EntryFn>>(), p);
        assert_eq!(align_of::<OwnedBytes>(), align_of::<usize>());
    }

    #[test]
    fn rejects_other_families_majors_newer_minors_and_truncated_tables() {
        let good = Header::new::<ComponentVtable>();
        good.validate::<ComponentVtable>().unwrap();
        for bad in [
            Header { magic: 0, ..good },
            Header {
                magic: 0x4452_4153_4943_4735,
                major: 5,
                minor: 0,
                ..good
            },
            Header { major: 5, ..good },
            Header { major: 1, ..good },
            Header {
                minor: ABI_MINOR - 1,
                ..good
            },
            Header {
                minor: ABI_MINOR + 1,
                ..good
            },
            Header { size: 16, ..good },
            Header {
                size: good.size + 8,
                ..good
            },
        ] {
            assert!(bad.validate::<ComponentVtable>().is_err());
        }
    }

    #[test]
    fn binary_marker_declares_exactly_this_abi_version() {
        let mut expected = ABI_VERSION_MARKER_PREFIX.to_vec();
        expected.extend_from_slice(ABI_VERSION.as_bytes());
        expected.push(0);
        assert_eq!(ABI_VERSION_MARKER.as_slice(), expected.as_slice());
        let mut binary = b"\x7fELF\0".to_vec();
        binary.extend_from_slice(&ABI_VERSION_MARKER);
        binary.extend_from_slice(b"suffix");
        assert_eq!(read_abi_version_marker(&binary), Ok(ABI_VERSION));
        let twice = [binary.as_slice(), &ABI_VERSION_MARKER].concat();
        for invalid in [
            b"no marker".as_slice(),
            twice.as_slice(),
            b"drasi-plugin-abi=0.1.0",
            b"drasi-plugin-abi=\0",
            b"drasi-plugin-abi=\xff\0",
        ] {
            assert!(read_abi_version_marker(invalid).is_err());
        }
        assert!(accepts_abi_version(ABI_VERSION));
        assert!(accepts_abi_version(&format!("{ABI_MAJOR}.{ABI_MINOR}.99")));
        for version in [
            format!("{ABI_MAJOR}.{}.0", ABI_MINOR + 1),
            format!("{ABI_MAJOR}.{}.0", ABI_MINOR - 1),
            "5.0.0".to_owned(),
            format!("{}.0.0", ABI_MAJOR + 1),
            format!("{ABI_MAJOR}.{ABI_MINOR}"),
            format!("{ABI_MAJOR}.{ABI_MINOR}.0.0"),
            format!("{ABI_MAJOR}.{ABI_MINOR}.0-rc.1"),
            String::new(),
        ] {
            assert!(!accepts_abi_version(&version), "{version}");
        }
    }

    #[test]
    fn lifecycle_operation_codes_are_distinct() {
        use operation::*;
        let codes = [INITIALIZE, START, PAUSE, RESUME, STOP, DISPOSE, APPLY];
        let unique: std::collections::BTreeSet<_> = codes.iter().collect();
        assert_eq!(unique.len(), codes.len());
    }
}
