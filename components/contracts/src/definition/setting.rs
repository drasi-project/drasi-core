// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A setting outside a `config` block that may take a reference.

use serde::{de::DeserializeOwned, Deserialize, Deserializer, Serialize, Serializer};

/// The words after `${` that start a reference. Any other `${` is literal
/// text, and `$${` writes a literal `${` in front of one of them.
pub const REFERENCE_WORDS: [&str; 6] = [
    "env-json:",
    "env:",
    "secret-json:",
    "secret:",
    "param:",
    "definition:",
];

/// A JSON Schema `pattern` that matches text holding a reference: one of
/// [`REFERENCE_WORDS`] after an unescaped `${`.
pub const REFERENCE_PATTERN: &str =
    r"(^|[^$])\$\{(env-json|env|secret-json|secret|param|definition):";

/// A JSON Schema `pattern` that matches text holding a reference that cannot
/// be part of a longer string: any but a parameter (or `${definition:dir}`,
/// which is filled when the file is read).
pub const WHOLE_ONLY_REFERENCE_PATTERN: &str = r"(^|[^$])\$\{(env-json|env|secret-json|secret):";

/// A setting outside a `config` block: a literal value, or a reference that
/// DrasiLib resolves each time the instance starts.
///
/// A reference is `${env:NAME}`, `${env:NAME:-default}` or `${param:NAME}`,
/// the whole value. In a string setting, parameter references may also be
/// part of a longer string. Positions that make up the graph's shape (names,
/// kinds, stores, connections) are plain values and take no reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Setting<T> {
    /// A literal value.
    Value(T),
    /// The text of a reference, as written.
    Reference(String),
}

impl<T> Setting<T> {
    /// The literal value; `None` for a reference.
    pub fn value(&self) -> Option<&T> {
        match self {
            Self::Value(value) => Some(value),
            Self::Reference(_) => None,
        }
    }

    /// The reference as written; `None` for a literal value.
    pub fn reference(&self) -> Option<&str> {
        match self {
            Self::Value(_) => None,
            Self::Reference(text) => Some(text),
        }
    }
}

impl<T> From<T> for Setting<T> {
    fn from(value: T) -> Self {
        Self::Value(value)
    }
}

/// Whether `text` holds a reference: `${` followed by one of
/// [`REFERENCE_WORDS`], not escaped as `$${`.
pub fn holds_reference(text: &str) -> bool {
    let mut rest = text;
    let mut offset = 0;
    while let Some(start) = rest.find("${") {
        let after = &rest[start + 2..];
        let escaped = text[..offset + start].ends_with('$');
        if !escaped && REFERENCE_WORDS.iter().any(|word| after.starts_with(word)) {
            return true;
        }
        offset += start + 2;
        rest = after;
    }
    false
}

impl<T: Serialize> Serialize for Setting<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Value(value) => value.serialize(serializer),
            Self::Reference(text) => serializer.serialize_str(text),
        }
    }
}

impl<'de, T: DeserializeOwned> Deserialize<'de> for Setting<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        match value {
            serde_json::Value::String(text) if holds_reference(&text) => Ok(Self::Reference(text)),
            value => serde_json::from_value(value)
                .map(Self::Value)
                .map_err(serde::de::Error::custom),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reference_is_text_with_an_unescaped_reference_word() {
        for text in [
            "${env:CAP}",
            "${param:P}",
            "a ${param:P} b",
            "$${x} ${param:P}",
        ] {
            assert!(holds_reference(text), "{text}");
        }
        for text in ["64", "$${env:CAP}", "${{after.total}}", "${other:X}", "$"] {
            assert!(!holds_reference(text), "{text}");
        }
        let capacity: Setting<u64> = serde_json::from_value(serde_json::json!(64)).unwrap();
        assert_eq!(capacity, Setting::Value(64));
        let capacity: Setting<u64> =
            serde_json::from_value(serde_json::json!("${env:CAP}")).unwrap();
        assert_eq!(capacity, Setting::Reference("${env:CAP}".into()));
        assert_eq!(
            serde_json::to_value(&capacity).unwrap(),
            serde_json::json!("${env:CAP}")
        );
        assert!(serde_json::from_value::<Setting<u64>>(serde_json::json!("many")).is_err());
    }
}
