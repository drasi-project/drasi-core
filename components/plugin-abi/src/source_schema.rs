// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Source data-schema inspection. No SQL or mutable database operation
//! is exposed, and reads do not take the component's processing operation slot.

use crate::*;

/// The largest encoded source schema, in bytes.
pub const MAX_SCHEMA_BYTES: usize = 1024 * 1024;

/// The source-schema extension table.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginSourceSchema {
    /// The table's version header.
    pub header: Header,
    /// Returns the instance's immutable support declaration as MessagePack,
    /// given its `ComponentHandle.state`.
    pub supported: Option<unsafe extern "C" fn(*mut c_void) -> Reply>,
    /// Begins a read of the source's data schema; the reply is bounded
    /// MessagePack `Option<SourceSchema>`.
    ///
    /// Lifecycle changes fence the result; unsupported and retired reads are
    /// explicit errors.
    pub begin: Option<unsafe extern "C" fn(*mut c_void, *mut OperationHandle) -> Status>,
}

impl crate::Extension for PluginSourceSchema {
    const NAME: &'static str = "source schema";
    fn is_well_formed(&self) -> bool {
        self.supported.is_some() && self.begin.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_extension_preserves_base_layouts() {
        assert_eq!(size_of::<PluginSourceSchema>(), 16 + 2 * size_of::<usize>());
        assert_eq!(size_of::<ComponentVtable>(), 16 + 5 * size_of::<usize>());
        assert_eq!(ABI_VERSION, "0.1.0");
        assert_eq!(WIRE_VERSION, 1);
    }
}
