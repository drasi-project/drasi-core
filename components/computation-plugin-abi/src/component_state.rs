// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Host-owned durable key-value state of one constructed component, bound in
//! `ServiceBindingsV1::state` when the factory declares the service.
//!
//! Requests carry MessagePack and complete as operations. `GET` takes a key
//! and answers `Result<Option<bytes>, StateFailure>`; `KEYS` takes nothing and
//! answers `Result<[key], StateFailure>`; `COMMIT` takes `[StateMutation]`
//! and answers `Result<(), StateFailure>`, applying every mutation or none.
//! Bounds and message shapes are `drasi_computation_contracts::component_state`.
//! A source with durable admission keeps this state with its admission
//! journal, and an `ADMIT` request may carry state mutations that commit
//! with the admitted input. The Host erases the state on erasing disposal.

use crate::{BorrowedBytes, Header, OperationHandle, Status};
use std::ffi::c_void;

pub const GET: u32 = 1;
pub const KEYS: u32 = 2;
pub const COMMIT: u32 = 3;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ComponentStateV1 {
    pub header: Header,
    pub context: *mut c_void,
    pub retain: Option<unsafe extern "C" fn(*mut c_void)>,
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    /// On success `out` owns the operation.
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
        assert_eq!(size_of::<ComponentStateV1>(), 16 + 4 * size_of::<usize>());
        Header::new::<ComponentStateV1>()
            .validate::<ComponentStateV1>()
            .unwrap();
        assert_eq!(crate::ABI_VERSION, "0.1.0");
    }
}
