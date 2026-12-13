// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{collections::BTreeMap, sync::Arc};

use crate::data::ResourceId;

/// One configuration value. Composite values hold references at any depth;
/// a composite without references is always written as a `Literal`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum ConfigurationValue {
    /// A value without references.
    Literal(serde_json::Value),
    /// A value read from a resource's resolver under `key`.
    Reference {
        /// The resolving resource.
        #[cfg_attr(feature = "schema", schemars(with = "String"))]
        resource: ResourceId,
        /// The key the resolver reads.
        key: Arc<str>,
        /// Whether the value is a secret.
        secret: bool,
    },
    /// A non-secret reference whose `default` is used when the resolver
    /// reports the key unset (`${NAME:-default}` for environment values).
    Fallback {
        /// The resolving resource.
        #[cfg_attr(feature = "schema", schemars(with = "String"))]
        resource: ResourceId,
        /// The key the resolver reads.
        key: Arc<str>,
        /// The value used when the key is unset.
        default: serde_json::Value,
    },
    /// An object whose members may be references.
    Object(BTreeMap<Arc<str>, ConfigurationValue>),
    /// An array whose items may be references.
    Array(Vec<ConfigurationValue>),
}

/// A JSON value is a literal, whatever text it holds.
impl From<serde_json::Value> for ConfigurationValue {
    fn from(value: serde_json::Value) -> Self {
        Self::Literal(value)
    }
}

impl ConfigurationValue {
    /// Every resource this value references, at any depth.
    pub fn resources(&self) -> Vec<&ResourceId> {
        let mut resources = Vec::new();
        let mut pending = vec![self];
        while let Some(value) = pending.pop() {
            match value {
                Self::Literal(_) => {}
                Self::Reference { resource, .. } | Self::Fallback { resource, .. } => {
                    resources.push(resource)
                }
                Self::Object(members) => pending.extend(members.values()),
                Self::Array(items) => pending.extend(items),
            }
        }
        resources
    }

    /// Whether the value references `resource` at any depth.
    pub fn references(&self, resource: &ResourceId) -> bool {
        self.resources().contains(&resource)
    }

    /// The path of the first reference, depth first: member names joined by
    /// `.` and items as `[index]`; empty when the value is itself a reference.
    pub fn first_reference(&self) -> Option<String> {
        match self {
            Self::Literal(_) => None,
            Self::Reference { .. } | Self::Fallback { .. } => Some(String::new()),
            Self::Object(members) => members.iter().find_map(|(name, value)| {
                value.first_reference().map(|path| {
                    if path.is_empty() || path.starts_with('[') {
                        format!("{name}{path}")
                    } else {
                        format!("{name}.{path}")
                    }
                })
            }),
            Self::Array(items) => items.iter().enumerate().find_map(|(index, value)| {
                value.first_reference().map(|path| {
                    if path.is_empty() || path.starts_with('[') {
                        format!("[{index}]{path}")
                    } else {
                        format!("[{index}].{path}")
                    }
                })
            }),
        }
    }

    /// The value as JSON when it contains no references.
    pub fn literal(&self) -> Option<serde_json::Value> {
        match self {
            Self::Literal(value) => Some(value.clone()),
            Self::Reference { .. } | Self::Fallback { .. } => None,
            Self::Object(members) => members
                .iter()
                .map(|(name, value)| Some((name.to_string(), value.literal()?)))
                .collect::<Option<serde_json::Map<_, _>>>()
                .map(serde_json::Value::Object),
            Self::Array(items) => items
                .iter()
                .map(Self::literal)
                .collect::<Option<Vec<_>>>()
                .map(serde_json::Value::Array),
        }
    }

    /// Every reference key with its resource, at any depth.
    pub fn reference_keys(&self) -> Vec<(&ResourceId, &str)> {
        let mut keys = Vec::new();
        let mut pending = vec![self];
        while let Some(value) = pending.pop() {
            match value {
                Self::Literal(_) => {}
                Self::Reference { resource, key, .. } | Self::Fallback { resource, key, .. } => {
                    keys.push((resource, key.as_ref()))
                }
                Self::Object(members) => pending.extend(members.values()),
                Self::Array(items) => pending.extend(items),
            }
        }
        keys
    }
}
