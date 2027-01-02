// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Logical storage domains. Backend encoders, not component APIs, turn these
//! values into physical keys.

use serde::{Deserialize, Serialize};

use crate::ComponentId;

/// A physical namespace, independent of the component that owns stored data.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct StorageScope(Vec<String>);

impl StorageScope {
    /// Returns a scope of one namespace segment.
    pub fn new(namespace: impl Into<String>) -> Self {
        Self(vec![namespace.into()])
    }

    /// Returns the namespace segments, outermost first.
    pub fn segments(&self) -> &[String] {
        &self.0
    }

    /// Returns this scope with `inner`'s segments appended.
    pub fn nested(&self, inner: &Self) -> Self {
        Self(self.0.iter().chain(&inner.0).cloned().collect())
    }

    /// Returns the scope's stable storage key; each segment is length-prefixed and
    /// hex-encoded, so distinct scopes never share a key.
    pub fn storage_key(&self) -> String {
        let mut key = String::from("drasi_scope_v1");
        for segment in &self.0 {
            key.push('_');
            key.push_str(&segment.len().to_string());
            key.push('_');
            key.push_str(&hex(segment));
        }
        key
    }

    /// Returns the storage key of a component's state in this scope; in the empty
    /// scope it is the component ID itself.
    pub fn component_key(&self, id: &ComponentId) -> String {
        if self.0.is_empty() {
            id.to_string()
        } else {
            format!("{}_{id}", self.storage_key())
        }
    }
}

fn hex(value: &str) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(value.len() * 2);
    for byte in value.bytes() {
        encoded.push(char::from(DIGITS[usize::from(byte >> 4)]));
        encoded.push(char::from(DIGITS[usize::from(byte & 15)]));
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id() -> ComponentId {
        ComponentId::from_uuid(uuid::Uuid::from_u128(1))
    }

    #[test]
    fn scope_segments_are_structural_and_path_safe() {
        let split = StorageScope::new("one").nested(&StorageScope::new("two"));
        let combined = StorageScope::new("one/two");
        assert_ne!(split.component_key(&id()), combined.component_key(&id()));
        assert_ne!(StorageScope::default(), StorageScope::new(""));
        let key = StorageScope::new("../one\\two\0").component_key(&id());
        assert!(!key.contains(['/', '\\', '\0']));
        assert_eq!(StorageScope::default().component_key(&id()), id().as_str());
    }
}
