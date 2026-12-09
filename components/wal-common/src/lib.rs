// Copyright 2025 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Shared wire format and validation helpers for Drasi Write-Ahead Log providers.
//!
//! Core domain types (`SourceChange`, `Element`, etc.) intentionally do NOT
//! rely on direct serde serialization for WAL storage. This crate owns the
//! explicit, versioned WAL record DTOs and `source_id` validation rules shared
//! across WAL implementations (`drasi-wal-redb`, `drasi-wal-garnet`, etc.).

use bincode::Options;
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use drasi_lib::WalError;
use ordered_float::OrderedFloat;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Wire-format version. Incremented on breaking DTO changes.
///
/// A WAL record with a different version is treated as a decode failure; in
/// practice the WAL is ephemeral and is expected to be pruned or cleared on
/// version changes.
pub const WAL_FORMAT_VERSION: u32 = 2;

/// Maximum serialized WAL record size accepted during decoding (64 MiB).
///
/// Bounds allocation when decoding records retrieved from a remote/shared store
/// (such as Redis/Garnet) so crafted length prefixes cannot trigger OOM.
pub const MAX_RECORD_BYTES: u64 = 64 * 1024 * 1024;

/// Validate that `source_id` is safe to use as a partition/path/key segment.
///
/// Rejects empty strings, path separators (`/`, `\`), parent-directory tokens
/// (`..`), hidden-file leading dots, NUL bytes, Redis key-syntax characters
/// (`:`, `{`, `}`), and any character outside `[A-Za-z0-9_-]`.
pub fn validate_source_id(source_id: &str) -> Result<(), WalError> {
    if source_id.is_empty() {
        return Err(WalError::InvalidSourceId(
            source_id.to_string(),
            "source_id must not be empty".to_string(),
        ));
    }
    if source_id == "." || source_id == ".." || source_id.starts_with('.') {
        return Err(WalError::InvalidSourceId(
            source_id.to_string(),
            "source_id must not start with '.'".to_string(),
        ));
    }
    for ch in source_id.chars() {
        if !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '-') {
            return Err(WalError::InvalidSourceId(
                source_id.to_string(),
                format!(
                    "source_id may contain only ASCII alphanumerics, '_', or '-' (found '{ch}')"
                ),
            ));
        }
    }
    Ok(())
}

/// Serialize a [`SourceChange`] into the versioned WAL binary wire format.
///
/// Rejects [`SourceChange::Future`] with [`WalError::InvalidEvent`] and enforces
/// [`MAX_RECORD_BYTES`] so oversized records fail at `append` time rather than
/// poisoning subsequent replay.
pub fn encode_event(event: &SourceChange) -> Result<Vec<u8>, WalError> {
    encode_event_with_limit(event, MAX_RECORD_BYTES)
}

fn encode_event_with_limit(event: &SourceChange, limit: u64) -> Result<Vec<u8>, WalError> {
    if matches!(event, SourceChange::Future { .. }) {
        return Err(WalError::InvalidEvent(
            "SourceChange::Future events cannot be persisted to WAL".into(),
        ));
    }

    let record = WalRecord {
        version: WAL_FORMAT_VERSION,
        change: event.into(),
    };
    bincode::DefaultOptions::new()
        .with_limit(limit)
        .with_fixint_encoding()
        .allow_trailing_bytes()
        .serialize(&record)
        .map_err(|e| WalError::SerializationError(format!("bincode serialize failed: {e}")))
}

/// Deserialize a versioned WAL binary record back into a [`SourceChange`].
///
/// Enforces [`MAX_RECORD_BYTES`] both on the input slice and on bincode's
/// allocation limit while preserving wire compatibility with `bincode::serialize`.
pub fn decode_event(sequence: u64, bytes: &[u8]) -> Result<SourceChange, WalError> {
    decode_event_with_limit(sequence, bytes, MAX_RECORD_BYTES)
}

fn decode_event_with_limit(
    sequence: u64,
    bytes: &[u8],
    limit: u64,
) -> Result<SourceChange, WalError> {
    if (bytes.len() as u64) > limit {
        return Err(WalError::SerializationError(format!(
            "WAL record for seq {sequence} exceeds max size ({} > {limit} bytes)",
            bytes.len()
        )));
    }
    let record: WalRecord = bincode::DefaultOptions::new()
        .with_limit(limit)
        .with_fixint_encoding()
        .allow_trailing_bytes()
        .deserialize(bytes)
        .map_err(|e| {
            WalError::SerializationError(format!(
                "bincode deserialize failed for seq {sequence}: {e}"
            ))
        })?;
    if record.version != WAL_FORMAT_VERSION {
        return Err(WalError::SerializationError(format!(
            "WAL format version mismatch for seq {sequence}: expected {WAL_FORMAT_VERSION}, got {}",
            record.version
        )));
    }
    Ok(record.change.into())
}

/// Envelope around every persisted event — carries the format version.
#[derive(Debug, Serialize, Deserialize)]
pub struct WalRecord {
    pub version: u32,
    pub change: SourceChangeDto,
}

/// DTO mirror of [`SourceChange`]. `Future` is intentionally omitted — the WAL
/// contract rejects that variant at append time.
#[derive(Debug, Serialize, Deserialize)]
pub enum SourceChangeDto {
    Insert { element: ElementDto },
    Update { element: ElementDto },
    Delete { metadata: ElementMetadataDto },
}

#[derive(Debug, Serialize, Deserialize)]
pub enum ElementDto {
    Node {
        metadata: ElementMetadataDto,
        properties: PropertyMapDto,
    },
    Relation {
        metadata: ElementMetadataDto,
        in_node: ElementReferenceDto,
        out_node: ElementReferenceDto,
        properties: PropertyMapDto,
    },
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ElementReferenceDto {
    pub source_id: String,
    pub element_id: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ElementMetadataDto {
    pub reference: ElementReferenceDto,
    pub labels: Vec<String>,
    pub effective_from: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum ElementValueDto {
    Null,
    Bool(bool),
    Float(f64),
    Integer(i64),
    String(String),
    LocalDateTime(String),
    ZonedDateTime(String),
    List(Vec<ElementValueDto>),
    Object(PropertyMapDto),
}

/// Property map is serialized as an ordered vec of (key, value) pairs to
/// preserve the stable `BTreeMap` iteration order from the core type.
#[derive(Debug, Serialize, Deserialize)]
pub struct PropertyMapDto {
    pub entries: Vec<(String, ElementValueDto)>,
}

// ---------------------------------------------------------------------------
// Core -> DTO
// ---------------------------------------------------------------------------

impl From<&SourceChange> for SourceChangeDto {
    fn from(change: &SourceChange) -> Self {
        match change {
            SourceChange::Insert { element } => SourceChangeDto::Insert {
                element: element.into(),
            },
            SourceChange::Update { element } => SourceChangeDto::Update {
                element: element.into(),
            },
            SourceChange::Delete { metadata } => SourceChangeDto::Delete {
                metadata: metadata.into(),
            },
            SourceChange::Future { .. } => {
                // Caller is expected to reject Future variants before reaching
                // DTO conversion. Reaching here indicates a programming bug.
                panic!("SourceChange::Future cannot be converted to DTO — reject earlier");
            }
        }
    }
}

impl From<&Element> for ElementDto {
    fn from(element: &Element) -> Self {
        match element {
            Element::Node {
                metadata,
                properties,
            } => ElementDto::Node {
                metadata: metadata.into(),
                properties: properties.into(),
            },
            Element::Relation {
                metadata,
                in_node,
                out_node,
                properties,
            } => ElementDto::Relation {
                metadata: metadata.into(),
                in_node: in_node.into(),
                out_node: out_node.into(),
                properties: properties.into(),
            },
        }
    }
}

impl From<&ElementMetadata> for ElementMetadataDto {
    fn from(md: &ElementMetadata) -> Self {
        ElementMetadataDto {
            reference: (&md.reference).into(),
            labels: md.labels.iter().map(|l| l.to_string()).collect(),
            effective_from: md.effective_from,
        }
    }
}

impl From<&ElementReference> for ElementReferenceDto {
    fn from(r: &ElementReference) -> Self {
        ElementReferenceDto {
            source_id: r.source_id.to_string(),
            element_id: r.element_id.to_string(),
        }
    }
}

impl From<&ElementValue> for ElementValueDto {
    fn from(v: &ElementValue) -> Self {
        match v {
            ElementValue::Null => ElementValueDto::Null,
            ElementValue::Bool(b) => ElementValueDto::Bool(*b),
            ElementValue::Float(f) => ElementValueDto::Float(f.into_inner()),
            ElementValue::Integer(i) => ElementValueDto::Integer(*i),
            ElementValue::String(s) => ElementValueDto::String(s.to_string()),
            ElementValue::LocalDateTime(dt) => {
                ElementValueDto::LocalDateTime(dt.format("%Y-%m-%dT%H:%M:%S%.f").to_string())
            }
            ElementValue::ZonedDateTime(dt) => ElementValueDto::ZonedDateTime(dt.to_rfc3339()),
            ElementValue::List(items) => {
                ElementValueDto::List(items.iter().map(Into::into).collect())
            }
            ElementValue::Object(map) => ElementValueDto::Object(map.into()),
        }
    }
}

impl From<&ElementPropertyMap> for PropertyMapDto {
    fn from(map: &ElementPropertyMap) -> Self {
        let entries: Vec<(String, ElementValueDto)> =
            map.map_iter(|k, v| (k.to_string(), v.into())).collect();
        PropertyMapDto { entries }
    }
}

// ---------------------------------------------------------------------------
// DTO -> Core
// ---------------------------------------------------------------------------

impl From<SourceChangeDto> for SourceChange {
    fn from(dto: SourceChangeDto) -> Self {
        match dto {
            SourceChangeDto::Insert { element } => SourceChange::Insert {
                element: element.into(),
            },
            SourceChangeDto::Update { element } => SourceChange::Update {
                element: element.into(),
            },
            SourceChangeDto::Delete { metadata } => SourceChange::Delete {
                metadata: metadata.into(),
            },
        }
    }
}

impl From<ElementDto> for Element {
    fn from(dto: ElementDto) -> Self {
        match dto {
            ElementDto::Node {
                metadata,
                properties,
            } => Element::Node {
                metadata: metadata.into(),
                properties: properties.into(),
            },
            ElementDto::Relation {
                metadata,
                in_node,
                out_node,
                properties,
            } => Element::Relation {
                metadata: metadata.into(),
                in_node: in_node.into(),
                out_node: out_node.into(),
                properties: properties.into(),
            },
        }
    }
}

impl From<ElementMetadataDto> for ElementMetadata {
    fn from(dto: ElementMetadataDto) -> Self {
        let labels: Vec<Arc<str>> = dto.labels.into_iter().map(Arc::from).collect();
        ElementMetadata {
            reference: dto.reference.into(),
            labels: Arc::from(labels),
            effective_from: dto.effective_from,
        }
    }
}

impl From<ElementReferenceDto> for ElementReference {
    fn from(dto: ElementReferenceDto) -> Self {
        ElementReference::new(&dto.source_id, &dto.element_id)
    }
}

impl From<ElementValueDto> for ElementValue {
    fn from(dto: ElementValueDto) -> Self {
        match dto {
            ElementValueDto::Null => ElementValue::Null,
            ElementValueDto::Bool(b) => ElementValue::Bool(b),
            ElementValueDto::Float(f) => ElementValue::Float(OrderedFloat(f)),
            ElementValueDto::Integer(i) => ElementValue::Integer(i),
            ElementValueDto::String(s) => ElementValue::String(Arc::from(s)),
            ElementValueDto::LocalDateTime(s) => s
                .parse()
                .map(ElementValue::LocalDateTime)
                .unwrap_or_else(|_| ElementValue::String(Arc::from(s))),
            ElementValueDto::ZonedDateTime(s) => s
                .parse()
                .map(ElementValue::ZonedDateTime)
                .unwrap_or_else(|_| ElementValue::String(Arc::from(s))),
            ElementValueDto::List(items) => {
                ElementValue::List(items.into_iter().map(Into::into).collect())
            }
            ElementValueDto::Object(map) => ElementValue::Object(map.into()),
        }
    }
}

impl From<PropertyMapDto> for ElementPropertyMap {
    fn from(dto: PropertyMapDto) -> Self {
        let mut map = ElementPropertyMap::new();
        for (key, value) in dto.entries {
            map.insert(&key, value.into());
        }
        map
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_core::interface::FutureElementRef;

    fn sample_node(id: &str) -> Element {
        let mut props = ElementPropertyMap::new();
        props.insert("name", ElementValue::String(Arc::from(id)));
        props.insert("count", ElementValue::Integer(42));
        Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("src", id),
                labels: Arc::from(vec![Arc::from("Item")]),
                effective_from: 1_000,
            },
            properties: props,
        }
    }

    #[test]
    fn validate_source_id_accepts_and_rejects_expected_inputs() {
        for ok in ["src1", "my-source_2", "A_B-9"] {
            assert!(validate_source_id(ok).is_ok(), "should accept {ok}");
        }
        for bad in [
            "",
            ".",
            "..",
            ".hidden",
            "../escape",
            "a/b",
            "a\\b",
            "has space",
            "has:colon",
            "a{b}",
            "a\0b",
        ] {
            assert!(
                matches!(
                    validate_source_id(bad),
                    Err(WalError::InvalidSourceId(_, _))
                ),
                "should reject {bad:?}"
            );
        }
    }

    #[test]
    fn encode_decode_roundtrips_insert_update_delete_and_rejects_future() {
        let insert = SourceChange::Insert {
            element: sample_node("n1"),
        };
        let update = SourceChange::Update {
            element: sample_node("n2"),
        };
        let delete = SourceChange::Delete {
            metadata: ElementMetadata {
                reference: ElementReference::new("src", "n3"),
                labels: Arc::from(vec![Arc::from("Item")]),
                effective_from: 2_000,
            },
        };
        for (seq, change) in [(1, insert), (2, update), (3, delete)] {
            let bytes = encode_event(&change).expect("encode");
            let decoded = decode_event(seq, &bytes).expect("decode");
            assert_eq!(decoded, change);
        }

        let future = SourceChange::Future {
            future_ref: FutureElementRef {
                element_ref: ElementReference::new("src", "f1"),
                original_time: 0,
                due_time: 100,
                group_signature: 0,
            },
        };
        assert!(matches!(
            encode_event(&future),
            Err(WalError::InvalidEvent(_))
        ));
    }

    #[test]
    fn decode_event_rejects_corrupt_and_oversized_length_prefix() {
        let err = decode_event(77, &[0xFF, 0x01]).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("77"), "error should include sequence: {msg}");

        // Craft a record header with WAL_FORMAT_VERSION, Insert(Node), and a
        // huge string length prefix that would OOM without a bincode limit.
        let mut crafted = Vec::new();
        crafted.extend_from_slice(&WAL_FORMAT_VERSION.to_le_bytes());
        crafted.extend_from_slice(&0u32.to_le_bytes()); // Insert
        crafted.extend_from_slice(&0u32.to_le_bytes()); // Node
        crafted.extend_from_slice(&u64::MAX.to_le_bytes()); // malicious String len
        assert!(matches!(
            decode_event(88, &crafted),
            Err(WalError::SerializationError(_))
        ));
    }

    #[test]
    fn encode_event_enforces_size_limit_symmetrically() {
        let change = SourceChange::Insert {
            element: sample_node("oversized-node"),
        };
        let encoded = encode_event(&change).expect("encode under default limit");
        let tight_limit = (encoded.len() - 1) as u64;
        assert!(matches!(
            encode_event_with_limit(&change, tight_limit),
            Err(WalError::SerializationError(_))
        ));
        assert!(matches!(
            decode_event_with_limit(1, &encoded, tight_limit),
            Err(WalError::SerializationError(_))
        ));
        assert_eq!(
            decode_event_with_limit(1, &encoded, encoded.len() as u64).expect("exact limit"),
            change
        );
    }
}
