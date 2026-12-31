// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{collections::HashSet, num::NonZeroUsize, sync::Arc};

use drasi_core_types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};

use super::*;
use crate::output::identity::Producer;
use crate::{
    ChangeEnvelope, ChangeOperation, ChangeSet, GraphChangeCodec, GraphProducerIdentity,
    GraphProducerProgress, PortId, StreamId,
};

fn component(number: u128) -> ComponentId {
    ComponentId::from_uuid(uuid::Uuid::from_u128(number))
}

fn scope() -> DeliveryScope {
    DeliveryScope::new("scope".into(), "graph".into(), component(101)).expect("scope")
}

fn codec() -> EnvelopeCodec {
    let mut codec = EnvelopeCodec::new(NonZeroUsize::new(1 << 20).expect("nonzero"));
    codec
        .register_schema(GraphChangeCodec::schema())
        .expect("schema");
    codec
}

/// The identity of a producer; `incarnation` is one object of it.
fn producer(stream: &str, incarnation: u64) -> GraphProducerIdentity {
    GraphProducerIdentity::new(
        "scope".into(),
        "graph".into(),
        component(749),
        StreamId::try_new(stream).expect("stream"),
        incarnation,
        true,
    )
    .expect("identity")
}

fn input(producer: &GraphProducerIdentity, sequence: u64, count: usize) -> InputEnvelope {
    let changes = (0..count)
        .map(|index| SourceChange::Insert {
            element: Element::Node {
                metadata: ElementMetadata {
                    reference: ElementReference::new("source", &index.to_string()),
                    labels: Arc::from([Arc::from("Item")]),
                    effective_from: sequence,
                },
                properties: ElementPropertyMap::default(),
            },
        })
        .collect::<Vec<_>>();
    let seed = GraphChangeCodec::encode_change(
        SourceChange::Delete {
            metadata: ElementMetadata {
                reference: ElementReference::new("source", "seed"),
                labels: Arc::from([]),
                effective_from: 0,
            },
        },
        StreamId::try_new("seed").expect("stream"),
        1,
        None,
    )
    .expect("seed");
    let mut envelope =
        GraphChangeCodec::derive_changes(&seed, &changes, producer.stream().clone(), sequence)
            .expect("changes");
    GraphProducerProgress::annotate(&mut envelope, producer, sequence).expect("progress");
    InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in").expect("port"),
        envelope,
    }
}

#[test]
fn operation_keys_cover_scope_port_producer_sequence_and_ordinal_not_transport(
) -> anyhow::Result<()> {
    let identity = producer("out", 1);
    let input = input(&identity, 9, 2);
    let candidate = Candidate::new(&input.envelope, &codec())?;
    let key = operation_id(&scope(), &input, &candidate, 0)?;
    assert_eq!(key.as_str().len(), "drasi-delivery-v1-".len() + 64);
    let mut replay = input.clone();
    replay.envelope = replay.envelope.reemit(100)?;
    assert_eq!(
        operation_id(
            &scope(),
            &replay,
            &Candidate::new(&replay.envelope, &codec())?,
            0
        )?,
        key
    );
    assert_ne!(operation_id(&scope(), &input, &candidate, 1)?, key);
    replay.port = PortId::try_new("different")?;
    assert_ne!(operation_id(&scope(), &replay, &candidate, 0)?, key);
    for changed in [
        DeliveryScope::new("different".into(), "graph".into(), component(101))?,
        DeliveryScope::new("scope".into(), "different".into(), component(101))?,
        DeliveryScope::new("scope".into(), "graph".into(), component(766))?,
    ] {
        assert_ne!(operation_id(&changed, &input, &candidate, 0)?, key);
    }
    let later = Candidate {
        sequence: 10,
        ..candidate
    };
    assert_ne!(operation_id(&scope(), &input, &later, 0)?, key);
    let replaced = Candidate {
        producer: Producer::Graph(producer("out", 2)),
        sequence: 9,
        ..later
    };
    assert_ne!(operation_id(&scope(), &input, &replaced, 0)?, key);
    Ok(())
}

#[test]
fn delivery_identifiers_are_bounded() -> anyhow::Result<()> {
    bounded_identifier(&"x".repeat(256))?;
    assert!(bounded_identifier(&"x".repeat(257)).is_err());
    for value in ["", "a b", "a\0b"] {
        assert!(bounded_identifier(value).is_err());
    }
    Ok(())
}

#[test]
fn delivery_positions_use_vector_indexes_and_stay_stable_across_transport() -> anyhow::Result<()> {
    let identity = producer("out", 1);
    let mut input = input(&identity, 9, 2);
    let mut operations = input.envelope.changes().operations().to_vec();
    for (index, operation) in operations.iter_mut().enumerate() {
        match operation {
            ChangeOperation::Added { ordinal, .. }
            | ChangeOperation::Updated { ordinal, .. }
            | ChangeOperation::Deleted { ordinal, .. } => *ordinal = 10 + index as u64 * 4,
        }
    }
    input.envelope = ChangeEnvelope::new(
        input.envelope.id().clone(),
        ChangeSet::try_new(
            input.envelope.changes().id().clone(),
            input.envelope.changes().schema().clone(),
            operations,
        )?,
        (**input.envelope.system()).clone(),
    );
    GraphProducerProgress::annotate(&mut input.envelope, &identity, 9)?;
    let batch = DeliveryBatch::new(scope(), input.clone(), &codec())?;
    input.envelope = input.envelope.reemit(100)?;
    let again = DeliveryBatch::new(scope(), input, &codec())?;
    assert_eq!(batch.identity(), again.identity());
    for (index, ordinal) in [10, 14].into_iter().enumerate() {
        let item = batch.item(index).expect("operation");
        item.position.validate()?;
        assert_eq!(
            item.position,
            again.item(index).expect("operation").position
        );
        assert_eq!(item.position.operation(), index);
        assert_eq!(item.operation.ordinal(), ordinal);
        assert_eq!(item.position.sequence(), 9);
        assert_eq!(item.position.operations(), 2);
    }
    Ok(())
}

#[test]
fn delivery_stream_keys_separate_subscriber_scope_port_and_persistent_producer(
) -> anyhow::Result<()> {
    let original = input(&producer("out", 1), 9, 1);
    let mut other_port = original.clone();
    other_port.port = PortId::try_new("different")?;
    let mut keys = HashSet::new();
    for (scope, input) in [
        (scope(), original.clone()),
        (
            DeliveryScope::new("different".into(), "graph".into(), component(101))?,
            original.clone(),
        ),
        (
            DeliveryScope::new("scope".into(), "different".into(), component(101))?,
            original.clone(),
        ),
        (
            DeliveryScope::new("scope".into(), "graph".into(), component(766))?,
            original,
        ),
        (scope(), other_port),
        (scope(), input(&producer("out", 2), 9, 1)),
        (scope(), input(&producer("different", 1), 9, 1)),
    ] {
        let batch = DeliveryBatch::new(scope, input, &codec())?;
        let item = batch.item(0).expect("operation");
        assert!(keys.insert(item.position.stream().to_owned()));
    }
    assert_eq!(keys.len(), 7);
    Ok(())
}

#[test]
fn delivery_position_validation_rejects_malformed_versions_keys_and_ranges() -> anyhow::Result<()> {
    let position: DeliveryPosition = serde_json::from_value(serde_json::json!({
        "version": 1,
        "stream": format!("drasi-delivery-stream-v1-{}", "a".repeat(64)),
        "sequence": u64::MAX,
        "operation": 1,
        "operations": 2,
    }))?;
    position.validate()?;
    let encoded = serde_json::to_value(&position)?;
    assert_eq!(
        serde_json::from_value::<DeliveryPosition>(encoded.clone())?,
        position
    );
    for (field, invalid) in [
        ("version", serde_json::json!(0)),
        ("version", serde_json::json!(2)),
        ("sequence", serde_json::json!(0)),
        ("operations", serde_json::json!(0)),
        ("operations", serde_json::json!(1)),
        ("operation", serde_json::json!(2)),
        ("stream", serde_json::json!("")),
        (
            "stream",
            serde_json::json!(format!("drasi-delivery-stream-v1-{}", "a".repeat(63))),
        ),
        (
            "stream",
            serde_json::json!(format!("drasi-delivery-stream-v1-{}", "a".repeat(65))),
        ),
        (
            "stream",
            serde_json::json!(format!("drasi-delivery-stream-v1-{}", "A".repeat(64))),
        ),
        (
            "stream",
            serde_json::json!(format!("drasi-delivery-stream-v1-{}", "g".repeat(64))),
        ),
    ] {
        let mut changed = encoded.clone();
        changed[field] = invalid;
        let decoded: DeliveryPosition = serde_json::from_value(changed)?;
        assert!(decoded.validate().is_err(), "{field}");
    }
    let mut changed = encoded;
    changed["unexpected"] = serde_json::json!(true);
    assert!(serde_json::from_value::<DeliveryPosition>(changed).is_err());
    Ok(())
}
