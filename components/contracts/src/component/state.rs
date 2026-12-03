// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Messages and bounds of a component's durable key-value state service,
//! shared by the Host and plugins. The Host stores the state; see
//! `drasi_lib::graph::ComponentState`.

use serde::{Deserialize, Serialize};

/// Longest state key, in bytes.
pub const MAX_STATE_KEY_BYTES: usize = 256;
/// Largest state value, in bytes.
pub const MAX_STATE_VALUE_BYTES: usize = 1024 * 1024;
/// Most keys one component may hold.
pub const MAX_STATE_ENTRIES: usize = 1024;
/// Most value bytes one component may hold.
pub const MAX_STATE_BYTES: usize = 16 * 1024 * 1024;
/// Most mutations in one commit.
pub const MAX_STATE_MUTATIONS: usize = MAX_STATE_ENTRIES;

/// One change in an atomic state commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
pub enum StateMutation {
    /// Sets a key's value.
    Put {
        /// The key.
        key: String,
        /// The value.
        #[serde(with = "serde_bytes")]
        value: Vec<u8>,
    },
    /// Removes a key.
    Remove {
        /// The key.
        key: String,
    },
}

impl StateMutation {
    /// Returns a mutation that sets a key.
    pub fn put(key: impl Into<String>, value: impl Into<Vec<u8>>) -> Self {
        Self::Put {
            key: key.into(),
            value: value.into(),
        }
    }

    /// Returns a mutation that removes a key.
    pub fn remove(key: impl Into<String>) -> Self {
        Self::Remove { key: key.into() }
    }

    fn key(&self) -> &str {
        match self {
            Self::Put { key, .. } | Self::Remove { key } => key,
        }
    }
}

/// A state value on the wire: compact bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct StateValue(#[serde(with = "serde_bytes")] pub Vec<u8>);

/// A refused state request. Nothing of the refused commit was applied.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
pub enum ComponentStateError {
    /// A key is empty, too long or contains NUL.
    #[error("state keys must be 1..={MAX_STATE_KEY_BYTES} bytes without NUL")]
    InvalidKey,
    /// A value exceeds the value bound.
    #[error("a state value exceeds {MAX_STATE_VALUE_BYTES} bytes")]
    ValueTooLarge,
    /// A commit has too many mutations.
    #[error("a state commit exceeds {MAX_STATE_MUTATIONS} mutations")]
    TooManyMutations,
    /// The state would hold too many keys.
    #[error("component state exceeds {MAX_STATE_ENTRIES} keys")]
    TooManyEntries,
    /// The state would hold too many value bytes.
    #[error("component state exceeds {MAX_STATE_BYTES} value bytes")]
    TooManyBytes,
    /// The stored state is corrupt.
    #[error("stored component state is corrupt")]
    Corrupt,
    /// The admission journal is volatile, so it keeps no component state.
    #[error("component state is not available on a volatile admission journal")]
    Volatile,
}

/// Checks one key against the key bounds.
pub fn validate_key(key: &str) -> Result<(), ComponentStateError> {
    if key.is_empty() || key.len() > MAX_STATE_KEY_BYTES || key.contains('\0') {
        Err(ComponentStateError::InvalidKey)
    } else {
        Ok(())
    }
}

/// Checks a commit's shape before any storage work.
pub fn validate_mutations(mutations: &[StateMutation]) -> Result<(), ComponentStateError> {
    if mutations.len() > MAX_STATE_MUTATIONS {
        return Err(ComponentStateError::TooManyMutations);
    }
    for mutation in mutations {
        validate_key(mutation.key())?;
        if let StateMutation::Put { value, .. } = mutation {
            if value.len() > MAX_STATE_VALUE_BYTES {
                return Err(ComponentStateError::ValueTooLarge);
            }
        }
    }
    Ok(())
}
