// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Read-only snapshots of graph outputs (a source, continuous model or query
//! output port). The host provides the capability to a component; each reader
//! owns its cancellation and release independently. No catalogue, graph control
//! or Rust object crosses this ABI: requests and replies are bounded
//! MessagePack records.

use crate::*;

/// The largest accepted open request, in bytes.
pub const MAX_OPEN_BYTES: usize = 4096;

/// The Host's output-snapshot service table.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct OutputSnapshots {
    /// The table's version header.
    pub header: Header,
    /// Host-owned state passed to every callback.
    pub context: *mut c_void,
    /// Adds a reference to `context`, for a copy kept after the call.
    pub retain: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Releases a reference taken with `retain`.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Opens a snapshot reader.
    ///
    /// Validates a bounded MessagePack open request naming one output endpoint
    /// (component and port) and allocates a bounded reader. Opening a reader
    /// performs no I/O; PREPARE captures its snapshot.
    pub open: Option<
        unsafe extern "C" fn(*mut c_void, BorrowedBytes, *mut OutputSnapshotHandle) -> Status,
    >,
}

/// A Host-owned snapshot reader: opaque state and its
/// [`OutputSnapshotVtable`].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct OutputSnapshotHandle {
    /// Host-owned state, passed to every function of `vtable`.
    pub state: *mut c_void,
    /// The Host's functions for `state`.
    pub vtable: *const OutputSnapshotVtable,
}
impl OutputSnapshotHandle {
    /// Returns a null handle, the value an out parameter holds until a call
    /// succeeds.
    pub const fn null() -> Self {
        Self {
            state: std::ptr::null_mut(),
            vtable: std::ptr::null(),
        }
    }
}

/// The functions of an [`OutputSnapshotHandle`].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct OutputSnapshotVtable {
    /// The table's version header.
    pub header: Header,
    /// Cancels pending operations and releases this reader's ownership.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Begins a reader [`operation`]; on success the out handle owns the
    /// operation.
    pub request: Option<unsafe extern "C" fn(*mut c_void, u32, *mut OperationHandle) -> Status>,
}

/// Request codes of [`OutputSnapshotVtable::request`].
pub mod operation {
    /// Captures the reader's snapshot.
    pub const PREPARE: u32 = 1;
    /// Returns the next bounded page of the captured snapshot.
    pub const NEXT: u32 = 2;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_extension_does_not_change_base_layouts() {
        let pointer = size_of::<usize>();
        assert_eq!(size_of::<OutputSnapshots>(), 16 + 4 * pointer);
        assert_eq!(size_of::<OutputSnapshotHandle>(), 2 * pointer);
        assert_eq!(size_of::<OutputSnapshotVtable>(), 16 + 2 * pointer);
        assert_eq!(size_of::<ComponentVtable>(), 16 + 5 * pointer);
        assert_eq!(ABI_VERSION, "0.1.0");
        assert_eq!(WIRE_VERSION, 1);
    }
}
