// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use drasi_core_types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue,
};

const SOURCE_ID: &str = "5c3e49cc-32f8-5b75-888d-30b75b572221";
const OTHER_SOURCE_ID: &str = "9a7efebd-4820-5bea-9eb3-17e12e60b60a";

fn limits(changes: usize, bytes: usize) -> SourceTransactionLimits {
    SourceTransactionLimits {
        max_changes: NonZeroUsize::new(changes).unwrap(),
        max_bytes: NonZeroUsize::new(bytes).unwrap(),
        max_duration_ms: NonZeroU64::new(10_000).unwrap(),
    }
}

fn element(source: &str, id: &str, time: u64) -> Element {
    Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new(source, id),
            labels: Arc::from([Arc::from("Person")]),
            effective_from: time,
        },
        properties: ElementPropertyMap::new(),
    }
}

fn change(source: &str, id: &str) -> SourceChange {
    SourceChange::Insert {
        element: element(source, id, 1000),
    }
}

fn builder(limits: SourceTransactionLimits, count: usize) -> SourceTransactionBuilder {
    let mut builder = SourceTransactionBuilder::new(
        &drasi_core_types::ComponentId::try_new("5c3e49cc-32f8-5b75-888d-30b75b572221")
            .expect("fixture UUID"),
        limits,
    )
    .unwrap();
    for index in 0..count {
        builder.push(change(SOURCE_ID, &index.to_string())).unwrap();
    }
    builder
}

fn commit(builder: SourceTransactionBuilder) -> Result<SourceTransaction, SourceTransactionError> {
    builder.commit(
        Bytes::from_static(b"transaction"),
        Bytes::from_static(b"commit-position"),
    )
}

fn timestamp() -> DateTime<Utc> {
    DateTime::from_timestamp_millis(1000).unwrap()
}

fn stream() -> StreamId {
    StreamId::try_new("source-output").unwrap()
}

fn envelope(count: usize) -> ChangeEnvelope {
    commit(builder(limits(10, 4096), count))
        .unwrap()
        .into_envelope(stream(), 7, timestamp())
        .unwrap()
}

fn wire_size(envelope: &ChangeEnvelope) -> usize {
    let metadata = SourceTransactionCodec::metadata(envelope).unwrap().unwrap();
    (envelope
        .changes()
        .operations()
        .iter()
        .map(operation_bytes)
        .sum::<u64>()
        + metadata_bytes(
            metadata.source_id(),
            metadata.transaction_id(),
            metadata.position(),
        )) as usize
}

fn marker(envelope: &ChangeEnvelope) -> ContextEntry {
    envelope
        .annotations()
        .entries()
        .find(|entry| entry.key() == TRANSACTION_CONTEXT)
        .unwrap()
}

fn marker_with(
    envelope: &ChangeEnvelope,
    edit: impl FnOnce(&mut serde_json::Value),
) -> ContextEntry {
    let ContextValue::Bytes(bytes) = marker(envelope).value() else {
        panic!("marker bytes");
    };
    let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    edit(&mut value);
    ContextEntry::try_new(
        ComponentId::try_new("d8ec5b56-62a2-5b2a-971b-874c25303574").unwrap(),
        TRANSACTION_CONTEXT,
        ContextValue::Bytes(Arc::from(serde_json::to_vec(&value).unwrap())),
    )
    .unwrap()
}

/// An ordinary graph batch given a well-formed marker for its own change set,
/// standing in for a producer that never validated a source transaction.
fn forged(changes: &[SourceChange], source: &str) -> ChangeEnvelope {
    let batch = GraphChangeCodec::encode_changes(changes, stream(), 7, Some(timestamp())).unwrap();
    let positioned = batch.derive(
        batch.id().clone(),
        batch.changes().clone(),
        batch
            .system()
            .as_ref()
            .clone()
            .with_source_position(Bytes::from_static(b"commit-position")),
    );
    envelope_with_marker(&positioned, source)
}

fn envelope_with_marker(input: &ChangeEnvelope, source: &str) -> ChangeEnvelope {
    let id = input.changes().id();
    let context = TransactionContext {
        version: 1,
        change_set_namespace: id.namespace().to_owned(),
        change_set_value: id.value().to_vec(),
        source_id: ComponentId::try_new(source).expect("fixture UUID"),
        transaction_id: b"transaction".to_vec(),
        position: b"commit-position".to_vec(),
        operations: input.changes().operations().len() as u64,
        complete: true,
    };
    input
        .append_context(
            ContextEntry::try_new(
                ComponentId::try_new(source).unwrap(),
                TRANSACTION_CONTEXT,
                ContextValue::Bytes(Arc::from(serde_json::to_vec(&context).unwrap())),
            )
            .unwrap(),
        )
        .unwrap()
}

#[tokio::test]
async fn one_ordered_mixed_transaction_is_plain_standard_graph_records() {
    let changes = vec![
        change(SOURCE_ID, "0"),
        SourceChange::update_with_removals(
            element(SOURCE_ID, "0", 2000),
            ["gone".to_string()].into(),
        )
        .unwrap(),
        SourceChange::replace(element(SOURCE_ID, "0", 3000)),
        SourceChange::update(element(SOURCE_ID, "0", 4000)),
        SourceChange::Delete {
            metadata: ElementMetadata {
                reference: ElementReference::new(SOURCE_ID, "0"),
                labels: Arc::from([Arc::from("Person")]),
                effective_from: 5000,
            },
        },
    ];
    let mut assembly = SourceTransactionBuilder::new(
        &drasi_core_types::ComponentId::try_new("5c3e49cc-32f8-5b75-888d-30b75b572221")
            .expect("fixture UUID"),
        limits(8, 4096),
    )
    .unwrap();
    for change in &changes {
        assembly.push(change.clone()).unwrap();
    }
    let envelope = commit(assembly)
        .unwrap()
        .into_envelope(stream(), 1, timestamp())
        .unwrap();

    // The data is the standard graph schema and operation shapes, in order.
    assert_eq!(
        envelope.changes().schema(),
        GraphChangeCodec::schema().descriptor()
    );
    assert_eq!(
        SourceTransactionCodec::schema().descriptor(),
        GraphChangeCodec::schema().descriptor()
    );
    let shapes: Vec<_> = envelope
        .changes()
        .operations()
        .iter()
        .map(|operation| match operation {
            ChangeOperation::Added { ordinal, after } => (*ordinal, "add", after.image()),
            ChangeOperation::Updated {
                ordinal,
                after,
                semantics: UpdateSemantics::Patch,
                ..
            } => (*ordinal, "patch", after.image()),
            ChangeOperation::Updated {
                ordinal,
                after,
                semantics: UpdateSemantics::Replace,
                ..
            } => (*ordinal, "replace", after.image()),
            ChangeOperation::Deleted {
                ordinal, before, ..
            } => (*ordinal, "delete", before.as_ref().unwrap().image()),
        })
        .collect();
    assert_eq!(
        shapes,
        vec![
            (0, "add", RecordImage::Full),
            (1, "patch", RecordImage::Patch),
            (2, "replace", RecordImage::Full),
            (3, "patch", RecordImage::Patch),
            (4, "delete", RecordImage::Partial),
        ]
    );
    assert_eq!(
        GraphChangeCodec::decode_changes(&envelope).unwrap(),
        changes
    );
    assert!(SourceTransactionCodec::is_complete_transaction(&envelope));
    let restored = SourceTransactionCodec::decode(&envelope, limits(8, 4096)).unwrap();
    assert_eq!(restored.into_changes(), changes);

    // An update that sets and removes one property is malformed and poisons assembly.
    let mut assembly = SourceTransactionBuilder::new(
        &drasi_core_types::ComponentId::try_new("5c3e49cc-32f8-5b75-888d-30b75b572221")
            .expect("fixture UUID"),
        limits(8, 4096),
    )
    .unwrap();
    let mut conflicting = element(SOURCE_ID, "0", 2000);
    if let Element::Node { properties, .. } = &mut conflicting {
        properties.insert("both", ElementValue::Null);
    }
    assert!(matches!(
        assembly.push(SourceChange::Update {
            element: conflicting,
            removed_properties: ["both".to_string()].into(),
        }),
        Err(SourceTransactionError::InvalidChange(_))
    ));
    assert!(matches!(
        assembly.push(change(SOURCE_ID, "1")),
        Err(SourceTransactionError::Interrupted)
    ));
}

#[tokio::test]
async fn prepared_storage_is_bounded_and_restores_only_as_a_complete_committed_group() {
    let changes = vec![
        change(SOURCE_ID, "0"),
        SourceChange::update_with_removals(
            element(SOURCE_ID, "0", 2000),
            ["gone".to_string()].into(),
        )
        .unwrap(),
        SourceChange::replace(element(SOURCE_ID, "0", 3000)),
        SourceChange::Delete {
            metadata: ElementMetadata {
                reference: ElementReference::new(SOURCE_ID, "0"),
                labels: Arc::from([Arc::from("Person")]),
                effective_from: 5000,
            },
        },
    ];
    let mut assembly = SourceTransactionBuilder::new(
        &drasi_core_types::ComponentId::try_new("5c3e49cc-32f8-5b75-888d-30b75b572221")
            .expect("fixture UUID"),
        limits(4, 4096),
    )
    .unwrap();
    for change in &changes {
        assembly.push(change.clone()).unwrap();
    }
    let prepared = assembly
        .prepare(
            Bytes::from_static(b"transaction"),
            Bytes::from_static(b"position"),
        )
        .unwrap();
    let bytes = prepared.encode().unwrap();
    let wire = prepared.group.wire_bytes() as usize;
    assert!(
        bytes.len() <= wire + STORED_FRAME_OVERHEAD + 4 * STORED_OPERATION_OVERHEAD,
        "the private storage framing is bounded by the wire size and fixed overheads"
    );
    assert!(SourceTransactionCodec::decode_committed(&bytes, limits(3, 4096)).is_err());
    assert!(matches!(
        SourceTransactionCodec::decode_committed(&bytes, limits(4, wire - 1)),
        Err(SourceTransactionError::Limit {
            kind: SourceTransactionLimit::Bytes,
            ..
        })
    ));
    let restored = SourceTransactionCodec::decode_committed(&bytes, limits(4, wire)).unwrap();
    assert_eq!(restored.transaction_id(), b"transaction");
    assert_eq!(restored.position(), b"position");
    let envelope = restored.into_envelope(stream(), 3, timestamp()).unwrap();
    assert_eq!(
        SourceTransactionCodec::decode(&envelope, limits(4, wire))
            .unwrap()
            .into_changes(),
        changes
    );
    assert_eq!(prepared.confirm_committed().into_changes(), changes);

    let mut malformed = bytes.to_vec();
    malformed.push(0);
    assert!(SourceTransactionCodec::decode_committed(&malformed, limits(4, 4096)).is_err());
    for length in [0, 1, bytes.len() - 1] {
        assert!(
            SourceTransactionCodec::decode_committed(&bytes[..length], limits(4, 4096)).is_err()
        );
    }
    let mut stale: StoredFrame = bincode::deserialize(&bytes).unwrap();
    stale.version = 2;
    assert!(SourceTransactionCodec::decode_committed(
        &bincode::serialize(&stale).unwrap(),
        limits(4, 4096)
    )
    .is_err());
    let mut mismatched: StoredFrame = bincode::deserialize(&bytes).unwrap();
    let Some(StoredOperation::Added(first)) = mismatched.operations.first_mut() else {
        panic!("stored operations");
    };
    first.identity =
        GraphChangeCodec::element_reference(&ElementReference::new(SOURCE_ID, "other"))
            .unwrap()
            .identity()
            .value()
            .to_vec();
    assert!(SourceTransactionCodec::decode_committed(
        &bincode::serialize(&mismatched).unwrap(),
        limits(4, 4096)
    )
    .is_err());
}

#[tokio::test]
async fn transaction_replay_context_binds_logical_identity_without_reusing_transport_sequence() {
    let replay = |sequence| {
        commit(builder(limits(2, 4096), 1))
            .unwrap()
            .into_replay_envelope(
                StreamId::try_new("stream").unwrap(),
                42,
                sequence,
                timestamp(),
            )
            .unwrap()
    };
    for sequence in [1, 2] {
        let envelope = replay(sequence);
        SourceTransactionCodec::decode(&envelope, limits(2, 4096)).unwrap();
        let progress = SourceTransactionCodec::replay_progress(&envelope)
            .unwrap()
            .expect("explicit replay progress");
        assert_eq!(
            progress,
            (
                drasi_core_types::ComponentId::try_new("5c3e49cc-32f8-5b75-888d-30b75b572221")
                    .expect("fixture UUID"),
                42
            )
        );
        assert_eq!(
            envelope
                .system()
                .source_position()
                .map(|position| position.as_ref()),
            Some(b"commit-position".as_slice())
        );
        assert_eq!(envelope.system().sequence(), sequence);
    }
    let mut duplicate = replay(3);
    let entry = duplicate
        .annotations()
        .entries()
        .find(|entry| entry.key() == REPLAY_CONTEXT)
        .unwrap();
    duplicate.append_annotation(entry).unwrap();
    assert!(SourceTransactionCodec::decode(&duplicate, limits(2, 4096)).is_err());
    for (source, transaction, sequence) in [
        (OTHER_SOURCE_ID, b"transaction".as_slice(), 42),
        (SOURCE_ID, b"wrong".as_slice(), 42),
        (SOURCE_ID, b"transaction".as_slice(), 0),
    ] {
        let mut envelope = envelope(1);
        envelope
            .append_annotation(
                ContextEntry::try_new(
                    ComponentId::try_new("d8ec5b56-62a2-5b2a-971b-874c25303574").unwrap(),
                    REPLAY_CONTEXT,
                    ContextValue::Bytes(Arc::from(
                        serde_json::to_vec(&ReplayProgress {
                            version: 1,
                            source_id: ComponentId::try_new(source).expect("fixture UUID"),
                            transaction_id: transaction.to_vec(),
                            sequence,
                        })
                        .unwrap(),
                    )),
                )
                .unwrap(),
            )
            .unwrap();
        assert!(SourceTransactionCodec::decode(&envelope, limits(2, 4096)).is_err());
    }

    // Replay progress is scoped to the marker's change set: a fresh change set
    // does not inherit it, and an ordinary envelope never has any.
    let derived = GraphChangeCodec::derive_changes(
        &replay(4),
        &[change(SOURCE_ID, "0")],
        StreamId::try_new("derived").unwrap(),
        1,
    )
    .unwrap();
    assert_eq!(
        SourceTransactionCodec::replay_progress(&derived).unwrap(),
        None
    );
    let plain =
        GraphChangeCodec::encode_changes(&[change(SOURCE_ID, "0")], stream(), 1, None).unwrap();
    assert_eq!(
        SourceTransactionCodec::replay_progress(&plain).unwrap(),
        None
    );
}

#[tokio::test]
async fn complete_group_preserves_identity_position_context_and_order_through_storage() {
    let input = envelope(3);
    let mut codec = crate::EnvelopeCodec::new(NonZeroUsize::new(16384).unwrap());
    codec
        .register_schema(SourceTransactionCodec::schema())
        .unwrap();
    let bytes = codec.encode(&input).unwrap();
    let restored = codec.decode(&bytes).unwrap();
    assert_eq!(codec.encode(&restored).unwrap(), bytes);
    let transaction = SourceTransactionCodec::decode(&restored, limits(3, 4096)).unwrap();
    assert_eq!(
        transaction.source_id(),
        &drasi_core_types::ComponentId::try_new("5c3e49cc-32f8-5b75-888d-30b75b572221")
            .expect("fixture UUID")
    );
    assert_eq!(transaction.transaction_id(), b"transaction");
    assert_eq!(transaction.position(), b"commit-position");
    assert_eq!(
        transaction.into_changes(),
        (0..3)
            .map(|n| change(SOURCE_ID, &n.to_string()))
            .collect::<Vec<_>>()
    );
    assert_eq!(restored.changes().operations().len(), 3);
    assert_eq!(restored.annotations().entries().count(), 1);
    let empty = SourceTransactionCodec::decode(&envelope(0), limits(1, 4096)).unwrap();
    assert!(
        empty.into_changes().is_empty(),
        "a committed empty group still advances its position"
    );
    let mut binary = crate::BinaryEnvelopeCodec::new(NonZeroUsize::new(16384).unwrap());
    binary
        .register_schema(SourceTransactionCodec::schema())
        .unwrap();
    let wire = binary.encode(&input).unwrap();
    let transferred = binary.decode(&wire).unwrap();
    assert_eq!(binary.encode(&transferred).unwrap(), wire);
    assert_eq!(
        SourceTransactionCodec::decode(&transferred, limits(3, 4096))
            .unwrap()
            .into_changes()
            .len(),
        3
    );
    assert!(binary.decode(&wire[..wire.len() - 1]).is_err());
}

#[tokio::test]
async fn exact_change_limit_rejects_and_poisoned_assembly_cannot_publish_a_prefix() {
    let mut assembly = builder(limits(2, 4096), 2);
    assert!(matches!(
        assembly.push(change(SOURCE_ID, "third")),
        Err(SourceTransactionError::Limit {
            kind: SourceTransactionLimit::Changes,
            limit: 2,
        })
    ));
    assert!(matches!(
        assembly.push(change(SOURCE_ID, "later")),
        Err(SourceTransactionError::Interrupted)
    ));
    assert!(matches!(
        commit(assembly),
        Err(SourceTransactionError::Interrupted)
    ));
    let retry = commit(builder(limits(3, 4096), 3)).unwrap();
    assert_eq!(retry.into_changes().len(), 3);
    assert!(matches!(
        SourceTransactionCodec::decode(&envelope(3), limits(2, 4096)),
        Err(SourceTransactionError::Limit {
            kind: SourceTransactionLimit::Changes,
            limit: 2
        })
    ));
    assert!(SourceTransactionCodec::decode(&envelope(3), limits(3, 4096)).is_ok());
}

#[tokio::test]
async fn byte_limit_includes_metadata_and_accepts_the_exact_boundary() {
    let input = envelope(1);
    let size = wire_size(&input);
    assert!(commit(builder(limits(1, size), 1)).is_ok());
    assert!(SourceTransactionCodec::decode(&input, limits(1, size)).is_ok());
    assert!(matches!(
        commit(builder(limits(1, size - 1), 1)),
        Err(SourceTransactionError::Limit { kind: SourceTransactionLimit::Bytes, limit }) if limit == size - 1
    ));
    assert!(matches!(
        SourceTransactionCodec::decode(&input, limits(1, size - 1)),
        Err(SourceTransactionError::Limit { kind: SourceTransactionLimit::Bytes, limit }) if limit == size - 1
    ));
    // One byte of commit metadata alone is enough to cross the boundary.
    assert!(matches!(
        builder(limits(1, size), 1).commit(
            Bytes::from_static(b"transaction!"),
            Bytes::from_static(b"commit-position")
        ),
        Err(SourceTransactionError::Limit {
            kind: SourceTransactionLimit::Bytes,
            ..
        })
    ));
    let mut tiny = builder(limits(1, 1), 0);
    assert!(matches!(
        tiny.push(change(SOURCE_ID, "large")),
        Err(SourceTransactionError::Limit {
            kind: SourceTransactionLimit::Bytes,
            limit: 1,
        })
    ));
    assert!(matches!(
        commit(tiny),
        Err(SourceTransactionError::Interrupted)
    ));
}

#[tokio::test]
async fn assembly_deadline_rejects_idle_and_nonempty_partial_groups() {
    for count in [0, 1] {
        let mut bounded = limits(2, 4096);
        bounded.max_duration_ms = NonZeroU64::new(5).unwrap();
        let mut assembly = builder(bounded, count);
        tokio::time::sleep_until(assembly.deadline()).await;
        assert!(matches!(
            assembly.check_deadline(),
            Err(SourceTransactionError::Deadline)
        ));
        assert!(matches!(
            commit(assembly),
            Err(SourceTransactionError::Interrupted)
        ));
    }
    let mut bounded = limits(1, 4096);
    bounded.max_duration_ms = NonZeroU64::new(5).unwrap();
    let assembly = builder(bounded, 1);
    tokio::time::sleep_until(assembly.deadline()).await;
    assert!(matches!(
        commit(assembly),
        Err(SourceTransactionError::Deadline)
    ));
}

#[tokio::test]
async fn mixed_sources_and_invalid_commit_metadata_never_create_a_complete_group() {
    let mut assembly = builder(limits(2, 4096), 1);
    assert!(matches!(
        assembly.push(change(OTHER_SOURCE_ID, "1")),
        Err(SourceTransactionError::MixedSources)
    ));
    assert!(matches!(
        commit(assembly),
        Err(SourceTransactionError::Interrupted)
    ));
    let mut scheduled = builder(limits(1, 4096), 0);
    assert!(matches!(
        scheduled.push(SourceChange::Future {
            future_ref: drasi_core_types::interface::FutureElementRef {
                element_ref: ElementReference::new(SOURCE_ID, "one"),
                original_time: 1000,
                due_time: 2000,
                group_signature: 1,
            },
        }),
        Err(SourceTransactionError::ScheduledChange)
    ));
    assert!(matches!(
        commit(scheduled),
        Err(SourceTransactionError::Interrupted)
    ));
    for identity in [Bytes::new(), Bytes::from(vec![1; 257])] {
        assert!(matches!(
            builder(limits(1, 4096), 1).commit(identity, Bytes::from_static(b"position")),
            Err(SourceTransactionError::Identity)
        ));
    }
    for position in [
        Bytes::new(),
        Bytes::from(vec![1; crate::MAX_SOURCE_POSITION_BYTES + 1]),
    ] {
        assert!(matches!(
            builder(limits(1, 1 << 20), 1).commit(Bytes::from_static(b"tx"), position),
            Err(SourceTransactionError::Position)
        ));
    }
}

#[tokio::test]
async fn plain_batches_and_forged_or_inconsistent_markers_are_not_complete_groups() {
    let input = envelope(2);
    let changes = GraphChangeCodec::decode_changes(&input).unwrap();

    // The same standard records without a marker are an ordinary batch.
    let plain = GraphChangeCodec::encode_changes(&changes, stream(), 7, Some(timestamp())).unwrap();
    assert!(!SourceTransactionCodec::is_complete_transaction(&plain));
    assert_eq!(SourceTransactionCodec::metadata(&plain).unwrap(), None);
    assert!(matches!(
        SourceTransactionCodec::decode(&plain, limits(8, 4096)),
        Err(SourceTransactionError::Unmarked)
    ));

    // A marker for another logical change set is inherited history.
    let derived = GraphChangeCodec::derive_changes(
        &input,
        &changes,
        StreamId::try_new("derived").unwrap(),
        1,
    )
    .unwrap();
    assert!(!SourceTransactionCodec::is_complete_transaction(&derived));
    assert!(matches!(
        SourceTransactionCodec::decode(&derived, limits(8, 4096)),
        Err(SourceTransactionError::Unmarked)
    ));
    let regrouped = input.derive(
        input.id().clone(),
        GraphChangeCodec::encode_changes(&changes, stream(), 8, None)
            .unwrap()
            .changes()
            .clone(),
        input.system().as_ref().clone(),
    );
    assert!(matches!(
        SourceTransactionCodec::decode(&regrouped, limits(8, 4096)),
        Err(SourceTransactionError::Unmarked)
    ));

    // The marker states the operation count: a fragment of the group is refused.
    let regenerated = forged(&changes, SOURCE_ID);
    assert!(SourceTransactionCodec::decode(&regenerated, limits(8, 4096)).is_ok());
    let fragment = input.derive(
        input.id().clone(),
        GraphChangeCodec::encode_changes(&changes[..1], stream(), 7, None)
            .unwrap()
            .changes()
            .clone(),
        input.system().as_ref().clone(),
    );
    assert!(matches!(
        SourceTransactionCodec::decode(&fragment, limits(8, 4096)),
        Err(SourceTransactionError::Envelope)
    ));

    // Malformed, unknown-version, incomplete, wrong-contributor markers fail.
    for edit in [
        Box::new(|value: &mut serde_json::Value| value["version"] = 2.into())
            as Box<dyn Fn(&mut serde_json::Value)>,
        Box::new(|value| value["complete"] = false.into()),
        Box::new(|value| value["source_id"] = OTHER_SOURCE_ID.into()),
        Box::new(|value| value["transaction_id"] = "".into()),
        Box::new(|value| value["position"] = "zz".into()),
        Box::new(|value| value["operations"] = 3.into()),
        Box::new(|value| value["extra"] = true.into()),
    ] {
        let bare = ChangeEnvelope::new(
            input.id().clone(),
            input.changes().clone(),
            input.system().as_ref().clone(),
        );
        let broken = bare.append_context(marker_with(&input, edit)).unwrap();
        assert!(SourceTransactionCodec::decode(&broken, limits(8, 4096)).is_err());
        assert!(!SourceTransactionCodec::is_complete_transaction(&broken));
    }
}

#[tokio::test]
async fn marker_survives_reemit_and_unchanged_relay_but_not_fresh_change_sets() {
    let input = envelope(2);
    let again = input.reemit(9).unwrap();
    assert_eq!(again.system().sequence(), 9);
    assert_eq!(
        SourceTransactionCodec::decode(&again, limits(8, 4096))
            .unwrap()
            .into_changes(),
        SourceTransactionCodec::decode(&input, limits(8, 4096))
            .unwrap()
            .into_changes()
    );

    // A relay that keeps the same logical change set keeps its completeness.
    let relay = input.derive(
        crate::emission_id(&StreamId::try_new("relay").unwrap(), 1).unwrap(),
        input.changes().clone(),
        SystemMetadata::new(StreamId::try_new("relay").unwrap(), 1)
            .with_timestamp(timestamp())
            .with_source_position(input.system().source_position().unwrap().clone()),
    );
    assert!(SourceTransactionCodec::is_complete_transaction(&relay));

    // Transformed output has its own change set, however it keeps annotations.
    let transformed = GraphChangeCodec::derive_changes(
        &input,
        &GraphChangeCodec::decode_changes(&input).unwrap(),
        StreamId::try_new("transformed").unwrap(),
        1,
    )
    .unwrap();
    assert!(!SourceTransactionCodec::is_complete_transaction(
        &transformed
    ));
    assert!(SourceTransactionCodec::replay_progress(&transformed)
        .unwrap()
        .is_none());
    assert_eq!(
        transformed.annotations().entries().count(),
        input.annotations().entries().count(),
        "annotations were inherited yet completeness was not"
    );
}

#[tokio::test]
async fn invalid_sources_controls_and_positions_are_rejected_explicitly() {
    // A well-formed marker over another source's records.
    let mixed = forged(&[change(OTHER_SOURCE_ID, "1")], SOURCE_ID);
    assert!(matches!(
        SourceTransactionCodec::decode(&mixed, limits(8, 4096)),
        Err(SourceTransactionError::MixedSources)
    ));

    // A marked envelope cannot carry an event-local control.
    let input = envelope(1);
    let controlled = input.derive(
        input.id().clone(),
        input.changes().clone(),
        input.system().as_ref().clone().with_control(
            crate::ControlMessage::try_new("drasi.graph-control.v1", Bytes::new()).unwrap(),
        ),
    );
    assert!(matches!(
        SourceTransactionCodec::decode(&controlled, limits(8, 4096)),
        Err(SourceTransactionError::Envelope)
    ));
    let due = GraphChangeCodec::encode_futures_due(stream(), 7, timestamp()).unwrap();
    let due = envelope_with_marker(&due, SOURCE_ID);
    assert!(SourceTransactionCodec::decode(&due, limits(8, 4096)).is_err());

    // The commit position cannot be rebound or removed, and a marker cannot repeat.
    let changed = input.derive(
        input.id().clone(),
        input.changes().clone(),
        input
            .system()
            .as_ref()
            .clone()
            .with_source_position(Bytes::from_static(b"wrong-position")),
    );
    assert!(matches!(
        SourceTransactionCodec::decode(&changed, limits(1, 4096)),
        Err(SourceTransactionError::Position)
    ));
    let missing = ChangeEnvelope::new(
        input.id().clone(),
        input.changes().clone(),
        SystemMetadata::new(stream(), 7),
    )
    .append_context(marker(&input))
    .unwrap();
    assert!(matches!(
        SourceTransactionCodec::decode(&missing, limits(1, 4096)),
        Err(SourceTransactionError::Position)
    ));
    let mut duplicate = input.clone();
    duplicate.append_annotation(marker(&input)).unwrap();
    assert!(matches!(
        SourceTransactionCodec::decode(&duplicate, limits(1, 4096)),
        Err(SourceTransactionError::Identity)
    ));
    let mut separated = input.clone();
    separated
        .append_annotation(marker_with(&input, |value| {
            value["change_set_namespace"] = "historical".into();
        }))
        .unwrap();
    separated.append_annotation(marker(&input)).unwrap();
    assert!(matches!(
        SourceTransactionCodec::decode(&separated, limits(1, 4096)),
        Err(SourceTransactionError::Identity)
    ));
}

#[test]
fn limits_require_positive_explicit_values_and_round_trip_configuration() {
    let settings = limits(2, 4096);
    let valid = serde_json::to_value(settings).unwrap();
    assert_eq!(
        serde_json::from_value::<SourceTransactionLimits>(valid.clone()).unwrap(),
        settings
    );
    for key in ["max_changes", "max_bytes", "max_duration_ms"] {
        let mut invalid = valid.clone();
        invalid[key] = serde_json::json!(0);
        assert!(serde_json::from_value::<SourceTransactionLimits>(invalid).is_err());
    }
    assert!(serde_json::from_value::<SourceTransactionLimits>(serde_json::json!({})).is_err());
}
