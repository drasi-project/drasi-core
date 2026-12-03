// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Optional provider factories: secret stores and identity providers. A
//! provider is a host resource, not a graph component; it has no lifecycle
//! hooks, ports or host services.
//!
//! `factories` returns the plugin's provider metadata (MessagePack). The
//! host validates a creation request with the pure `validate` and constructs
//! a provider with the configuration-only `create`. A provider handle runs
//! polled operations: an optional OPEN before any REQUEST, any number of
//! REQUESTs (concurrently, up to the factory's declared `maxConcurrency`;
//! beyond that `begin` fails BUSY) and a final CLOSE, after which every
//! `begin` fails CLOSED. OPEN and CLOSE are exclusive. The owner awaits CLOSE
//! (when OPEN ran) before `release`.
//!
//! Each category defines its own REQUEST payloads in its versioned module
//! ([`crate::secret_store`], [`crate::identity`]). Index providers are
//! in-process only and have no entry here.
//!
//! Failures use the base JSON failure form. Category failures carry
//! `data.reason`: `notFound`, `denied`, `invalid` or `unavailable`; only
//! `unavailable` is retryable. Messages never contain secret material.

use crate::{BorrowedBytes, Header, OperationHandle, Reply, Status};
use std::{ffi::c_void, ptr};

/// Upper bound of a MessagePack creation request (resolved configuration).
pub const MAX_CREATE_BYTES: usize = crate::MAX_METADATA_BYTES;

/// Provider categories that cross this extension.
pub mod category {
    /// Secret stores ([`crate::secret_store`]).
    pub const SECRET_STORE: u32 = 1;
    /// Identity providers ([`crate::identity`]).
    pub const IDENTITY: u32 = 2;
}

/// Operation codes of [`ProviderVtable::begin`].
pub mod operation {
    /// Optional asynchronous readiness (open files, connect, warm caches).
    /// Exactly once, before any REQUEST.
    pub const OPEN: u32 = 1;
    /// One category request. Concurrent up to the factory's declared
    /// concurrency; otherwise `begin` fails BUSY.
    pub const REQUEST: u32 = 2;
    /// Final asynchronous cleanup; afterwards every `begin` fails CLOSED.
    pub const CLOSE: u32 = 3;
}

/// Failure reasons a provider reports in `data.reason`.
pub mod reason {
    /// The requested item does not exist.
    pub const NOT_FOUND: &str = "notFound";
    /// The provider refused access.
    pub const DENIED: &str = "denied";
    /// The request was malformed or out of bounds.
    pub const INVALID: &str = "invalid";
    /// The backing system is unavailable; the only retryable reason.
    pub const UNAVAILABLE: &str = "unavailable";
}

/// The provider-factories extension table.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginProviders {
    /// The table's version header.
    pub header: Header,
    /// `PluginHandle.state` in; MessagePack provider factory metadata out,
    /// bounded by `MAX_METADATA_BYTES`.
    pub factories: Option<unsafe extern "C" fn(*mut c_void) -> Reply>,
    /// Pure: factory index and a MessagePack creation request in, empty
    /// success out. No I/O, clock or external state.
    pub validate: Option<unsafe extern "C" fn(*mut c_void, u32, BorrowedBytes) -> Status>,
    /// Configuration-only constructor: no I/O. On success `out` owns one
    /// provider handle; on failure it stays null.
    pub create: Option<
        unsafe extern "C" fn(*mut c_void, u32, BorrowedBytes, *mut ProviderHandle) -> Status,
    >,
}

impl crate::Extension for PluginProviders {
    const NAME: &'static str = "providers";
    fn is_well_formed(&self) -> bool {
        self.factories.is_some() && self.validate.is_some() && self.create.is_some()
    }
}

/// A producer-owned provider handle: opaque state and its [`ProviderVtable`].
#[repr(C)]
pub struct ProviderHandle {
    /// Producer-owned state, passed to every function of `vtable`.
    pub state: *mut c_void,
    /// The producer's functions for `state`.
    pub vtable: *const ProviderVtable,
}
impl ProviderHandle {
    /// Returns a null handle, the value an out parameter holds until a call
    /// succeeds.
    pub const fn null() -> Self {
        Self {
            state: ptr::null_mut(),
            vtable: ptr::null(),
        }
    }
}

/// The functions of a [`ProviderHandle`].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ProviderVtable {
    /// The table's version header.
    pub header: Header,
    /// Final reference release. The owner first awaits CLOSE if OPEN ran.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    /// OPEN, REQUEST or CLOSE with a bounded payload (copied before return);
    /// on success `out` owns the operation.
    pub begin: Option<
        unsafe extern "C" fn(*mut c_void, u32, BorrowedBytes, *mut OperationHandle) -> Status,
    >,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    #[test]
    fn provider_tables_have_frozen_layouts() {
        let p = size_of::<usize>();
        assert_eq!(size_of::<PluginProviders>(), 16 + 3 * p);
        assert_eq!(offset_of!(PluginProviders, factories), 16);
        assert_eq!(offset_of!(PluginProviders, create), 16 + 2 * p);
        assert_eq!(size_of::<ProviderHandle>(), 2 * p);
        assert_eq!(size_of::<ProviderVtable>(), 16 + 2 * p);
        assert_eq!(offset_of!(ProviderVtable, begin), 16 + p);
        Header::new::<ProviderVtable>()
            .validate::<ProviderVtable>()
            .unwrap();
        assert_eq!(crate::ABI_VERSION, "0.1.0");
    }

    #[test]
    fn provider_operation_codes_are_distinct() {
        use operation::*;
        assert_eq!(
            [OPEN, REQUEST, CLOSE]
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            3
        );
        assert_ne!(category::SECRET_STORE, category::IDENTITY);
    }
}
