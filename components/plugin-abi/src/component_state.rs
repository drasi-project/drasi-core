// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Host-owned durable key-value state of one constructed component, bound in
//! `ServiceBindings::state` when the factory declares the service.
//!
//! Requests carry MessagePack and complete as operations. `GET` takes a key
//! and answers `Result<Option<bytes>, StateFailure>`; `KEYS` takes nothing and
//! answers `Result<[key], StateFailure>`; `COMMIT` takes `[StateMutation]`
//! and answers `Result<(), StateFailure>`, applying every mutation or none.
//! Bounds and message shapes are `drasi_contracts::component::state`.
//! A source with durable admission keeps this state with its admission
//! journal, and an `ADMIT` request may carry state mutations that commit
//! with the admitted input. The Host erases the state on erasing disposal.

use crate::{BorrowedBytes, Header, OperationHandle, Status};
use std::ffi::c_void;

/// Reads the value of a key.
pub const GET: u32 = 1;
/// Lists the stored keys.
pub const KEYS: u32 = 2;
/// Applies a list of mutations atomically.
pub const COMMIT: u32 = 3;

/// The Host-owned state table of one component.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ComponentState {
    /// The table's version header.
    pub header: Header,
    /// Host-owned state passed to every callback.
    pub context: *mut c_void,
    /// Adds a reference to `context`, for a copy kept after the call.
    pub retain: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Releases a reference taken with `retain`.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Begins a state request (a code with its MessagePack input); on success
    /// `out` owns the operation.
    pub request: Option<
        unsafe extern "C" fn(*mut c_void, u32, BorrowedBytes, *mut OperationHandle) -> Status,
    >,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    #[test]
    fn component_state_service_has_a_frozen_layout() {
        assert_eq!(size_of::<ComponentState>(), 16 + 4 * size_of::<usize>());
        Header::new::<ComponentState>()
            .validate::<ComponentState>()
            .unwrap();
        assert_eq!(crate::ABI_VERSION, "0.1.0");
    }
}
