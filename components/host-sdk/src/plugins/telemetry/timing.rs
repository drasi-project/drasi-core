// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use drasi_lib::observability::*;
use drasi_plugin_abi::{self as abi, telemetry::*};
use drasi_plugin_sdk::__host::transport;
use std::{ffi::c_void, sync::Arc};

#[derive(Debug)]
pub(crate) struct HostBridge {
    resolver: Arc<dyn HandledBranchTransport>,
    lifetime: Option<TelemetryLifetime>,
}

impl HostBridge {
    pub(crate) fn new(contexts: impl IntoIterator<Item = ExecutionContext>) -> Option<Arc<Self>> {
        contexts
            .into_iter()
            .find_map(|context| match context.handled_branch() {
                Some(HandledBranchContext::Tracked(lease)) => lease.transport().map(|resolver| {
                    Arc::new(Self {
                        resolver,
                        lifetime: ExecutionScope::current_timing_lifetime(),
                    })
                }),
                _ => None,
            })
    }

    pub(crate) fn table(self: &Arc<Self>) -> HostTiming {
        HostTiming {
            header: abi::Header::new::<HostTiming>(),
            context: Arc::as_ptr(self).cast_mut().cast(),
            retain_context: Some(transport::retain_arc::<HostBridge>),
            release_context: Some(transport::release_arc::<HostBridge>),
            acquire: Some(acquire),
            release: Some(release_token),
        }
    }
}

impl HandledBranchTransport for HostBridge {
    fn acquire(&self, token: HandledBranchToken) -> Result<HandledBranchContext> {
        self.active(|| self.resolver.acquire(token))
    }
}

impl HostBridge {
    fn active<T>(&self, work: impl FnOnce() -> Result<T>) -> Result<T> {
        match &self.lifetime {
            Some(lifetime) => lifetime.with_active(work),
            None => work(),
        }
    }
}

fn token(token: TimingToken) -> HandledBranchToken {
    HandledBranchToken {
        owner: token.owner,
        lease: token.lease,
    }
}
fn code(error: &TelemetryError) -> u32 {
    match error {
        TelemetryError::Capacity(_) => abi::status::BUSY,
        TelemetryError::Retired => abi::status::CLOSED,
        _ => abi::status::PROTOCOL,
    }
}
unsafe extern "C" fn acquire(
    context: *mut c_void,
    input: TimingToken,
    output: *mut TimingToken,
) -> u32 {
    if context.is_null() || output.is_null() {
        return abi::status::PROTOCOL;
    }
    // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps it
    // alive until the release callback, and null is refused.
    let bridge = unsafe { &*context.cast::<HostBridge>() };
    match bridge.active(|| bridge.resolver.retain_token(token(input))) {
        Ok(token) => {
            // SAFETY: `output` is the non-null output slot passed for this call.
            unsafe {
                output.write(TimingToken {
                    owner: token.owner,
                    lease: token.lease,
                })
            };
            abi::status::OK
        }
        Err(error) => {
            log::warn!("Timing lease acquisition rejected: {error}");
            code(&error)
        }
    }
}
unsafe extern "C" fn release_token(context: *mut c_void, input: TimingToken) -> u32 {
    if context.is_null() {
        return abi::status::PROTOCOL;
    }
    // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps it
    // alive until the release callback, and null is refused.
    let bridge = unsafe { &*context.cast::<HostBridge>() };
    match bridge.resolver.release_token(token(input)) {
        Ok(()) => abi::status::OK,
        Err(error) => {
            log::error!("Timing lease release rejected: {error}");
            code(&error)
        }
    }
}
