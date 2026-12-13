// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The owned-state inventory extension table: a factory's
//! [`crate::OwnedStateInventory`], run on the plugin's I/O runtime while the
//! Host's calling thread waits.

use super::*;
use crate::abi::owned_state::PluginOwnedState;

pub(super) static EXTENSION: PluginOwnedState = PluginOwnedState {
    header: Header::new::<PluginOwnedState>(),
    list: Some(list),
    erase: Some(erase),
};

/// Decodes `input`, checks the live component's request against the
/// factory and runs `operation` with the factory's inventory on the
/// plugin's I/O runtime, waiting for its result.
///
/// # Safety
///
/// `state` must be a FactoryHandle.state of this library and `input` a
/// borrowed buffer readable for the call.
unsafe fn run<T, R>(
    state: *mut c_void,
    input: BorrowedBytes,
    create: impl FnOnce(&T) -> &CreateRequest,
    operation: impl for<'a> FnOnce(
            &'a dyn crate::OwnedStateInventory,
            &'a T,
        ) -> futures::future::BoxFuture<'a, anyhow::Result<R>>
        + Send
        + 'static,
) -> Result<R, Failure>
where
    T: serde::de::DeserializeOwned + Send + 'static,
    R: Send + 'static,
{
    // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
    // it alive until the release callback, and null is refused.
    let state = unsafe { state_ref::<FactoryState>(state)? };
    let request: T =
        // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
        // `borrowed_bytes` enforces the size bound.
        wire::decode(unsafe { transport::borrowed_bytes(input, abi::MAX_MESSAGE_BYTES)? })
            .map_err(|error| Failure::undecodable("invalid owned-state request", &error))?;
    validate_create_request(state, create(&request)).map_err(Failure::from)?;
    if state.plugin.definition.factories[state.index]
        .owned_state_inventory()
        .is_none()
    {
        return Err(Failure::new(
            abi::status::UNSUPPORTED,
            "factory has no owned-state inventory",
        ));
    }
    let plugin = state.plugin.clone();
    let index = state.index;
    let runtime = plugin.io.runtime()?;
    let (sender, receiver) = std::sync::mpsc::channel();
    runtime.spawn(async move {
        let result = match plugin.definition.factories[index].owned_state_inventory() {
            Some(inventory) => operation(inventory, &request).await,
            None => Err(anyhow::anyhow!("factory has no owned-state inventory")),
        };
        let _ = sender.send(result);
    });
    receiver
        .recv()
        .map_err(|_| Failure::failed("the owned-state operation was cancelled"))?
        .map_err(Failure::from)
}

unsafe extern "C" fn list(state: *mut c_void, input: BorrowedBytes) -> Reply {
    transport::reply_boundary(|| {
        // SAFETY: the arguments are the ones the ABI passed to this callback, so the callee's
        // `# Safety` contract is this callback's own.
        let entries = unsafe {
            run(
                state,
                input,
                |request: &wire::OwnedStateList| &request.create,
                |inventory, request| Box::pin(inventory.list(&request.create, &request.query)),
            )?
        };
        wire::encode(&entries).map_err(Failure::from)
    })
}

unsafe extern "C" fn erase(state: *mut c_void, input: BorrowedBytes) -> Reply {
    transport::reply_boundary(|| {
        // SAFETY: the arguments are the ones the ABI passed to this callback, so the callee's
        // `# Safety` contract is this callback's own.
        unsafe {
            run(
                state,
                input,
                |request: &wire::OwnedStateErase| &request.create,
                |inventory, request| Box::pin(inventory.erase(&request.create, &request.entry)),
            )?
        };
        Ok(Vec::new())
    })
}
