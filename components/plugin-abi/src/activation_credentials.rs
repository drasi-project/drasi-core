// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Optional activation-credentials protocol. Base tables and the current wire version are
//! unchanged. A supporting factory accepts the versioned creation envelope on
//! its existing create callbacks, and bound instances accept credential payloads
//! only on their normal, owned START operation and on an erasing DISPOSE (an
//! erase may have to reach the external system without any start in this
//! process). No credential-fetch RPC exists.
//!
//! All payloads are bounded named MessagePack. A bound creation is
//! `{activation_credentials_version: 1, request: <base CreateRequest>}`; the
//! ordinary request and immutable configuration are not modified. This envelope
//! also applies to source/bootstrap coordinator creation when identity-bound.
//! Bound START and bound DISPOSE with `intent: Erase` carry `credentials` in
//! their lifecycle context, one of
//! `{kind: "usernamePassword", username, password}`,
//! `{kind: "token", username, token, expiresAtMs?}` or
//! `{kind: "certificate", certPem, keyPem, username?}` (the credentials of
//! [`crate::identity`]). Unknown fields and kinds are rejected. Any other
//! context, and every context of an unbound instance, must not carry
//! credentials. A component that also declares on-demand credentials can
//! request fresh ones during the activation through
//! [`crate::identity::HostCredentialsV1`].

use crate::{BorrowedBytes, Header, Reply};
use std::ffi::c_void;

pub const VERSION: u32 = 1;
pub use crate::identity::{MAX_CREDENTIAL_FIELD_BYTES, MAX_CREDENTIAL_PAYLOAD_BYTES};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginActivationCredentialsV1 {
    pub header: Header,
    pub version: u32,
    pub reserved: u32,
    /// Given FactoryHandle.state and the base CreateRequest, purely inspects the
    /// configured endpoint, returning `{hostname: string, port: u16}`. Inspection
    /// must permit omitted literal auth because the Host binds an actual provider.
    /// Neither callback may acquire credentials.
    pub context: Option<unsafe extern "C" fn(*mut c_void, BorrowedBytes) -> Reply>,
}

impl crate::Extension for PluginActivationCredentialsV1 {
    const NAME: &'static str = "activation-credentials";
    fn is_well_formed(&self) -> bool {
        self.version == VERSION && self.reserved == 0 && self.context.is_some()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn activation_credentials_preserves_frozen_base_layouts_and_wire() {
        use std::mem::size_of;
        assert_eq!(
            size_of::<super::PluginActivationCredentialsV1>(),
            24 + size_of::<usize>()
        );
        assert_eq!(
            size_of::<crate::ComponentVtable>(),
            16 + 5 * size_of::<usize>()
        );
        assert_eq!(
            size_of::<crate::FactoryVtable>(),
            16 + 4 * size_of::<usize>()
        );
        assert_eq!(crate::ABI_VERSION, "0.1.0");
        assert_eq!(crate::WIRE_VERSION, 1);
    }
}
