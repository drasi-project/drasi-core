// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Host-owned delivery progress of a delivery reaction. The plugin handles operations, but
//! cannot advance progress, commit the host transaction or acknowledge transport.
//! Each batch crosses once; subsequent requests contain generation/index/identity.

use super::*;

pub const BEGIN_BATCH: u32 = 1;
pub const HANDLE: u32 = 2;
pub const MAX_CONTROL_BYTES: usize = 4096;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginDeliveryReaction {
    pub header: Header,
    pub inspect: Option<unsafe extern "C" fn(*mut c_void) -> Reply>,
    pub begin: Option<
        unsafe extern "C" fn(
            *mut c_void,
            u32,
            BorrowedBytes,
            *const Transaction,
            *mut OperationHandle,
        ) -> Status,
    >,
    /// Revokes only the named batch. Returns BUSY while an operation is active.
    /// Dropping a batch does not acknowledge input.
    pub end_batch: Option<unsafe extern "C" fn(*mut c_void, u64) -> Status>,
}

impl crate::Extension for PluginDeliveryReaction {
    const NAME: &'static str = "delivery reaction";
    fn is_well_formed(&self) -> bool {
        self.inspect.is_some() && self.begin.is_some() && self.end_batch.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    #[test]
    fn delivery_reaction_extension_preserves_frozen_tables() {
        let pointer = size_of::<usize>();
        assert_eq!(size_of::<PluginDeliveryReaction>(), 16 + 3 * pointer);
        assert_eq!(size_of::<ComponentVtable>(), 16 + 5 * pointer);
        assert_eq!(size_of::<Transaction>(), 16 + 4 * pointer);
        assert_eq!(ABI_VERSION, "0.1.0");
        assert_eq!(WIRE_VERSION, 1);
    }
}
