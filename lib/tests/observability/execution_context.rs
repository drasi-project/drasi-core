// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a record says of its cause does not depend on the trace that it was sent in.

#![cfg(test)]

use crate::support::graph_fixtures as graph_support;

use drasi_contracts::{DeliveryBatchIdentity, DeliveryScope};
use drasi_lib::{graph::*, observability::TraceContext};
use graph_support::*;
use std::{num::NonZeroUsize, sync::Arc};

fn id(name: &str) -> ComponentId {
    component(match name {
        "source" => 1,
        "middle" => 2,
        "reaction" => 3,
        "sibling" => 4,
        other => panic!("missing explicit fixture component ID for {other}"),
    })
}

fn context(id: u8, sampled: bool) -> ExecutionContext {
    ExecutionContext::new(
        TraceContext::new(
            [id; 16],
            [id; 8],
            u8::from(sampled),
            Some("vendor=test".into()),
        )
        .unwrap(),
    )
}

fn codec() -> EnvelopeCodec {
    let mut codec = EnvelopeCodec::new(NonZeroUsize::new(1 << 20).unwrap());
    codec
        .register_schema(Arc::new(Schema::new(
            schema_descriptor(),
            Arc::new(ReadingValidator(schema_descriptor())),
        )))
        .unwrap();
    codec
}

#[test]
fn trace_context_changes_neither_event_bytes_nor_receipt_digests() {
    let identity = GraphProducerIdentity::new(
        "host".into(),
        "graph".into(),
        id("source"),
        stream("source"),
        1,
        true,
    )
    .unwrap();
    let mut envelope = root(&id("source"), "source", 1, &[7]);
    GraphProducerProgress::annotate(&mut envelope, &identity, 1).unwrap();
    let codec = codec();
    let mut binary = BinaryEnvelopeCodec::new(NonZeroUsize::new(1 << 20).unwrap());
    binary
        .register_schema(Arc::new(Schema::new(
            schema_descriptor(),
            Arc::new(ReadingValidator(schema_descriptor())),
        )))
        .unwrap();
    let json_bytes = codec.encode(&envelope).unwrap();
    let binary_bytes = binary.encode(&envelope).unwrap();
    let scope = DeliveryScope::new("host".into(), "graph".into(), id("reaction")).unwrap();
    let expected = DeliveryBatchIdentity::for_input(
        &scope,
        &InputEnvelope::new(port("in"), envelope.clone()),
        &codec,
    )
    .unwrap();
    for execution_context in [
        ExecutionContext::default(),
        context(1, true),
        context(2, false),
        ExecutionContext::new(
            TraceContext::new([1; 16], [3; 8], 0x80, Some("other=value".into())).unwrap(),
        ),
    ] {
        let input = InputEnvelope::new(port("in"), envelope.clone())
            .with_execution_context(execution_context);
        assert_eq!(codec.encode(&input.envelope).unwrap(), json_bytes);
        assert_eq!(binary.encode(&input.envelope).unwrap(), binary_bytes);
        assert_eq!(
            DeliveryBatchIdentity::for_input(&scope, &input, &codec).unwrap(),
            expected
        );
    }
    let mut changed = root(&id("source"), "source", 1, &[8]);
    GraphProducerProgress::annotate(&mut changed, &identity, 1).unwrap();
    assert_ne!(
        DeliveryBatchIdentity::for_input(&scope, &InputEnvelope::new(port("in"), changed), &codec,)
            .unwrap()
            .content_digest(),
        expected.content_digest()
    );
}
