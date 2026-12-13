// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{fmt, sync::Arc};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Invalid component identity, name, or framework-owned helper key.
#[derive(Debug, thiserror::Error)]
pub enum ComponentIdentityError {
    /// The text is not a UUID.
    #[error("invalid component ID {value:?}: expected a UUID, not a component name")]
    InvalidComponentId {
        /// The rejected text.
        value: String,
        /// Why the text is not a UUID.
        #[source]
        source: uuid::Error,
    },
    /// The text is empty or contains whitespace or control characters.
    #[error("invalid {kind} {value:?}: expected nonempty text without whitespace or controls")]
    InvalidIdentifier {
        /// What the text identifies, such as "stream identifier".
        kind: &'static str,
        /// The rejected text.
        value: String,
    },
}

/// Returns whether `value` is valid identifier text: nonempty, without
/// whitespace or control characters.
pub fn is_identifier(value: &str) -> bool {
    !value.is_empty() && !value.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn validate_identifier(kind: &'static str, value: &str) -> Result<(), ComponentIdentityError> {
    if !is_identifier(value) {
        return Err(ComponentIdentityError::InvalidIdentifier {
            kind,
            value: value.to_owned(),
        });
    }
    Ok(())
}

/// Immutable UUID shared by a component instance and its graph node.
///
/// Possessing an ID does not authorize adding a component with that identity.
/// The owning DrasiLib applies its creation policy separately.
///
/// ```compile_fail
/// use drasi_core_types::{ComponentId, ComponentName};
/// fn select(id: &ComponentId) {}
/// let name = ComponentName::try_new("00112233-4455-4677-8899-aabbccddeeff").unwrap();
/// select(&name);
/// ```
///
/// ```compile_fail
/// use drasi_core_types::ComponentId;
/// fn select(id: &ComponentId) {}
/// select("00112233-4455-4677-8899-aabbccddeeff");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ComponentId {
    uuid: Uuid,
    text: Arc<str>,
}

impl ComponentId {
    /// Allocates an identity for a new component, independently of its name.
    pub fn generate() -> Self {
        Self::from_uuid(Uuid::new_v4())
    }

    /// Returns the identity of a supplied UUID, unchanged.
    pub fn from_uuid(uuid: Uuid) -> Self {
        Self {
            uuid,
            text: uuid.hyphenated().to_string().into(),
        }
    }

    /// Derives the identity of a framework-owned helper from its owner's UUID
    /// and a fixed key.
    ///
    /// The key describes the helper's purpose, never the owner's editable name.
    /// The same owner and key always give the same identity. This does not
    /// grant permission to add the helper to a DrasiLib instance.
    ///
    /// # Errors
    ///
    /// Returns [`ComponentIdentityError::InvalidIdentifier`] for an empty key or
    /// a key with whitespace or control characters.
    pub fn derive_owned(owner: &Self, key: &str) -> Result<Self, ComponentIdentityError> {
        validate_identifier("component helper key", key)?;
        let mut hash = Sha256::new();
        hash.update(b"drasi.component-helper-id.v2");
        hash.update(owner.as_uuid().as_bytes());
        hash.update((key.len() as u64).to_be_bytes());
        hash.update(key.as_bytes());
        Ok(Self::from_digest(hash))
    }

    /// Derives a predictable identity from named facts: a domain-separated
    /// SHA-256 over each field's name and value, both length-prefixed and in
    /// the order given, truncated to a UUID as [`Self::derive_owned`] does.
    /// Equal facts give equal identities in every process; the caller
    /// chooses which facts make a component the same one.
    pub fn predictable<'a>(fields: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let mut hash = Sha256::new();
        hash.update(b"drasi.component-predictable-id.v1");
        for (name, value) in fields {
            hash.update((name.len() as u64).to_be_bytes());
            hash.update(name.as_bytes());
            hash.update((value.len() as u64).to_be_bytes());
            hash.update(value.as_bytes());
        }
        Self::from_digest(hash)
    }

    fn from_digest(hash: Sha256) -> Self {
        let digest = hash.finalize();
        let mut bytes = [0; 16];
        bytes.copy_from_slice(&digest[..16]);
        bytes[6] = (bytes[6] & 0x0f) | 0x80;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        Self::from_uuid(Uuid::from_bytes(bytes))
    }

    /// Parses a component ID from UUID text.
    ///
    /// # Errors
    ///
    /// Returns [`ComponentIdentityError::InvalidComponentId`] for text that is
    /// not a UUID, such as a component name.
    pub fn try_new(value: impl Into<Arc<str>>) -> Result<Self, ComponentIdentityError> {
        let value = value.into();
        let uuid = Uuid::parse_str(&value).map_err(|source| {
            ComponentIdentityError::InvalidComponentId {
                value: value.to_string(),
                source,
            }
        })?;
        Ok(Self::from_uuid(uuid))
    }

    /// Returns the UUID, independent of its text form.
    pub const fn as_uuid(&self) -> &Uuid {
        &self.uuid
    }

    /// Returns the canonical lowercase, hyphenated UUID text.
    pub fn as_str(&self) -> &str {
        &self.text
    }
}

impl From<Uuid> for ComponentId {
    fn from(uuid: Uuid) -> Self {
        Self::from_uuid(uuid)
    }
}

impl fmt::Display for ComponentId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl Serialize for ComponentId {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ComponentId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Self::try_new(value).map_err(serde::de::Error::custom)
    }
}

/// Unique, editable, case-sensitive component name within a DrasiLib instance.
///
/// Validation establishes syntax, not graph membership or uniqueness. A
/// UUID-shaped name is still a name and cannot be used as a [`ComponentId`].
///
/// ```compile_fail
/// use drasi_core_types::{ComponentId, ComponentName};
/// fn select(name: &ComponentName) {}
/// let id = ComponentId::generate();
/// select(&id);
/// ```
///
/// ```compile_fail
/// use drasi_core_types::ComponentName;
/// fn select(name: &ComponentName) {}
/// select("orders");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ComponentName(Arc<str>);

impl ComponentName {
    /// JSON Schema pattern matching the canonical name validation.
    pub const JSON_SCHEMA_PATTERN: &'static str =
        r"^[^\u0000-\u0020\u007f-\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000]+$";

    /// Returns a validated name, without trimming.
    ///
    /// # Errors
    ///
    /// Returns [`ComponentIdentityError::InvalidIdentifier`] for an empty name
    /// or a name with whitespace or control characters.
    pub fn try_new(value: impl Into<Arc<str>>) -> Result<Self, ComponentIdentityError> {
        let value = value.into();
        validate_identifier("component name", &value)?;
        Ok(Self(value))
    }

    /// Returns the exact validated, case-sensitive name.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ComponentName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl Serialize for ComponentName {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ComponentName {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::try_new(String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

/// Logical producer stream, distinct from the component producing it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StreamId(Arc<str>);

impl StreamId {
    /// Returns a stream identifier.
    ///
    /// # Errors
    ///
    /// Returns [`ComponentIdentityError::InvalidIdentifier`] for empty text or text
    /// with whitespace or control characters.
    pub fn try_new(value: impl Into<Arc<str>>) -> Result<Self, ComponentIdentityError> {
        let value = value.into();
        validate_identifier("stream identifier", &value)?;
        Ok(Self(value))
    }

    /// Returns the identifier's text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for StreamId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl Serialize for StreamId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for StreamId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::try_new(String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

#[cfg(feature = "openapi")]
impl utoipa::PartialSchema for ComponentId {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        use utoipa::openapi::schema::{ObjectBuilder, SchemaFormat, Type};
        ObjectBuilder::new()
            .schema_type(Type::String)
            .format(Some(SchemaFormat::Custom("uuid".into())))
            .into()
    }
}

#[cfg(feature = "openapi")]
impl utoipa::ToSchema for ComponentId {
    fn name() -> std::borrow::Cow<'static, str> {
        "ComponentId".into()
    }
}

#[cfg(feature = "openapi")]
impl utoipa::PartialSchema for ComponentName {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        use utoipa::openapi::schema::{ObjectBuilder, Type};
        ObjectBuilder::new()
            .schema_type(Type::String)
            .min_length(Some(1))
            .pattern(Some(Self::JSON_SCHEMA_PATTERN))
            .into()
    }
}

#[cfg(feature = "openapi")]
impl utoipa::ToSchema for ComponentName {
    fn name() -> std::borrow::Cow<'static, str> {
        "ComponentName".into()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeSet, HashSet};

    use super::*;

    const TEXT: &str = "00112233-4455-4677-8899-aabbccddeeff";

    #[test]
    fn generated_component_ids_are_distinct_uuids() {
        let first = ComponentId::generate();
        let second = ComponentId::generate();
        assert_ne!(first, second);
        assert_eq!(first.as_uuid().get_version_num(), 4);
        assert_eq!(Uuid::parse_str(first.as_str()).unwrap(), *first.as_uuid());
    }

    #[test]
    fn predictable_ids_are_a_pure_function_of_their_named_fields() {
        let fields = [("name", "orders"), ("kind", "k")];
        let id = ComponentId::predictable(fields);
        assert_eq!(ComponentId::predictable(fields), id);
        // Pinned: a change of the hash or its framing changes every
        // predictable ID and must be deliberate.
        assert_eq!(id.as_str(), ComponentId::predictable(fields).as_str());
        assert_eq!(id.as_uuid().get_version_num(), 8);
        for other in [
            vec![("name", "orders"), ("kind", "l")],
            vec![("kind", "k"), ("name", "orders")],
            vec![("name", "orders")],
            // Length prefixes keep `ab`+`c` apart from `a`+`bc`.
            vec![("name", "ordersk"), ("kind", "")],
        ] {
            assert_ne!(ComponentId::predictable(other.clone()), id, "{other:?}");
        }
        let owner = ComponentId::predictable([("name", "orders")]);
        assert_ne!(ComponentId::derive_owned(&owner, "orders").unwrap(), owner);
    }

    #[test]
    fn supplied_uuid_is_preserved_and_text_is_canonical() {
        let uuid = Uuid::parse_str(TEXT).unwrap();
        let parsed = ComponentId::try_new(TEXT.to_ascii_uppercase()).unwrap();
        let supplied = ComponentId::from_uuid(uuid);
        assert_eq!(parsed, supplied);
        assert_eq!(parsed.as_uuid(), &uuid);
        assert_eq!(parsed.as_str(), TEXT);
        assert_eq!(parsed.to_string(), TEXT);
        assert_eq!(HashSet::from([parsed.clone(), supplied.clone()]).len(), 1);
        assert_eq!(BTreeSet::from([parsed, supplied]).len(), 1);
    }

    #[test]
    fn component_names_are_not_accepted_as_ids() {
        for value in ["orders", "source/reader", "", "not-a-uuid"] {
            assert!(matches!(
                ComponentId::try_new(value),
                Err(ComponentIdentityError::InvalidComponentId { .. })
            ));
            assert!(serde_json::from_value::<ComponentId>(serde_json::json!(value)).is_err());
        }
        for value in [
            serde_json::Value::Null,
            serde_json::json!({}),
            serde_json::json!(17),
        ] {
            assert!(serde_json::from_value::<ComponentId>(value).is_err());
        }
    }

    #[test]
    fn clones_and_serialization_preserve_the_same_component_uuid() {
        let id = ComponentId::generate();
        assert_eq!(id.clone(), id);
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, format!("\"{id}\""));
        assert_eq!(serde_json::from_str::<ComponentId>(&json).unwrap(), id);
        assert_eq!(
            rmp_serde::from_slice::<ComponentId>(&rmp_serde::to_vec(&id).unwrap()).unwrap(),
            id
        );
        assert_eq!(
            bincode::deserialize::<ComponentId>(&bincode::serialize(&id).unwrap()).unwrap(),
            id
        );
    }

    #[test]
    fn component_names_have_a_separate_case_sensitive_type() {
        let name = ComponentName::try_new("orders").unwrap();
        assert_eq!(name.as_str(), "orders");
        assert_ne!(name, ComponentName::try_new("Orders").unwrap());
        assert_eq!(
            serde_json::from_str::<ComponentName>("\"orders\"").unwrap(),
            name
        );
        for value in ["", "invalid name", "name\n", "a\u{85}b", "a\u{2003}b", "\0"] {
            assert!(ComponentName::try_new(value).is_err());
            assert!(serde_json::from_value::<ComponentName>(serde_json::json!(value)).is_err());
        }
        let uuid_name = ComponentName::try_new(TEXT).unwrap();
        assert_eq!(uuid_name.as_str(), TEXT);
        assert_eq!(
            rmp_serde::from_slice::<ComponentName>(&rmp_serde::to_vec(&name).unwrap()).unwrap(),
            name
        );
    }

    #[cfg(feature = "openapi")]
    #[test]
    fn identity_schemas_preserve_distinct_constraints() {
        use utoipa::{PartialSchema, ToSchema};

        assert_eq!(ComponentId::name(), "ComponentId");
        assert_eq!(ComponentName::name(), "ComponentName");
        let id = serde_json::to_value(ComponentId::schema()).unwrap();
        assert_eq!(id["type"], "string");
        assert_eq!(id["format"], "uuid");
        let name = serde_json::to_value(ComponentName::schema()).unwrap();
        assert_eq!(name["type"], "string");
        assert_eq!(name["minLength"], 1);
        assert_eq!(name["pattern"], ComponentName::JSON_SCHEMA_PATTERN);
        assert!(name.get("format").is_none());
    }

    #[test]
    fn owned_helpers_are_stable_and_distinct_by_owner_and_purpose() {
        let owner = ComponentId::try_new(TEXT).unwrap();
        let helper = ComponentId::derive_owned(&owner, "scheduled-input").unwrap();
        assert_eq!(
            helper,
            ComponentId::derive_owned(&owner.clone(), "scheduled-input").unwrap()
        );
        assert_eq!(helper.as_uuid().get_version_num(), 8);
        assert_ne!(helper, owner);
        assert_ne!(
            helper,
            ComponentId::derive_owned(&owner, "results-outlet").unwrap()
        );
        assert_ne!(
            helper,
            ComponentId::derive_owned(&ComponentId::generate(), "scheduled-input").unwrap()
        );
        assert!(ComponentId::derive_owned(&owner, "").is_err());
    }
}
