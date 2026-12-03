// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The wire frames of a source's input position policy (see
//! [`InputPositionPolicy`]), which a component reports through the
//! position policy extension so the Host can order positions without
//! calling into the source's processing.

use std::{
    ffi::c_void,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::Arc,
};

use drasi_contracts::{
    decode_bounded_messagepack, encode_bounded_messagepack, InputPositionPolicy, SourceProgressKey,
    MAX_SOURCE_POSITION_BYTES,
};
use serde::{Deserialize, Serialize};

use crate::{
    abi::{
        self,
        position_policy::{MAX_DECLARATION_BYTES, MAX_POSITION_BYTES},
    },
    services::progress::Key,
    transport::{self, Failure},
};

const _: () = assert!(MAX_POSITION_BYTES == MAX_SOURCE_POSITION_BYTES);

/// Whether a constructed instance has a position policy, as answered by
/// `PluginPositionPolicy::inspect`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PositionPolicyDeclaration {
    /// Whether the instance has a position policy.
    pub position_policy: bool,
}

/// Encodes a position policy frame as bounded MessagePack.
///
/// # Errors
///
/// Returns an error when the value cannot be encoded or is too large.
pub fn encode<T: Serialize>(value: &T) -> anyhow::Result<Vec<u8>> {
    Ok(encode_bounded_messagepack(value, MAX_DECLARATION_BYTES)?)
}

/// Decodes a position policy frame written by [`encode`].
///
/// # Errors
///
/// Returns an error for malformed or oversized bytes.
pub fn decode<'a, T: Deserialize<'a>>(bytes: &'a [u8]) -> anyhow::Result<T> {
    Ok(decode_bounded_messagepack(bytes, MAX_DECLARATION_BYTES)?)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    key: Key,
}

/// Encodes the key of an ordering rule.
///
/// # Errors
///
/// Returns an error for a path key or a name that is too long.
pub fn encode_key(key: &SourceProgressKey) -> anyhow::Result<Vec<u8>> {
    let name = match key {
        SourceProgressKey::Source(source) => source.as_str(),
        SourceProgressKey::Stream(stream) => stream.as_str(),
        SourceProgressKey::Path { .. } => {
            anyhow::bail!("an ordering rule is keyed by its source or stream, not by a path")
        }
    };
    anyhow::ensure!(
        name.len() <= MAX_DECLARATION_BYTES,
        "input position key exceeds the progress byte limit"
    );
    Key::from(key).into_key()?;
    encode(&Identity {
        key: Key::from(key),
    })
}

/// Decodes a key written by [`encode_key`].
///
/// # Errors
///
/// Returns an error for malformed bytes or an invalid key.
pub fn decode_key(bytes: &[u8]) -> anyhow::Result<SourceProgressKey> {
    let identity: Identity = decode(bytes)?;
    identity.key.into_key()
}

struct State {
    policy: Arc<InputPositionPolicy>,
    description: Vec<u8>,
    damaged: Arc<transport::PanicState>,
}

pub(crate) struct ExportedInputPositionPolicy(Arc<State>);

impl ExportedInputPositionPolicy {
    pub(crate) fn new(
        policy: Arc<InputPositionPolicy>,
        damaged: Arc<transport::PanicState>,
    ) -> anyhow::Result<Self> {
        let description = encode_key(policy.key())?;
        Ok(Self(Arc::new(State {
            policy,
            description,
            damaged,
        })))
    }

    pub(crate) fn is_policy(&self, policy: &Arc<InputPositionPolicy>) -> bool {
        Arc::ptr_eq(&self.0.policy, policy)
    }

    pub(crate) fn table(&self) -> abi::position_policy::InputPositionPolicy {
        abi::position_policy::InputPositionPolicy {
            header: abi::Header::new::<abi::position_policy::InputPositionPolicy>(),
            context: Arc::as_ptr(&self.0) as *mut c_void,
            retain: Some(retain),
            release: Some(release),
            describe: Some(describe),
            is_after: Some(is_after),
        }
    }
}

unsafe fn state<'a>(context: *mut c_void) -> Result<&'a State, Failure> {
    if context.is_null() {
        return Err(Failure::protocol("null input position policy"));
    }
    // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps it
    // alive until the release callback, and null is refused.
    Ok(unsafe { &*context.cast::<State>() })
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
unsafe extern "C" fn describe(context: *mut c_void) -> abi::Reply {
    transport::reply_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let state = unsafe { state(context)? };
        if state.damaged.is_damaged() {
            return Err(Failure::panicked());
        }
        Ok(state.description.clone())
    })
}
unsafe extern "C" fn is_after(
    context: *mut c_void,
    event: abi::BorrowedBytes,
    handled: abi::BorrowedBytes,
) -> abi::Reply {
    transport::reply_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let state = unsafe { state(context)? };
        if state.damaged.is_damaged() {
            return Err(Failure::panicked());
        }
        // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
        // `borrowed_bytes` enforces the size bound.
        let event = unsafe { transport::borrowed_bytes(event, MAX_POSITION_BYTES)? };
        // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
        // `borrowed_bytes` enforces the size bound.
        let handled = unsafe { transport::borrowed_bytes(handled, MAX_POSITION_BYTES)? };
        let result = match catch_unwind(AssertUnwindSafe(|| state.policy.is_after(event, handled)))
        {
            Ok(result) => result.map_err(Failure::from)?,
            Err(_) => {
                state.damaged.quarantine();
                return Err(Failure::panicked());
            }
        };
        encode(&result).map_err(Failure::from)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_contracts::{InputPositionComparator, StreamId};
    use transport::take_reply;

    struct Partitioned;
    impl InputPositionComparator for Partitioned {
        fn is_after(&self, event: &[u8], handled: &[u8]) -> anyhow::Result<bool> {
            assert_ne!(event.first(), Some(&255), "fixture comparator panic");
            let [partition, offset] = event else {
                anyhow::bail!("invalid event position")
            };
            let prior = handled
                .get(usize::from(*partition))
                .ok_or_else(|| anyhow::anyhow!("unknown partition"))?;
            Ok(offset > prior)
        }
    }
    fn compare(
        raw: &abi::position_policy::InputPositionPolicy,
        event: &[u8],
        handled: &[u8],
    ) -> Result<bool, Failure> {
        let bytes = unsafe {
            take_reply(raw.is_after.unwrap()(
                raw.context,
                abi::BorrowedBytes::new(event),
                abi::BorrowedBytes::new(handled),
            ))?
        };
        decode(&bytes).map_err(Failure::from)
    }

    #[test]
    fn position_policy_preserves_partition_semantics_bounds_and_ownership() -> anyhow::Result<()> {
        let policy = Arc::new(InputPositionPolicy::new(
            SourceProgressKey::Source(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                    .expect("fixture UUID"),
            ),
            Arc::new(Partitioned),
        )?);
        let weak = Arc::downgrade(&policy);
        let exported =
            ExportedInputPositionPolicy::new(policy, Arc::new(transport::PanicState::default()))?;
        let raw = exported.table();
        let description = unsafe { take_reply(raw.describe.unwrap()(raw.context))? };
        assert_eq!(
            decode_key(&description)?,
            SourceProgressKey::Source(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                    .expect("fixture UUID")
            )
        );
        assert!(compare(&raw, &[0, 7], &[6, 90])?);
        assert!(!compare(&raw, &[1, 89], &[6, 90])?);
        assert!(!compare(&raw, &[1, 90], &[6, 90])?);
        assert!(compare(&raw, &[2, 1], &[6, 90])
            .unwrap_err()
            .message
            .contains("unknown partition"));
        assert!(compare(&raw, &[0], &[6, 90]).is_err());
        assert_eq!(
            compare(&raw, &vec![0; MAX_POSITION_BYTES + 1], &[0])
                .unwrap_err()
                .code,
            abi::status::PROTOCOL
        );
        assert_eq!(
            compare(&raw, &[0, 1], &vec![0; MAX_POSITION_BYTES + 1])
                .unwrap_err()
                .code,
            abi::status::PROTOCOL
        );
        assert!(compare(&raw, &[0, 1], &vec![0; MAX_POSITION_BYTES])?);
        unsafe { raw.retain.unwrap()(raw.context) };
        drop(exported);
        assert!(weak.upgrade().is_some());
        assert!(compare(&raw, &[0, 7], &[6, 90])?);
        unsafe { raw.release.unwrap()(raw.context) };
        assert!(weak.upgrade().is_none());
        Ok(())
    }

    #[test]
    fn position_policy_preserves_errors_and_quarantines_panics() -> anyhow::Result<()> {
        let damaged = Arc::new(transport::PanicState::default());
        let exported = ExportedInputPositionPolicy::new(
            Arc::new(InputPositionPolicy::new(
                SourceProgressKey::Stream(StreamId::try_new("source/out")?),
                Arc::new(Partitioned),
            )?),
            damaged.clone(),
        )?;
        assert_eq!(
            compare(&exported.table(), &[2, 1], &[0]).unwrap_err().code,
            abi::status::FAILED
        );
        assert!(!damaged.is_damaged());
        assert_eq!(
            compare(&exported.table(), &[255], &[0]).unwrap_err().code,
            abi::status::PANICKED
        );
        assert!(damaged.is_damaged());
        assert_eq!(
            compare(&exported.table(), &[0, 1], &[0]).unwrap_err().code,
            abi::status::PANICKED
        );
        Ok(())
    }

    #[test]
    fn position_policy_rejects_invalid_key_descriptions() -> anyhow::Result<()> {
        for key in [
            SourceProgressKey::Source(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                    .expect("fixture UUID"),
            ),
            SourceProgressKey::Stream(StreamId::try_new("source/out")?),
        ] {
            assert_eq!(decode_key(&encode_key(&key)?)?, key);
        }
        Ok(())
    }
}
