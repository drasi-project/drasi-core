// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Internal source/bootstrap pairing. The source library owns the coordinator;
//! paired libraries obtain existing bootstrap handles, never SQL access.

use crate::*;

/// The source/bootstrap pairing extension table.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginBootstrapCoordination {
    /// The table's version header.
    pub header: Header,
    /// Returns, as a MessagePack bool, whether the bootstrap factory at an index
    /// is paired with a source coordinator.
    pub bootstrap_factory: Option<unsafe extern "C" fn(*mut c_void, u32) -> Reply>,
    /// Creates a source's bootstrap coordinator from a MessagePack creation request
    /// and its progress owner; on success the out handle owns the coordinator.
    pub create: Option<
        unsafe extern "C" fn(
            *mut c_void,
            BorrowedBytes,
            *const BootstrapProgress,
            *mut BootstrapCoordinatorHandle,
        ) -> Status,
    >,
    /// Creates a paired bootstrap provider from a factory index, a MessagePack
    /// creation request and a Host-validated [`SourceBootstrap`]; on success the
    /// out handle owns the provider.
    pub create_bootstrap: Option<
        unsafe extern "C" fn(
            *mut c_void,
            u32,
            BorrowedBytes,
            *const SourceBootstrap,
            *mut bootstrap::BootstrapHandle,
        ) -> Status,
    >,
}

impl crate::Extension for PluginBootstrapCoordination {
    const NAME: &'static str = "bootstrap coordination";
    fn is_well_formed(&self) -> bool {
        self.bootstrap_factory.is_some() && self.create.is_some() && self.create_bootstrap.is_some()
    }
}

/// The source's progress owner, given to coordinator creation.
///
/// The table is borrowed only during construction.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BootstrapProgress {
    /// The table's version header.
    pub header: Header,
    /// The source's progress owner.
    pub single: *const recovery::SourceProgress,
}

/// A producer-owned bootstrap coordinator: opaque state and its
/// [`BootstrapCoordinatorVtable`].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BootstrapCoordinatorHandle {
    /// Producer-owned state, passed to every function of `vtable`.
    pub state: *mut c_void,
    /// The producer's functions for `state`.
    pub vtable: *const BootstrapCoordinatorVtable,
}

impl BootstrapCoordinatorHandle {
    /// Returns a null handle, the value an out parameter holds until a call
    /// succeeds.
    pub const fn null() -> Self {
        Self {
            state: std::ptr::null_mut(),
            vtable: std::ptr::null(),
        }
    }
}

/// The functions of a [`BootstrapCoordinatorHandle`].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BootstrapCoordinatorVtable {
    /// The table's version header.
    pub header: Header,
    /// Adds a reference to the coordinator.
    pub retain: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Releases a reference to the coordinator.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Returns the coordinator's description as bounded MessagePack.
    pub describe: Option<unsafe extern "C" fn(*mut c_void) -> Reply>,
    /// Opens one query's provider. The bytes are a MessagePack
    /// `SourceBootstrapOpen`: the query and its declared labels. The progress
    /// is the query's actual saved progress, borrowed for the call (retain it
    /// to keep it); a coordinator created with its source's port view serves
    /// each subscriber with this progress.
    pub open: Option<
        unsafe extern "C" fn(
            *mut c_void,
            BorrowedBytes,
            *const recovery::SourceProgress,
            *mut bootstrap::BootstrapHandle,
        ) -> Status,
    >,
    /// Begins stopping the coordinator; on success the out handle owns the
    /// operation.
    pub stop: Option<unsafe extern "C" fn(*mut c_void, *mut OperationHandle) -> Status>,
}

/// A host-validated pairing to exactly one query and actual progress owner.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SourceBootstrap {
    /// The table's version header.
    pub header: Header,
    /// Host-owned state passed to every callback.
    pub context: *mut c_void,
    /// Adds a reference to `context`, for a copy kept after the call.
    pub retain: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Releases a reference taken with `retain`.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Returns the pairing's description as bounded MessagePack.
    pub describe: Option<unsafe extern "C" fn(*mut c_void) -> Reply>,
    /// Opens the paired provider through the source's coordinator; on success the
    /// out handle owns the provider.
    pub open: Option<unsafe extern "C" fn(*mut c_void, *mut bootstrap::BootstrapHandle) -> Status>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coordinator_extension_preserves_existing_layouts() {
        let pointer = size_of::<usize>();
        assert_eq!(size_of::<PluginBootstrapCoordination>(), 16 + 3 * pointer);
        assert_eq!(size_of::<BootstrapCoordinatorHandle>(), 2 * pointer);
        assert_eq!(size_of::<BootstrapProgress>(), 16 + pointer);
        assert_eq!(size_of::<BootstrapCoordinatorVtable>(), 16 + 5 * pointer);
        assert_eq!(size_of::<SourceBootstrap>(), 16 + 5 * pointer);
        assert_eq!(size_of::<ComponentVtable>(), 16 + 5 * pointer);
        assert_eq!(ABI_VERSION, "0.1.0");
    }
}
