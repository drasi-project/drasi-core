// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The telemetry table and the Host telemetry, timing and query-observation
//! tables it borrows.

use crate::{BorrowedBytes, Header, OperationHandle, Status, Transaction};
use std::ffi::c_void;

/// Version of the execution-context frames.
pub const VERSION: u32 = 1;
/// Capability bit: execution-context propagation.
pub const CONTEXT: u32 = 1;
/// The most execution contexts in one frame.
pub const MAX_CONTEXTS: usize = 65_536;
/// The admission request code that carries execution contexts, distinct from
/// the base `ADMIT` payload.
pub const ADMIT: u32 = 0x10001;

/// Begins a component operation like [`ComponentVtable::begin`](crate::ComponentVtable::begin),
/// with execution-context frames prefixed to the input.
pub type Begin = unsafe extern "C" fn(
    *mut c_void,
    u32,
    BorrowedBytes,
    *const Transaction,
    *mut OperationHandle,
) -> Status;

/// Capability bit: spans.
pub const SPANS: u32 = 2;
/// Capability bit: log records.
pub const LOGS: u32 = 4;
/// Capability bit: metrics.
pub const METRICS: u32 = 8;
/// Every context, span, log and metric capability bit.
pub const ALL: u32 = CONTEXT | SPANS | LOGS | METRICS;
/// A plugin callback invoked synchronously inside a telemetry scope.
pub type ScopedCall = unsafe extern "C" fn(*mut c_void) -> Status;
/// Invokes a [`ScopedCall`] with the plugin-local telemetry scope entered for
/// the encoded component scope.
pub type WithScope =
    unsafe extern "C" fn(*const HostTelemetry, BorrowedBytes, ScopedCall, *mut c_void) -> Status;
/// Submits one encoded record; returns a submission code.
pub type Submit = unsafe extern "C" fn(*mut c_void, BorrowedBytes) -> u32;
/// Sends one encoded request and returns its encoded reply.
pub type Request = unsafe extern "C" fn(*mut c_void, BorrowedBytes) -> crate::Reply;
/// Sends one encoded update.
pub type Update = unsafe extern "C" fn(*mut c_void, BorrowedBytes) -> Status;

/// The Host's telemetry table, borrowed by the plugin.
///
/// The plugin retains `context` before the borrowing call returns. Only the
/// host dereferences it; callbacks may run concurrently until the last release.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct HostTelemetry {
    /// The table's version header.
    pub header: Header,
    /// The telemetry the Host accepts, as capability bits.
    pub capabilities: u32,
    /// Host-owned state passed to every callback.
    pub context: *mut c_void,
    /// Adds a reference to `context`, for a copy kept after the call.
    pub retain: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Releases a reference taken with `retain`.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Submits a completed span; required with [`SPANS`].
    pub submit_span: Option<Submit>,
    /// Submits a log record; required with [`LOGS`].
    pub submit_log: Option<Submit>,
    /// Registers a metric and returns its handle; required with [`METRICS`].
    pub register_metric: Option<Request>,
    /// Records a metric update; required with [`METRICS`].
    pub update_metric: Option<Update>,
    /// Returns the Host's sampling decision for a new root span; required with
    /// [`SPANS`].
    pub sample_root: Option<Request>,
}

/// Capability bit: handled-time timing carriers ([`HostTiming`]).
pub const HANDLED_TIMING: u32 = 16;

/// A Host-issued timing lease; never a pointer.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TimingToken {
    /// The issuing owner's identity.
    pub owner: [u8; 16],
    /// The lease number within the owner.
    pub lease: u64,
}

/// Acquires a distinct lease for a timing token, written to the out token;
/// returns a status code.
pub type RetainTiming = unsafe extern "C" fn(*mut c_void, TimingToken, *mut TimingToken) -> u32;
/// Releases a timing lease; returns a status code.
pub type ReleaseTiming = unsafe extern "C" fn(*mut c_void, TimingToken) -> u32;

/// The Host's handled-time timing table.
///
/// The plugin retains callback context before storing it, and acquires a distinct
/// host lease for each imported carrier. Reply buffers retain output leases until
/// the host has imported the carrier or released the buffer.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct HostTiming {
    /// The table's version header.
    pub header: Header,
    /// Host-owned state passed to every callback.
    pub context: *mut c_void,
    /// Adds a reference to `context`, for a copy kept after the call.
    pub retain_context: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Releases a reference taken with `retain_context`.
    pub release_context: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Acquires a timing lease.
    pub acquire: Option<RetainTiming>,
    /// Releases a timing lease.
    pub release: Option<ReleaseTiming>,
}

/// Begins a component operation like [`Begin`], with a borrowed [`HostTiming`]
/// for the inputs' handled-time carriers.
pub type BeginTiming = unsafe extern "C" fn(
    *mut c_void,
    u32,
    BorrowedBytes,
    *const Transaction,
    *const HostTiming,
    *mut OperationHandle,
) -> Status;

/// Capability bit: query observations ([`HostQueryTelemetry`]).
pub const QUERY_OBSERVATIONS: u32 = 32;

/// A Host-issued query-observation identity, specific to one binding and
/// generation; never a pointer.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QueryToken {
    /// The issuing owner's identity.
    pub owner: [u8; 16],
    /// The lease number within the owner.
    pub lease: u64,
}

/// Invokes a [`ScopedCall`] inside the observation scope of a query token.
pub type QueryScope =
    unsafe extern "C" fn(*mut c_void, QueryToken, ScopedCall, *mut c_void) -> Status;
/// Finishes the observation of a query token with an encoded outcome.
pub type QueryFinish = unsafe extern "C" fn(*mut c_void, QueryToken, BorrowedBytes) -> Status;
/// Reports whether a factory produces query observations.
///
/// Pure inspection of an existing factory handle's borrowed state; writes 0
/// or 1.
pub type SupportsQueryFactory = unsafe extern "C" fn(*mut c_void, *mut u32) -> Status;
/// Invokes a [`ScopedCall`] with the plugin's telemetry and query-observation
/// scopes entered.
pub type WithQueryScope = unsafe extern "C" fn(
    *const HostTelemetry,
    *const HostQueryTelemetry,
    BorrowedBytes,
    ScopedCall,
    *mut c_void,
) -> Status;

/// The Host's query-observation table.
///
/// `in_scope` must invoke its callback synchronously,
/// exactly once, and must never retain the callback or its borrowed state.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct HostQueryTelemetry {
    /// The table's version header.
    pub header: Header,
    /// Host-owned state passed to every callback.
    pub context: *mut c_void,
    /// Adds a reference to `context`, for a copy kept after the call.
    pub retain: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Releases a reference taken with `retain`.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Begins a query observation and returns its token.
    pub begin: Option<Request>,
    /// Runs a callback inside a token's observation scope.
    pub in_scope: Option<QueryScope>,
    /// Finishes a token's observation.
    pub finish: Option<QueryFinish>,
    /// Records an observation event.
    pub event: Option<Update>,
}

/// The plugin's telemetry table: execution-context operations, the shared
/// telemetry scope, handled-time timing and query observation.
/// `capabilities` lists the telemetry the plugin produces (`ALL`,
/// `HANDLED_TIMING` and `QUERY_OBSERVATIONS`); every callback is required.
/// `with_scope` is synchronous and may not retain its call; it invokes
/// service-aware constructors while the plugin-local telemetry scope is
/// entered.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PluginTelemetry {
    /// The table's version header.
    pub header: Header,
    /// The telemetry the plugin produces, as capability bits.
    pub capabilities: u32,
    /// Begins a component operation with execution contexts.
    pub begin: Option<Begin>,
    /// Begins a delivery-reaction operation with execution contexts.
    pub begin_delivery_reaction: Option<Begin>,
    /// Runs a callback inside the plugin-local telemetry scope.
    pub with_scope: Option<WithScope>,
    /// Begins a component operation with handled-time timing.
    pub begin_timing: Option<BeginTiming>,
    /// Reports whether a factory produces query observations.
    pub supports_query_factory: Option<SupportsQueryFactory>,
    /// Runs a callback inside the telemetry and query-observation scopes.
    pub with_query_scope: Option<WithQueryScope>,
}

impl crate::Extension for PluginTelemetry {
    const NAME: &'static str = "telemetry";
    fn is_well_formed(&self) -> bool {
        self.capabilities & !(ALL | HANDLED_TIMING | QUERY_OBSERVATIONS) == 0
            && self.capabilities & CONTEXT != 0
            && self.begin.is_some()
            && self.begin_delivery_reaction.is_some()
            && self.with_scope.is_some()
            && self.begin_timing.is_some()
            && self.supports_query_factory.is_some()
            && self.with_query_scope.is_some()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn telemetry_table_layouts() {
        use std::mem::size_of;
        let pointer = size_of::<usize>();
        assert_eq!(size_of::<super::PluginTelemetry>(), 24 + 6 * pointer);
        assert_eq!(size_of::<super::HostTelemetry>(), 24 + 8 * pointer);
        assert_eq!(size_of::<super::HostTiming>(), 16 + 5 * pointer);
        assert_eq!(size_of::<super::HostQueryTelemetry>(), 16 + 7 * pointer);
        assert_eq!(size_of::<crate::ComponentVtable>(), 16 + 5 * pointer);
        assert_eq!(size_of::<crate::FactoryVtable>(), 16 + 4 * pointer);
        assert_eq!(size_of::<crate::OperationVtable>(), 16 + 3 * pointer);
        assert_eq!(crate::ABI_VERSION, "0.1.0");
        assert_eq!(crate::WIRE_VERSION, 1);
    }
}
