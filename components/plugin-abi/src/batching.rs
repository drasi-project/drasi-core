// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Reaction batching: the Host collects a reaction's inputs into batches under
//! the reaction's declared policy. Call `policy` only at a serialized
//! component-operation boundary.

use crate::{Header, Reply};
use std::ffi::c_void;

/// The reaction-batching extension table.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginBatching {
    /// The table's version header.
    pub header: Header,
    /// Returns the batching policy of a component (its borrowed
    /// `ComponentHandle.state`) as bounded MessagePack
    /// `Option<ReactionBatching>`.
    pub policy: Option<unsafe extern "C" fn(*mut c_void) -> Reply>,
}

impl crate::Extension for PluginBatching {
    const NAME: &'static str = "batching";
    fn is_well_formed(&self) -> bool {
        self.policy.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    #[test]
    fn extension_preserves_frozen_base_tables() {
        let pointer = size_of::<usize>();
        assert_eq!(size_of::<PluginBatching>(), 16 + pointer);
        assert_eq!(size_of::<crate::ComponentVtable>(), 16 + 5 * pointer);
        assert_eq!(crate::ABI_VERSION, "0.1.0");
        assert_eq!(crate::WIRE_VERSION, 1);
    }
}
