// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::GraphChangeCodec;
use drasi_core_types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};

#[test]
fn bounded_bulk_writes_preserve_exact_limits_without_partial_writes() {
    let mut buffer = LimitedBuffer {
        bytes: Vec::new(),
        limit: 3,
        exceeded: false,
    };
    buffer.write_all(&[1, 2]).unwrap();
    assert!(buffer.write_all(&[3, 4]).is_err());
    assert_eq!(buffer.bytes, [1, 2]);
    assert!(buffer.exceeded);
    buffer.write_all(&[3]).unwrap();
    buffer.write_all(&[]).unwrap();
    assert_eq!(buffer.bytes, [1, 2, 3]);
    assert!(buffer.write_all(&[4]).is_err());
    assert_eq!(buffer.bytes, [1, 2, 3]);
}

fn codec(limit: usize) -> BinaryEnvelopeCodec {
    let mut codec = BinaryEnvelopeCodec::new(NonZeroUsize::new(limit).unwrap());
    codec.register_schema(GraphChangeCodec::schema()).unwrap();
    codec
}

#[test]
fn binary_lineage_depth_is_bounded_before_encoding_and_restoration() {
    let codec = codec(4 * 1024 * 1024);
    let mut input = envelope();
    while input.lineage_depth() < crate::MAX_LINEAGE_DEPTH {
        input = input
            .try_derive(
                input.id().clone(),
                input.changes().clone(),
                input.system().as_ref().clone(),
            )
            .unwrap();
    }
    let encoded = codec.encode(&input).unwrap();
    assert_eq!(
        codec.decode(&encoded).unwrap().lineage_depth(),
        crate::MAX_LINEAGE_DEPTH
    );
    let too_deep = input.derive(
        input.id().clone(),
        input.changes().clone(),
        input.system().as_ref().clone(),
    );
    assert!(codec.encode(&too_deep).is_err());
    assert!(BinaryEnvelopeCodec::encoded_size(&too_deep).is_err());
    let mut frame: Frame<'_> = decode_bounded_messagepack(&encoded, 4 * 1024 * 1024).unwrap();
    frame.lineage.push((
        Identity::envelope(input.id()),
        Metadata::from(input.system().as_ref()),
    ));
    let oversized = rmp_serde::to_vec_named(&frame).unwrap();
    assert!(matches!(
        codec.decode(&oversized),
        Err(BinaryEnvelopeCodecError::Contract(
            ContractError::LineageTooDeep { .. }
        ))
    ));
}

fn envelope() -> ChangeEnvelope {
    let changes = [1, 2].map(|value| SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("source", &format!("node-{value}")),
                labels: Arc::from([Arc::from("Node")]),
                effective_from: 1234,
            },
            properties: ElementPropertyMap::new(),
        },
    });
    let source = GraphChangeCodec::encode_changes(
        &changes,
        StreamId::try_new("source").unwrap(),
        7,
        Some(DateTime::from_timestamp(-123, 987654321).unwrap()),
    )
    .unwrap();
    let first = source.derive(
        EnvelopeId::try_new("opaque", Bytes::from_static(&[255, 0, 128])).unwrap(),
        source.changes().clone(),
        SystemMetadata::new(StreamId::try_new("first").unwrap(), u64::MAX)
            .with_source_position(Bytes::from_static(&[255, 0, 128])),
    );
    let mut result = first.derive(
        EnvelopeId::try_new("second", Bytes::from_static(b"derived")).unwrap(),
        first.changes().clone(),
        SystemMetadata::new(StreamId::try_new("second").unwrap(), 1),
    );
    for value in [
        ContextValue::Bool(false),
        ContextValue::Signed(i64::MIN),
        ContextValue::Unsigned(u64::MAX),
        ContextValue::String(Arc::from("unicode \u{2603}")),
        ContextValue::Bytes(Arc::from([255, 0, 128])),
    ] {
        result
            .append_annotation(
                ContextEntry::try_new(
                    ComponentId::try_new("00000000-0000-4000-8000-000000000001").unwrap(),
                    "same-key",
                    value,
                )
                .unwrap(),
            )
            .unwrap();
    }
    result
}

#[test]
fn binary_roundtrip_preserves_the_entire_storage_projection_and_branch_isolation() {
    let codec = codec(32_768);
    let original = envelope();
    let encoded = codec.encode(&original).unwrap();
    let decoded = codec.decode(&encoded).unwrap();
    let mut storage = EnvelopeCodec::new(NonZeroUsize::new(32_768).unwrap());
    storage.register_schema(GraphChangeCodec::schema()).unwrap();
    let persisted = storage.encode(&original).unwrap();
    assert_eq!(
        storage.encode(&decoded).unwrap(),
        persisted,
        "records, system metadata, lineage, annotation order and context identity"
    );
    assert_eq!(codec.encode(&decoded).unwrap(), encoded);
    assert!(storage.decode(&encoded).is_err());
    assert!(codec.decode(&persisted).is_err());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&persisted).unwrap()["format"],
        EnvelopeCodec::VERSION
    );
    let mut branch = decoded.clone();
    branch
        .append_annotation(
            ContextEntry::try_new(
                ComponentId::try_new("00000000-0000-4000-8000-000000000002").unwrap(),
                "only-here",
                ContextValue::Bool(true),
            )
            .unwrap(),
        )
        .unwrap();
    assert_eq!(codec.encode(&decoded).unwrap(), encoded);
    assert_eq!(branch.annotations().len(), decoded.annotations().len() + 1);
}

#[test]
fn wire_bytes_borrow_the_frame_and_use_bulk_binary_not_integer_arrays() {
    let codec = codec(256_000);
    let encoded = codec.encode(&envelope()).unwrap();
    let mut frame: Frame<'_> = decode_bounded_messagepack(&encoded, 256_000).unwrap();
    assert!(matches!(frame.id.value.0, Cow::Borrowed(_)));
    assert!(matches!(frame.schema.definition.0, Cow::Borrowed(_)));
    let Operation::Add { after, .. } = &frame.operations[0] else {
        unreachable!()
    };
    assert!(matches!(after.bytes.0, Cow::Borrowed(_)));
    assert!(matches!(
        frame.annotations[0].value,
        Value::Bytes(Buffer(Cow::Borrowed(_)))
    ));
    frame.annotations[0].value = Value::Bytes(Buffer::borrowed(&[]));
    let empty = encode_bounded_messagepack(&frame, 256_000).unwrap();
    let bytes = vec![255; 65_536];
    frame.annotations[0].value = Value::Bytes(Buffer::borrowed(&bytes));
    let full = encode_bounded_messagepack(&frame, 256_000).unwrap();
    assert_eq!(
        full.len() - empty.len(),
        bytes.len() + 3,
        "bin32 versus bin8 header, with exactly one byte per payload byte"
    );
    assert_eq!(
        codec
            .decode(&full)
            .unwrap()
            .annotations()
            .entries()
            .next()
            .unwrap()
            .value(),
        ContextValue::Bytes(Arc::from(bytes))
    );
}

#[test]
fn exact_limits_truncation_and_trailing_frames_are_rejected() {
    let envelope = envelope();
    let encoded = codec(32_768).encode(&envelope).unwrap();
    assert_eq!(codec(encoded.len()).encode(&envelope).unwrap(), encoded);
    assert!(codec(encoded.len()).decode(&encoded).is_ok());
    assert!(matches!(
        codec(encoded.len() - 1).encode(&envelope),
        Err(BinaryEnvelopeCodecError::SizeLimit { .. })
    ));
    assert!(matches!(
        codec(encoded.len() - 1).decode(&encoded),
        Err(BinaryEnvelopeCodecError::SizeLimit { .. })
    ));
    for len in 0..encoded.len() {
        assert!(
            codec(32_768).decode(&encoded[..len]).is_err(),
            "prefix {len}"
        );
    }
    for suffix in [&[0xc0][..], &[0x91][..], &[0xc6, 0xff][..]] {
        let mut extra = encoded.clone();
        extra.extend_from_slice(suffix);
        assert!(codec(32_768).decode(&extra).is_err());
    }
}

#[test]
fn invalid_fields_still_use_schema_record_and_change_set_validation() {
    let codec = codec(32_768);
    let encoded = codec.encode(&envelope()).unwrap();
    for fault in [
        "version",
        "schema",
        "definition",
        "encoding",
        "identity",
        "image",
        "ordinal",
        "annotation",
        "record",
    ] {
        let mut frame: Frame<'_> = decode_bounded_messagepack(&encoded, 32_768).unwrap();
        match fault {
            "version" => frame.format = BinaryEnvelopeCodec::VERSION + 1,
            "schema" => frame.schema.id = Cow::Borrowed("unknown"),
            "definition" => frame.schema.definition = Buffer::borrowed(&[255]),
            "encoding" => frame.schema.encoding = Cow::Borrowed("wrong"),
            "annotation" => frame.annotations[0].contributor = Cow::Borrowed("invalid id"),
            "ordinal" => {
                let Operation::Add { ordinal: first, .. } = frame.operations[0] else {
                    unreachable!()
                };
                let Operation::Add { ordinal, .. } = &mut frame.operations[1] else {
                    unreachable!()
                };
                *ordinal = first;
            }
            _ => {
                let Operation::Add { after, .. } = &mut frame.operations[0] else {
                    unreachable!()
                };
                match fault {
                    "identity" => after.identity.value = Buffer::borrowed(&[255]),
                    "image" => after.kind = 99,
                    "record" => after.bytes = Buffer::borrowed(&[255]),
                    _ => unreachable!(),
                }
            }
        }
        let changed = encode_bounded_messagepack(&frame, 32_768).unwrap();
        assert!(codec.decode(&changed).is_err(), "{fault}");
    }
    for field in ["unknown-field", "format"] {
        let mut changed = encoded.clone();
        assert!((0x80..0x8f).contains(&changed[0]));
        changed[0] += 1;
        changed.extend_from_slice(&encode_bounded_messagepack(&field, 64).unwrap());
        changed.push(2);
        assert!(
            codec.decode(&changed).is_err(),
            "unexpected/duplicate {field}"
        );
    }
}

#[test]
fn framing_bounds_lengths_and_nesting_before_allocating_collections() {
    for bytes in [
        vec![0xc6, 255, 255, 255, 255],
        vec![0xdb, 255, 255, 255, 255],
        vec![0xdd, 255, 255, 255, 255],
        vec![0xdf, 255, 255, 255, 255],
        vec![0xc9, 255, 255, 255, 255],
        vec![0xc1],
    ] {
        assert!(decode_bounded_messagepack::<serde::de::IgnoredAny>(&bytes, 64).is_err());
    }
    let mut nested = vec![0x91; 1024];
    nested.push(0xc0);
    assert!(decode_bounded_messagepack::<serde::de::IgnoredAny>(&nested, 2048).is_err());
    for size in [0, 31, 32, 255, 256, 65_535, 65_536] {
        let value = serde_bytes::ByteBuf::from(vec![128; size]);
        let encoded = encode_bounded_messagepack(&value, size + 5).unwrap();
        let decoded: serde_bytes::ByteBuf =
            decode_bounded_messagepack(&encoded, encoded.len()).unwrap();
        assert_eq!(decoded, value);
        assert!(encode_bounded_messagepack(&value, encoded.len() - 1).is_err());
    }
}

#[test]
fn binary_preserves_replace_patch_partial_images_and_identity_only_deletes() {
    use crate::{RecordValidationError, RecordValidator, SchemaId, SchemaVersion};

    struct Validator;
    impl RecordValidator for Validator {
        fn validate_identity(
            &self,
            _: &SchemaDescriptor,
            id: &RecordId,
        ) -> std::result::Result<(), RecordValidationError> {
            if id.namespace() == "rows" && id.value().as_ref() == [1] {
                Ok(())
            } else {
                Err(RecordValidationError::new(
                    "identity",
                    "expected rows key 1",
                ))
            }
        }
        fn validate(
            &self,
            schema: &SchemaDescriptor,
            id: &RecordId,
            _: RecordImage,
            bytes: &[u8],
        ) -> std::result::Result<(), RecordValidationError> {
            self.validate_identity(schema, id)?;
            if bytes.len() == 3 && bytes[0] == 1 {
                Ok(())
            } else {
                Err(RecordValidationError::new(
                    "payload",
                    "expected three bytes and matching key",
                ))
            }
        }
    }
    let schema = Arc::new(Schema::new(
        SchemaDescriptor::try_new(
            SchemaId::try_new("test.images").unwrap(),
            SchemaVersion::try_new(1).unwrap(),
            "three-bytes",
            Bytes::from_static(b"key,value;full-patch-partial"),
        )
        .unwrap(),
        Arc::new(Validator),
    ));
    let identity = RecordId::try_new("rows", Bytes::from_static(&[1])).unwrap();
    let record = |image| {
        Record::try_new(
            &schema,
            identity.clone(),
            image,
            Bytes::from_static(&[1, 0, 255]),
        )
        .unwrap()
    };
    let reference = RecordReference::try_new(&schema, identity.clone()).unwrap();
    let changes = ChangeSet::try_new(
        ChangeSetId::try_new("changes", Bytes::from_static(b"all-kinds")).unwrap(),
        schema.descriptor().clone(),
        vec![
            ChangeOperation::Added {
                ordinal: 1,
                after: record(RecordImage::Full),
            },
            ChangeOperation::Updated {
                ordinal: 2,
                before: Some(record(RecordImage::Partial)),
                after: record(RecordImage::Full),
                semantics: UpdateSemantics::Replace,
            },
            ChangeOperation::Updated {
                ordinal: 3,
                before: None,
                after: record(RecordImage::Patch),
                semantics: UpdateSemantics::Patch,
            },
            ChangeOperation::Deleted {
                ordinal: 4,
                identity: reference.clone(),
                before: Some(record(RecordImage::Full)),
            },
            ChangeOperation::Deleted {
                ordinal: 5,
                identity: reference,
                before: None,
            },
        ],
    )
    .unwrap();
    let original = ChangeEnvelope::new(
        EnvelopeId::try_new("images", Bytes::from_static(b"event")).unwrap(),
        changes,
        SystemMetadata::new(StreamId::try_new("images/out").unwrap(), 1),
    );
    let mut codec = BinaryEnvelopeCodec::new(NonZeroUsize::new(32_768).unwrap());
    codec.register_schema(schema.clone()).unwrap();
    let decoded = codec.decode(&codec.encode(&original).unwrap()).unwrap();
    assert_eq!(
        decoded.changes().operations(),
        original.changes().operations()
    );
    let mut stored = EnvelopeCodec::new(NonZeroUsize::new(32_768).unwrap());
    stored.register_schema(schema).unwrap();
    assert_eq!(
        stored.encode(&decoded).unwrap(),
        stored.encode(&original).unwrap()
    );
}

mod control {
    use super::*;
    use crate::{RecordValidationError, RecordValidator, SchemaId, SchemaVersion};

    struct NoRecords;

    impl RecordValidator for NoRecords {
        fn validate_identity(
            &self,
            _: &SchemaDescriptor,
            _: &RecordId,
        ) -> std::result::Result<(), RecordValidationError> {
            Err(RecordValidationError::new("identity", "no records"))
        }

        fn validate(
            &self,
            schema: &SchemaDescriptor,
            id: &RecordId,
            _: RecordImage,
            _: &[u8],
        ) -> std::result::Result<(), RecordValidationError> {
            self.validate_identity(schema, id)
        }
    }

    fn schema() -> Arc<Schema> {
        Arc::new(Schema::new(
            SchemaDescriptor::try_new(
                SchemaId::try_new("test.control").unwrap(),
                SchemaVersion::try_new(1).unwrap(),
                "none",
                Bytes::from_static(b"empty"),
            )
            .unwrap(),
            Arc::new(NoRecords),
        ))
    }

    fn codec(limit: usize) -> BinaryEnvelopeCodec {
        let mut codec = BinaryEnvelopeCodec::new(NonZeroUsize::new(limit).unwrap());
        codec.register_schema(schema()).unwrap();
        codec
    }

    fn control(kind: &str, payload: &[u8]) -> ControlMessage {
        ControlMessage::try_new(kind, Bytes::copy_from_slice(payload)).unwrap()
    }

    fn metadata(stream: &str, sequence: u64) -> SystemMetadata {
        SystemMetadata::new(StreamId::try_new(stream).unwrap(), sequence)
    }

    fn envelope(
        current: Option<ControlMessage>,
        historical: Option<ControlMessage>,
    ) -> ChangeEnvelope {
        let changes = ChangeSet::try_new(
            ChangeSetId::try_new("changes", Bytes::from_static(b"empty")).unwrap(),
            schema().descriptor().clone(),
            Vec::new(),
        )
        .unwrap();
        let mut source = metadata("source", 1);
        if let Some(control) = historical {
            source = source.with_control(control);
        }
        let input = ChangeEnvelope::new(
            EnvelopeId::try_new("source", Bytes::from_static(b"event")).unwrap(),
            changes.clone(),
            source,
        );
        let mut output = metadata("output", 2);
        if let Some(control) = current {
            output = output.with_control(control);
        }
        input.derive(
            EnvelopeId::try_new("output", Bytes::from_static(b"event")).unwrap(),
            changes,
            output,
        )
    }

    #[test]
    fn uuid_wire_version_rejects_the_previous_format() {
        assert_eq!(BinaryEnvelopeCodec::VERSION, 3);
        let codec = codec(4096);
        let encoded = codec.encode(&envelope(None, None)).unwrap();
        let mut frame: Frame<'_> = decode_bounded_messagepack(&encoded, 4096).unwrap();
        assert_eq!(frame.format, BinaryEnvelopeCodec::VERSION);
        for version in [1, 2] {
            frame.format = version;
            let changed = encode_bounded_messagepack(&frame, 4096).unwrap();
            assert!(matches!(
                codec.decode(&changed),
                Err(BinaryEnvelopeCodecError::Version(actual)) if actual == version
            ));
        }
    }

    #[test]
    fn roundtrip_preserves_current_and_historical_controls_exactly() {
        let codec = codec(4096);
        let mut storage = EnvelopeCodec::new(NonZeroUsize::new(4096).unwrap());
        storage.register_schema(schema()).unwrap();
        let payloads: [&[u8]; 3] = [&[], b"payload", &[255, 0, 128, 10]];
        for payload in payloads {
            let current = control("custom/reevaluate", payload);
            let historical = control("custom/history", &[9, 0, 255]);
            let original = envelope(Some(current.clone()), Some(historical.clone()));
            let encoded = codec.encode(&original).unwrap();
            let decoded = codec.decode(&encoded).unwrap();
            assert_eq!(decoded.system().control(), Some(&current));
            assert_eq!(
                decoded.lineage().unwrap().system().control(),
                Some(&historical)
            );
            assert_eq!(codec.encode(&decoded).unwrap(), encoded);
            assert_eq!(
                storage.encode(&decoded).unwrap(),
                storage.encode(&original).unwrap()
            );
        }
        let decoded = codec
            .decode(
                &codec
                    .encode(&envelope(None, Some(control("custom/history", &[]))))
                    .unwrap(),
            )
            .unwrap();
        assert!(decoded.system().control().is_none());
        assert_eq!(
            decoded
                .lineage()
                .unwrap()
                .system()
                .control()
                .unwrap()
                .kind(),
            "custom/history"
        );
    }

    #[test]
    fn control_wire_fields_borrow_the_frame_and_use_binary_payloads() {
        let codec = codec(256_000);
        let bytes = vec![255; 65_536];
        let encoded = codec
            .encode(&envelope(
                Some(control("custom/current", &bytes)),
                Some(control("custom/history", &[1])),
            ))
            .unwrap();
        let frame: Frame<'_> = decode_bounded_messagepack(&encoded, 256_000).unwrap();
        let current = frame.system.control.as_ref().unwrap();
        assert!(matches!(current.kind, Cow::Borrowed(_)));
        assert!(matches!(current.payload.0, Cow::Borrowed(_)));
        assert_eq!(current.payload.0.len(), bytes.len());
        assert!(frame.lineage[0].1.control.is_some());
        let empty = codec
            .encode(&envelope(
                Some(control("custom/current", &[])),
                Some(control("custom/history", &[1])),
            ))
            .unwrap();
        assert_eq!(
            encoded.len() - empty.len(),
            bytes.len() + 3,
            "bin32 versus bin8 header, with exactly one byte per payload byte"
        );
    }

    #[test]
    fn decode_rejects_invalid_control_kinds_in_current_and_lineage_metadata() {
        let codec = codec(4096);
        let encoded = codec
            .encode(&envelope(
                Some(control("custom/current", b"c")),
                Some(control("custom/history", b"h")),
            ))
            .unwrap();
        for kind in ["", "has space", "line\nbreak", "nul\u{0}"] {
            for lineage in [false, true] {
                let mut frame: Frame<'_> = decode_bounded_messagepack(&encoded, 4096).unwrap();
                let metadata = if lineage {
                    &mut frame.lineage[0].1
                } else {
                    &mut frame.system
                };
                metadata.control.as_mut().unwrap().kind = Cow::Borrowed(kind);
                let changed = encode_bounded_messagepack(&frame, 4096).unwrap();
                assert!(
                    matches!(
                        codec.decode(&changed),
                        Err(BinaryEnvelopeCodecError::Contract(
                            ContractError::InvalidIdentifier { .. }
                        ))
                    ),
                    "{kind:?} lineage={lineage}"
                );
            }
        }
    }

    fn patched(encoded: &[u8], from: &[u8], to: &[u8], occurrence: usize) -> Vec<u8> {
        let position = encoded
            .windows(from.len())
            .enumerate()
            .filter(|(_, window)| *window == from)
            .map(|(position, _)| position)
            .nth(occurrence)
            .unwrap();
        let mut changed = encoded.to_vec();
        changed.splice(position..position + from.len(), to.iter().copied());
        changed
    }

    fn ordered(current: ChangeOrdering, historical: ChangeOrdering) -> ChangeEnvelope {
        let changes = ChangeSet::try_new(
            ChangeSetId::try_new("changes", Bytes::from_static(b"empty")).unwrap(),
            schema().descriptor().clone(),
            Vec::new(),
        )
        .unwrap();
        let input = ChangeEnvelope::new(
            EnvelopeId::try_new("source", Bytes::from_static(b"event")).unwrap(),
            changes.clone(),
            metadata("source", 1).with_ordering(historical),
        );
        input.derive(
            EnvelopeId::try_new("output", Bytes::from_static(b"event")).unwrap(),
            changes,
            metadata("output", 2).with_ordering(current),
        )
    }

    #[test]
    fn roundtrip_preserves_ordering_in_current_and_lineage_metadata() {
        let codec = codec(4096);
        for (current, historical) in [
            (ChangeOrdering::EventTime, ChangeOrdering::ProducerSequence),
            (ChangeOrdering::ProducerSequence, ChangeOrdering::EventTime),
            (
                ChangeOrdering::ProducerSequence,
                ChangeOrdering::ProducerSequence,
            ),
        ] {
            let original = ordered(current, historical);
            let encoded = codec.encode(&original).unwrap();
            let frame: Frame<'_> = decode_bounded_messagepack(&encoded, 4096).unwrap();
            assert_eq!(frame.format, BinaryEnvelopeCodec::VERSION);
            assert_eq!(frame.system.ordering, current);
            assert_eq!(frame.lineage[0].1.ordering, historical);
            let decoded = codec.decode(&encoded).unwrap();
            assert_eq!(decoded.system().ordering(), current);
            assert_eq!(decoded.lineage().unwrap().system().ordering(), historical);
            assert_eq!(codec.encode(&decoded).unwrap(), encoded);
            let replay = decoded.reemit(3).unwrap();
            let replayed = codec.decode(&codec.encode(&replay).unwrap()).unwrap();
            assert_eq!(replayed.system().ordering(), current);
            assert_eq!(replayed.lineage().unwrap().system().ordering(), historical);
        }
        let encoded = codec.encode(&envelope(None, None)).unwrap();
        let frame: Frame<'_> = decode_bounded_messagepack(&encoded, 4096).unwrap();
        assert_eq!(frame.system.ordering, ChangeOrdering::EventTime);
        assert_eq!(frame.lineage[0].1.ordering, ChangeOrdering::EventTime);
    }

    #[test]
    fn wire_ordering_uses_named_variant_strings_and_rejects_invalid_values() {
        let codec = codec(4096);
        let encoded = codec
            .encode(&ordered(
                ChangeOrdering::ProducerSequence,
                ChangeOrdering::EventTime,
            ))
            .unwrap();
        let mut event_time = vec![0xa9];
        event_time.extend_from_slice(b"EventTime");
        let mut producer_sequence = vec![0xb0];
        producer_sequence.extend_from_slice(b"ProducerSequence");
        let mut key = vec![0xa8];
        key.extend_from_slice(b"ordering");
        assert_eq!(
            encoded
                .windows(producer_sequence.len())
                .filter(|window| *window == producer_sequence.as_slice())
                .count(),
            1
        );
        assert_eq!(
            encoded
                .windows(event_time.len())
                .filter(|window| *window == event_time.as_slice())
                .count(),
            1
        );

        let mut unknown = vec![0xa9];
        unknown.extend_from_slice(b"EventTimf");
        let mut lowercase = vec![0xa9];
        lowercase.extend_from_slice(b"eventtime");
        for invalid in [unknown, lowercase, vec![0xc0], vec![0xc3]] {
            let lineage = patched(&encoded, &event_time, &invalid, 0);
            assert!(codec.decode(&lineage).is_err(), "{invalid:?} lineage");
            let current = patched(&encoded, &producer_sequence, &invalid, 0);
            assert!(codec.decode(&current).is_err(), "{invalid:?} current");
        }
        let mut renamed = vec![0xa8];
        renamed.extend_from_slice(b"orderinh");
        for occurrence in [0, 1] {
            assert!(codec
                .decode(&patched(&encoded, &key, &renamed, occurrence))
                .is_err());
        }
    }

    #[test]
    fn ordering_adds_bounded_wire_bytes_without_relaxing_limits() {
        let value = ordered(ChangeOrdering::ProducerSequence, ChangeOrdering::EventTime);
        let encoded = codec(1 << 20).encode(&value).unwrap();
        assert_eq!(
            BinaryEnvelopeCodec::encoded_size(&value).unwrap(),
            encoded.len()
        );
        assert!(codec(encoded.len()).decode(&encoded).is_ok());
        assert!(matches!(
            codec(encoded.len() - 1).encode(&value),
            Err(BinaryEnvelopeCodecError::SizeLimit { .. })
        ));
        assert!(matches!(
            codec(encoded.len() - 1).decode(&encoded),
            Err(BinaryEnvelopeCodecError::SizeLimit { .. })
        ));
    }

    #[test]
    fn encoded_size_and_frame_limit_include_current_and_historical_controls() {
        let large = vec![255; 512];
        let with_controls = envelope(
            Some(control("custom/current", &large)),
            Some(control("custom/history", &large)),
        );
        let without = envelope(None, None);
        let encoded = codec(1 << 20).encode(&with_controls).unwrap();
        assert_eq!(
            BinaryEnvelopeCodec::encoded_size(&with_controls).unwrap(),
            encoded.len()
        );
        assert!(
            encoded.len() > BinaryEnvelopeCodec::encoded_size(&without).unwrap() + 2 * large.len()
        );
        assert_eq!(
            codec(encoded.len()).encode(&with_controls).unwrap(),
            encoded
        );
        assert!(codec(encoded.len()).decode(&encoded).is_ok());
        assert!(matches!(
            codec(encoded.len() - 1).encode(&with_controls),
            Err(BinaryEnvelopeCodecError::SizeLimit { .. })
        ));
        assert!(matches!(
            codec(encoded.len() - 1).decode(&encoded),
            Err(BinaryEnvelopeCodecError::SizeLimit { .. })
        ));
    }
}
