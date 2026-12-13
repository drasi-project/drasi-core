// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Host-owned delivery progress of a delivery reaction. The plugin handles operations, but
//! cannot advance progress, commit the host transaction or acknowledge transport.
//! Each batch crosses once; subsequent requests contain generation/index/identity.

use super::*;

/// Transfers one batch of inputs to the reaction.
pub const BEGIN_BATCH: u32 = 1;
/// Handles one item of a transferred batch, named by generation, index and
/// identity.
pub const HANDLE: u32 = 2;
/// The largest encoded `HANDLE` request, in bytes.
pub const MAX_CONTROL_BYTES: usize = 4096;

/// The delivery-reaction extension table.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginDeliveryReaction {
    /// The table's version header.
    pub header: Header,
    /// Returns the reaction's delivery declaration as bounded MessagePack.
    pub inspect: Option<unsafe extern "C" fn(*mut c_void) -> Reply>,
    /// Begins a [`BEGIN_BATCH`] or [`HANDLE`] operation, with a borrowed
    /// transaction for a transactional reaction's `HANDLE`; on success the out
    /// handle owns the operation.
    pub begin: Option<
        unsafe extern "C" fn(
            *mut c_void,
            u32,
            BorrowedBytes,
            *const Transaction,
            *mut OperationHandle,
        ) -> Status,
    >,
    /// Ends a transferred batch, revoking only that batch.
    ///
    /// Returns BUSY while an operation is active.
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
