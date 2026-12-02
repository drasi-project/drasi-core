// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at http://www.apache.org/licenses/LICENSE-2.0
// Unless required by applicable law or agreed to in writing, software distributed
// under the License is distributed on an "AS IS" BASIS, WITHOUT WARRANTIES OR
// CONDITIONS OF ANY KIND, either express or implied.

//! The Drasi plugin ABI.
//!
//! Every pointer is either borrowed for the duration of a call or an opaque,
//! producer-owned handle. Only the producer may dereference or release a handle.
//! No Rust allocator, future, trait object, task-local, or container ABI is shared.
//! All entry points and callbacks must contain panics. Libraries are pinned for
//! process lifetime; this ABI does not provide hot unloading.
//!
//! Read and validate the header before reading the rest of a table. Until 1.0
//! every minor version is breaking: a host accepts only its own major and minor.
//! From 1.0, tables
//! may only grow by appending fields in a later minor version, and a host accepts
//! the same major with an older or equal minor. Anything else is rejected before
//! any callback. Sizes must match the accepted minor's layout. Metadata and tables remain valid until their owning handle is released.
//! Calls on one operation are serialized by its owner; wake/retain/release may be
//! called concurrently. A poll must be cooperative and must never wait for I/O.

use std::{ffi::c_void, fmt, mem::size_of, ptr};

pub const ABI_VERSION: &str = "0.1.0";
pub const ABI_MAJOR: u16 = 0;
pub const ABI_MINOR: u16 = 1;
pub const ABI_MAGIC: u64 = 0x4452_4153_4943_4730; // DRASICG0
pub const WIRE_VERSION: u32 = 1;
pub const METADATA_SYMBOL: &[u8] = b"drasi_computation_plugin_metadata\0";
pub const ENTRY_SYMBOL: &[u8] = b"drasi_computation_plugin_entry\0";
pub const MAX_METADATA_BYTES: usize = 1024 * 1024;
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024 * 1024;

/// Prefix of the NUL-terminated plugin ABI version that
/// `export_computation_plugin!` embeds in every plugin library, so build,
/// publication and registry tools identify the binary's ABI without loading it.
pub const ABI_VERSION_MARKER_PREFIX: &[u8] = b"drasi-computation-plugin-abi=";

const ABI_VERSION_MARKER_LEN: usize = ABI_VERSION_MARKER_PREFIX.len() + ABI_VERSION.len() + 1;

/// `ABI_VERSION_MARKER_PREFIX`, [`ABI_VERSION`] and a terminating NUL.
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

/// Read the ABI version a library binary declares through its
/// [`ABI_VERSION_MARKER`], without loading it. The binary must carry exactly
/// one non-empty, NUL-terminated UTF-8 marker.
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

/// The single native compatibility rule, shared by metadata validation at load
/// time and registry resolution before download: a `major.minor.patch` version
/// with this host's major and an accepted minor.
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
pub mod consumer;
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

/// The entry point of an optional extension: its table, valid for the lifetime
/// of the library.
pub type ExtensionFn<T> = unsafe extern "C" fn() -> *const T;

/// An optional extension table, exported through an [`ExtensionFn`] named in
/// [`extensions!`].
pub trait Extension: Copy {
    /// Names the extension in errors.
    const NAME: &'static str;
    /// Whether the fields after the header have the version this ABI defines,
    /// zero reserved fields, the required capabilities and every required
    /// callback. Validate the header first.
    fn is_well_formed(&self) -> bool;
}

/// The one list of optional extensions, from which the plugin SDK generates
/// its exported entry points and the Host its symbol resolution and table
/// validation. `extensions!(callback)` invokes `callback! { name: symbol =>
/// Table, .. }`: the name of the extension's SDK accessor and Host field, its
/// exported symbol and its table type. The base `metadata` and `entry`
/// symbols and the logging installer are not extensions of this shape.
#[macro_export]
macro_rules! extensions {
    ($($callback:tt)+) => {
        $($callback)+! {
            configuration: drasi_computation_plugin_configuration_v1
                => $crate::configuration::ConfigurationMetadataV1,
            info: drasi_computation_plugin_info_v1 => $crate::info::PluginInfoV1,
            telemetry: drasi_computation_plugin_telemetry_v1
                => $crate::telemetry::PluginTelemetryV1,
            telemetry_v2: drasi_computation_plugin_telemetry_v2
                => $crate::telemetry::PluginTelemetryV2,
            telemetry_v3: drasi_computation_plugin_telemetry_v3
                => $crate::telemetry::PluginTelemetryV3,
            telemetry_v4: drasi_computation_plugin_telemetry_v4
                => $crate::telemetry::PluginTelemetryV4,
            batching: drasi_computation_plugin_batching_v1 => $crate::batching::PluginBatchingV1,
            recovery: drasi_computation_plugin_recovery_v1 => $crate::recovery::PluginRecoveryV1,
            position_policy: drasi_computation_plugin_position_policy_v1
                => $crate::position_policy::PluginPositionPolicyV1,
            activation_credentials: drasi_computation_plugin_activation_credentials_v1
                => $crate::activation_credentials::PluginActivationCredentialsV1,
            source_schema: drasi_computation_plugin_source_schema_v1
                => $crate::source_schema::PluginSourceSchemaV1,
            output_reads: drasi_computation_plugin_output_reads_v2
                => $crate::output_reads::PluginOutputReadsV2,
            output_follow: drasi_computation_plugin_output_follow_v2
                => $crate::output_follow::PluginOutputFollowV2,
            management: drasi_computation_plugin_management_v1
                => $crate::management::PluginManagementV1,
            bootstrap_coordination: drasi_computation_plugin_bootstrap_coordination_v1
                => $crate::bootstrap_coordination::PluginBootstrapCoordinationV1,
            bootstrap: drasi_computation_plugin_bootstrap_v1
                => $crate::bootstrap::PluginBootstrapV1,
            providers: drasi_computation_plugin_providers_v1
                => $crate::providers::PluginProvidersV1,
            consumer: drasi_computation_plugin_consumer_v1 => $crate::consumer::PluginConsumerV1,
        }
    };
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub magic: u64,
    pub major: u16,
    pub minor: u16,
    pub size: u32,
}

impl Header {
    pub const fn new<T>() -> Self {
        Self {
            magic: ABI_MAGIC,
            major: ABI_MAJOR,
            minor: ABI_MINOR,
            size: size_of::<T>() as u32,
        }
    }

    /// Accepts the same family and major, and an accepted minor whose layout
    /// size is known. A pre-1.0 runtime supports only its current layout.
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

#[derive(Debug)]
pub struct InvalidHeader {
    pub found: Header,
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
                "incompatible computation ABI header: table size {} does not match \
                 this build's {} for ABI {ABI_VERSION}; the plugin was built from a different \
                 revision of the ABI and must be rebuilt",
                found.size, expected.size
            )
        } else {
            write!(
                f,
                "incompatible computation ABI header: found {found:?}, expected \
                 {expected:?} (ABI {ABI_VERSION}); rebuild the plugin against this host's ABI"
            )
        }
    }
}
impl std::error::Error for InvalidHeader {}

/// Borrowed bytes. Null is allowed only for length zero. The callee must copy
/// before returning if it needs the bytes later, including in an operation.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct BorrowedBytes {
    pub data: *const u8,
    pub len: usize,
}
impl BorrowedBytes {
    pub const fn empty() -> Self {
        Self {
            data: ptr::null(),
            len: 0,
        }
    }
    pub fn new(bytes: &[u8]) -> Self {
        Self {
            data: bytes.as_ptr(),
            len: bytes.len(),
        }
    }
}

/// Ownership is transferred, not shared. Invoke `release(context)` exactly once,
/// even for an error or an unread payload. Never free `data` on the receiving side.
/// The canonical empty buffer has null data/context and no release function.
/// Nonempty data remains immutable and valid until release. The receiver may
/// borrow it for decoding and move ownership between threads; release must be
/// callable on any thread, independently of the originating operation's lifetime.
#[repr(C)]
pub struct OwnedBytes {
    pub data: *const u8,
    pub len: usize,
    pub context: *mut c_void,
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
}
impl OwnedBytes {
    pub const fn empty() -> Self {
        Self {
            data: ptr::null(),
            len: 0,
            context: ptr::null_mut(),
            release: None,
        }
    }
}

pub mod status {
    pub const OK: u32 = 0;
    pub const INVALID_ARGUMENT: u32 = 1;
    pub const UNSUPPORTED: u32 = 2;
    pub const FAILED: u32 = 3;
    pub const PANICKED: u32 = 4;
    pub const CANCELLED: u32 = 5;
    pub const CLOSED: u32 = 6;
    pub const BUSY: u32 = 7;
    pub const PROTOCOL: u32 = 8;
}

/// Nonzero codes carry UTF-8 JSON Failure data (code, message, retryable, and a
/// sink's delivery-failure class). Success
/// must have an empty error buffer. An unrecognized code is a failure, never success.
#[repr(C)]
pub struct Status {
    pub code: u32,
    pub error: OwnedBytes,
}
impl Status {
    pub const fn ok() -> Self {
        Self {
            code: status::OK,
            error: OwnedBytes::empty(),
        }
    }
}

#[repr(C)]
pub struct Reply {
    pub status: Status,
    pub payload: OwnedBytes,
}
impl Reply {
    pub const fn empty() -> Self {
        Self {
            status: Status::ok(),
            payload: OwnedBytes::empty(),
        }
    }
}

/// Both byte strings are immutable for the lifetime of the loaded library.
/// Manifest is required UTF-8 JSON PluginMetadata with wire_version == WIRE_VERSION.
#[repr(C)]
pub struct Metadata {
    pub header: Header,
    pub target: BorrowedBytes,
    pub manifest: BorrowedBytes,
}

macro_rules! handle {
    ($name:ident, $table:ident) => {
        #[repr(C)]
        pub struct $name {
            pub state: *mut c_void,
            pub vtable: *const $table,
        }
        impl $name {
            pub const fn null() -> Self {
                Self {
                    state: ptr::null_mut(),
                    vtable: ptr::null(),
                }
            }
        }
    };
}
handle!(PluginHandle, PluginVTable);
handle!(FactoryHandle, FactoryVTable);
handle!(ComponentHandle, ComponentVTable);
handle!(OperationHandle, OperationVTable);

pub type MetadataFn = unsafe extern "C" fn() -> *const Metadata;
/// On failure, out must remain null. On success, out owns one reference.
pub type EntryFn = unsafe extern "C" fn(out: *mut PluginHandle) -> Status;

#[repr(C)]
pub struct PluginVTable {
    pub header: Header,
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    pub factory: Option<unsafe extern "C" fn(*mut c_void, u32, *mut FactoryHandle) -> Status>,
    /// Pure synchronous record validation against a manifest schema.
    pub validate_record: Option<unsafe extern "C" fn(*mut c_void, BorrowedBytes) -> Status>,
}

#[repr(C)]
pub struct FactoryVTable {
    pub header: Header,
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    /// The single configuration-only constructor. No I/O, activation, workers
    /// or blocking. The non-null `ServiceBindingsV1` carries every Host service
    /// bound to this construction together; the Host binds only services the
    /// factory's manifest declares.
    pub create: Option<
        unsafe extern "C" fn(
            *mut c_void,
            BorrowedBytes,
            *const services::ServiceBindingsV1,
            *mut ComponentHandle,
        ) -> Status,
    >,
    /// Pure factory planner. Input is a JSON UpdateRequest and success returns a
    /// JSON Assessment, each bounded by MAX_METADATA_BYTES. No construction, I/O,
    /// activation or inspection of mutable external state. An unsupported change
    /// is an `unsupported` Assessment; a failure to assess is an error, never an
    /// implicit Replace.
    pub assess: Option<unsafe extern "C" fn(*mut c_void, BorrowedBytes) -> Reply>,
    /// Required pure describer. Input is a JSON DescribeRequest (the creation
    /// request, the component descriptor and the declared capabilities of the
    /// resources bound to each dependency); success returns a JSON
    /// ComponentDescription, each bounded by MAX_METADATA_BYTES. No
    /// construction, I/O or inspection of external state.
    pub describe: Option<unsafe extern "C" fn(*mut c_void, BorrowedBytes) -> Reply>,
}

#[repr(C)]
pub struct ComponentVTable {
    pub header: Header,
    /// Final reference release only. The owner must first await DISPOSE; this
    /// synchronous function cannot substitute for or acknowledge async cleanup.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    pub inspect: Option<unsafe extern "C" fn(*mut c_void) -> Reply>,
    pub configuration: Option<unsafe extern "C" fn(*mut c_void) -> Reply>,
    /// Borrowed callback table. Retain it before storing; release old bindings.
    pub bind_control: Option<unsafe extern "C" fn(*mut c_void, *const Control) -> Status>,
    /// Copy input and retain optional transaction before returning. Data/lifecycle
    /// calls are serialized. Control and wakeup calls use independent shared state.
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

/// Lifecycle operations (INITIALIZE, START, PAUSE, RESUME, STOP, DISPOSE) carry
/// a MessagePack lifecycle request (the SDK's `wire::LifecycleRequest`); other
/// operations keep their role-specific payloads.
pub mod operation {
    /// Requires successful INITIALIZE. Successful repeats do not reactivate.
    pub const START: u32 = 1;
    /// End an activation, including a partial START or a paused activation.
    /// Retry incomplete cleanup. The context selects Drain or Abort.
    pub const STOP: u32 = 2;
    pub const NEXT: u32 = 3;
    pub const TRANSFORM: u32 = 4;
    pub const HANDLE: u32 = 5;
    pub const RUN: u32 = 6;
    /// Temporary pause, retaining the current activation. An unsupported pause
    /// fails UNSUPPORTED; it never succeeds as a no-op.
    pub const PAUSE: u32 = 7;
    pub const DELIVERY_COMPLETED: u32 = 8;
    pub const CONTINUE: u32 = 9;
    pub const WAKE_WAIT: u32 = 10;
    pub const WAKE_PENDING: u32 = 11;
    pub const ON_WAKEUP: u32 = 12;
    pub const SNAPSHOT: u32 = 13;
    pub const CONTROL: u32 = 14;
    pub const TRANSACT: u32 = 15;
    /// Available only after negotiating `batching::PluginBatchingV1`.
    pub const HANDLE_BATCH: u32 = 16;
    /// Available only when the component declares input-binding updates.
    pub const BIND_INPUTS: u32 = 18;
    /// One initialization envelope for the declared provider-bootstrap input.
    pub const BOOTSTRAP_INPUT: u32 = 19;
    /// Complete initialization and enable ordinary processing/reads.
    pub const BOOTSTRAP_COMPLETE: u32 = 20;
    /// Recovered initialization state for a declared durable-bootstrap consumer.
    pub const BOOTSTRAP_STATUS: u32 = 21;
    /// Reset initialization under the component's explicit recovery policy.
    pub const BOOTSTRAP_RESET: u32 = 22;
    /// Reschedule retained output after the Host validates actual destinations.
    pub const DELIVERY_RESUME: u32 = 23;
    /// Once per constructed object, before its first START. Failure/cancellation
    /// requires DISPOSE, not another initialization attempt on the same object.
    pub const INITIALIZE: u32 = 24;
    /// Final retirement after STOP, including partial initialization. The
    /// context carries the reason, state intent and attempt; retries must repeat
    /// the reason and intent. Successful repeats acknowledge completion; release
    /// is not a substitute.
    pub const DISPOSE: u32 = 25;
    /// Resume a successfully paused activation, not another START.
    pub const RESUME: u32 = 26;
    /// Management apply of an accepted update at a Pause or Stop boundary.
    /// Begun only through `management::PluginManagementV1::apply`.
    pub const APPLY: u32 = 28;
    /// Independent of data and lifecycle calls, like WAKE_WAIT: completes with
    /// a retryable failure once work the current activation registered outside
    /// its operations (an owned worker) has failed, for example by panicking.
    /// It stays pending while that work is healthy and never succeeds. Begun
    /// only while the component runs; STOP and PAUSE end it with CLOSED.
    pub const WORKER_FAILURE: u32 = 29;
    /// Offer a same-epoch rebuild without resetting the installed output view.
    /// The payload is the installed input cursor, or none for a first input.
    pub const BOOTSTRAP_REBUILD: u32 = 30;
    /// Independent of data and lifecycle calls, like CONTROL: whether a
    /// running source can still re-read its live stream after a returning
    /// subscriber's saved position. The payload is a MessagePack
    /// `SourceCatchUp`; the reply is a MessagePack bool. Available only when
    /// the source declares the re-read check capability.
    pub const REREAD_CHECK: u32 = 31;
}

pub const POLL_PENDING: u32 = 0;
pub const POLL_READY: u32 = 1;

#[repr(C)]
pub struct PollResult {
    pub state: u32,
    pub reply: Reply,
}

#[repr(C)]
pub struct OperationVTable {
    pub header: Header,
    /// Borrow wake for this call; retain any copy stored in a future/I/O resource.
    /// READY transfers its reply once. Further polls must report an error.
    pub poll: Option<unsafe extern "C" fn(*mut c_void, *const Wake) -> PollResult>,
    /// Revoke and drop pending work, without waiting for I/O. Subsequent polls of a
    /// cancelled operation report CANCELLED. Cancellation is not rollback.
    pub cancel: Option<unsafe extern "C" fn(*mut c_void) -> Status>,
    /// Cancel pending work and release the owner's reference.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
}

/// Refcount operations run on the producing side only. A retained wake can
/// outlive cancellation/release; its context must remain callable until released.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Wake {
    pub header: Header,
    pub context: *mut c_void,
    pub retain: Option<unsafe extern "C" fn(*mut c_void)>,
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    pub wake: Option<unsafe extern "C" fn(*mut c_void)>,
}

/// Dedicated, nonblocking control plane. Sending never waits for data capacity.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Control {
    pub header: Header,
    pub context: *mut c_void,
    pub retain: Option<unsafe extern "C" fn(*mut c_void)>,
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    pub send: Option<unsafe extern "C" fn(*mut c_void, BorrowedBytes) -> Status>,
}

/// Revocable step-scoped state capability. The context never contains a borrowed
/// Rust TransactionContext. Host-owned requests are polled inside that borrow's
/// scope; after completion/cancellation every new request must fail CLOSED.
/// There is deliberately no commit, storage reconfiguration or cross-step access.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Transaction {
    pub header: Header,
    pub context: *mut c_void,
    pub retain: Option<unsafe extern "C" fn(*mut c_void)>,
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    pub request: Option<
        unsafe extern "C" fn(*mut c_void, u32, BorrowedBytes, *mut OperationHandle) -> Status,
    >,
}

pub mod transaction {
    pub const GET: u32 = 1;
    pub const PUT: u32 = 2;
    pub const REMOVE: u32 = 3;
    pub const GET_ELEMENT: u32 = 4;
    pub const PUT_ELEMENT: u32 = 5;
    pub const REMOVE_ELEMENT: u32 = 6;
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
        assert_eq!(size_of::<PluginVTable>(), 16 + 3 * p);
        assert_eq!(size_of::<FactoryVTable>(), 16 + 4 * p);
        assert_eq!(offset_of!(FactoryVTable, assess), 16 + 2 * p);
        assert_eq!(offset_of!(FactoryVTable, describe), 16 + 3 * p);
        assert_eq!(size_of::<ComponentVTable>(), 16 + 5 * p);
        assert_eq!(size_of::<OperationVTable>(), 16 + 3 * p);
        assert_eq!(size_of::<Wake>(), 16 + 4 * p);
        assert_eq!(size_of::<Control>(), 16 + 4 * p);
        assert_eq!(size_of::<Transaction>(), 16 + 4 * p);
        assert_eq!(offset_of!(OperationVTable, poll), 16);
        assert_eq!(offset_of!(OperationVTable, cancel), 16 + p);
        assert_eq!(offset_of!(OperationVTable, release), 16 + 2 * p);
        assert_eq!(size_of::<Option<MetadataFn>>(), p);
        assert_eq!(size_of::<Option<EntryFn>>(), p);
        assert_eq!(align_of::<OwnedBytes>(), align_of::<usize>());
    }

    #[test]
    fn rejects_other_families_majors_newer_minors_and_truncated_tables() {
        let good = Header::new::<ComponentVTable>();
        good.validate::<ComponentVTable>().unwrap();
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
            assert!(bad.validate::<ComponentVTable>().is_err());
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
            b"drasi-computation-plugin-abi=0.1.0",
            b"drasi-computation-plugin-abi=\0",
            b"drasi-computation-plugin-abi=\xff\0",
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
