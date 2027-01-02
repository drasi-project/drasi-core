// Copyright 2026 The Drasi Authors.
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

#![cfg(test)]

use crate::support as fixture_support;

use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

use bytes::Bytes;
use drasi_contracts::{
    data::{RecordReference, UpdateSemantics},
    error::ContractError,
    graph::ports::validate_connection,
    validate_reaction_completion,
    wire::envelope::{ChangeEvent, ProcessingContext},
};
use drasi_lib::graph::*;

// A custom binary schema, unrelated to graph elements or query result rows.
// Full/patch: [record-id, unsigned value big-endian u16]; partial: [record-id].
struct MeterValidator {
    calls: Arc<AtomicUsize>,
}

impl RecordValidator for MeterValidator {
    fn validate_identity(
        &self,
        schema: &SchemaDescriptor,
        identity: &RecordId,
    ) -> std::result::Result<(), RecordValidationError> {
        if schema.encoding() != "meter-bin-v1"
            || identity.namespace() != "meters"
            || identity.value().len() != 1
        {
            return Err(RecordValidationError::new(
                "identity",
                "meter identity must be one byte in the meters namespace",
            ));
        }
        Ok(())
    }

    fn validate(
        &self,
        schema: &SchemaDescriptor,
        identity: &RecordId,
        image: RecordImage,
        payload: &[u8],
    ) -> std::result::Result<(), RecordValidationError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let length = match image {
            RecordImage::Full | RecordImage::Patch => 3,
            RecordImage::Partial => 1,
        };
        if schema.encoding() != "meter-bin-v1" || payload.len() != length {
            return Err(RecordValidationError::new(
                "encoding",
                "invalid meter image",
            ));
        }
        if identity.namespace() != "meters" || identity.value().as_ref() != &payload[..1] {
            return Err(RecordValidationError::new(
                "identity",
                "embedded identity differs",
            ));
        }
        Ok(())
    }
}

fn descriptor() -> SchemaDescriptor {
    descriptor_with("example.meter", 1, "meter-bin-v1", b"id:u8,value:u16be")
}

fn descriptor_with(
    id: &str,
    version: u32,
    encoding: &str,
    definition: &'static [u8],
) -> SchemaDescriptor {
    SchemaDescriptor::try_new(
        SchemaId::try_new(id).expect("valid fixture schema ID"),
        SchemaVersion::try_new(version).expect("positive fixture schema version"),
        encoding,
        Bytes::from_static(definition),
    )
    .expect("valid fixture schema descriptor")
}

fn schema() -> Schema {
    Schema::new(
        descriptor(),
        Arc::new(MeterValidator {
            calls: Arc::new(AtomicUsize::new(0)),
        }),
    )
}

fn record_id(id: u8) -> RecordId {
    RecordId::try_new("meters", Bytes::copy_from_slice(&[id])).expect("valid fixture record ID")
}

fn reference(id: u8) -> RecordReference {
    RecordReference::try_new(&schema(), record_id(id)).expect("valid fixture record reference")
}

fn record_for(schema: &Schema, id: u8, image: RecordImage) -> Record {
    let bytes = match image {
        RecordImage::Partial => vec![id],
        RecordImage::Full | RecordImage::Patch => vec![id, 0xff, 0xff],
    };
    Record::try_new(schema, record_id(id), image, Bytes::from(bytes))
        .expect("valid fixture record image")
}

fn record(id: u8, image: RecordImage) -> Record {
    record_for(&schema(), id, image)
}

#[test]
fn operation_image_matrix_rejects_invalid_combinations_without_repair() {
    let images = [RecordImage::Full, RecordImage::Patch, RecordImage::Partial];
    for image in images {
        let result = ChangeSet::try_new(
            change_set_id(),
            descriptor(),
            vec![ChangeOperation::Added {
                ordinal: u64::MAX,
                after: record(1, image),
            }],
        );
        assert_eq!(result.is_ok(), image == RecordImage::Full, "add {image:?}");
        for before in [
            None,
            Some(RecordImage::Full),
            Some(RecordImage::Patch),
            Some(RecordImage::Partial),
        ] {
            for identity in [1, 2] {
                for semantics in [UpdateSemantics::Patch, UpdateSemantics::Replace] {
                    let expected_image = if semantics == UpdateSemantics::Patch {
                        RecordImage::Patch
                    } else {
                        RecordImage::Full
                    };
                    let operation = ChangeOperation::Updated {
                        ordinal: 42,
                        before: before.map(|image| record(identity, image)),
                        after: record(1, image),
                        semantics,
                    };
                    let valid_before =
                        before.is_none() || (before != Some(RecordImage::Patch) && identity == 1);
                    let result =
                        ChangeSet::try_new(change_set_id(), descriptor(), vec![operation.clone()]);
                    assert_eq!(
                        result.is_ok(),
                        image == expected_image && valid_before,
                        "{operation:?}"
                    );
                    if let Ok(changes) = result {
                        assert_eq!(changes.operations(), &[operation]);
                        assert!(!changes.is_append_only());
                    }
                }
                let operation = ChangeOperation::Deleted {
                    ordinal: 0,
                    identity: reference(1),
                    before: before.map(|image| record(identity, image)),
                };
                let valid =
                    before.is_none() || (before != Some(RecordImage::Patch) && identity == 1);
                let result =
                    ChangeSet::try_new(change_set_id(), descriptor(), vec![operation.clone()]);
                assert_eq!(result.is_ok(), valid, "{operation:?}");
                if let Ok(changes) = result {
                    assert_eq!(changes.operations(), &[operation]);
                    assert!(!changes.is_append_only());
                }
            }
        }
    }
}

fn change_set_id() -> ChangeSetId {
    ChangeSetId::try_new("test.batch", Bytes::from_static(b"batch-1"))
        .expect("valid fixture change-set ID")
}

fn changes(operations: Vec<ChangeOperation>) -> ChangeSetRef {
    ChangeSet::try_new(change_set_id(), descriptor(), operations).expect("valid fixture change-set")
}

fn added(ordinal: u64) -> ChangeOperation {
    ChangeOperation::Added {
        ordinal,
        after: record(1, RecordImage::Full),
    }
}

fn event_id(sequence: u64) -> EnvelopeId {
    EnvelopeId::try_new(
        "test.event",
        Bytes::copy_from_slice(&sequence.to_be_bytes()),
    )
    .expect("valid fixture envelope ID")
}

fn stream(name: &str) -> StreamId {
    StreamId::try_new(name).expect("valid fixture stream ID")
}

fn envelope(sequence: u64, operations: Vec<ChangeOperation>) -> ChangeEnvelope {
    ChangeEnvelope::new(
        event_id(sequence),
        changes(operations),
        SystemMetadata::new(stream("source/out"), sequence),
    )
}

fn entry(key: &str, value: ContextValue) -> ContextEntry {
    ContextEntry::try_new(fixture_support::component_id(429), key, value)
        .expect("valid fixture context entry")
}

#[test]
fn public_identifiers_and_schema_versions_reject_invalid_inputs_without_repair() {
    for value in ["", " ", "leading ", "a\tb", "a\nb", "a\0b", "a\u{2003}b"] {
        assert!(matches!(
            SchemaId::try_new(value),
            Err(ContractError::InvalidIdentifier { .. })
        ));
        assert!(ComponentId::try_new(value).is_err());
        assert!(PortId::try_new(value).is_err());
        assert!(StreamId::try_new(value).is_err());
        assert!(RecordId::try_new(value, Bytes::from_static(b"x")).is_err());
        assert!(ChangeSetId::try_new(value, Bytes::from_static(b"x")).is_err());
        assert!(EnvelopeId::try_new(value, Bytes::from_static(b"x")).is_err());
        assert!(ContextEntry::try_new(
            fixture_support::component_id(81),
            value,
            ContextValue::Bool(true)
        )
        .is_err());
    }
    assert!(matches!(
        SchemaVersion::try_new(0),
        Err(ContractError::InvalidSchemaVersion { value: 0 })
    ));
    assert_eq!(SchemaVersion::try_new(u32::MAX).unwrap().value(), u32::MAX);
    assert_eq!(
        StreamId::try_new("producer/port:0").unwrap().as_str(),
        "producer/port:0"
    );
    assert!(matches!(
        RecordId::try_new("id", Bytes::new()),
        Err(ContractError::EmptyIdentity { .. })
    ));
    assert!(ChangeSetId::try_new("id", Bytes::new()).is_err());
    assert!(EnvelopeId::try_new("id", Bytes::new()).is_err());
    // Opaque zero u64 identities, including original A2 IDs, remain valid.
    assert_eq!(event_id(0).value().as_ref(), &0_u64.to_be_bytes());
    assert_ne!(
        RecordId::try_new("left", Bytes::from_static(b"1")).unwrap(),
        RecordId::try_new("right", Bytes::from_static(b"1")).unwrap()
    );
    assert!(matches!(
        SchemaDescriptor::try_new(
            SchemaId::try_new("meter").unwrap(),
            SchemaVersion::try_new(1).unwrap(),
            "binary",
            Bytes::new(),
        ),
        Err(ContractError::EmptySchemaDefinition)
    ));
    assert!(SchemaDescriptor::try_new(
        SchemaId::try_new("meter").unwrap(),
        SchemaVersion::try_new(1).unwrap(),
        " ",
        Bytes::from_static(b"definition"),
    )
    .is_err());
}

#[test]
fn full_descriptors_and_their_digests_include_identity_version_encoding_and_definition() {
    let base = descriptor();
    for different in [
        descriptor_with("example.other", 1, "meter-bin-v1", b"id:u8,value:u16be"),
        descriptor_with("example.meter", 2, "meter-bin-v1", b"id:u8,value:u16be"),
        descriptor_with("example.meter", 1, "meter-bin-v2", b"id:u8,value:u16be"),
        descriptor_with("example.meter", 1, "meter-bin-v1", b"id:u8,value:u16le"),
    ] {
        assert_ne!(base, different);
        assert_ne!(base.fingerprint(), different.fingerprint());
    }
    assert_eq!(base, descriptor());
    assert_eq!(
        base.fingerprint().value(),
        descriptor().fingerprint().value()
    );
    // Tagged fields prevent ambiguous concatenations across identity/content.
    assert_ne!(
        descriptor_with("ab", 1, "c", b"d").fingerprint(),
        descriptor_with("a", 1, "bc", b"d").fingerprint()
    );
}

#[test]
fn validator_runs_on_every_image_and_checks_actual_payload_identity() {
    let calls = Arc::new(AtomicUsize::new(0));
    let schema = Schema::new(
        descriptor(),
        Arc::new(MeterValidator {
            calls: calls.clone(),
        }),
    );
    for image in [RecordImage::Full, RecordImage::Patch, RecordImage::Partial] {
        let valid = record_for(&schema, 1, image);
        assert_eq!(valid.image(), image);
        let invalid = Record::try_new(&schema, record_id(2), image, valid.payload().clone());
        assert!(matches!(
            invalid,
            Err(ContractError::RecordValidation { source, .. }) if source.code() == "identity"
        ));
        assert!(matches!(
            Record::try_new(&schema, record_id(1), image, Bytes::new()),
            Err(ContractError::RecordValidation { source, .. }) if source.code() == "encoding"
        ));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 9);
}

#[test]
fn identity_only_deletes_require_schema_validated_keys() {
    let schema = schema();
    for identity in [
        RecordId::try_new("unrelated-namespace", Bytes::from_static(&[1])).unwrap(),
        RecordId::try_new("meters", Bytes::from_static(&[1, 2])).unwrap(),
    ] {
        assert!(matches!(
            RecordReference::try_new(&schema, identity.clone()),
            Err(ContractError::RecordValidation { source, .. })
                if source.code() == "identity"
        ));
        assert!(matches!(
            Record::try_new(&schema, identity, RecordImage::Full, Bytes::from_static(&[1, 0, 1])),
            Err(ContractError::RecordValidation { source, .. })
                if source.code() == "identity"
        ));
    }
    let identity = RecordReference::try_new(&schema, record_id(1)).unwrap();
    let delete = ChangeOperation::Deleted {
        ordinal: 0,
        identity: identity.clone(),
        before: None,
    };
    assert!(ChangeSet::try_new(change_set_id(), descriptor(), vec![delete.clone()]).is_ok());
    assert!(matches!(
        ChangeSet::try_new(
            change_set_id(),
            descriptor_with("example.meter", 2, "meter-bin-v1", b"id:u8,value:u16be"),
            vec![delete],
        ),
        Err(ContractError::SchemaMismatch { .. })
    ));
    assert_eq!(identity, record(1, RecordImage::Full).reference().clone());
}

#[test]
fn ordered_custom_changes_preserve_add_patch_replace_delete_and_before_images() {
    let operations = vec![
        added(0),
        ChangeOperation::Updated {
            ordinal: 2,
            before: Some(record(1, RecordImage::Partial)),
            after: record(1, RecordImage::Patch),
            semantics: UpdateSemantics::Patch,
        },
        ChangeOperation::Updated {
            ordinal: 3,
            before: Some(record(1, RecordImage::Full)),
            after: record(1, RecordImage::Full),
            semantics: UpdateSemantics::Replace,
        },
        ChangeOperation::Deleted {
            ordinal: u64::MAX,
            identity: reference(1),
            before: Some(record(1, RecordImage::Partial)),
        },
    ];
    let batch = changes(operations.clone());
    assert_eq!(batch.operations(), operations);
    assert_eq!(batch.id(), &change_set_id());
    assert!(!batch.is_append_only());
    assert!(batch
        .operations()
        .iter()
        .all(|op| op.identity() == &record_id(1)));
    assert_eq!(batch.operations()[3].ordinal(), u64::MAX);
    assert!(changes(vec![added(0), added(10)]).is_append_only());
    assert!(changes(vec![]).is_empty());
    assert!(changes(vec![]).is_append_only());
    assert!(ChangeSet::try_new(
        change_set_id(),
        descriptor(),
        vec![
            ChangeOperation::Updated {
                ordinal: 0,
                before: None,
                after: record(1, RecordImage::Patch),
                semantics: UpdateSemantics::Patch,
            },
            ChangeOperation::Updated {
                ordinal: 1,
                before: None,
                after: record(1, RecordImage::Full),
                semantics: UpdateSemantics::Replace,
            },
            ChangeOperation::Deleted {
                ordinal: 2,
                identity: reference(1),
                before: None,
            },
        ],
    )
    .is_ok());
}

#[test]
fn duplicate_and_out_of_order_ordinals_are_not_sorted_or_silently_accepted() {
    assert!(matches!(
        ChangeSet::try_new(change_set_id(), descriptor(), vec![added(5), added(5)]),
        Err(ContractError::DuplicateOrdinal { ordinal: 5 })
    ));
    assert!(matches!(
        ChangeSet::try_new(
            change_set_id(),
            descriptor(),
            vec![
                added(5),
                ChangeOperation::Deleted {
                    ordinal: 5,
                    identity: reference(1),
                    before: None
                }
            ]
        ),
        Err(ContractError::DuplicateOrdinal { ordinal: 5 })
    ));
    assert!(matches!(
        ChangeSet::try_new(change_set_id(), descriptor(), vec![added(5), added(1)]),
        Err(ContractError::OutOfOrderOrdinal {
            previous: 5,
            ordinal: 1
        })
    ));
}

#[test]
fn every_before_and_after_schema_must_match_the_entire_batch_descriptor() {
    for different in [
        descriptor_with("example.other", 1, "meter-bin-v1", b"id:u8,value:u16be"),
        descriptor_with("example.meter", 2, "meter-bin-v1", b"id:u8,value:u16be"),
        descriptor_with("example.meter", 1, "meter-bin-v1", b"different-definition"),
    ] {
        let other = Schema::new(
            different,
            Arc::new(MeterValidator {
                calls: Arc::new(AtomicUsize::new(0)),
            }),
        );
        let foreign = record_for(&other, 1, RecordImage::Full);
        for operation in [
            ChangeOperation::Added {
                ordinal: 0,
                after: foreign.clone(),
            },
            ChangeOperation::Updated {
                ordinal: 0,
                before: Some(foreign.clone()),
                after: record(1, RecordImage::Full),
                semantics: UpdateSemantics::Replace,
            },
            ChangeOperation::Updated {
                ordinal: 0,
                before: Some(record(1, RecordImage::Full)),
                after: foreign.clone(),
                semantics: UpdateSemantics::Replace,
            },
            ChangeOperation::Deleted {
                ordinal: 0,
                identity: reference(1),
                before: Some(foreign),
            },
        ] {
            assert!(matches!(
                ChangeSet::try_new(change_set_id(), descriptor(), vec![operation]),
                Err(ContractError::SchemaMismatch { .. })
            ));
        }
    }
}

#[test]
fn before_identity_and_image_roles_are_checked_for_updates_and_deletes() {
    for operation in [
        ChangeOperation::Updated {
            ordinal: 0,
            before: Some(record(2, RecordImage::Full)),
            after: record(1, RecordImage::Full),
            semantics: UpdateSemantics::Replace,
        },
        ChangeOperation::Deleted {
            ordinal: 0,
            identity: reference(1),
            before: Some(record(2, RecordImage::Full)),
        },
    ] {
        assert!(matches!(
            ChangeSet::try_new(change_set_id(), descriptor(), vec![operation]),
            Err(ContractError::IdentityMismatch { ordinal: 0, .. })
        ));
    }
    for operation in [
        ChangeOperation::Added {
            ordinal: 0,
            after: record(1, RecordImage::Patch),
        },
        ChangeOperation::Added {
            ordinal: 0,
            after: record(1, RecordImage::Partial),
        },
        ChangeOperation::Updated {
            ordinal: 0,
            before: None,
            after: record(1, RecordImage::Patch),
            semantics: UpdateSemantics::Replace,
        },
        ChangeOperation::Updated {
            ordinal: 0,
            before: None,
            after: record(1, RecordImage::Full),
            semantics: UpdateSemantics::Patch,
        },
        ChangeOperation::Updated {
            ordinal: 0,
            before: Some(record(1, RecordImage::Patch)),
            after: record(1, RecordImage::Full),
            semantics: UpdateSemantics::Replace,
        },
        ChangeOperation::Deleted {
            ordinal: 0,
            identity: reference(1),
            before: Some(record(1, RecordImage::Patch)),
        },
    ] {
        assert!(matches!(
            ChangeSet::try_new(change_set_id(), descriptor(), vec![operation]),
            Err(ContractError::InvalidImage { ordinal: 0, .. })
        ));
    }
}

#[test]
fn change_event_is_shared_while_each_envelope_annotation_list_can_grow() {
    let event = Arc::new(ChangeEvent::new(
        event_id(3),
        changes(vec![added(0)]),
        SystemMetadata::new(stream("source/out"), 3),
    ));
    let mut first = ChangeEnvelope::from_event(event.clone());
    first
        .append_annotation(entry("source", ContextValue::Bool(true)))
        .unwrap();
    let mut left = first.clone();
    let mut right = first.clone();
    left.append_annotation(entry("branch", ContextValue::String(Arc::from("left"))))
        .unwrap();
    right
        .append_annotation(entry("branch", ContextValue::String(Arc::from("right"))))
        .unwrap();

    for envelope in [&first, &left, &right] {
        assert!(Arc::ptr_eq(envelope.event(), &event));
        assert!(Arc::ptr_eq(envelope.changes(), event.changes()));
        assert!(Arc::ptr_eq(envelope.system(), event.system()));
        assert_eq!(envelope.id(), event.id());
    }
    assert_eq!(first.annotations().len(), 1);
    assert_eq!(left.annotations().len(), 2);
    assert_eq!(right.annotations().len(), 2);
    assert_eq!(
        left.annotations().entries().next().unwrap().value(),
        ContextValue::String(Arc::from("left"))
    );
    assert_eq!(
        right.annotations().entries().next().unwrap().value(),
        ContextValue::String(Arc::from("right"))
    );
    assert_eq!(event.changes().operations().len(), 1);
    assert_eq!(event.system().sequence(), 3);
    assert!(event.lineage().is_none());
}

#[test]
fn deriving_a_new_change_event_retains_but_does_not_mutate_input_history() {
    let original = envelope(7, vec![added(0)]);
    let mut derived = original.derive(
        event_id(8),
        changes(vec![added(1)]),
        SystemMetadata::new(stream("transform/out"), 8),
    );
    derived
        .append_annotation(entry("processed", ContextValue::Bool(true)))
        .unwrap();
    assert!(!Arc::ptr_eq(original.event(), derived.event()));
    assert!(original.annotations().is_empty());
    assert_eq!(derived.annotations().len(), 1);
    assert_eq!(
        derived.event().lineage().unwrap().envelope_id(),
        original.id()
    );
    assert!(Arc::ptr_eq(
        derived.event().lineage().unwrap().system(),
        original.system()
    ));
    assert_eq!(original.event().changes().operations()[0].ordinal(), 0);
    assert_eq!(derived.event().changes().operations()[0].ordinal(), 1);
}

#[test]
fn context_branches_append_without_mutating_siblings_and_share_data() {
    let text: Arc<str> = Arc::from("value");
    let bytes: Arc<[u8]> = Arc::from([1, 2, 3]);
    let root = envelope(0, vec![added(0)]);
    let first = root
        .append_context(entry("key", ContextValue::String(text.clone())))
        .unwrap();
    let left = first
        .append_context(entry("key", ContextValue::Bytes(bytes.clone())))
        .unwrap();
    let right = first
        .append_context(entry("key", ContextValue::Bool(false)))
        .unwrap();
    assert!(root.context().is_empty());
    assert_eq!(first.context().len(), 1);
    assert_eq!(left.context().len(), 2);
    assert_eq!(right.context().len(), 2);
    let history: Vec<_> = left.context().entries().collect();
    assert_eq!(
        history.iter().map(ContextEntry::key).collect::<Vec<_>>(),
        ["key", "key"]
    );
    assert_eq!(
        history[0].contributor(),
        &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001ad")
            .expect("fixture UUID")
    );
    assert!(
        matches!(history[0].value(), ContextValue::Bytes(value) if Arc::ptr_eq(&value, &bytes))
    );
    assert!(
        matches!(history[1].value(), ContextValue::String(value) if Arc::ptr_eq(&value, &text))
    );
    assert_eq!(
        right.context().entries().next().unwrap().value(),
        ContextValue::Bool(false)
    );
    assert_eq!(
        first.context().entries().next().unwrap().value(),
        ContextValue::String(text)
    );
    assert_eq!(root.id(), left.id());
    assert!(Arc::ptr_eq(root.changes(), left.changes()));
    assert!(Arc::ptr_eq(left.changes(), right.changes()));
    assert!(Arc::ptr_eq(root.system(), left.system()));
    let signed = left
        .append_context(entry("signed", ContextValue::Signed(i64::MIN)))
        .unwrap();
    let unsigned = signed
        .append_context(entry("unsigned", ContextValue::Unsigned(u64::MAX)))
        .unwrap();
    let values: Vec<_> = unsigned
        .context()
        .entries()
        .map(|entry| entry.value())
        .collect();
    assert_eq!(values[0], ContextValue::Unsigned(u64::MAX));
    assert_eq!(values[1], ContextValue::Signed(i64::MIN));

    let payload = record(1, RecordImage::Full);
    let copy = payload.clone();
    assert_eq!(payload.payload().as_ptr(), copy.payload().as_ptr());
    assert_eq!(
        payload.schema().definition().as_ptr(),
        copy.schema().definition().as_ptr()
    );
}

#[test]
fn derivation_preserves_input_lineage_metadata_and_branch_context() {
    let timestamp = chrono::DateTime::from_timestamp(123, 0).unwrap();
    let root = ChangeEnvelope::new(
        event_id(41),
        changes(vec![added(0)]),
        SystemMetadata::new(stream("input/out"), 41)
            .with_timestamp(timestamp)
            .with_source_position(Bytes::from_static(b"position")),
    )
    .append_context(entry("source", ContextValue::Bool(true)))
    .unwrap();
    let derived = root.derive(
        EnvelopeId::try_new("transform", Bytes::from_static(b"1")).unwrap(),
        root.changes().clone(),
        SystemMetadata::new(stream("transform/out"), 0),
    );
    let next = derived.derive(
        event_id(42),
        derived.changes().clone(),
        SystemMetadata::new(stream("next/out"), 7),
    );
    assert_eq!(derived.context().len(), 1);
    assert_eq!(derived.system().sequence(), 0);
    assert_eq!(derived.system().stream().as_str(), "transform/out");
    assert_eq!(root.system().sequence(), 41);
    assert_eq!(root.system().timestamp(), Some(timestamp));
    assert_eq!(
        root.system().source_position().unwrap().as_ref(),
        b"position"
    );
    assert!(root.lineage().is_none());
    assert_eq!(derived.lineage().unwrap().envelope_id(), root.id());
    assert!(Arc::ptr_eq(
        derived.lineage().unwrap().system(),
        root.system()
    ));
    assert!(Arc::ptr_eq(
        next.lineage().unwrap().parent().unwrap(),
        derived.lineage().unwrap()
    ));
    assert!(Arc::ptr_eq(root.changes(), derived.changes()));
}

fn port(name: &str, direction: PortDirection, requirements: PipeRequirements) -> PortDescriptor {
    PortDescriptor::new(
        PortId::try_new(name).expect("valid fixture port ID"),
        direction,
        descriptor(),
        requirements,
    )
}

#[test]
fn port_negotiation_checks_directions_and_the_full_schema() {
    let output = port("out", PortDirection::Output, PipeRequirements::default());
    let input = port("in", PortDirection::Input, PipeRequirements::default());
    assert!(validate_connection(&output, &input).is_ok());
    assert!(matches!(
        validate_connection(&input, &output),
        Err(ContractError::WrongPortDirection { .. })
    ));
    for schema in [
        descriptor_with("example.meter", 2, "meter-bin-v1", b"id:u8,value:u16be"),
        descriptor_with("example.meter", 1, "other", b"id:u8,value:u16be"),
        descriptor_with("example.meter", 1, "meter-bin-v1", b"other-definition"),
    ] {
        let other = PortDescriptor::new(
            input.id().clone(),
            PortDirection::Input,
            schema,
            PipeRequirements::default(),
        );
        assert!(matches!(
            validate_connection(&output, &other),
            Err(ContractError::SchemaMismatch { .. })
        ));
    }
    assert!(matches!(
        ComponentDescriptor::try_new(
            fixture_support::component_id(1017),
            vec![
                input.clone(),
                PortDescriptor::new(
                    input.id().clone(),
                    PortDirection::Output,
                    descriptor(),
                    PipeRequirements::default()
                )
            ]
        ),
        Err(ContractError::DuplicatePort { .. })
    ));
}

#[test]
fn accepted_reaction_never_upgrades_to_handled() {
    use PipeCapability::*;
    let (accepted, handled) = (ReactionCompletion::Accepted, ReactionCompletion::Handled);
    for required in [ExplicitAcknowledgement, Transactions, ExactlyOnce] {
        let requirements = PipeRequirements::new([required]);
        assert!(matches!(
            validate_reaction_completion(accepted, &requirements),
            Err(ContractError::InsufficientReactionCompletion { actual: ReactionCompletion::Accepted, required: r }) if r == required
        ));
        assert!(validate_reaction_completion(handled, &requirements).is_ok());
    }
    assert!(validate_reaction_completion(accepted, &PipeRequirements::default()).is_ok());
}

#[test]
fn public_data_and_trait_objects_are_send_and_sync() {
    fn assert_send_sync<T: Send + Sync + ?Sized>() {}
    assert_send_sync::<ChangeEnvelope>();
    assert_send_sync::<ChangeSet>();
    assert_send_sync::<ProcessingContext>();
    assert_send_sync::<dyn RecordValidator>();
}
