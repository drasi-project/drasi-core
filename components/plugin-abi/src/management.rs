// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Per-component management: assessment and application of a proposed
//! configuration change, separate from the lifecycle operations.
//!
//! `assess` is synchronous and side-effect free. It takes the component's busy
//! slot, so it fails BUSY while another data or lifecycle operation is active.
//! Input is a JSON UpdateRequest; success returns a JSON Assessment, each bounded
//! by MAX_METADATA_BYTES. A component without instance management fails
//! UNSUPPORTED; the host then uses the factory planner.
//!
//! `apply` begins an operation on the ordinary operation transport. Input is a
//! bounded named MessagePack ApplyRequest. It is valid only at the accepted Pause
//! or Stop boundary; Replace is executed by the host through DISPOSE and factory
//! construction. A failed apply reports `{"apply": "refused" | "failed" |
//! "damaged", "nowRequires"?: boundary}` in its Failure data.

use crate::*;

/// The per-component management extension table.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginManagement {
    /// The table's version header.
    pub header: Header,
    /// Assesses a proposed change, given a `ComponentHandle.state` from this
    /// library and a JSON UpdateRequest.
    pub assess: Option<unsafe extern "C" fn(*mut c_void, BorrowedBytes) -> Reply>,
    /// Begins applying an accepted change, given a `ComponentHandle.state`
    /// from this library and a MessagePack ApplyRequest.
    ///
    /// On success `out` owns one operation handle; on failure it stays null.
    pub apply:
        Option<unsafe extern "C" fn(*mut c_void, BorrowedBytes, *mut OperationHandle) -> Status>,
}

impl crate::Extension for PluginManagement {
    const NAME: &'static str = "management";
    fn is_well_formed(&self) -> bool {
        self.assess.is_some() && self.apply.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn management_is_an_extension_of_the_base_abi() {
        let pointer = size_of::<usize>();
        assert_eq!(size_of::<PluginManagement>(), 16 + 2 * pointer);
        assert_eq!(size_of::<ComponentVtable>(), 16 + 5 * pointer);
        assert_eq!(ABI_VERSION, "0.1.0");
        assert_eq!(WIRE_VERSION, 1);
    }
}
