// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Optional host-owned reaction collection. Base metadata and table layouts are
//! unchanged. Call policy only at a serialized component-operation boundary.

use crate::{Header, Reply};
use std::ffi::c_void;

pub const VERSION: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginBatchingV1 {
    pub header: Header,
    pub version: u32,
    pub reserved: u32,
    /// Bounded MessagePack Option<ReactionBatching> for a borrowed component handle.
    pub policy: Option<unsafe extern "C" fn(*mut c_void) -> Reply>,
}

impl crate::Extension for PluginBatchingV1 {
    const NAME: &'static str = "batching";
    fn is_well_formed(&self) -> bool {
        self.version == VERSION && self.reserved == 0 && self.policy.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    #[test]
    fn extension_preserves_frozen_base_tables() {
        let pointer = size_of::<usize>();
        assert_eq!(size_of::<PluginBatchingV1>(), 24 + pointer);
        assert_eq!(size_of::<crate::ComponentVtable>(), 16 + 5 * pointer);
        assert_eq!(crate::ABI_VERSION, "0.1.0");
        assert_eq!(crate::WIRE_VERSION, 1);
    }
}
