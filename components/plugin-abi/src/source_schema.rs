// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Optional source data-schema inspection. No SQL or mutable database operation
//! is exposed, and reads do not take the component's processing operation slot.

use crate::*;

pub const VERSION: u32 = 1;
pub const MAX_SCHEMA_BYTES: usize = 1024 * 1024;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginSourceSchemaV1 {
    pub header: Header,
    pub version: u32,
    pub reserved: u32,
    /// Returns the instance's immutable support declaration as MessagePack.
    pub supported: Option<unsafe extern "C" fn(*mut c_void) -> Reply>,
    /// Returns bounded MessagePack Option<SourceSchema>. Lifecycle changes fence
    /// the result; unsupported and retired reads are explicit errors.
    pub begin: Option<unsafe extern "C" fn(*mut c_void, *mut OperationHandle) -> Status>,
}

impl crate::Extension for PluginSourceSchemaV1 {
    const NAME: &'static str = "source-schema";
    fn is_well_formed(&self) -> bool {
        self.version == VERSION
            && self.reserved == 0
            && self.supported.is_some()
            && self.begin.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_extension_preserves_base_layouts() {
        assert_eq!(
            size_of::<PluginSourceSchemaV1>(),
            24 + 2 * size_of::<usize>()
        );
        assert_eq!(size_of::<ComponentVtable>(), 16 + 5 * size_of::<usize>());
        assert_eq!(ABI_VERSION, "0.1.0");
        assert_eq!(WIRE_VERSION, 1);
    }
}
