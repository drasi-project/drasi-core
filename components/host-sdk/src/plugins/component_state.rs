// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The Host side of the durable component state service
//! (`abi::component_state::ComponentState`).

use std::{
    ffi::c_void,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
};

use drasi_lib::graph::{ComponentState, ComponentStateError, StateMutation};
use drasi_plugin_abi as abi;
use drasi_plugin_sdk::{
    __host::component_state::{StateFailure, StateFailureKind},
    __host::transport::{self, Failure},
    wire,
};

/// Requests one binding may have outstanding at once.
const REQUEST_LIMIT: usize = 64;

struct State {
    component_state: Arc<ComponentState>,
    active: AtomicBool,
    outstanding: AtomicUsize,
    runtime: tokio::runtime::Handle,
}

/// One component's state service. Requests run on the Host runtime that
/// created the binding, never under a calling library's runtime.
pub(crate) struct ComponentStateBinding {
    state: Arc<State>,
}

impl ComponentStateBinding {
    pub(crate) fn new(component_state: ComponentState) -> anyhow::Result<Self> {
        Ok(Self {
            state: Arc::new(State {
                component_state: Arc::new(component_state),
                active: AtomicBool::new(true),
                outstanding: AtomicUsize::new(0),
                runtime: tokio::runtime::Handle::try_current()
                    .map_err(|error| anyhow::anyhow!("component state needs a runtime: {error}"))?,
            }),
        })
    }

    pub(crate) fn table(&self) -> abi::component_state::ComponentState {
        abi::component_state::ComponentState {
            header: abi::Header::new::<abi::component_state::ComponentState>(),
            context: Arc::as_ptr(&self.state) as *mut c_void,
            retain: Some(retain),
            release: Some(release),
            request: Some(request),
        }
    }

    /// Erase owned state on erasing disposal. Admission state is erased with
    /// its graph-owned journal, so it is left to the graph.
    pub(crate) async fn erase(&self) -> anyhow::Result<()> {
        if self.state.component_state.is_admission() {
            return Ok(());
        }
        let state = self.state.component_state.clone();
        self.state
            .runtime
            .spawn(async move { state.erase().await })
            .await?
    }
}

impl Drop for ComponentStateBinding {
    fn drop(&mut self) {
        self.state.active.store(false, Ordering::Release);
    }
}

unsafe extern "C" fn retain(context: *mut c_void) {
    // SAFETY: the context is an `Arc` this side leaked when it handed out the table; the ABI
    // pairs every retain with one release.
    transport::drop_boundary(|| unsafe { Arc::increment_strong_count(context.cast::<State>()) });
}
unsafe extern "C" fn release(context: *mut c_void) {
    // SAFETY: the context is an `Arc` this side leaked when it handed out the table; the ABI
    // pairs every retain with one release.
    transport::drop_boundary(|| unsafe { Arc::decrement_strong_count(context.cast::<State>()) });
}

struct RequestGuard(Arc<State>);
impl Drop for RequestGuard {
    fn drop(&mut self) {
        self.0.outstanding.fetch_sub(1, Ordering::AcqRel);
    }
}

fn failure(kind: StateFailureKind, error: anyhow::Error) -> StateFailure {
    let refusal = error
        .downcast_ref::<ComponentStateError>()
        .cloned()
        .or_else(|| {
            error
                .downcast_ref::<drasi_lib::graph::PipeError>()
                .and_then(|error| match error {
                    drasi_lib::graph::PipeError::Backend(source) => {
                        source.downcast_ref::<ComponentStateError>().cloned()
                    }
                    _ => None,
                })
        });
    StateFailure {
        kind: if refusal.is_some() {
            StateFailureKind::Refused
        } else {
            kind
        },
        refusal,
        message: format!("{error:#}"),
    }
}

async fn apply(state: Arc<ComponentState>, code: u32, input: Vec<u8>) -> Result<Vec<u8>, Failure> {
    match code {
        abi::component_state::GET => {
            let key: String = wire::decode(&input)?;
            let result = state
                .get(&key)
                .await
                .map(|value| value.map(drasi_contracts::component::state::StateValue))
                .map_err(|error| failure(StateFailureKind::Failed, error));
            Ok(wire::encode(&result)?)
        }
        abi::component_state::KEYS => {
            let () = wire::decode(&input)?;
            let result = state
                .keys()
                .await
                .map_err(|error| failure(StateFailureKind::Failed, error));
            Ok(wire::encode(&result)?)
        }
        abi::component_state::COMMIT => {
            let mutations: Vec<StateMutation> = wire::decode(&input)?;
            let result = state
                .commit(mutations)
                .await
                .map_err(|error| failure(StateFailureKind::Unknown, error));
            Ok(wire::encode(&result)?)
        }
        _ => Err(Failure::new(
            abi::status::UNSUPPORTED,
            "unknown component state request",
        )),
    }
}

unsafe extern "C" fn request(
    context: *mut c_void,
    code: u32,
    input: abi::BorrowedBytes,
    out: *mut abi::OperationHandle,
) -> abi::Status {
    transport::status_boundary(|| {
        if context.is_null() || out.is_null() {
            return Err(Failure::protocol("null component state handle or output"));
        }
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let state = unsafe { &*context.cast::<State>() };
        if !state.active.load(Ordering::Acquire) {
            return Err(Failure::closed());
        }
        state
            .outstanding
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < REQUEST_LIMIT).then_some(count + 1)
            })
            .map_err(|_| {
                Failure::new(abi::status::BUSY, "component state request limit reached")
            })?;
        // SAFETY: the context is an `Arc` this side leaked when it handed out the table; the
        // ABI pairs every retain with one release.
        unsafe { Arc::increment_strong_count(context.cast::<State>()) };
        // SAFETY: the pointer came from `Arc::into_raw` on this side, and the ABI releases it
        // exactly once.
        let guard = RequestGuard(unsafe { Arc::from_raw(context.cast::<State>()) });
        // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
        // `borrowed_bytes` enforces the size bound.
        let input = unsafe { transport::borrowed_bytes(input, abi::MAX_MESSAGE_BYTES)? }.to_vec();
        // A started commit finishes on the Host runtime even if the caller
        // stops waiting; the caller then reports an unknown outcome.
        let task = guard
            .0
            .runtime
            .spawn(apply(guard.0.component_state.clone(), code, input));
        let operation = transport::export_operation(
            async move {
                let _guard = guard;
                task.await
                    .map_err(|error| Failure::failed(error.to_string()))?
            },
            None,
        );
        // SAFETY: `out` is the output slot passed for this call; the ABI requires it to be
        // writable and unowned, and `write_out` refuses null.
        unsafe { transport::write_out(out, operation) }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_core::graph::InMemoryIndexProvider;
    use drasi_plugin_sdk::{ComponentStateService, StateFailureKind};

    #[tokio::test]
    async fn the_service_round_trips_commits_refusals_and_closure() -> anyhow::Result<()> {
        let binding = ComponentStateBinding::new(
            ComponentState::open(
                &InMemoryIndexProvider,
                "graph",
                &drasi_lib::graph::ComponentId::try_new("00000000-0000-0000-0000-000000000901")?,
            )
            .await?,
        )?;
        let table = binding.table();
        let client = unsafe { ComponentStateService::from_borrowed(&table) }?;
        client
            .commit(vec![StateMutation::put("cursor", b"42".to_vec())])
            .await?;
        assert_eq!(client.get("cursor").await?, Some(b"42".to_vec()));
        assert_eq!(client.keys().await?, ["cursor"]);
        client
            .commit(
                (1..drasi_lib::graph::MAX_STATE_ENTRIES)
                    .map(|index| StateMutation::put(format!("key-{index}"), Vec::new()))
                    .collect(),
            )
            .await?;
        let refused = client
            .commit(vec![StateMutation::put("one-too-many", Vec::new())])
            .await
            .unwrap_err();
        assert_eq!(refused.kind, StateFailureKind::Refused);
        assert_eq!(refused.refusal, Some(ComponentStateError::TooManyEntries));
        assert_eq!(client.get("one-too-many").await?, None);
        binding.erase().await?;
        assert_eq!(client.get("cursor").await?, None);
        drop(binding);
        let closed = client.get("cursor").await.unwrap_err();
        assert_eq!(closed.kind, StateFailureKind::Closed);
        Ok(())
    }
}
