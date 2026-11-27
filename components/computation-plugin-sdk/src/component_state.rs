// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The Host's durable, component-scoped key-value state (`HostServices::
//! component_state`), for sources and sinks that keep their own resume or
//! deduplication state across restarts.
//!
//! The Host stores the state in its index provider. A source with durable
//! admission keeps it with its admission journal and can commit changes with
//! an admitted event ([`crate::NativeAdmission::admit_with_state`]), so state
//! and input never diverge after a crash. Each [`ComponentStateService::commit`]
//! applies all of its mutations or none, within the bounds of
//! [`drasi_computation_contracts::component_state`]. Erasing disposal removes
//! the state; normal stops and restarts keep it.

use std::{fmt, sync::Arc};

pub use drasi_computation_contracts::component_state::{
    ComponentStateError, StateMutation, MAX_STATE_BYTES, MAX_STATE_ENTRIES, MAX_STATE_KEY_BYTES,
    MAX_STATE_MUTATIONS, MAX_STATE_VALUE_BYTES,
};
use serde::{Deserialize, Serialize};

use crate::{
    abi::{self, component_state::ComponentStateV1, BorrowedBytes, OperationHandle},
    transport::{checked_table, take_status, Failure, OperationFuture},
};

/// Why a state request failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StateFailureKind {
    /// The request violated a bound or found corrupt data; nothing changed.
    Refused,
    /// The state is not available now (the component is gone or stopping).
    Closed,
    /// The commit's outcome is unknown; read the state before retrying.
    Unknown,
    /// Storage failed; nothing changed.
    Failed,
}

/// A failed state request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateFailure {
    pub kind: StateFailureKind,
    /// The refused bound, for [`StateFailureKind::Refused`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<ComponentStateError>,
    pub message: String,
}

impl fmt::Display for StateFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "component state {:?}: {}", self.kind, self.message)
    }
}
impl std::error::Error for StateFailure {}

impl From<Failure> for StateFailure {
    fn from(failure: Failure) -> Self {
        Self {
            kind: if failure.code == abi::status::CLOSED {
                StateFailureKind::Closed
            } else {
                StateFailureKind::Failed
            },
            refusal: None,
            message: failure.message,
        }
    }
}

struct RetainedState(ComponentStateV1);
// Only Host callbacks dereference the context; the service is thread-safe.
unsafe impl Send for RetainedState {}
unsafe impl Sync for RetainedState {}
impl Drop for RetainedState {
    fn drop(&mut self) {
        unsafe { self.0.release.expect("validated")(self.0.context) };
    }
}

/// The Host's state service for one component. Clone it freely.
#[derive(Clone)]
pub struct ComponentStateService(Arc<RetainedState>);

impl fmt::Debug for ComponentStateService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ComponentStateService")
    }
}

impl ComponentStateService {
    /// # Safety
    /// The Host table must obey the component state contract and remain
    /// callable until the retained capability is released.
    pub unsafe fn from_borrowed(raw: *const ComponentStateV1) -> Result<Self, Failure> {
        let raw = *unsafe { checked_table(raw)? };
        if raw.context.is_null()
            || raw.retain.is_none()
            || raw.release.is_none()
            || raw.request.is_none()
        {
            return Err(Failure::protocol("incomplete component state service"));
        }
        unsafe { raw.retain.expect("validated")(raw.context) };
        Ok(Self(Arc::new(RetainedState(raw))))
    }

    fn begin(&self, code: u32, input: &[u8]) -> Result<OperationFuture, StateFailure> {
        let table = &self.0 .0;
        let mut handle = OperationHandle::null();
        unsafe {
            take_status(table.request.expect("validated")(
                table.context,
                code,
                BorrowedBytes::new(input),
                &mut handle,
            ))?;
            Ok(OperationFuture::new(handle)?)
        }
    }

    async fn call<T: serde::de::DeserializeOwned>(
        &self,
        code: u32,
        input: &[u8],
        uncertain: StateFailureKind,
    ) -> Result<T, StateFailure> {
        let operation = self.begin(code, input)?;
        let output = operation.await.map_err(|failure| StateFailure {
            kind: uncertain,
            refusal: None,
            message: failure.message,
        })?;
        crate::wire::decode::<Result<T, StateFailure>>(&output).map_err(|error| StateFailure {
            kind: uncertain,
            refusal: None,
            message: error.to_string(),
        })?
    }

    /// The committed value of `key`.
    pub async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, StateFailure> {
        let input = crate::wire::encode(&key).map_err(invalid)?;
        let value: Option<drasi_computation_contracts::component_state::StateValue> = self
            .call(abi::component_state::GET, &input, StateFailureKind::Failed)
            .await?;
        Ok(value.map(|value| value.0))
    }

    /// The committed keys, in order.
    pub async fn keys(&self) -> Result<Vec<String>, StateFailure> {
        let input = crate::wire::encode(&()).map_err(invalid)?;
        self.call(abi::component_state::KEYS, &input, StateFailureKind::Failed)
            .await
    }

    /// Applies every mutation or none. After [`StateFailureKind::Unknown`],
    /// read the state before retrying.
    pub async fn commit(&self, mutations: Vec<StateMutation>) -> Result<(), StateFailure> {
        drasi_computation_contracts::component_state::validate_mutations(&mutations).map_err(
            |refusal| StateFailure {
                kind: StateFailureKind::Refused,
                message: refusal.to_string(),
                refusal: Some(refusal),
            },
        )?;
        let input = crate::wire::encode(&mutations).map_err(invalid)?;
        self.call(
            abi::component_state::COMMIT,
            &input,
            StateFailureKind::Unknown,
        )
        .await
    }
}

fn invalid(error: impl fmt::Display) -> StateFailure {
    StateFailure {
        kind: StateFailureKind::Failed,
        refusal: None,
        message: error.to_string(),
    }
}
