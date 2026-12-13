// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::super::*;
use super::support::*;
use drasi_core_types::evaluation::variable_value::VariableValue;
use std::{collections::BTreeMap, num::NonZeroUsize};

fn output(
    input: Option<&ChangeEnvelope>,
    query: &str,
    profiling: Option<ProfilingMetadata>,
) -> ChangeEnvelope {
    let mut query_metadata = metadata(query);
    query_metadata.metadata = HashMap::from([("preserved".into(), serde_json::json!(true))]);
    query_metadata.profiling = profiling;
    QueryChangeCodec::encode_evaluation(
        input,
        &component(query),
        system(&format!("{query}/out"), 1),
        &projector(&format!("{query}/dataset")),
        &[QueryPartEvaluationContext::Adding {
            after: BTreeMap::from([("value".into(), VariableValue::from(1))]),
            row_signature: 7,
        }],
        query_metadata,
    )
    .unwrap()
    .unwrap()
}

fn metadata_bytes(envelope: &ChangeEnvelope) -> Arc<[u8]> {
    let entry = envelope
        .annotations()
        .entries()
        .find(|entry| entry.key() == QUERY_METADATA)
        .unwrap();
    let ContextValue::Bytes(bytes) = entry.value() else {
        panic!("query metadata bytes");
    };
    bytes
}

#[test]
fn graph_producer_query_receipts_ignore_only_current_post_commit_timings() {
    use crate::output::identity::{Candidate, Producer};
    use crate::{EnvelopeCodec, GraphProducerIdentity, GraphProducerProgress};

    let query = ComponentId::try_new("63d14bfc-2827-577e-aed6-d4e1f755df25").unwrap();
    let mut stored = output(None, query.as_str(), None);
    let identity = GraphProducerIdentity::new(
        "instance".into(),
        "graph".into(),
        query.clone(),
        stored.system().stream().clone(),
        1,
        true,
    )
    .unwrap();
    GraphProducerProgress::annotate(&mut stored, &identity, 1).unwrap();
    let mut codec = EnvelopeCodec::new(NonZeroUsize::new(64 * 1024).unwrap());
    codec.register_schema(GraphChangeCodec::schema()).unwrap();
    let saved = Candidate::new(&stored, &codec).unwrap();
    assert!(matches!(saved.producer, Producer::Graph(_)));
    let mut live = stored.reemit(17).unwrap();
    QueryChangeCodec::append_post_commit_profiling(&mut live, &query, 30, 40).unwrap();
    let retry = Candidate::new(&live, &codec).unwrap();
    assert_eq!(saved.producer, retry.producer);
    assert_eq!(saved.sequence, retry.sequence);
    assert_eq!(saved.digest, retry.digest);

    let downstream = ComponentId::try_new("56f1fc31-56d0-51eb-a9ae-d1f2b17d0899").unwrap();
    let mut derived = output(Some(&live), downstream.as_str(), None);
    let identity = GraphProducerIdentity::new(
        "instance".into(),
        "graph".into(),
        downstream.clone(),
        derived.system().stream().clone(),
        1,
        true,
    )
    .unwrap();
    GraphProducerProgress::annotate(&mut derived, &identity, 1).unwrap();
    let saved = Candidate::new(&derived, &codec).unwrap();
    QueryChangeCodec::append_post_commit_profiling(&mut derived, &downstream, 50, 60).unwrap();
    assert_eq!(
        saved.digest,
        Candidate::new(&derived, &codec).unwrap().digest
    );
    QueryChangeCodec::append_post_commit_profiling(&mut derived, &query, 70, 80).unwrap();
    assert_ne!(
        saved.digest,
        Candidate::new(&derived, &codec).unwrap().digest,
        "another producer's timings remain part of the retained content",
    );
}

#[test]
fn public_result_metadata_is_projected_without_rewriting_metadata() {
    let envelope = output(None, "query", None);
    let original = metadata_bytes(&envelope);
    let expected = HashMap::from([
        ("preserved".into(), serde_json::json!(true)),
        (
            "input_origin".into(),
            serde_json::json!({"Source": SOURCE_ID}),
        ),
        ("processed_by".into(), serde_json::json!("drasi-core")),
        ("result_count".into(), serde_json::json!(1)),
    ]);
    assert_eq!(
        QueryChangeCodec::result_metadata(&envelope)
            .unwrap()
            .metadata,
        expected
    );
    assert_eq!(
        QueryChangeCodec::to_query_result(&envelope)
            .unwrap()
            .metadata,
        expected
    );
    assert_eq!(
        QueryChangeCodec::metadata(&envelope).unwrap().metadata,
        HashMap::from([("preserved".into(), serde_json::json!(true))])
    );
    assert_eq!(metadata_bytes(&envelope), original);
}

#[test]
fn post_commit_profiling_is_additive_and_round_trips_without_rewriting_metadata() {
    let mut expected = ProfilingMetadata {
        source_ns: Some(11),
        source_receive_ns: Some(12),
        source_send_ns: Some(13),
        query_receive_ns: Some(14),
        query_core_call_ns: Some(15),
        ..Default::default()
    };
    let mut live = output(None, "query", Some(expected.clone()));
    let staged = live.clone();
    let original_bytes = metadata_bytes(&staged);
    QueryChangeCodec::append_post_commit_profiling(
        &mut live,
        &ComponentId::try_new("63d14bfc-2827-577e-aed6-d4e1f755df25").unwrap(),
        16,
        17,
    )
    .unwrap();
    assert!(Arc::ptr_eq(&metadata_bytes(&live), &original_bytes));
    assert!(Arc::ptr_eq(live.event(), staged.event()));
    assert_eq!(live.annotations().len(), staged.annotations().len() + 2);
    assert_eq!(
        QueryChangeCodec::metadata(&staged).unwrap().profiling,
        Some(expected.clone())
    );
    expected.query_core_return_ns = Some(16);
    expected.query_send_ns = Some(17);
    assert_eq!(
        QueryChangeCodec::metadata(&live).unwrap().profiling,
        Some(expected.clone())
    );
    assert_eq!(
        QueryChangeCodec::to_query_result(&live).unwrap().profiling,
        Some(expected.clone())
    );

    let mut codec = crate::EnvelopeCodec::new(NonZeroUsize::new(64 * 1024).unwrap());
    codec.register_schema(QueryChangeCodec::schema()).unwrap();
    let decoded = codec.decode(&codec.encode(&live).unwrap()).unwrap();
    assert!(QueryChangeCodec::is_query_output(&decoded));
    assert_eq!(
        QueryChangeCodec::metadata(&decoded).unwrap().profiling,
        Some(expected)
    );
    assert_eq!(metadata_bytes(&decoded), original_bytes);
}

#[test]
fn current_metadata_fences_inherited_profiling_and_newest_local_values_win() {
    let contributor = ComponentId::try_new("c33d6cee-26e4-5e8a-ab74-05b9788dc561").unwrap();
    let mut upstream = output(None, "upstream", None);
    QueryChangeCodec::append_post_commit_profiling(&mut upstream, &contributor, 10, 20).unwrap();
    upstream
        .append_annotation(
            ContextEntry::try_new(
                contributor,
                QUERY_SEND_NS,
                ContextValue::String("invalid inherited timing".into()),
            )
            .unwrap(),
        )
        .unwrap();

    let mut downstream = output(Some(&upstream), "downstream", None);
    assert!(QueryChangeCodec::metadata(&downstream)
        .unwrap()
        .profiling
        .is_none());
    let contributor = ComponentId::try_new("56f1fc31-56d0-51eb-a9ae-d1f2b17d0899").unwrap();
    downstream
        .append_annotation(
            ContextEntry::try_new(
                contributor.clone(),
                QUERY_CORE_RETURN_NS,
                ContextValue::Unsigned(30),
            )
            .unwrap(),
        )
        .unwrap();
    assert_eq!(
        QueryChangeCodec::metadata(&downstream).unwrap().profiling,
        Some(ProfilingMetadata {
            query_core_return_ns: Some(30),
            ..Default::default()
        }),
        "neither upstream send time nor invented source/start timestamps may leak"
    );
    QueryChangeCodec::append_post_commit_profiling(&mut downstream, &contributor, 40, 50).unwrap();
    assert_eq!(
        QueryChangeCodec::metadata(&downstream).unwrap().profiling,
        Some(ProfilingMetadata {
            query_core_return_ns: Some(40),
            query_send_ns: Some(50),
            ..Default::default()
        })
    );
}

#[test]
fn malformed_local_profiling_values_are_rejected() {
    for key in [QUERY_CORE_RETURN_NS, QUERY_SEND_NS] {
        for value in [
            ContextValue::Signed(-1),
            ContextValue::Signed(1),
            ContextValue::Bool(false),
            ContextValue::String("123".into()),
            ContextValue::Bytes(Arc::from(&b"123"[..])),
        ] {
            let mut envelope = output(None, "query", None);
            envelope
                .append_annotation(
                    ContextEntry::try_new(
                        ComponentId::try_new("63d14bfc-2827-577e-aed6-d4e1f755df25").unwrap(),
                        key,
                        value,
                    )
                    .unwrap(),
                )
                .unwrap();
            assert!(matches!(
                QueryChangeCodec::metadata(&envelope),
                Err(QueryCodecError::InvalidRow)
            ));
            assert!(QueryChangeCodec::to_query_result(&envelope).is_err());
        }
    }
}

#[test]
fn embedded_profiling_remains_in_current_metadata_without_new_annotations() {
    let expected = ProfilingMetadata {
        source_receive_ns: Some(1),
        query_receive_ns: Some(2),
        query_core_call_ns: Some(3),
        query_core_return_ns: Some(4),
        query_send_ns: Some(5),
        ..Default::default()
    };
    let envelope = output(None, "query", Some(expected.clone()));
    assert_eq!(
        QueryChangeCodec::metadata(&envelope).unwrap().profiling,
        Some(expected)
    );
    assert!(QueryChangeCodec::metadata(&output(None, "query", None))
        .unwrap()
        .profiling
        .is_none());
}
