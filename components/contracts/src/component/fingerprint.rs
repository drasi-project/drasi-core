// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Fingerprints of an instance's configuration: the plugin's statement of
//! which configuration changes are meaningful.
//!
//! A changed **state** fingerprint means the component's stored state no
//! longer applies; a changed **runtime** fingerprint means the component
//! must be built again but keeps its state; any other change can be applied
//! in place. Both carry the kind's fingerprint version: a changed version is
//! a state change. A fingerprint is computed from resolved values with
//! secrets as placeholders, so it never depends on a secret's value, and
//! never from derived settings, which are wiring DrasiLib fills.

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// The schema keyword that marks a configuration field's class of change.
pub const CHANGE_KEYWORD: &str = "x-drasi-change";

/// What a change of one configuration field means for the component built
/// from it. An unmarked field counts as `state`.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "camelCase")]
pub enum ChangeClass {
    /// The stored state no longer applies.
    #[default]
    State,
    /// The component is built again and keeps its state.
    Runtime,
    /// The live object can take the change.
    Live,
}

impl ChangeClass {
    /// Parses a marker's value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "state" => Some(Self::State),
            "runtime" => Some(Self::Runtime),
            "live" => Some(Self::Live),
            _ => None,
        }
    }

    /// The marker's value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::State => "state",
            Self::Runtime => "runtime",
            Self::Live => "live",
        }
    }
}

/// An opaque fingerprint: the lowercase hex SHA-256 of a domain-separated
/// version and canonical JSON. Stable for equal inputs across processes and
/// platforms.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Fingerprint(String);

impl Fingerprint {
    /// The fingerprint of `value` under the kind's fingerprint `version`:
    /// canonical JSON (object keys sorted, no whitespace), then SHA-256.
    pub fn of(version: u32, value: &Value) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(b"drasi.fingerprint\0");
        hasher.update(version.to_be_bytes());
        hasher.update(canonical_json(value).as_bytes());
        Self(
            hasher
                .finalize()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
        )
    }

    /// The fingerprint as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for Fingerprint {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.len() == 64
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            Ok(Self(value))
        } else {
            Err(format!("'{value}' is not a fingerprint"))
        }
    }
}

impl From<Fingerprint> for String {
    fn from(value: Fingerprint) -> Self {
        value.0
    }
}

/// The canonical JSON text of `value`: object keys sorted at every depth,
/// no insignificant whitespace.
pub fn canonical_json(value: &Value) -> String {
    fn write(value: &Value, out: &mut String) {
        match value {
            Value::Object(members) => {
                let mut keys: Vec<&String> = members.keys().collect();
                keys.sort();
                out.push('{');
                for (index, key) in keys.into_iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    out.push_str(&Value::String(key.clone()).to_string());
                    out.push(':');
                    if let Some(member) = members.get(key) {
                        write(member, out);
                    }
                }
                out.push('}');
            }
            Value::Array(items) => {
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    write(item, out);
                }
                out.push(']');
            }
            scalar => out.push_str(&scalar.to_string()),
        }
    }
    let mut out = String::new();
    write(value, &mut out);
    out
}

/// An instance's two fingerprints and the version of the kind that
/// computed them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Fingerprints {
    /// The kind's fingerprint version.
    pub version: u32,
    /// Changes when the component's stored state no longer applies.
    pub state: Fingerprint,
    /// Changes when the component must be built again.
    pub runtime: Fingerprint,
}

impl Fingerprints {
    /// The fingerprints of the state-relevant and runtime-relevant
    /// projections of a configuration.
    pub fn of(version: u32, state: &Value, runtime: &Value) -> Self {
        Self {
            version,
            state: Fingerprint::of(version, state),
            runtime: Fingerprint::of(version, runtime),
        }
    }

    /// The fingerprints of a configuration whose every value is of class
    /// `runtime`: a change rebuilds the component and keeps its state. For a
    /// kind that keeps no state of its configuration's making.
    pub fn runtime_only(version: u32, value: &Value) -> Self {
        Self::of(version, &Value::Null, value)
    }

    /// The fallback of a kind without fingerprints: the state fingerprint
    /// of the whole value, and the runtime fingerprint equal to it, so every
    /// change is a state change.
    pub fn fallback(version: u32, value: &Value) -> Self {
        let fingerprint = Fingerprint::of(version, value);
        Self {
            version,
            state: fingerprint.clone(),
            runtime: fingerprint,
        }
    }

    /// The class of change from `previous` to these fingerprints. A changed
    /// version cannot be compared and counts as a state change.
    pub fn change_from(&self, previous: &Self) -> FingerprintChange {
        if self.version != previous.version || self.state != previous.state {
            FingerprintChange::State
        } else if self.runtime != previous.runtime {
            FingerprintChange::Runtime
        } else {
            FingerprintChange::None
        }
    }
}

/// The class of a configuration change, by its fingerprints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FingerprintChange {
    /// Neither fingerprint changed.
    None,
    /// Only the runtime fingerprint changed.
    Runtime,
    /// The state fingerprint or the version changed.
    State,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn equal_values_have_equal_fingerprints_whatever_their_key_order() {
        let left: Value = serde_json::from_str(r#"{"b":1,"a":{"y":[1,2],"x":"t"}}"#).unwrap();
        let right: Value = serde_json::from_str(r#"{"a":{"x":"t","y":[1,2]},"b":1}"#).unwrap();
        assert_eq!(Fingerprint::of(1, &left), Fingerprint::of(1, &right));
        assert_eq!(canonical_json(&left), r#"{"a":{"x":"t","y":[1,2]},"b":1}"#);
        assert_ne!(
            Fingerprint::of(1, &left),
            Fingerprint::of(1, &json!({"b": 2, "a": {"x": "t", "y": [1, 2]}}))
        );
        // Array order is meaningful.
        assert_ne!(
            Fingerprint::of(1, &json!([1, 2])),
            Fingerprint::of(1, &json!([2, 1]))
        );
    }

    #[test]
    fn the_version_is_part_of_the_fingerprint() {
        let value = json!({"a": 1});
        assert_ne!(Fingerprint::of(1, &value), Fingerprint::of(2, &value));
    }

    #[test]
    fn a_fingerprint_is_stable_across_processes() {
        // Pinned: a change to the canonical form or the hash is a change of
        // every fingerprint and must be deliberate. The digest is the SHA-256
        // of `drasi.fingerprint\0`, the version as four big-endian bytes and
        // the canonical text.
        let value = json!({"b": [true, null], "a": "x"});
        assert_eq!(canonical_json(&value), r#"{"a":"x","b":[true,null]}"#);
        assert_eq!(
            Fingerprint::of(1, &value).as_str(),
            "9738d46717cf9fe716182f7f745d8b7ba61060216aa59bc726e71d76c01a6987"
        );
        assert_eq!(
            Fingerprint::of(1, &value),
            Fingerprint::of(1, &json!({"a": "x", "b": [true, null]}))
        );
        let fingerprint = Fingerprint::of(1, &json!({}));
        assert_eq!(fingerprint.as_str().len(), 64);
        let decoded: Fingerprint =
            serde_json::from_value(serde_json::to_value(&fingerprint).unwrap()).unwrap();
        assert_eq!(decoded, fingerprint);
        assert!(serde_json::from_value::<Fingerprint>(json!("not hex")).is_err());
        assert!(serde_json::from_value::<Fingerprint>(json!("A".repeat(64))).is_err());
    }

    #[test]
    fn changes_are_classified_and_a_version_change_is_a_state_change() {
        let base = Fingerprints::of(1, &json!({"q": 1}), &json!({"q": 1, "pool": 2}));
        assert_eq!(base.change_from(&base), FingerprintChange::None);
        let runtime = Fingerprints::of(1, &json!({"q": 1}), &json!({"q": 1, "pool": 3}));
        assert_eq!(runtime.change_from(&base), FingerprintChange::Runtime);
        let state = Fingerprints::of(1, &json!({"q": 2}), &json!({"q": 2, "pool": 2}));
        assert_eq!(state.change_from(&base), FingerprintChange::State);
        let version = Fingerprints::of(2, &json!({"q": 1}), &json!({"q": 1, "pool": 2}));
        assert_eq!(version.change_from(&base), FingerprintChange::State);
        assert_eq!(base.change_from(&version), FingerprintChange::State);
        let runtime_only = Fingerprints::runtime_only(1, &json!({"pool": 3}));
        assert_eq!(
            runtime_only.change_from(&Fingerprints::runtime_only(1, &json!({"pool": 2}))),
            FingerprintChange::Runtime
        );
        let fallback = Fingerprints::fallback(1, &json!({"q": 1}));
        assert_eq!(fallback.state, fallback.runtime);
        let decoded: Fingerprints =
            serde_json::from_value(serde_json::to_value(&base).unwrap()).unwrap();
        assert_eq!(decoded, base);
    }

    #[test]
    fn change_classes_parse_their_markers() {
        for class in [ChangeClass::State, ChangeClass::Runtime, ChangeClass::Live] {
            assert_eq!(ChangeClass::parse(class.as_str()), Some(class));
            assert_eq!(serde_json::to_value(class).unwrap(), json!(class.as_str()));
        }
        assert_eq!(ChangeClass::parse("other"), None);
        assert_eq!(ChangeClass::default(), ChangeClass::State);
    }
}
