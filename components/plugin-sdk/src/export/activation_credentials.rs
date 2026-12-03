// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::abi::activation_credentials::*;

pub(super) static EXTENSION: PluginActivationCredentials = PluginActivationCredentials {
    header: Header::new::<PluginActivationCredentials>(),
    context: Some(context),
};

unsafe extern "C" fn context(state: *mut c_void, input: BorrowedBytes) -> Reply {
    transport::reply_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let state = unsafe { state_ref::<FactoryState>(state)? };
        let mut request: CreateRequest =
            // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
            // `borrowed_bytes` enforces the size bound.
            wire::decode(unsafe { transport::borrowed_bytes(input, abi::MAX_MESSAGE_BYTES)? })
                .map_err(|error| {
                    Failure::undecodable("invalid activation credential context request", &error)
                })?;
        request.activation_credentials_bound = true;
        validate_create_request(state, &request).map_err(Failure::from)?;
        let endpoint = state.plugin.definition.factories[state.index]
            .activation_credentials()
            .ok_or_else(|| {
                Failure::new(
                    abi::status::UNSUPPORTED,
                    "factory does not declare activation credentials",
                )
            })?
            .activation_credential_context(&request)
            .map_err(|error| {
                // The plugin's own error; values it quotes may come from the
                // configuration, so they are redacted.
                Failure::of_kind(
                    drasi_contracts::failure_kind(&error)
                        .unwrap_or(drasi_contracts::FailureKind::Configuration),
                    crate::transport::undecodable(
                        "invalid activation credential endpoint configuration",
                        &error,
                    ),
                )
            })?;
        endpoint.validate().map_err(Failure::from)?;
        wire::encode(&endpoint).map_err(Failure::from)
    })
}
