// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Internal source/bootstrap pairing. The source library owns the coordinator;
//! paired libraries obtain existing bootstrap handles, never SQL access.

use crate::*;

pub const VERSION: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginBootstrapCoordinationV1 {
    pub header: Header,
    pub version: u32,
    pub reserved: u32,
    pub bootstrap_factory: Option<unsafe extern "C" fn(*mut c_void, u32) -> Reply>,
    pub create: Option<
        unsafe extern "C" fn(
            *mut c_void,
            BorrowedBytes,
            *const BootstrapProgressV1,
            *mut BootstrapCoordinatorHandle,
        ) -> Status,
    >,
    pub create_bootstrap: Option<
        unsafe extern "C" fn(
            *mut c_void,
            u32,
            BorrowedBytes,
            *const SourceBootstrapV1,
            *mut bootstrap::BootstrapHandle,
        ) -> Status,
    >,
}

impl crate::Extension for PluginBootstrapCoordinationV1 {
    const NAME: &'static str = "bootstrap coordination";
    fn is_well_formed(&self) -> bool {
        self.version == VERSION
            && self.reserved == 0
            && self.bootstrap_factory.is_some()
            && self.create.is_some()
            && self.create_bootstrap.is_some()
    }
}

/// The source's single progress owner. The table is borrowed only during
/// construction.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BootstrapProgressV1 {
    pub header: Header,
    pub single: *const recovery::SourceProgressV1,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BootstrapCoordinatorHandle {
    pub state: *mut c_void,
    pub vtable: *const BootstrapCoordinatorVtable,
}

impl BootstrapCoordinatorHandle {
    pub const fn null() -> Self {
        Self {
            state: std::ptr::null_mut(),
            vtable: std::ptr::null(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BootstrapCoordinatorVtable {
    pub header: Header,
    pub retain: Option<unsafe extern "C" fn(*mut c_void)>,
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    pub describe: Option<unsafe extern "C" fn(*mut c_void) -> Reply>,
    /// Open one query's provider. The bytes are a MessagePack
    /// `SourceBootstrapOpen`: the query and its declared labels. The progress
    /// is the query's actual saved progress, borrowed for the call (retain it
    /// to keep it); a coordinator created with its source's port view serves
    /// each subscriber with this progress.
    pub open: Option<
        unsafe extern "C" fn(
            *mut c_void,
            BorrowedBytes,
            *const recovery::SourceProgressV1,
            *mut bootstrap::BootstrapHandle,
        ) -> Status,
    >,
    pub stop: Option<unsafe extern "C" fn(*mut c_void, *mut OperationHandle) -> Status>,
}

/// A host-validated pairing to exactly one query and actual progress owner.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SourceBootstrapV1 {
    pub header: Header,
    pub context: *mut c_void,
    pub retain: Option<unsafe extern "C" fn(*mut c_void)>,
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    pub describe: Option<unsafe extern "C" fn(*mut c_void) -> Reply>,
    pub open: Option<unsafe extern "C" fn(*mut c_void, *mut bootstrap::BootstrapHandle) -> Status>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coordinator_extension_preserves_existing_layouts() {
        let pointer = size_of::<usize>();
        assert_eq!(size_of::<PluginBootstrapCoordinationV1>(), 24 + 3 * pointer);
        assert_eq!(size_of::<BootstrapCoordinatorHandle>(), 2 * pointer);
        assert_eq!(size_of::<BootstrapProgressV1>(), 16 + pointer);
        assert_eq!(size_of::<BootstrapCoordinatorVtable>(), 16 + 5 * pointer);
        assert_eq!(size_of::<SourceBootstrapV1>(), 16 + 5 * pointer);
        assert_eq!(size_of::<ComponentVtable>(), 16 + 5 * pointer);
        assert_eq!(ABI_VERSION, "0.1.0");
    }
}
