// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Per-output coherent snapshot plus bounded live tail. It is separate
//! from `output_reads` only because a lease has its own handle: it exists as soon
//! as it is requested, serves any number of independent, cancellable `next`
//! operations and is released exactly once by its holder, which synchronously
//! ends the producer's retention obligation. Messages reuse the output-read wire
//! records and bounds. No Rust trait, `Arc`, `Bytes` or borrowed pointer crosses
//! this interface, and the extension does not claim crash durability or a
//! generic follow coordinator.

use crate::*;

/// The most leases that may exist at once across one component's providers.
pub const MAX_LEASES: usize = 16;
/// The largest encoded `begin` limits or `next` request, in bytes.
pub const MAX_REQUEST_BYTES: usize = 1024;

/// The output-follow extension table.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginOutputFollow {
    /// The table's version header.
    pub header: Header,
    /// Opens a provider handle for a declared output port of a component created
    /// by the base factory. The port must be declared in factory metadata
    /// (`output_follows`) and registered by the constructed component. Opening
    /// performs no I/O.
    pub open: Option<
        unsafe extern "C" fn(*mut c_void, BorrowedBytes, *mut OutputFollowProviderHandle) -> Status,
    >,
}

impl crate::Extension for PluginOutputFollow {
    const NAME: &'static str = "output follow";
    fn is_well_formed(&self) -> bool {
        self.open.is_some()
    }
}

/// A producer-owned follow provider for one output port: opaque state and its
/// [`OutputFollowProviderVtable`].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct OutputFollowProviderHandle {
    /// Producer-owned state, passed to every function of `vtable`.
    pub state: *mut c_void,
    /// The producer's functions for `state`.
    pub vtable: *const OutputFollowProviderVtable,
}
impl OutputFollowProviderHandle {
    /// Returns a null handle, the value an out parameter holds until a call
    /// succeeds.
    pub const fn null() -> Self {
        Self {
            state: std::ptr::null_mut(),
            vtable: std::ptr::null(),
        }
    }
}

/// The functions of an [`OutputFollowProviderHandle`].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct OutputFollowProviderVtable {
    /// The table's version header.
    pub header: Header,
    /// Releases this handle. Leases already opened through it stay valid until
    /// their own release or retirement.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Opens a lease, starting with a coherent snapshot of the output.
    ///
    /// Borrowed limits are copied before returning. On success both out values
    /// are written: a lease handle that exists immediately, and the operation
    /// that opens it. The reply is Snapshot WireReadMetadata; snapshot_page then
    /// transfers that captured snapshot in bounded pages. The lease serves no
    /// `next` until its snapshot is complete. Releasing the lease cancels its
    /// pending open and pages. On failure neither out value is written.
    pub begin: Option<
        unsafe extern "C" fn(
            *mut c_void,
            BorrowedBytes,
            *mut OutputFollowLeaseHandle,
            *mut OperationHandle,
        ) -> Status,
    >,
}

/// A producer-owned follow lease: opaque state and its
/// [`OutputFollowLeaseVtable`].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct OutputFollowLeaseHandle {
    /// Producer-owned state, passed to every function of `vtable`.
    pub state: *mut c_void,
    /// The producer's functions for `state`.
    pub vtable: *const OutputFollowLeaseVtable,
}
impl OutputFollowLeaseHandle {
    /// Returns a null handle, the value an out parameter holds until a call
    /// succeeds.
    pub const fn null() -> Self {
        Self {
            state: std::ptr::null_mut(),
            vtable: std::ptr::null(),
        }
    }
}

/// The functions of an [`OutputFollowLeaseHandle`].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct OutputFollowLeaseVtable {
    /// The table's version header.
    pub header: Header,
    /// Synchronously ends the lease: its retention is released and every pending
    /// operation is cancelled or fails closed. Exactly once, on any thread.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Starts one `next` operation. Input is an encoded acknowledgement of the
    /// last item the holder observed; an unacknowledged item is retained and
    /// resent, so cancelling an operation that raced completion never loses it.
    /// A lease allows one active `next`; another reports BUSY.
    pub next:
        Option<unsafe extern "C" fn(*mut c_void, BorrowedBytes, *mut OperationHandle) -> Status>,
    /// Begins the transfer of the next WireReadPage of the initial snapshot.
    ///
    /// Pages are one-pass; a holder abandoning initialization releases the
    /// lease rather than skipping pages.
    pub snapshot_page: Option<unsafe extern "C" fn(*mut c_void, *mut OperationHandle) -> Status>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follow_extension_preserves_base_and_read_layouts() {
        let pointer = size_of::<usize>();
        assert_eq!(size_of::<PluginOutputFollow>(), 16 + pointer);
        assert_eq!(size_of::<OutputFollowProviderHandle>(), 2 * pointer);
        assert_eq!(size_of::<OutputFollowProviderVtable>(), 16 + 2 * pointer);
        assert_eq!(size_of::<OutputFollowLeaseHandle>(), 2 * pointer);
        assert_eq!(size_of::<OutputFollowLeaseVtable>(), 16 + 3 * pointer);
        assert_eq!(
            size_of::<crate::output_reads::PluginOutputReads>(),
            16 + pointer
        );
        assert_eq!(size_of::<ComponentVtable>(), 16 + 5 * pointer);
        assert_eq!(ABI_VERSION, "0.1.0");
        assert_eq!(WIRE_VERSION, 1);
    }
}
