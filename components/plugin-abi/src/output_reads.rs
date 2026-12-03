// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Per-output snapshot and replay reads. A component declares exactly the
//! output ports for which it registered a provider; there is no capability flag
//! and no default no-op callback. Providers are opened once per declared
//! (port, capability), at construction, and are read independently of the
//! component's data/lifecycle operation slot. No Rust trait, `Arc`, `Bytes` or
//! borrowed pointer crosses this interface.

use crate::*;

/// The largest encoded reply or transfer page, in bytes.
///
/// A transfer does not limit the complete snapshot or history, but every
/// individual record or envelope must fit.
pub const MAX_READ_BYTES: usize = 16 * 1024 * 1024;
/// The largest encoded request (a replay cursor), in bytes.
pub const MAX_REQUEST_BYTES: usize = 16 * 1024;
/// The most records in a single-message snapshot; a paged transfer may hold
/// more.
pub const MAX_SNAPSHOT_RECORDS: usize = 16 * 1024;
/// The most envelopes in a single-message replay; a paged transfer may hold
/// more.
pub const MAX_REPLAY_ENVELOPES: usize = 1024;
/// The most reads in flight across one component's providers; excess reads
/// report BUSY.
pub const MAX_CONCURRENT_READS: usize = 16;
/// The most open transfers across one component's providers.
pub const MAX_TRANSFERS: usize = 16;
/// The preferred page size, in bytes; a larger item occupies its own page.
pub const TARGET_PAGE_BYTES: usize = 1024 * 1024;
/// The most items in one transfer page.
pub const MAX_PAGE_ITEMS: usize = 1024;
const _: () = assert!(MAX_READ_BYTES < MAX_MESSAGE_BYTES);

/// The output-reads extension table.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginOutputReads {
    /// The table's version header.
    pub header: Header,
    /// Opens one provider handle on a component created by the base factory.
    ///
    /// The bytes are a UTF-8 output port id; `capability` is a `capability` value. The
    /// port/capability must be declared in factory metadata and registered by the
    /// constructed component. Opening performs no I/O.
    pub open: Option<
        unsafe extern "C" fn(*mut c_void, BorrowedBytes, u32, *mut OutputReadHandle) -> Status,
    >,
}

impl crate::Extension for PluginOutputReads {
    const NAME: &'static str = "output reads";
    fn is_well_formed(&self) -> bool {
        self.open.is_some()
    }
}

/// A producer-owned output-read provider or transfer: opaque state and its
/// [`OutputReadVtable`].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct OutputReadHandle {
    /// Producer-owned state, passed to every function of `vtable`.
    pub state: *mut c_void,
    /// The producer's functions for `state`.
    pub vtable: *const OutputReadVtable,
}
impl OutputReadHandle {
    /// Returns a null handle, the value an out parameter holds until a call
    /// succeeds.
    pub const fn null() -> Self {
        Self {
            state: std::ptr::null_mut(),
            vtable: std::ptr::null(),
        }
    }
}

/// The functions of an [`OutputReadHandle`].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct OutputReadVtable {
    /// The table's version header.
    pub header: Header,
    /// Cancels this handle's pending operations and releases its ownership. The
    /// owning component's cleanup does not release it; the holder must.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Begins a read [`operation`]; on success the out handle owns the
    /// operation.
    ///
    /// Borrowed input is copied before returning. The operation's reply is
    /// bounded MessagePack, owned by the producer until released. Provider
    /// results, including typed provider errors, are in the reply; a nonzero
    /// status describes lifecycle or transport failure.
    pub request: Option<
        unsafe extern "C" fn(*mut c_void, u32, BorrowedBytes, *mut OperationHandle) -> Status,
    >,
    /// Opens an independently owned, activation-fenced transfer for SNAPSHOT,
    /// REPLAY_AFTER, QUERY_SNAPSHOT, QUERY_REPLAY or QUERY_VIEW. Opening performs
    /// no provider I/O. Its handle accepts transfer_operation requests and must
    /// be released, including when initialization fails or is cancelled.
    /// Only transfer handles omit this function.
    pub transfer: Option<
        unsafe extern "C" fn(*mut c_void, u32, BorrowedBytes, *mut OutputReadHandle) -> Status,
    >,
}

/// Request codes of a transfer handle.
pub mod transfer_operation {
    /// Captures one coherent provider result and returns its metadata; empty
    /// input.
    pub const START: u32 = 1;
    /// Returns the next bounded page; empty input. Pages are numbered from one.
    /// A transfer accepts one request at a time and cannot be restarted.
    pub const NEXT: u32 = 2;
}

/// Read capabilities a provider is opened for.
pub mod capability {
    /// Snapshots of the output's current state.
    pub const SNAPSHOT: u32 = 1;
    /// Replay of retained output history after a cursor.
    pub const REPLAY: u32 = 2;
    /// Query result snapshots, history and views.
    pub const QUERY: u32 = 3;
    /// Projection of input batches into the output schema.
    pub const PROJECTION: u32 = 4;
}

/// Request codes of [`OutputReadVtable::request`].
pub mod operation {
    /// Snapshot handle: the output's current snapshot; empty input.
    pub const SNAPSHOT: u32 = 1;
    /// Replay handle: the committed head of the history; empty input.
    pub const COMMITTED_HEAD: u32 = 2;
    /// Replay handle: history after a position; input is an encoded cursor.
    pub const REPLAY_AFTER: u32 = 3;
    /// Query handle; a snapshot of the current results; empty input.
    pub const QUERY_SNAPSHOT: u32 = 4;
    /// Query handle; the committed head of the result history; empty input.
    pub const QUERY_HEAD: u32 = 5;
    /// Query handle; result history after an encoded cursor.
    pub const QUERY_REPLAY: u32 = 6;
    /// Query handle: one coherent snapshot and retained-history suffix; empty
    /// input.
    pub const QUERY_VIEW: u32 = 7;
    /// Query handle: metadata-only output gauges; requires query
    /// observations.
    pub const QUERY_OBSERVATION: u32 = 8;
    /// Query handle: a metadata-only recovery observation of active or
    /// retained state.
    pub const QUERY_RECOVERY_OBSERVATION: u32 = 9;
    /// Query handle: coherent recovery rows and history, transferred through
    /// query-view pages.
    pub const QUERY_RECOVERY_VIEW: u32 = 10;
    /// Projection handle: projects a bounded binary envelope in the selected
    /// input schema; the reply is an additions envelope in the output schema.
    pub const PROJECT_BATCH: u32 = 11;
}

/// Status codes specific to output reads.
pub mod status {
    /// The component has not completed START, or has stopped, but is still
    /// current.
    ///
    /// A later activation permits new reads; it never revives an earlier read.
    pub const NOT_ACTIVE: u32 = 0x2001;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_read_extension_preserves_base_layouts() {
        let pointer = size_of::<usize>();
        assert_eq!(size_of::<PluginOutputReads>(), 16 + pointer);
        assert_eq!(size_of::<OutputReadHandle>(), 2 * pointer);
        assert_eq!(size_of::<OutputReadVtable>(), 16 + 3 * pointer);
        assert_eq!(size_of::<ComponentVtable>(), 16 + 5 * pointer);
        assert_eq!(size_of::<OperationVtable>(), 16 + 3 * pointer);
        assert_eq!(ABI_VERSION, "0.1.0");
        assert_eq!(WIRE_VERSION, 1);
    }
}
