// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The Host's durable, component-scoped key-value state (`HostServices::
//! component_state`), for sources and reactions that keep their own resume or
//! deduplication state across restarts.
//!
//! The Host stores the state in its index provider. A source with durable
//! admission keeps it with its admission journal and can commit changes with
//! an admitted event ([`crate::HostAdmission::admit_with_state`]), so state
//! and input never diverge after a crash. Each [`ComponentStateService::commit`]
//! applies all of its mutations or none, within the bounds of
//! [`drasi_contracts::component::state`]. Erasing disposal removes
//! the state; normal stops and restarts keep it.

use std::{fmt, sync::Arc};

pub use drasi_contracts::component::state::{ComponentStateError, StateMutation};
use serde::{Deserialize, Serialize};

use crate::{
    abi::{self, component_state::ComponentState, BorrowedBytes, OperationHandle},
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
    /// Why the request failed.
    pub kind: StateFailureKind,
    /// The refused bound, for [`StateFailureKind::Refused`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<ComponentStateError>,
    /// A description of the failure.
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

checked_table! {
    struct CheckedState(ComponentState) {
        retain: unsafe extern "C" fn(*mut std::ffi::c_void),
        release: unsafe extern "C" fn(*mut std::ffi::c_void),
        request: unsafe extern "C" fn(*mut std::ffi::c_void, u32, abi::BorrowedBytes, *mut abi::OperationHandle) -> abi::Status,
    }
}

struct RetainedState(CheckedState);
// SAFETY: Only Host callbacks dereference the context; the service is thread-safe.
unsafe impl Send for RetainedState {}
// SAFETY: as for `Send` above.
unsafe impl Sync for RetainedState {}
impl Drop for RetainedState {
    fn drop(&mut self) {
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe { (self.0.release)(self.0.context) };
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
    /// Binds the Host's component state table, retaining it.
    ///
    /// # Errors
    ///
    /// Returns a `PROTOCOL` failure for an invalid or incomplete table.
    ///
    /// # Safety
    ///
    /// The Host table must obey the component state contract and remain
    /// callable until the retained capability is released.
    pub unsafe fn from_borrowed(raw: *const ComponentState) -> Result<Self, Failure> {
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        let raw = CheckedState::check(*unsafe { checked_table(raw)? })
            .filter(|raw| !raw.context.is_null())
            .ok_or_else(|| Failure::protocol("incomplete component state service"))?;
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe { (raw.retain)(raw.context) };
        Ok(Self(Arc::new(RetainedState(raw))))
    }

    fn begin(&self, code: u32, input: &[u8]) -> Result<OperationFuture, StateFailure> {
        let table = &self.0 .0;
        let mut handle = OperationHandle::null();
        // SAFETY: a successful request returned this operation handle, and this side owns it.
        unsafe {
            take_status((table.request)(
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

    /// Returns the committed value of `key`.
    pub async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, StateFailure> {
        let input = crate::wire::encode(&key).map_err(invalid)?;
        let value: Option<drasi_contracts::component::state::StateValue> = self
            .call(abi::component_state::GET, &input, StateFailureKind::Failed)
            .await?;
        Ok(value.map(|value| value.0))
    }

    /// Returns the committed keys, in order.
    pub async fn keys(&self) -> Result<Vec<String>, StateFailure> {
        let input = crate::wire::encode(&()).map_err(invalid)?;
        self.call(abi::component_state::KEYS, &input, StateFailureKind::Failed)
            .await
    }

    /// Applies every mutation or none. After [`StateFailureKind::Unknown`],
    /// read the state before retrying.
    pub async fn commit(&self, mutations: Vec<StateMutation>) -> Result<(), StateFailure> {
        drasi_contracts::component::state::validate_mutations(&mutations).map_err(|refusal| {
            StateFailure {
                kind: StateFailureKind::Refused,
                message: refusal.to_string(),
                refusal: Some(refusal),
            }
        })?;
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
