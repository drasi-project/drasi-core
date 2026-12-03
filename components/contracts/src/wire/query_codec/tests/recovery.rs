// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::super::*;
use super::support::*;
use crate::{EnvelopeCodec, QueryResultSnapshot};
use std::num::NonZeroUsize;

fn rows(projector: &ResultNodeProjector, signatures: &[u64]) -> im::HashMap<RecordId, Record> {
    let mut rows = im::HashMap::new();
    for signature in signatures {
        let record =
            QueryChangeCodec::encode_row(projector, *signature, &vars("row"), 1_000).unwrap();
        rows.insert(record.identity().clone(), record);
    }
    rows
}

#[test]
fn progress_envelope_is_distinct_from_snapshot_and_preserves_query_position() {
    let component = ComponentId::try_new("ac549db7-e194-589d-9573-7f557d6495cf").unwrap();
    let scope = projector("scope/replay");
    let envelope = QueryChangeCodec::progress_envelope(
        &scope,
        &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
            .expect("fixture UUID"),
        42,
        9,
        &component,
        system("replay/out", 7),
    )
    .unwrap();
    assert!(QueryChangeCodec::is_query_output(&envelope));
    assert!(QueryChangeCodec::is_progress_only(&envelope));
    assert!(!QueryChangeCodec::is_snapshot(&envelope));
    assert!(envelope.changes().is_empty());
    assert_eq!(
        envelope.changes().schema(),
        GraphChangeCodec::schema().descriptor()
    );
    assert_eq!(
        QueryChangeCodec::projection(&envelope).unwrap().projector(),
        &scope
    );
    assert_eq!(envelope.system().sequence(), 7);
    assert_eq!(QueryChangeCodec::query_sequence(&envelope).unwrap(), 42);
    assert_eq!(QueryChangeCodec::query_generation(&envelope).unwrap(), 9);
    assert_eq!(
        QueryChangeCodec::metadata(&envelope).unwrap().query_id,
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
            .expect("fixture UUID")
    );
    assert!(QueryChangeCodec::to_query_result(&envelope).is_err());

    let mut codec = EnvelopeCodec::new(NonZeroUsize::new(1024 * 1024).unwrap());
    codec.register_schema(QueryChangeCodec::schema()).unwrap();
    let decoded = codec.decode(&codec.encode(&envelope).unwrap()).unwrap();
    assert!(QueryChangeCodec::is_query_output(&decoded));
    assert!(QueryChangeCodec::is_progress_only(&decoded));
    assert!(!QueryChangeCodec::is_snapshot(&decoded));
    assert!(decoded.changes().is_empty());
    assert_eq!(QueryChangeCodec::query_sequence(&decoded).unwrap(), 42);
    assert_eq!(QueryChangeCodec::query_generation(&decoded).unwrap(), 9);

    let snapshot = QueryChangeCodec::snapshot_envelope(
        &scope,
        &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
            .expect("fixture UUID"),
        &QueryResultSnapshot {
            projector: scope.clone(),
            rows: im::HashMap::new(),
            as_of_sequence: 42,
            generation: 9,
        },
        &component,
        system("replay/out", 8),
    )
    .unwrap();
    assert!(QueryChangeCodec::is_snapshot(&snapshot));
    assert!(!QueryChangeCodec::is_progress_only(&snapshot));
    assert_eq!(QueryChangeCodec::query_sequence(&snapshot).unwrap(), 42);
    assert_eq!(QueryChangeCodec::query_generation(&snapshot).unwrap(), 9);
}

#[test]
fn published_query_envelopes_use_producer_sequence_and_keep_business_time() {
    let component = ComponentId::try_new("ac549db7-e194-589d-9573-7f557d6495cf").unwrap();
    let scope = projector("scope/replay");
    let business_time = DateTime::from_timestamp_millis(2_000).unwrap();
    let supplied = |sequence| {
        system("replay/out", sequence)
            .with_timestamp(business_time)
            .with_ordering(ChangeOrdering::EventTime)
    };

    let evaluation = QueryChangeCodec::encode_evaluation(
        None,
        &component,
        supplied(1),
        &scope,
        &[adding("a", 1)],
        metadata("replay"),
    )
    .unwrap()
    .unwrap();
    let progress = QueryChangeCodec::progress_envelope(
        &scope,
        &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000002cf")
            .expect("fixture UUID"),
        2,
        1,
        &component,
        supplied(2),
    )
    .unwrap();
    let snapshot = QueryChangeCodec::snapshot_envelope(
        &scope,
        &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000002cf")
            .expect("fixture UUID"),
        &QueryResultSnapshot {
            projector: scope.clone(),
            rows: im::HashMap::new(),
            as_of_sequence: 2,
            generation: 1,
        },
        &component,
        supplied(3),
    )
    .unwrap();
    let mut codec = EnvelopeCodec::new(NonZeroUsize::new(1024 * 1024).unwrap());
    codec.register_schema(QueryChangeCodec::schema()).unwrap();
    for envelope in [evaluation, progress, snapshot] {
        assert_eq!(
            envelope.system().ordering(),
            ChangeOrdering::ProducerSequence
        );
        assert_eq!(envelope.system().timestamp(), Some(business_time));
        let decoded = codec.decode(&codec.encode(&envelope).unwrap()).unwrap();
        assert_eq!(
            decoded.system().ordering(),
            ChangeOrdering::ProducerSequence
        );
        assert_eq!(decoded.system().timestamp(), Some(business_time));
    }

    let stamped = encode(None, "fallback", &scope, &[adding("a", 1)]);
    assert_eq!(
        stamped.system().ordering(),
        ChangeOrdering::ProducerSequence
    );
    assert_eq!(
        stamped.system().timestamp(),
        Some(DateTime::from_timestamp_millis(1_000).unwrap())
    );
}

#[test]
fn empty_snapshot_keeps_its_explicit_scope_and_rows_use_common_graph_records() {
    let component = ComponentId::try_new("ac549db7-e194-589d-9573-7f557d6495cf").unwrap();
    let scope = projector("scope/a");
    let empty = QueryChangeCodec::snapshot_envelope(
        &scope,
        &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
            .expect("fixture UUID"),
        &QueryResultSnapshot {
            projector: scope.clone(),
            rows: im::HashMap::new(),
            as_of_sequence: 3,
            generation: 1,
        },
        &component,
        system("replay/out", 1),
    )
    .unwrap();
    assert!(empty.changes().is_empty());
    assert!(QueryChangeCodec::is_query_output(&empty));
    assert_eq!(
        QueryChangeCodec::projection(&empty).unwrap().projector(),
        &scope
    );

    let snapshot = QueryResultSnapshot {
        projector: scope.clone(),
        rows: rows(&scope, &[9, 2, 5]),
        as_of_sequence: 11,
        generation: 4,
    };
    let envelope = QueryChangeCodec::snapshot_envelope(
        &scope,
        &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
            .expect("fixture UUID"),
        &snapshot,
        &component,
        system("replay/out", 2),
    )
    .unwrap();
    assert!(QueryChangeCodec::is_snapshot(&envelope));
    assert_eq!(QueryChangeCodec::query_sequence(&envelope).unwrap(), 11);
    let operations = envelope.changes().operations();
    assert_eq!(
        operations
            .iter()
            .map(ChangeOperation::ordinal)
            .collect::<Vec<_>>(),
        [0, 1, 2]
    );
    assert!(operations
        .iter()
        .all(|operation| matches!(operation, ChangeOperation::Added { .. })));
    let projection = QueryChangeCodec::projection(&envelope).unwrap();
    assert!(projection
        .operations()
        .iter()
        .all(|meta| meta.kind == QueryRowKind::Row));
    let mut signatures: Vec<_> = projection
        .operations()
        .iter()
        .map(|meta| QueryChangeCodec::row_signature(&meta.row_identity).unwrap())
        .collect();
    signatures.sort_unstable();
    assert_eq!(signatures, [2, 5, 9]);
    assert_eq!(
        GraphChangeCodec::decode_changes(&envelope).unwrap().len(),
        3
    );
}

#[test]
fn snapshot_rejects_rows_outside_the_explicit_scope_or_under_the_wrong_key() {
    let component = ComponentId::try_new("ac549db7-e194-589d-9573-7f557d6495cf").unwrap();
    let scope = projector("scope/a");
    let other = projector("scope/b");
    let build = |rows| {
        QueryChangeCodec::snapshot_envelope(
            &scope,
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
                .expect("fixture UUID"),
            &QueryResultSnapshot {
                projector: scope.clone(),
                rows,
                as_of_sequence: 1,
                generation: 1,
            },
            &component,
            system("replay/out", 1),
        )
    };
    assert!(build(rows(&scope, &[1])).is_ok());
    assert!(build(rows(&other, &[1])).is_err());

    let first = QueryChangeCodec::encode_row(&scope, 1, &vars("a"), 1).unwrap();
    let second = QueryChangeCodec::encode_row(&scope, 2, &vars("b"), 1).unwrap();
    let mut mismatched = im::HashMap::new();
    mismatched.insert(second.identity().clone(), first);
    assert!(build(mismatched).is_err());

    let relabeled = ResultNodeProjector::try_new("scope/a", Some("Other")).unwrap();
    assert!(build(rows(&relabeled, &[1])).is_err());
}

#[test]
fn snapshot_json_rows_validate_scope_and_signature_before_projection() {
    let scope = projector("scope/a");
    let before = QueryChangeCodec::snapshot_row_projections();
    let projected: Vec<_> = QueryChangeCodec::snapshot_json_rows(&scope, rows(&scope, &[3, 4]))
        .unwrap()
        .collect();
    assert_eq!(projected.len(), 2);
    assert_eq!(QueryChangeCodec::snapshot_row_projections() - before, 2);
    let mut signatures: Vec<_> = projected.iter().map(|(signature, _)| *signature).collect();
    signatures.sort_unstable();
    assert_eq!(signatures, [3, 4]);
    assert_eq!(projected[0].1["name"], serde_json::json!("row"));

    assert!(
        QueryChangeCodec::snapshot_json_rows(&projector("scope/b"), rows(&scope, &[3])).is_err()
    );
    let unsigned = scope.record(&[1, 2, 3], &vars("x"), 1).unwrap();
    let mut by_key = im::HashMap::new();
    by_key.insert(unsigned.identity().clone(), unsigned);
    assert!(QueryChangeCodec::snapshot_json_rows(&scope, by_key).is_err());
}
