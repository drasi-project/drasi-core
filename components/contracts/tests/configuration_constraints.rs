// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use drasi_contracts::{
    ComponentId, ConfigurationConstraint, OutputAliases, QueryExecutionSettings,
};
use serde_json::{json, Value};

const COMPONENT: &str = "00112233-4455-4677-8899-aabbccddeeff";

#[test]
fn output_alias_schema_matches_typed_bindings() {
    let constraint = ConfigurationConstraint::output_aliases();
    for value in [
        json!({}),
        json!({"orders": {"component": COMPONENT}}),
        json!({"orders": {"component": COMPONENT, "port": "out"}}),
        json!({"orders": {"component": COMPONENT, "port": null}}),
        json!({"orders": {"component": "source-name"}}),
        json!({"orders": {"component": {"id": COMPONENT}}}),
        json!({"orders": {"component": COMPONENT, "port": ""}}),
        json!({"orders": {"component": COMPONENT, "stream": "source/out"}}),
        json!({"invalid alias": {"component": COMPONENT}}),
        json!({"": {"component": COMPONENT}}),
    ] {
        let decoded = serde_json::from_value::<OutputAliases>(value.clone());
        let accepted = decoded.is_ok_and(|aliases| aliases.validate().is_ok());
        assert_eq!(constraint.accepts(&value), accepted, "{value}");
    }
}

#[test]
fn execution_inputs_have_no_name_selection_path() {
    let constraint = ConfigurationConstraint::query_inputs();
    for inputs in [
        json!([]),
        json!([{"component": COMPONENT}]),
        json!([{"component": COMPONENT, "port": null}]),
        json!([{"component": COMPONENT, "nodes": ["Order"], "pipeline": ["normalize"]}]),
        json!(["source-name"]),
        json!([COMPONENT]),
        json!([{"id": COMPONENT}]),
        json!([{"component": {"id": COMPONENT}}]),
        json!([{"component": "source-name"}]),
    ] {
        let value = json!({"inputs": inputs});
        assert_eq!(
            constraint.accepts(&inputs),
            serde_json::from_value::<QueryExecutionSettings>(value.clone()).is_ok(),
            "{value}"
        );
    }
}

#[test]
fn snapshot_inputs_require_non_null_ports() {
    let constraint = ConfigurationConstraint::snapshot_inputs();
    assert!(constraint.accepts(&json!([{"component": COMPONENT, "port": "out"}])));
    for input in [
        json!({"component": COMPONENT}),
        json!({"component": COMPONENT, "port": null}),
        json!({"component": COMPONENT, "port": ""}),
        json!({"component": "source-name", "port": "out"}),
    ] {
        assert!(!constraint.accepts(&json!([input])));
    }
}

#[test]
fn assigned_queries_keep_explicit_authoring_reference_forms() {
    let constraint = ConfigurationConstraint::assigned_query_identity();
    for input in [
        json!("source-name"),
        json!(COMPONENT),
        json!({"id": COMPONENT}),
        json!({"component": "source-name", "port": "out"}),
        json!({"component": {"id": COMPONENT}, "port": null}),
    ] {
        assert!(constraint.accepts(&json!({
            "id": COMPONENT, "name": "orders", "inputs": [input],
        })));
    }
    for value in [
        json!({"id": COMPONENT}),
        json!({"name": "orders"}),
        json!({"id": null, "name": "orders"}),
        json!({"id": "orders", "name": "orders"}),
        json!({"id": COMPONENT, "name": "invalid name"}),
        json!({"id": COMPONENT, "name": "orders", "inputs": [{"id": "source-name"}]}),
    ] {
        assert!(!constraint.accepts(&value), "{value}");
    }
}

#[test]
fn constraints_round_trip_and_reject_schema_references() {
    let constraint = ConfigurationConstraint::output_aliases();
    let encoded = serde_json::to_value(&constraint).unwrap();
    assert_eq!(
        serde_json::from_value::<ConfigurationConstraint>(encoded).unwrap(),
        constraint
    );
    for schema in [
        json!({"$ref": "https://example.invalid/schema"}),
        json!({"$id": "file:///schema"}),
        json!({"properties": {"owner": {"$ref": "#/definitions/owner"}}}),
        json!({"items": [{"$ref": "#"}]}),
        json!({"dependencies": {"owner": {"$ref": "#"}}}),
        json!({"type": "not-a-json-type"}),
        Value::Null,
    ] {
        assert!(ConfigurationConstraint::try_new(schema).is_err());
    }
    let literals = ConfigurationConstraint::try_new(json!({
        "type": "object",
        "properties": {"$ref": {"type": "string"}},
        "default": {"$ref": "plain data", "$id": "plain data"},
        "const": {"$ref": "plain data"},
    }))
    .unwrap();
    assert!(literals.accepts(&json!({"$ref": "plain data"})));
}

#[test]
fn uuid_schema_and_canonical_decoder_agree() {
    let constraint =
        ConfigurationConstraint::try_new(json!({"type": "string", "format": "uuid"})).unwrap();
    for value in [
        COMPONENT,
        "00112233-4455-4677-8899-AABBCCDDEEFF",
        "00112233445546778899aabbccddeeff",
        "urn:uuid:00112233-4455-4677-8899-aabbccddeeff",
        "{00112233-4455-4677-8899-aabbccddeeff}",
        "source-name",
        "",
    ] {
        assert_eq!(
            constraint.accepts(&json!(value)),
            ComponentId::try_new(value).is_ok(),
            "{value}"
        );
    }
}

/// A setting that can be left out has the type of its value, in each form that a schema
/// has for it, and a secret in it is still a secret.
#[test]
fn a_value_that_can_be_left_out_has_the_type_of_the_value() {
    for (schema, json_type) in [
        (json!({"type": "integer"}), Some("integer")),
        (json!({"type": ["integer", "null"]}), Some("integer")),
        (json!({"type": ["null", "boolean"]}), Some("boolean")),
        (json!({"type": ["integer", "string"]}), None),
        (json!({"type": ["integer", "string", "null"]}), None),
        (
            json!({"anyOf": [{"type": "number"}, {"type": "null"}]}),
            Some("number"),
        ),
        (
            json!({"oneOf": [{"type": "null"}, {"type": "array"}]}),
            Some("array"),
        ),
        (
            json!({"anyOf": [{"type": "number"}, {"type": "string"}]}),
            None,
        ),
        (json!({"type": "null"}), None),
        (json!({}), None),
    ] {
        let constraint = ConfigurationConstraint::try_new(schema.clone()).unwrap();
        assert_eq!(constraint.position().json_type(), json_type, "{schema}");
    }
    let optional = ConfigurationConstraint::try_new(json!({"anyOf": [
        {"type": "object", "properties": {"most": {"type": "integer"}}},
        {"type": "null"},
    ]}))
    .unwrap();
    assert_eq!(
        optional.position().member("most").json_type(),
        Some("integer")
    );
}

/// What stands for a value that is not known fits the schema.
#[test]
fn a_stand_in_fits_its_schema() {
    for schema in [
        json!({"type": "integer"}),
        json!({"type": "integer", "minimum": 1024}),
        json!({"type": "integer", "maximum": 0}),
        json!({"type": "number", "minimum": 0.0, "maximum": 0.5}),
        json!({"type": "boolean"}),
        json!({"type": "boolean", "default": true}),
        json!({"type": ["integer", "null"], "minimum": 3}),
        json!({"type": "array", "items": {"type": "integer"}}),
        json!({"type": "string", "enum": ["fast", "slow"]}),
        json!({"oneOf": [{"type": "object", "required": ["a"], "properties": {"a": {"type": "boolean"}}}, {"type": "string"}]}),
        json!({"type": "object", "required": ["n", "s"], "properties": {"n": {"type": "integer"}, "s": {"type": "string"}}}),
    ] {
        let constraint = ConfigurationConstraint::try_new(schema.clone()).unwrap();
        let value = constraint.position().stand_in().expect("a value");
        assert!(constraint.accepts(&value), "{schema}: {value}");
    }
    for schema in [json!({"type": "string"}), json!({})] {
        let constraint = ConfigurationConstraint::try_new(schema).unwrap();
        assert_eq!(constraint.position().stand_in(), None);
    }
}
