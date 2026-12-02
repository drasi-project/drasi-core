// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Optional per-output snapshot and replay reads. A component declares exactly the
//! output ports for which it registered a provider; there is no capability flag
//! and no default no-op callback. Providers are opened once per declared
//! (port, capability), at construction, and are read independently of the
//! component's data/lifecycle operation slot. No Rust trait, `Arc`, `Bytes` or
//! borrowed pointer crosses this interface.

use crate::*;

pub const VERSION: u32 = 2;

/// One encoded reply or transfer page. Transfers do not impose this limit on
/// the complete snapshot/history, but every individual record/envelope must fit.
pub const MAX_READ_BYTES: usize = 16 * 1024 * 1024;
/// Encoded replay cursor request.
pub const MAX_REQUEST_BYTES: usize = 16 * 1024;
/// Records in a single-message snapshot, not the complete paged transfer.
pub const MAX_SNAPSHOT_RECORDS: usize = 16 * 1024;
/// Envelopes in a single-message replay, not the complete paged transfer.
pub const MAX_REPLAY_ENVELOPES: usize = 1024;
/// Reads in flight across one component's providers; excess reads report BUSY.
pub const MAX_CONCURRENT_READS: usize = 16;
/// Open transfers across one component's providers.
pub const MAX_TRANSFERS: usize = 16;
/// Preferred page size. A larger individual item may occupy its own page.
pub const TARGET_PAGE_BYTES: usize = 1024 * 1024;
pub const MAX_PAGE_ITEMS: usize = 1024;
const _: () = assert!(MAX_READ_BYTES < MAX_MESSAGE_BYTES);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginOutputReadsV2 {
    pub header: Header,
    pub version: u32,
    pub reserved: u32,
    /// Opens one provider handle on a component created by the base factory. The
    /// bytes are a UTF-8 output port id; `capability` is a `capability` value. The
    /// port/capability must be declared in factory metadata and registered by the
    /// constructed component. Opening performs no I/O.
    pub open: Option<
        unsafe extern "C" fn(*mut c_void, BorrowedBytes, u32, *mut OutputReadHandle) -> Status,
    >,
}

impl crate::Extension for PluginOutputReadsV2 {
    const NAME: &'static str = "output-reads";
    fn is_well_formed(&self) -> bool {
        self.version == VERSION && self.reserved == 0 && self.open.is_some()
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct OutputReadHandle {
    pub state: *mut c_void,
    pub vtable: *const OutputReadVtable,
}
impl OutputReadHandle {
    pub const fn null() -> Self {
        Self {
            state: std::ptr::null_mut(),
            vtable: std::ptr::null(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct OutputReadVtable {
    pub header: Header,
    /// Cancels this handle's pending operations and releases its ownership. The
    /// owning component's cleanup does not release it; the holder must.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Borrowed input is copied before returning. The operation's reply is
    /// bounded MessagePack, owned by the producer until released. Provider
    /// results, including typed provider errors, are in the reply; a nonzero
    /// status describes lifecycle or transport failure.
    pub request: Option<
        unsafe extern "C" fn(*mut c_void, u32, BorrowedBytes, *mut OperationHandle) -> Status,
    >,
    /// Open an independently owned, activation-fenced transfer for SNAPSHOT,
    /// REPLAY_AFTER, QUERY_SNAPSHOT, QUERY_REPLAY or QUERY_VIEW. Opening performs
    /// no provider I/O. Its handle accepts transfer_operation requests and must
    /// be released, including when initialization fails or is cancelled.
    /// Only transfer handles omit this function.
    pub transfer: Option<
        unsafe extern "C" fn(*mut c_void, u32, BorrowedBytes, *mut OutputReadHandle) -> Status,
    >,
}

pub mod transfer_operation {
    /// Capture one coherent provider result and return its metadata; empty input.
    pub const START: u32 = 1;
    /// Return the next bounded page; empty input. Pages are numbered from one.
    /// A transfer accepts one request at a time and cannot be restarted.
    pub const NEXT: u32 = 2;
}

pub mod capability {
    pub const SNAPSHOT: u32 = 1;
    pub const REPLAY: u32 = 2;
    pub const QUERY: u32 = 3;
    pub const PROJECTION: u32 = 4;
}

pub mod operation {
    /// Snapshot handle; empty input.
    pub const SNAPSHOT: u32 = 1;
    /// Replay handle; empty input.
    pub const COMMITTED_HEAD: u32 = 2;
    /// Replay handle; input is an encoded cursor.
    pub const REPLAY_AFTER: u32 = 3;
    pub const QUERY_SNAPSHOT: u32 = 4;
    pub const QUERY_HEAD: u32 = 5;
    pub const QUERY_REPLAY: u32 = 6;
    /// Query handle; one coherent snapshot and retained-history suffix; empty input.
    pub const QUERY_VIEW: u32 = 7;
    /// Metadata-only canonical output gauges; requires query_observations.
    pub const QUERY_OBSERVATION: u32 = 8;
    /// Metadata-only recovery observation; active or positively retained state.
    pub const QUERY_RECOVERY_OBSERVATION: u32 = 9;
    /// Coherent recovery rows/history, transferred through the query-view pages.
    pub const QUERY_RECOVERY_VIEW: u32 = 10;
    /// A bounded binary computation envelope in the selected input schema;
    /// replies with an ordinary additions envelope in the output schema.
    pub const PROJECT_BATCH: u32 = 11;
}

pub mod status {
    /// The component has not completed START, or stopped, but is still current. A
    /// later activation permits new reads; it never revives an earlier read.
    pub const NOT_ACTIVE: u32 = 0x2001;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_read_extension_preserves_base_layouts() {
        let pointer = size_of::<usize>();
        assert_eq!(size_of::<PluginOutputReadsV2>(), 24 + pointer);
        assert_eq!(size_of::<OutputReadHandle>(), 2 * pointer);
        assert_eq!(size_of::<OutputReadVtable>(), 16 + 3 * pointer);
        assert_eq!(size_of::<ComponentVtable>(), 16 + 5 * pointer);
        assert_eq!(size_of::<OperationVtable>(), 16 + 3 * pointer);
        assert_eq!(ABI_VERSION, "0.1.0");
        assert_eq!(WIRE_VERSION, 1);
    }
}
