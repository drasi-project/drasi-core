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

use std::{
    collections::{BTreeMap, HashMap},
    num::NonZeroUsize,
    sync::Arc,
};

use chrono::{NaiveDate, NaiveTime, TimeZone};
use drasi_contracts::{graph::exchange::ResultDiff, wire::query_codec::QueryCodecError};
use drasi_core::{
    evaluation::{
        context::{QueryPartEvaluationContext, QueryVariables},
        variable_value::{
            duration::Duration, float::Float, integer::Integer, zoned_datetime::ZonedDateTime,
            zoned_time::ZonedTime, ListRange, RangeBound, VariableValue,
        },
    },
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference},
};
use drasi_lib::graph::*;
use drasi_query_ast::ast::{self, BinaryExpression, Literal, UnaryExpression};

fn test_projector(dataset: &str) -> ResultNodeProjector {
    ResultNodeProjector::try_new(dataset, None).expect("test output scope")
}

fn variables(value: VariableValue) -> QueryVariables {
    BTreeMap::from([(Box::<str>::from("value"), value)])
}

#[test]
fn query_rows_retain_all_value_kinds_instead_of_using_lossy_json() {
    let offset = chrono::FixedOffset::east_opt(7200).expect("offset");
    let datetime = offset
        .timestamp_opt(1_700_000_000, 123456789)
        .single()
        .expect("datetime");
    let metadata = ElementMetadata {
        reference: ElementReference::new("source", "node"),
        labels: Arc::from([Arc::from("Item")]),
        effective_from: 123,
    };
    let expression = ast::CaseExpression::case(
        None,
        vec![(
            BinaryExpression::eq(
                UnaryExpression::literal(Literal::Integer(1)),
                UnaryExpression::literal(Literal::Integer(1)),
            ),
            ast::IteratorExpression::map_with_filter(
                Arc::from("x"),
                ast::ListExpression::list(vec![UnaryExpression::literal(Literal::Real(-0.0))]),
                ast::FunctionExpression::function(
                    Arc::from("f"),
                    vec![UnaryExpression::ident("x")],
                    7,
                ),
                UnaryExpression::is_not_null(UnaryExpression::ident("x")),
            ),
        )],
        Some(ast::ObjectExpression::object_from_vec(vec![(
            Arc::from("fallback"),
            UnaryExpression::literal(Literal::Text(Arc::from("value"))),
        )])),
    );
    let values = vec![
        VariableValue::Null,
        VariableValue::Bool(true),
        VariableValue::Float(Float::from(-0.0)),
        VariableValue::Float(Float::from(f64::INFINITY)),
        VariableValue::Float(Float::from(f64::from_bits(0x7ff8000000001234))),
        VariableValue::Integer(Integer::from(u64::MAX)),
        VariableValue::Integer(Integer::from(i64::MIN)),
        VariableValue::String("value".into()),
        VariableValue::List(vec![VariableValue::from(3)]),
        VariableValue::Object(BTreeMap::from([("key".into(), VariableValue::from(4))])),
        VariableValue::Date(NaiveDate::from_ymd_opt(2026, 9, 9).expect("date")),
        VariableValue::LocalTime(NaiveTime::from_hms_nano_opt(1, 2, 3, 456).expect("time")),
        VariableValue::ZonedTime(ZonedTime::new(datetime.time(), offset)),
        VariableValue::LocalDateTime(datetime.naive_local()),
        VariableValue::ZonedDateTime(ZonedDateTime::new(
            datetime,
            Some("Example/Preserved-Name".into()),
        )),
        VariableValue::Duration(Duration::new(
            chrono::Duration::seconds(-3) + chrono::Duration::nanoseconds(-7),
            2,
            -1,
        )),
        VariableValue::ListRange(ListRange {
            start: RangeBound::Unbounded,
            end: RangeBound::Index(-1),
        }),
        VariableValue::Element(Arc::new(Element::Node {
            metadata: metadata.clone(),
            properties: ElementPropertyMap::new(),
        })),
        VariableValue::ElementMetadata(metadata.clone()),
        VariableValue::ElementReference(metadata.reference),
        VariableValue::Expression(expression),
        VariableValue::Awaiting,
    ];
    let projector = test_projector("test/query-codec-value-kinds");
    for value in values {
        let row = QueryChangeCodec::encode_row(&projector, 17, &variables(value), 123)
            .expect("encode typed value");
        let decoded =
            QueryChangeCodec::decode_row_in(&projector, &row).expect("decode typed value");
        assert_eq!(decoded.dataset, projector.dataset());
        assert_eq!(decoded.label, projector.label());
        let reencoded = QueryChangeCodec::encode_row(
            &projector,
            decoded
                .signature
                .expect("an evaluator row identity carries its signature"),
            &decoded.values,
            123,
        )
        .expect("re-encode typed value");
        assert_eq!(row.identity(), reencoded.identity());
        assert_eq!(
            row.payload(),
            reencoded.payload(),
            "exact type/bit/offset preservation"
        );
    }
}

#[test]
fn query_envelopes_preserve_order_aggregation_flags_and_json_projection() {
    let results = vec![
        QueryPartEvaluationContext::Adding {
            after: variables(VariableValue::from(1)),
            row_signature: 10,
        },
        QueryPartEvaluationContext::Noop,
        QueryPartEvaluationContext::Updating {
            before: variables(VariableValue::from(1)),
            after: variables(VariableValue::from(2)),
            row_signature: 10,
        },
        QueryPartEvaluationContext::Removing {
            before: variables(VariableValue::from(3)),
            row_signature: 11,
        },
        QueryPartEvaluationContext::Aggregation {
            before: None,
            after: variables(VariableValue::from(4)),
            grouping_keys: vec!["value".into()],
            default_before: true,
            default_after: false,
            row_signature: 12,
        },
    ];
    let metadata = QueryOutputMetadata {
        query_id: drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
            .expect("fixture UUID"),
        input_origin: Some(drasi_contracts::QueryInputOrigin::Source(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                .expect("fixture UUID"),
        )),
        timestamp: chrono::Utc::now(),
        metadata: HashMap::new(),
        profiling: None,
    };
    let envelope = QueryChangeCodec::encode_evaluation(
        None,
        &fixture_support::component_id(46),
        SystemMetadata::new(StreamId::try_new("query/out").expect("stream"), 7),
        &test_projector("test/query-codec-envelopes"),
        &results,
        metadata,
    )
    .expect("encode")
    .expect("nonempty");
    assert_eq!(
        envelope
            .changes()
            .operations()
            .iter()
            .map(ChangeOperation::ordinal)
            .collect::<Vec<_>>(),
        [0, 2, 3, 4]
    );
    let mut codec = EnvelopeCodec::new(NonZeroUsize::new(64 * 1024).expect("limit"));
    codec
        .register_schema(QueryChangeCodec::schema())
        .expect("register rows");
    let envelope = codec
        .decode(&codec.encode(&envelope).expect("encode frame"))
        .expect("decode frame");
    let decoded = QueryChangeCodec::decode_evaluation(&envelope).expect("typed results");
    assert_eq!(decoded.len(), 4);
    let QueryPartEvaluationContext::Aggregation {
        default_before,
        default_after,
        grouping_keys,
        ..
    } = &decoded[3]
    else {
        panic!("aggregation");
    };
    assert!(*default_before);
    assert!(!default_after);
    assert_eq!(grouping_keys, &["value"]);
    let query_result = QueryChangeCodec::to_query_result(&envelope).expect("JSON projection");
    assert_eq!(
        query_result.query_id,
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
            .expect("fixture UUID")
    );
    assert_eq!(query_result.sequence, 7);
    assert!(matches!(
        query_result.results.as_slice(),
        [
            ResultDiff::Add { .. },
            ResultDiff::Update { .. },
            ResultDiff::Delete { .. },
            ResultDiff::Aggregation { .. }
        ]
    ));
}

#[test]
fn row_identity_is_scoped_by_dataset_and_a_foreign_projection_cannot_relabel_a_set() {
    let values = variables(VariableValue::from(1));
    let first_scope = test_projector("test/query-codec-first");
    let second_scope = test_projector("test/query-codec-second");
    let first = QueryChangeCodec::encode_row(&first_scope, 1, &values, 1).expect("first");
    let second = QueryChangeCodec::encode_row(&second_scope, 1, &values, 1).expect("second");
    assert_ne!(first.identity(), second.identity());
    assert_eq!(
        QueryChangeCodec::decode_row_in(&first_scope, &first)
            .expect("same scope")
            .signature,
        Some(1)
    );
    assert!(QueryChangeCodec::decode_row_in(&second_scope, &first).is_err());

    let encode = |projector: &ResultNodeProjector, query: ComponentId| {
        QueryChangeCodec::encode_evaluation(
            None,
            &fixture_support::component_id(451),
            SystemMetadata::new(StreamId::try_new("first/out").expect("stream"), 1),
            projector,
            &[QueryPartEvaluationContext::Adding {
                after: values.clone(),
                row_signature: 1,
            }],
            QueryOutputMetadata {
                query_id: query,
                input_origin: None,
                timestamp: chrono::Utc::now(),
                metadata: HashMap::new(),
                profiling: None,
            },
        )
        .expect("encode")
        .expect("event")
    };
    let mut envelope = encode(&first_scope, fixture_support::component_id(451));
    let foreign = encode(&second_scope, fixture_support::component_id(451));
    let projection = foreign
        .annotations()
        .entries()
        .find(|entry| entry.key() == "drasi.query-projection.v1")
        .expect("foreign projection");
    envelope.append_annotation(projection).expect("append");
    assert!(matches!(
        QueryChangeCodec::to_query_result(&envelope),
        Err(QueryCodecError::InvalidRow)
    ));
}

#[test]
fn direct_network_row_projection_matches_the_existing_result_json_contract() {
    for value in [
        VariableValue::Integer(Integer::from(u64::MAX)),
        VariableValue::Integer(Integer::from(i64::MIN)),
        VariableValue::Float(Float::from(12.25)),
        VariableValue::Float(Float::from(f64::INFINITY)),
        VariableValue::Float(Float::from(f64::NAN)),
        VariableValue::Date(NaiveDate::from_ymd_opt(2026, 9, 23).expect("date")),
        VariableValue::List(vec![VariableValue::from(1), VariableValue::Null]),
        VariableValue::Object(BTreeMap::from([("nested".into(), VariableValue::from(2))])),
    ] {
        let values = variables(value);
        let envelope = QueryChangeCodec::encode_evaluation(
            None,
            &fixture_support::component_id(46),
            SystemMetadata::new(StreamId::try_new("query/out").expect("stream"), 1),
            &test_projector("test/query-codec-network-json"),
            &[QueryPartEvaluationContext::Adding {
                after: values.clone(),
                row_signature: 42,
            }],
            QueryOutputMetadata {
                query_id: drasi_core_types::ComponentId::try_new(
                    "00000000-0000-0000-0000-00000000002e",
                )
                .expect("fixture UUID"),
                input_origin: Some(drasi_contracts::QueryInputOrigin::Source(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                        .expect("fixture UUID"),
                )),
                timestamp: chrono::Utc::now(),
                metadata: HashMap::new(),
                profiling: None,
            },
        )
        .expect("encode")
        .expect("output");
        let query_result = QueryChangeCodec::to_query_result(&envelope).expect("JSON projection");
        let [ResultDiff::Add { data, .. }] = query_result.results.as_slice() else {
            panic!("expected one added row");
        };
        assert_eq!(&QueryChangeCodec::row_values_to_json(&values), data);
    }
}

#[test]
fn volatile_producer_identity_preserves_scope_and_rejects_wrong_output_streams() {
    let component = fixture_support::component_id(77);
    let stream = StreamId::try_new("source/out").expect("stream");
    let first = GraphProducerIdentity::volatile(
        "instance".into(),
        "graph".into(),
        component.clone(),
        stream.clone(),
        1,
    )
    .expect("volatile identity");
    let rebuilt = GraphProducerIdentity::volatile(
        "instance".into(),
        "graph".into(),
        component,
        stream.clone(),
        2,
    )
    .expect("new incarnation");
    assert!(!first.persistent());
    assert_ne!(first.incarnation(), rebuilt.incarnation());
    assert_eq!(first.construction_scope(), "instance");
    let mut envelope = GraphChangeCodec::encode_changes(&[], stream, 1, None).expect("envelope");
    GraphProducerProgress::annotate(&mut envelope, &first, 1).expect("progress");
    let progress = GraphProducerProgress::from_envelope(&envelope)
        .expect("decode")
        .expect("progress");
    assert_eq!(progress.identity(), &first);
    assert_eq!(progress.sequence(), 1);
    let mut wrong = GraphChangeCodec::encode_changes(
        &[],
        StreamId::try_new("different/out").expect("stream"),
        1,
        None,
    )
    .expect("different envelope");
    assert!(GraphProducerProgress::annotate(&mut wrong, &first, 1).is_err());
    assert!(GraphProducerProgress::annotate(&mut envelope, &first, 0).is_err());
}
