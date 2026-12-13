// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Identity-provider protocol (category `providers::category::IDENTITY`) and
//! the Host-owned on-demand credential service bound to components.
//!
//! A provider REQUEST and a [`HostCredentials::request`] both carry a named
//! MessagePack credential request `{properties: {key: value}}` with at most
//! `MAX_PROPERTIES` entries. Keys are 1..=`MAX_PROPERTY_KEY_BYTES` bytes of
//! `[A-Za-z0-9._-]`; values are at most `MAX_PROPERTY_VALUE_BYTES` bytes
//! without control characters. A successful reply is named MessagePack
//! credentials, tagged by `kind`:
//! `{kind: "usernamePassword", username, password}`,
//! `{kind: "token", username, token, expiresAtMs?}` or
//! `{kind: "certificate", certPem, keyPem, username?}`. Every text field is at
//! most `MAX_CREDENTIAL_FIELD_BYTES`.

use crate::{BorrowedBytes, Header, OperationHandle, Status};
use std::ffi::c_void;

/// The version of the identity request protocol.
pub const PROTOCOL_VERSION: u32 = 1;
/// The most properties in one credential request.
pub const MAX_PROPERTIES: usize = 32;
/// The longest property key, in bytes.
pub const MAX_PROPERTY_KEY_BYTES: usize = 128;
/// The longest property value, in bytes.
pub const MAX_PROPERTY_VALUE_BYTES: usize = 4096;
/// The longest text field of returned credentials, in bytes.
pub const MAX_CREDENTIAL_FIELD_BYTES: usize = 64 * 1024;
/// Upper bound of encoded credentials: three fields and their framing.
pub const MAX_CREDENTIAL_PAYLOAD_BYTES: usize = 3 * MAX_CREDENTIAL_FIELD_BYTES + 1024;
/// Upper bound of an encoded credential request.
pub const MAX_REQUEST_BYTES: usize =
    MAX_PROPERTIES * (MAX_PROPERTY_KEY_BYTES + MAX_PROPERTY_VALUE_BYTES + 16) + 64;

/// Host-owned on-demand credentials for one constructed component.
///
/// Bound in [`ServiceBindings::credentials`](crate::services::ServiceBindings::credentials)
/// when the factory declares the service and the graph binds an identity
/// resource. Requests succeed only while the
/// component is activated (from START until STOP completes) or during an
/// erasing DISPOSE; otherwise they fail CLOSED. Requests are bounded,
/// concurrent up to a host limit (BUSY beyond it) and have a host deadline.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct HostCredentials {
    /// The table's version header.
    pub header: Header,
    /// Host-owned state passed to every callback.
    pub context: *mut c_void,
    /// Adds a reference to `context`, for a copy kept after the call.
    pub retain: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Releases a reference taken with `retain`.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Requests credentials: a MessagePack credential request in, MessagePack
    /// credentials in the READY reply. On success `out` owns the operation.
    pub request:
        Option<unsafe extern "C" fn(*mut c_void, BorrowedBytes, *mut OperationHandle) -> Status>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    #[test]
    fn credential_service_has_a_frozen_layout() {
        assert_eq!(size_of::<HostCredentials>(), 16 + 4 * size_of::<usize>());
        Header::new::<HostCredentials>()
            .validate::<HostCredentials>()
            .unwrap();
        assert_eq!(crate::ABI_VERSION, "0.1.0");
    }
}
