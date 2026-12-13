// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The inventory of external state a kind owns, for orphan pruning: state a
//! component keeps outside the Host (a replication slot, journal tables,
//! cursor rows, a mapping file), keyed by its component ID, that its erasing
//! DISPOSE removes. The Host reaches the state with the settings of a live
//! component of the kind, because only those reach the external system.
//!
//! Both callbacks take a FactoryHandle.state and block until the plugin's
//! I/O completes; the Host calls them off its asynchronous workers. Inputs
//! are bounded named MessagePack: `list` takes `{create: <CreateRequest of
//! the live component>, query: {live: [id], candidates: [id]}}` and returns
//! `[{key, owner?}]`, the orphaned entries the settings reach; `erase` takes
//! `{create, entry: {key, owner?}}`, erases one entry and returns nothing.
//! A factory without an inventory fails both with UNSUPPORTED.

use crate::{BorrowedBytes, Header, Reply};
use std::ffi::c_void;

/// The owned-state inventory extension table.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginOwnedState {
    /// The table's version header.
    pub header: Header,
    /// Lists the orphaned entries the live component's settings reach.
    pub list: Option<unsafe extern "C" fn(*mut c_void, BorrowedBytes) -> Reply>,
    /// Erases one entry `list` returned.
    pub erase: Option<unsafe extern "C" fn(*mut c_void, BorrowedBytes) -> Reply>,
}

impl crate::Extension for PluginOwnedState {
    const NAME: &'static str = "owned state";
    fn is_well_formed(&self) -> bool {
        self.list.is_some() && self.erase.is_some()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn owned_state_is_an_extension_of_the_base_abi() {
        use std::mem::size_of;
        assert_eq!(
            size_of::<super::PluginOwnedState>(),
            16 + 2 * size_of::<usize>()
        );
        assert_eq!(
            size_of::<crate::FactoryVtable>(),
            16 + 3 * size_of::<usize>()
        );
    }
}
