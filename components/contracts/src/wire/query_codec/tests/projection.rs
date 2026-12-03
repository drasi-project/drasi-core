// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::super::*;
use super::support::*;
use crate::{
    ElementBeforeImage, RecordImage, RecordValidationError, RecordValidator, SchemaDescriptor,
    SchemaId, SchemaVersion, StreamId,
};
use drasi_core_types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};

fn source_insert() -> SourceChange {
    SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new(SOURCE_ID, "n1"),
                labels: Arc::from([Arc::from("Person")]),
                effective_from: 5,
            },
            properties: ElementPropertyMap::new(),
        },
    }
}

#[test]
fn appended_metadata_cannot_relabel_the_query_that_owns_the_projection() {
    let scope = projector("scope/a");
    let mut output = encode(None, "query", &scope, &[adding("a", 1)]);
    output
        .append_annotation(
            ContextEntry::try_new(
                component("foreign"),
                QUERY_METADATA,
                ContextValue::Bytes(Arc::from(
                    serde_json::to_vec(&metadata("another-query")).unwrap(),
                )),
            )
            .unwrap(),
        )
        .unwrap();
    assert!(matches!(
        QueryChangeCodec::metadata(&output),
        Err(QueryCodecError::InvalidRow)
    ));
    assert!(QueryChangeCodec::to_query_result(&output).is_err());
    assert!(GraphChangeCodec::decode_changes(&output).is_ok());
}

#[test]
fn source_and_query_records_share_the_exact_schema_and_generic_decoder() {
    assert!(Arc::ptr_eq(
        &QueryChangeCodec::schema(),
        &GraphChangeCodec::schema()
    ));
    let scope = projector("scope/a");
    let query = encode(None, "query", &scope, &[adding("a", 1)]);
    let source = GraphChangeCodec::encode_change(
        source_insert(),
        StreamId::try_new("db/out").unwrap(),
        1,
        None,
    )
    .unwrap();
    assert_eq!(query.changes().schema(), source.changes().schema());
    assert_eq!(
        query.changes().schema(),
        GraphChangeCodec::schema().descriptor()
    );

    let decoded = GraphChangeCodec::decode_changes(&query).unwrap();
    let [SourceChange::Insert {
        element: Element::Node { metadata, .. },
    }] = decoded.as_slice()
    else {
        panic!("a query row is one plain graph node insert");
    };
    assert_eq!(metadata.labels.as_ref(), [Arc::from("Comfort")]);
    assert_eq!(metadata.reference.namespace.as_ref(), "scope/a");
    assert!(GraphChangeCodec::decode_changes(&source).is_ok());
}

#[test]
fn node_properties_contain_only_the_returned_aliases() {
    let scope = projector("scope/a");
    let envelope = encode(None, "query", &scope, &[adding("a", 7)]);
    let ChangeOperation::Added { after, .. } = &envelope.changes().operations()[0] else {
        panic!("expected an add");
    };
    let image = GraphChangeCodec::decode_element(after).unwrap();
    assert_eq!(
        image
            .properties()
            .keys()
            .map(|key| key.as_str())
            .collect::<Vec<_>>(),
        ["name", "room"]
    );
    assert_eq!(image.metadata().effective_from, 1_000);
    let row = QueryChangeCodec::decode_row(after).unwrap();
    assert_eq!(row.dataset, "scope/a");
    assert_eq!(row.label, "Comfort");
    assert_eq!(row.signature, Some(7));
    assert_eq!(row.identity, 7u64.to_be_bytes()[..]);
    assert_eq!(row.values, vars("a"));
}

#[test]
fn scopes_distinguish_outputs_and_same_values_keep_distinct_row_identities() {
    let first = projector("instance-a/out");
    let second = projector("instance-b/out");
    let a = encode(
        None,
        "query",
        &first,
        &[adding("same", 1), adding("same", 2)],
    );
    let b = encode(None, "query", &second, &[adding("same", 1)]);
    let identities: Vec<_> = a
        .changes()
        .operations()
        .iter()
        .chain(b.changes().operations())
        .map(|operation| operation.identity().clone())
        .collect();
    assert_eq!(
        identities
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len(),
        3
    );
    let ChangeOperation::Added { after, .. } = &a.changes().operations()[1] else {
        panic!("expected an add");
    };
    assert_eq!(
        QueryChangeCodec::decode_row(after).unwrap().values,
        vars("same")
    );
    assert_eq!(
        QueryChangeCodec::decode_row_in(&first, after)
            .unwrap()
            .signature,
        Some(2)
    );
    assert!(QueryChangeCodec::decode_row_in(&second, after).is_err());
    assert_ne!(
        QueryChangeCodec::projection(&a).unwrap().projector(),
        QueryChangeCodec::projection(&b).unwrap().projector()
    );
}

#[test]
fn evaluation_round_trips_with_aggregate_metadata_kept_outside_node_data() {
    let scope = projector("scope/a");
    let results = vec![
        QueryPartEvaluationContext::Noop,
        adding("a", 1),
        QueryPartEvaluationContext::Updating {
            before: vars("b"),
            after: vars("c"),
            row_signature: 2,
        },
        QueryPartEvaluationContext::Aggregation {
            before: None,
            after: vars("g"),
            grouping_keys: vec!["room".into()],
            default_before: true,
            default_after: false,
            row_signature: 3,
        },
        QueryPartEvaluationContext::Removing {
            before: vars("d"),
            row_signature: 4,
        },
    ];
    let envelope = encode(None, "query", &scope, &results);
    assert_eq!(
        envelope
            .changes()
            .operations()
            .iter()
            .map(ChangeOperation::ordinal)
            .collect::<Vec<_>>(),
        [1, 2, 3, 4]
    );
    assert_eq!(
        QueryChangeCodec::decode_evaluation(&envelope).unwrap(),
        results[1..]
    );

    let projection = QueryChangeCodec::projection(&envelope).unwrap();
    assert_eq!(projection.operations()[0].kind, QueryRowKind::Row);
    assert_eq!(
        projection.operations()[2].kind,
        QueryRowKind::Aggregation {
            grouping_keys: vec!["room".into()],
            default_before: true,
            default_after: false,
        }
    );
    let ChangeOperation::Updated { before, after, .. } = &envelope.changes().operations()[2] else {
        panic!("an aggregation replaces one row");
    };
    assert!(before.is_none());
    let image = GraphChangeCodec::decode_element(after).unwrap();
    assert_eq!(
        image
            .properties()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["name", "room"]
    );
    assert_eq!(
        GraphChangeCodec::decode_changes(&envelope).unwrap().len(),
        4
    );
    let ChangeOperation::Updated {
        before: Some(before),
        ..
    } = &envelope.changes().operations()[1]
    else {
        panic!("an update has a full before image");
    };
    assert_eq!(before.image(), RecordImage::Full);

    let query_result = QueryChangeCodec::to_query_result(&envelope).unwrap();
    assert_eq!(query_result.query_id, component("query"));
    assert_eq!(query_result.results.len(), 4);
}

#[test]
fn all_noop_evaluation_publishes_nothing_and_negative_event_time_is_rejected() {
    let scope = projector("scope/a");
    assert!(QueryChangeCodec::encode_evaluation(
        None,
        &component("query"),
        system("query/out", 1),
        &scope,
        &[QueryPartEvaluationContext::Noop],
        metadata("query"),
    )
    .unwrap()
    .is_none());
    let mut early = metadata("query");
    early.timestamp = DateTime::from_timestamp_millis(-1).unwrap();
    assert!(matches!(
        QueryChangeCodec::encode_evaluation(
            None,
            &component("query"),
            system("query/out", 1),
            &scope,
            &[adding("a", 1)],
            early,
        ),
        Err(QueryCodecError::InvalidEventTime)
    ));
}

#[test]
fn projection_context_is_not_reread_by_a_fresh_derive_but_survives_reemit() {
    let scope = projector("scope/up");
    let mut upstream = encode(None, "upstream", &scope, &[adding("a", 1)]);
    QueryChangeCodec::set_generation(&mut upstream, &component("upstream"), 5).unwrap();
    assert!(QueryChangeCodec::is_query_output(&upstream));
    assert_eq!(QueryChangeCodec::query_generation(&upstream).unwrap(), 5);

    let again = upstream.reemit(9).unwrap();
    assert_eq!(again.system().sequence(), 9);
    assert!(QueryChangeCodec::is_query_output(&again));
    assert_eq!(
        QueryChangeCodec::projection(&again).unwrap(),
        QueryChangeCodec::projection(&upstream).unwrap()
    );
    assert_eq!(QueryChangeCodec::query_sequence(&again).unwrap(), 1);
    assert_eq!(QueryChangeCodec::output_sequence(&again).unwrap(), 1);
    assert_eq!(QueryChangeCodec::query_generation(&again).unwrap(), 5);
    assert_eq!(
        QueryChangeCodec::metadata(&again).unwrap().query_id,
        component("upstream")
    );

    let derived = GraphChangeCodec::derive_changes(
        &upstream,
        &[source_insert()],
        StreamId::try_new("derived/out").unwrap(),
        1,
    )
    .unwrap();
    assert!(!QueryChangeCodec::is_query_output(&derived));
    assert!(!QueryChangeCodec::is_snapshot(&derived));
    assert!(!QueryChangeCodec::is_progress_only(&derived));
    assert!(QueryChangeCodec::projection(&derived).is_err());
    assert!(QueryChangeCodec::metadata(&derived).is_err());
    assert!(QueryChangeCodec::query_generation(&derived).is_err());
    assert!(QueryChangeCodec::query_sequence(&derived).is_err());
    assert!(QueryChangeCodec::decode_evaluation(&derived).is_err());
    assert!(GraphChangeCodec::decode_changes(&derived).is_ok());

    let downstream = encode(
        Some(&upstream),
        "downstream",
        &projector("scope/down"),
        &[adding("b", 1)],
    );
    assert_eq!(
        QueryChangeCodec::metadata(&downstream).unwrap().query_id,
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000002d0")
            .expect("fixture UUID")
    );
    assert_eq!(
        QueryChangeCodec::query_generation(&downstream).unwrap(),
        0,
        "an upstream generation is inherited history, not this output's"
    );
}

#[test]
fn malformed_unscoped_or_misaligned_projection_context_is_rejected() {
    let scope = projector("scope/a");
    let envelope = encode(None, "query", &scope, &[adding("a", 1), adding("b", 2)]);
    let valid = QueryChangeCodec::projection(&envelope).unwrap();
    let tamper = |operations: Vec<ResultOperationMetadata>| {
        let mut branch = envelope.clone();
        branch
            .append_annotation(
                QueryChangeCodec::projection_entry(
                    &component("query"),
                    envelope.changes().id(),
                    &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
                        .expect("fixture UUID"),
                    &scope,
                    &operations,
                )
                .unwrap(),
            )
            .unwrap();
        branch
    };
    let with = |index: usize, edit: &dyn Fn(&mut ResultOperationMetadata)| {
        let mut operations = valid.operations().to_vec();
        edit(&mut operations[index]);
        tamper(operations)
    };
    let wrong_identity = with(1, &|meta| meta.row_identity = Bytes::from_static(&[9; 8]));
    let wrong_ordinal = with(1, &|meta| meta.ordinal = 7);
    let missing = tamper(valid.operations()[..1].to_vec());
    for branch in [&wrong_identity, &wrong_ordinal, &missing] {
        assert!(!QueryChangeCodec::is_query_output(branch));
        assert!(QueryChangeCodec::decode_evaluation(branch).is_err());
        assert!(QueryChangeCodec::to_query_result(branch).is_err());
    }
    let aggregate_add = with(0, &|meta| {
        meta.kind = QueryRowKind::Aggregation {
            grouping_keys: Vec::new(),
            default_before: false,
            default_after: false,
        }
    });
    assert!(QueryChangeCodec::is_query_output(&aggregate_add));
    assert!(QueryChangeCodec::decode_evaluation(&aggregate_add).is_err());

    for value in [
        ContextValue::Bytes(Arc::from(&b"garbage"[..])),
        ContextValue::Bytes(Arc::from(&[][..])),
        ContextValue::Bool(true),
    ] {
        let mut branch = envelope.clone();
        branch
            .append_annotation(
                ContextEntry::try_new(component("query"), QUERY_PROJECTION, value).unwrap(),
            )
            .unwrap();
        assert!(!QueryChangeCodec::is_query_output(&branch));
        assert!(QueryChangeCodec::metadata(&branch).is_err());
        assert!(QueryChangeCodec::query_sequence(&branch).is_err());
    }

    let future_version = ProjectionContext {
        scope: ProjectionScope {
            version: 2,
            change_set_namespace: envelope.changes().id().namespace().to_owned(),
            change_set_value: envelope.changes().id().value().to_vec(),
            query_id: drasi_core_types::ComponentId::try_new(
                "00000000-0000-0000-0000-00000000002e",
            )
            .expect("fixture UUID"),
        },
        dataset: "scope/a".into(),
        label: "Comfort".into(),
        operations: Vec::new(),
    };
    let mut branch = envelope.clone();
    branch
        .append_annotation(
            ContextEntry::try_new(
                component("query"),
                QUERY_PROJECTION,
                ContextValue::Bytes(Arc::from(encode_context(&future_version).unwrap())),
            )
            .unwrap(),
        )
        .unwrap();
    assert!(!QueryChangeCodec::is_query_output(&branch));
    assert!(QueryChangeCodec::metadata(&branch).is_err());
}

#[test]
fn plain_graph_changes_and_old_query_row_data_are_not_query_output() {
    let plain = GraphChangeCodec::encode_change(
        source_insert(),
        StreamId::try_new("db/out").unwrap(),
        1,
        None,
    )
    .unwrap();
    assert!(!QueryChangeCodec::is_query_output(&plain));
    assert!(QueryChangeCodec::metadata(&plain).is_err());
    assert!(QueryChangeCodec::query_sequence(&plain).is_err());
    assert!(QueryChangeCodec::decode_evaluation(&plain).is_err());
    assert!(QueryChangeCodec::to_query_result(&plain).is_err());

    struct Old;
    impl RecordValidator for Old {
        fn validate_identity(
            &self,
            _: &SchemaDescriptor,
            _: &RecordId,
        ) -> Result<(), RecordValidationError> {
            Ok(())
        }
        fn validate(
            &self,
            _: &SchemaDescriptor,
            _: &RecordId,
            _: RecordImage,
            _: &[u8],
        ) -> Result<(), RecordValidationError> {
            Ok(())
        }
    }
    let old_schema = Schema::new(
        SchemaDescriptor::try_new(
            SchemaId::try_new("drasi.query-row").unwrap(),
            SchemaVersion::try_new(1).unwrap(),
            "drasi-query-row-bincode1",
            Bytes::from_static(b"query-row-v1"),
        )
        .unwrap(),
        Arc::new(Old),
    );
    let old = Record::try_new(
        &old_schema,
        RecordId::try_new("drasi.query-row/7175657279", Bytes::from_static(&[0; 8])).unwrap(),
        RecordImage::Full,
        Bytes::from_static(b"serialized-old-row"),
    )
    .unwrap();
    assert!(QueryChangeCodec::decode_row(&old).is_err());
    assert!(QueryChangeCodec::decode_row_in(&projector("scope/a"), &old).is_err());

    let stream = StreamId::try_new("old/out").unwrap();
    let changes = ChangeSet::try_new(
        ChangeSetId::try_new("old/out", Bytes::from_static(&[1])).unwrap(),
        old_schema.descriptor().clone(),
        vec![ChangeOperation::Added {
            ordinal: 0,
            after: old,
        }],
    )
    .unwrap();
    let envelope = ChangeEnvelope::new(
        crate::emission_id(&stream, 1).unwrap(),
        changes,
        SystemMetadata::new(stream, 1),
    );
    assert!(!QueryChangeCodec::is_query_output(&envelope));
    assert!(QueryChangeCodec::decode_evaluation(&envelope).is_err());
}

#[test]
fn row_decoding_requires_full_result_nodes_of_the_expected_scope() {
    let scope = projector("scope/a");
    let record = QueryChangeCodec::encode_row(&scope, 1, &vars("a"), 1).unwrap();
    assert!(QueryChangeCodec::decode_row_in(&scope, &record).is_ok());
    let relabeled = ResultNodeProjector::try_new("scope/a", Some("Other")).unwrap();
    assert!(QueryChangeCodec::decode_row_in(&relabeled, &record).is_err());

    let partial =
        GraphChangeCodec::partial_record(&ElementBeforeImage::Metadata(ElementMetadata {
            reference: scope.reference(&1u64.to_be_bytes()).unwrap(),
            labels: Arc::from([Arc::from("Comfort")]),
            effective_from: 1,
        }))
        .unwrap();
    assert!(QueryChangeCodec::decode_row(&partial).is_err());
    assert!(QueryChangeCodec::decode_row_in(&scope, &partial).is_err());
}

#[test]
fn update_without_a_before_image_is_rejected_when_it_is_not_an_aggregation() {
    let scope = projector("scope/a");
    let envelope = encode(
        None,
        "query",
        &scope,
        &[QueryPartEvaluationContext::Aggregation {
            before: None,
            after: vars("g"),
            grouping_keys: Vec::new(),
            default_before: false,
            default_after: false,
            row_signature: 1,
        }],
    );
    assert!(QueryChangeCodec::decode_evaluation(&envelope).is_ok());
    let mut branch = envelope.clone();
    let operations = QueryChangeCodec::projection(&envelope)
        .unwrap()
        .operations()
        .iter()
        .cloned()
        .map(|mut meta| {
            meta.kind = QueryRowKind::Row;
            meta
        })
        .collect::<Vec<_>>();
    branch
        .append_annotation(
            QueryChangeCodec::projection_entry(
                &component("query"),
                envelope.changes().id(),
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
                    .expect("fixture UUID"),
                &scope,
                &operations,
            )
            .unwrap(),
        )
        .unwrap();
    assert!(matches!(
        QueryChangeCodec::decode_evaluation(&branch),
        Err(QueryCodecError::MissingBefore)
    ));
}
