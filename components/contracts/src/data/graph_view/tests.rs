// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{collections::HashMap, sync::Arc};

use drasi_core_types::{
    evaluation::{context::QueryPartEvaluationContext, variable_value::VariableValue},
    models::{Element, ElementMetadata, ElementPropertyMap, ElementValue, SourceChange},
};

use super::*;
use crate::{ComponentId, QueryOutputMetadata, ResultNodeProjector, SystemMetadata};

const FACILITIES: &str = "00000000-0000-4000-8000-000000000001";
const ROOMS: &str = "00000000-0000-4000-8000-000000000002";
const QUERY: &str = "00000000-0000-4000-8000-000000000003";
const OTHER: &str = "00000000-0000-4000-8000-000000000004";

fn stream(name: &str) -> StreamId {
    StreamId::try_new(name).unwrap()
}

fn binding(alias: &str, component: &str, port: &str, stream_id: &str) -> (String, ReactionOutput) {
    (
        alias.to_owned(),
        ReactionOutput {
            component: ComponentId::try_new(component).unwrap(),
            port: PortId::try_new(port).unwrap(),
            stream: stream(stream_id),
        },
    )
}

fn db_output() -> ReactionOutputs {
    ReactionOutputs::new(BTreeMap::from([binding("db", FACILITIES, "out", "db/out")])).unwrap()
}

fn metadata(id: &str) -> ElementMetadata {
    ElementMetadata {
        reference: ElementReference::new("db", id),
        labels: Arc::from([Arc::from("Room")]),
        effective_from: 1_000,
    }
}

fn node(id: &str, name: &str) -> Element {
    let mut properties = ElementPropertyMap::new();
    properties.insert("name", ElementValue::String(name.into()));
    Element::Node {
        metadata: metadata(id),
        properties,
    }
}

fn timestamp() -> DateTime<Utc> {
    DateTime::from_timestamp_millis(5_000).unwrap()
}

fn source_envelope(changes: &[SourceChange]) -> ChangeEnvelope {
    GraphChangeCodec::encode_changes(changes, stream("db/out"), 7, Some(timestamp())).unwrap()
}

#[test]
fn source_changes_state_the_real_operation_identity_and_only_known_images() {
    let mut with_null = ElementPropertyMap::new();
    with_null.insert("name", ElementValue::String("three".into()));
    with_null.insert("nickname", ElementValue::Null);
    let envelope = source_envelope(&[
        SourceChange::Insert {
            element: node("a", "one"),
        },
        SourceChange::Replace {
            element: node("a", "two"),
        },
        SourceChange::Update {
            element: Element::Node {
                metadata: metadata("a"),
                properties: with_null,
            },
            removed_properties: BTreeSet::from(["colour".to_owned()]),
        },
        SourceChange::Delete {
            metadata: metadata("a"),
        },
    ]);
    let batch = GraphChangeBatch::from_envelope(&envelope).unwrap();
    assert_eq!(batch.sequence(), 7);
    assert_eq!(batch.stream().as_str(), "db/out");
    let json: Vec<Value> = batch
        .changes()
        .iter()
        .map(|change| change.to_json().unwrap())
        .collect();
    let operations: Vec<_> = json.iter().map(|change| &change["operation"]).collect();
    assert_eq!(operations, ["ADD", "REPLACE", "PATCH", "DELETE"]);
    for change in &json {
        assert_eq!(change["identity"], json!({"namespace": "db", "id": "a"}));
        assert!(change.get("row_signature").is_none());
        assert!(change.get("before").is_none(), "unknown before is absent");
    }
    assert_eq!(json[0]["after"], json!({"name": "one"}));
    assert_eq!(
        json[0]["element"],
        json!({"kind": "node", "labels": ["Room"]})
    );
    // A patch keeps explicit null apart from a removed property.
    assert_eq!(json[2]["after"], json!({"name": "three", "nickname": null}));
    assert_eq!(json[2]["removedProperties"], json!(["colour"]));
    assert!(json[1].get("removedProperties").is_none());
    // An identity-only delete states neither before nor after.
    let delete = &json[3];
    assert!(delete.get("after").is_none());
    assert_eq!(delete["element"], json!({"labels": ["Room"]}));
    assert_eq!(batch.changes()[3].route(), ChangeRoute::Deleted);
    assert_eq!(batch.changes()[2].route(), ChangeRoute::Updated);
}

#[test]
fn notifications_carry_the_binding_sequence_and_time_but_no_query_identity() {
    let envelope = source_envelope(&[
        SourceChange::Update {
            element: node("a", "x"),
            removed_properties: BTreeSet::new(),
        },
        SourceChange::Delete {
            metadata: metadata("a"),
        },
    ]);
    let batch = GraphChangeBatch::from_envelope(&envelope).unwrap();
    let bindings = db_output();
    let output = bindings.output_for(&stream("db/out")).unwrap();
    let notifications = batch.notifications(output);
    assert_eq!(notifications.len(), 2);
    let body = notifications[0].to_json().unwrap();
    assert_eq!(
        body["output"],
        json!({"alias":"db","component":FACILITIES,"port":"out"})
    );
    assert!(body.get("producer").is_none());
    assert_eq!(body["sequence"], 7);
    assert_eq!(body["timestamp"], timestamp().to_rfc3339());
    assert_eq!(body["operation"], "PATCH");
    assert!(body.get("queryId").is_none() && body.get("query_id").is_none());
    // Without an envelope time there is no timestamp: the element's business
    // time is `effectiveFrom`, a different fact that is never relabelled.
    let untimed = GraphChangeCodec::encode_changes(
        &[SourceChange::Insert {
            element: node("a", "x"),
        }],
        stream("db/out"),
        1,
        None,
    )
    .unwrap();
    let untimed = GraphChangeBatch::from_envelope(&untimed)
        .unwrap()
        .notifications(output);
    assert_eq!(untimed[0].timestamp(), None);
    let untimed_body = untimed[0].to_json().unwrap();
    assert!(untimed_body.get("timestamp").is_none());
    assert_eq!(untimed_body["effectiveFrom"], 1_000);
    let per_operation = GraphChangeBatch::operation_notification(
        &envelope,
        &envelope.changes().operations()[1],
        output,
    )
    .unwrap();
    assert_eq!(per_operation, notifications[1]);
}

#[test]
fn query_results_are_plain_nodes_and_need_no_query_annotations() {
    let projector = ResultNodeProjector::try_new("q/out", Some("RoomComfort")).unwrap();
    let row = |level: i64| {
        QueryVariables::from([
            ("RoomId".into(), VariableValue::from("r1")),
            ("ComfortLevel".into(), VariableValue::from(level)),
        ])
    };
    let annotated = QueryChangeCodec::encode_evaluation(
        None,
        &ComponentId::try_new(QUERY).unwrap(),
        SystemMetadata::new(stream("q/out"), 3),
        &projector,
        &[
            QueryPartEvaluationContext::Adding {
                after: row(40),
                row_signature: 9,
            },
            QueryPartEvaluationContext::Updating {
                before: row(40),
                after: row(50),
                row_signature: 9,
            },
            QueryPartEvaluationContext::Removing {
                before: row(50),
                row_signature: 9,
            },
        ],
        QueryOutputMetadata {
            query_id: drasi_core_types::ComponentId::try_new(
                "00000000-0000-4000-8000-000000000003",
            )
            .expect("fixture UUID"),
            input_origin: None,
            timestamp: timestamp(),
            metadata: HashMap::new(),
            profiling: None,
        },
    )
    .unwrap()
    .unwrap();
    // The same records and system metadata, without any query annotation.
    let plain = ChangeEnvelope::new(
        annotated.id().clone(),
        annotated.changes().clone(),
        (**annotated.system()).clone(),
    );
    assert!(!QueryChangeCodec::is_query_output(&plain));
    let from_plain = GraphChangeBatch::from_envelope(&plain).unwrap();
    assert_eq!(
        from_plain,
        GraphChangeBatch::from_envelope(&annotated).unwrap()
    );
    let json: Vec<Value> = from_plain
        .changes()
        .iter()
        .map(|change| change.to_json().unwrap())
        .collect();
    // The evaluator's row identity is the node identity, as an opaque key.
    let identity = json!({"namespace": "q/out", "id": "0000000000000009"});
    assert!(json.iter().all(|change| change["identity"] == identity));
    assert_eq!(json[0]["operation"], "ADD");
    assert_eq!(json[0]["after"]["ComfortLevel"], 40);
    assert_eq!(json[1]["operation"], "REPLACE");
    assert_eq!(json[1]["before"]["ComfortLevel"], 40);
    assert_eq!(json[1]["after"]["ComfortLevel"], 50);
    assert_eq!(json[2]["operation"], "DELETE");
    assert_eq!(json[2]["before"]["ComfortLevel"], 50);
    assert_eq!(json[0]["element"]["labels"], json!(["RoomComfort"]));
    let node = &from_plain.changes()[0];
    assert_eq!(node.element(), Some(&GraphElementKind::Node));
}

#[test]
fn controls_and_foreign_schemas_fail_instead_of_being_dropped() {
    let due = GraphChangeCodec::encode_futures_due(stream("db/out"), 1, timestamp()).unwrap();
    assert!(matches!(
        GraphChangeBatch::from_envelope(&due),
        Err(GraphViewError::Control)
    ));
    let empty = source_envelope(&[]);
    assert!(GraphChangeBatch::from_envelope(&empty).unwrap().is_empty());
}

#[test]
fn untimed_metadata_free_identity_delete_is_valid_standard_data() {
    let identity =
        GraphChangeCodec::element_reference(&ElementReference::new("db", "gone")).unwrap();
    let changes = crate::ChangeSet::try_new(
        crate::ChangeSetId::try_new("test", bytes::Bytes::from_static(&[1])).unwrap(),
        GraphChangeCodec::schema().descriptor().clone(),
        vec![ChangeOperation::Deleted {
            ordinal: 0,
            identity,
            before: None,
        }],
    )
    .unwrap();
    let envelope = ChangeEnvelope::new(
        crate::emission_id(&stream("db/out"), 3).unwrap(),
        changes,
        SystemMetadata::new(stream("db/out"), 3),
    );
    assert!(envelope.system().timestamp().is_none());
    let bindings = db_output();
    let output = bindings.output_for(&stream("db/out")).unwrap();
    let notifications = GraphChangeBatch::from_envelope(&envelope)
        .unwrap()
        .notifications(output);
    assert_eq!(notifications.len(), 1);
    let body = notifications[0].to_json().unwrap();
    assert_eq!(body["operation"], "DELETE");
    assert_eq!(body["identity"], json!({"namespace": "db", "id": "gone"}));
    assert_eq!(body["sequence"], 3);
    for absent in ["timestamp", "effectiveFrom", "before", "after", "element"] {
        assert!(body.get(absent).is_none(), "{absent} is not invented");
    }
    assert_eq!(notifications[0].timestamp(), None);
}

fn input(port: &str, component: &str, output: &str) -> InputBinding {
    InputBinding {
        input_port: PortId::try_new(port).expect("port"),
        output: OutputEndpoint::new(
            ComponentId::try_new(component).expect("component"),
            PortId::try_new(output).expect("output port"),
        ),
        stream: StreamId::try_new(format!("{component}/{output}")).expect("stream"),
    }
}

fn aliases(value: serde_json::Value) -> OutputAliases {
    serde_json::from_value(value).expect("aliases")
}

#[test]
fn outputs_come_from_declared_inputs_and_aliases_are_optional() -> Result<(), GraphViewError> {
    let inputs = [
        input("in", FACILITIES, "out"),
        input("in", ROOMS, "out"),
        input("in", ROOMS, "errors"),
    ];
    let named = ReactionOutputs::from_inputs(
        &inputs,
        &aliases(json!({"ok": {"component": ROOMS, "port": "out"},
            "bad": {"component": ROOMS, "port": "errors"}})),
    )?;
    assert_eq!(
        named.aliases().collect::<Vec<_>>(),
        [FACILITIES, "bad", "ok"]
    );
    let ok = named.get("ok").expect("ok");
    assert_eq!(ok.endpoint().to_string(), format!("{ROOMS}/out"));
    assert_eq!(ok.stream.as_str(), format!("{ROOMS}/out"));
    assert_eq!(named.get("bad").expect("bad").port.as_str(), "errors");
    // Several outputs of one component are never guessed between.
    assert!(ReactionOutputs::from_inputs(&inputs, &OutputAliases::default()).is_err());
    assert!(ReactionOutputs::from_inputs(
        &inputs,
        &aliases(json!({"rooms": {"component": ROOMS}}))
    )
    .is_err());
    // An alias must select a declared incoming edge, once.
    for bad in [
        json!({"x": {"component": OTHER}}),
        json!({"x": {"component": ROOMS, "port": "missing"}}),
        json!({"x": {"component": FACILITIES}, "y": {"component": FACILITIES, "port": "out"}}),
        json!({FACILITIES: {"component": ROOMS, "port": "out"}}),
    ] {
        assert!(
            ReactionOutputs::from_inputs(&inputs, &aliases(bad.clone())).is_err(),
            "{bad}"
        );
    }
    // A reaction with no declared edge has nothing to accept.
    assert!(ReactionOutputs::from_inputs(&[], &OutputAliases::default()).is_err());
    Ok(())
}

#[test]
fn output_bindings_keep_component_and_port_and_reject_ambiguity() {
    let bindings = ReactionOutputs::new(BTreeMap::from([
        binding("rooms-all", ROOMS, "out", "rooms/out"),
        binding("rooms-errors", ROOMS, "errors", "rooms/errors"),
        binding("facilities", FACILITIES, "out", "facilities-db/out"),
    ]))
    .unwrap();
    let errors = bindings.output_for(&stream("rooms/errors")).unwrap();
    assert_eq!(errors.alias, "rooms-errors");
    assert_eq!(errors.binding.component.as_str(), ROOMS);
    assert_eq!(errors.binding.port.as_str(), "errors");
    assert_eq!(
        errors.binding.endpoint().to_string(),
        format!("{ROOMS}/errors")
    );
    assert_ne!(
        bindings.get("rooms-all").unwrap().endpoint(),
        bindings.get("rooms-errors").unwrap().endpoint()
    );
    assert!(matches!(
        bindings.output_for(&stream("other/out")),
        Err(GraphViewError::UnboundStream(_))
    ));
    assert!(bindings.contains("facilities"));
    assert!(ReactionOutputs::default().validate().is_err());
    assert!(ReactionOutputs::new(BTreeMap::from([
        binding("a", ROOMS, "out", "shared/out"),
        binding("b", OTHER, "out", "shared/out"),
    ]))
    .is_err());
    assert!(ReactionOutputs::new(BTreeMap::from([
        binding("a", ROOMS, "out", "shared/a"),
        binding("b", ROOMS, "out", "shared/b"),
    ]))
    .is_err());
    assert!(
        ReactionOutputs::new(BTreeMap::from([binding("bad id", ROOMS, "out", "a/out")])).is_err()
    );
}
