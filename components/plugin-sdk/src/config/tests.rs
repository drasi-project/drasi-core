// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::config::Condition;

fn definition() -> Schema {
    Schema::new([
        Field::new(
            "enabled",
            ValueType::Boolean,
            false,
            "Must remain disabled.",
        )
        .default(false)
        .allowed([json!(false)]),
        Field::new("count", ValueType::Integer, false, "Number of items.")
            .default(2)
            .minimum(1)
            .maximum(4),
    ])
}

#[test]
fn rich_description_does_not_change_base_metadata_shape() {
    assert_eq!(
        definition().published(),
        PublishedSchema::from_fields([
            ("enabled", ValueType::Boolean, false),
            ("count", ValueType::Integer, false),
        ])
    );
    let schema = json_schema(&definition().published(), Some(&definition().details()));
    assert_eq!(schema["properties"]["enabled"]["enum"], json!([false]));
    assert_eq!(schema["properties"]["count"]["default"], 2);
    assert_eq!(schema["properties"]["count"]["minimum"], 1);
    assert_eq!(schema["properties"]["count"]["maximum"], 4);
    let old = json_schema(&definition().published(), None);
    assert!(old["properties"]["count"].get("default").is_none());
}

#[test]
fn validates_actual_boundary_values_without_applying_defaults() -> Result<()> {
    let description = definition().details();
    for value in [
        json!({}),
        json!({"count":1}),
        json!({"count":4,"enabled":false}),
    ] {
        description.validate(&value)?;
    }
    for value in [
        json!({"count":0}),
        json!({"count":5}),
        json!({"count":-1}),
        json!({"count":u64::MAX}),
        json!({"enabled":true}),
    ] {
        assert!(description.validate(&value).is_err(), "{value}");
    }
    Ok(())
}

#[test]
fn definitions_reject_duplicates_invalid_defaults_and_incompatible_limits() {
    assert!(Schema::new([
        Field::new("field", ValueType::String, false, "One."),
        Field::new("field", ValueType::String, false, "Two."),
    ])
    .validate()
    .is_err());
    for option in [
        Field::new("field", ValueType::Integer, false, "Wrong default.").default("text"),
        Field::new("field", ValueType::Integer, false, "Out of range.")
            .minimum(1)
            .default(0),
        Field::new("field", ValueType::String, false, "Wrong constraint.").minimum(1),
        Field::new("field", ValueType::Boolean, false, "Wrong choice.").allowed([json!("false")]),
        Field::new("field", ValueType::Integer, false, "Reversed bounds.")
            .minimum(5)
            .maximum(4),
    ] {
        assert!(Schema::new([option]).validate().is_err());
    }
}

#[test]
fn details_cannot_invent_fields_or_publish_secret_defaults() {
    let mut schema = definition().published();
    schema.fields.remove("count");
    assert!(definition().details().validate_schema(&schema).is_err());
    let mut schema = definition().published();
    schema.fields.get_mut("count").expect("field").secret = true;
    assert!(definition().details().validate_schema(&schema).is_err());
}

#[test]
fn explicit_null_default_survives_metadata_round_trip() -> Result<()> {
    let definition =
        Schema::new([
            Field::new("value", ValueType::Json, false, "Optional JSON value.")
                .default(Value::Null),
        ]);
    let details: PublishedDetails =
        serde_json::from_slice(&serde_json::to_vec(&definition.details())?)?;
    assert_eq!(details.fields["value"].default, Some(Value::Null));
    let schema = json_schema(&definition.published(), Some(&details));
    assert_eq!(
        schema["properties"]["value"].get("default"),
        Some(&Value::Null)
    );
    Ok(())
}

#[test]
fn default_equivalence_is_symmetric_without_mutating_or_discarding_fields() -> Result<()> {
    let definition = Schema::new([
        Field::new("start", ValueType::Integer, false, "Initial value.").default(0),
        Field::new("step", ValueType::Integer, false, "Increment.").default(1),
        Field::new("label", ValueType::String, false, "Optional label.")
            .default_description("Chosen by the component."),
    ]);
    let details = definition.details();
    let mut schema = definition.published();
    let omitted = json!({});
    let expanded = json!({"start": 0, "step": 1});
    assert!(details.equivalent_with_defaults(&schema, &omitted, &expanded)?);
    assert!(details.equivalent_with_defaults(&schema, &expanded, &omitted)?);
    assert_eq!(omitted, json!({}));
    assert_eq!(expanded, json!({"start": 0, "step": 1}));
    assert!(!details.equivalent_with_defaults(&schema, &omitted, &json!({"step": 2}))?);
    assert!(!details.equivalent_with_defaults(&schema, &omitted, &json!({"label": "chosen"}))?);
    assert!(details
        .equivalent_with_defaults(&schema, &omitted, &json!({"extra": 1}))
        .is_err());
    schema.allow_additional = true;
    assert!(!details.equivalent_with_defaults(&schema, &omitted, &json!({"extra": 1}))?);
    assert!(details.equivalent_with_defaults(
        &schema,
        &json!({"extra": 1}),
        &json!({"extra": 1, "start": 0, "step": 1}),
    )?);
    assert!(!PublishedDetails::default().equivalent_with_defaults(&schema, &omitted, &expanded)?);
    Ok(())
}

#[test]
fn default_equivalence_validates_values_and_never_merges_explicit_objects() -> Result<()> {
    let definition = Schema::new([
        Field::new("required", ValueType::String, true, "Required value.").default("value"),
        Field::new("step", ValueType::Integer, false, "Bounded increment.")
            .default(1)
            .minimum(1)
            .maximum(2),
        Field::new(
            "settings",
            ValueType::Object,
            false,
            "Whole object default.",
        )
        .default(json!({"nested": 1})),
        Field::new("nullable", ValueType::Json, false, "Literal null default.")
            .default(Value::Null),
    ]);
    let schema = definition.published();
    let details = definition.details();
    let base = json!({"required": "value"});
    assert!(details.equivalent_with_defaults(
        &schema,
        &base,
        &json!({"required": "value", "settings": {"nested": 1}, "nullable": null}),
    )?);
    assert!(!details.equivalent_with_defaults(
        &schema,
        &base,
        &json!({"required": "value", "settings": {}}),
    )?);
    for invalid in [
        json!({}),
        json!({"required": "value", "step": 0}),
        json!({"required": "value", "step": 3}),
        json!({"required": "value", "step": "1"}),
        json!({"required": "value", "step": null}),
        json!([]),
    ] {
        assert!(details
            .equivalent_with_defaults(&schema, &base, &invalid)
            .is_err());
        assert!(details
            .equivalent_with_defaults(&schema, &invalid, &base)
            .is_err());
    }
    Ok(())
}

fn nested_definition() -> Schema {
    let auth = Schema::with_conditions(
        [
            Field::new("mode", ValueType::String, true, "Authentication mode.")
                .allowed([json!("none"), json!("bearer")])
                .group("Authentication")
                .order(1),
            Field::new("token", ValueType::String, false, "Bearer token.")
                .secret()
                .widget("password")
                .group("Authentication")
                .order(2),
        ],
        [Condition {
            field: "mode".into(),
            values: vec![json!("bearer")],
            require: vec!["token".into()],
        }],
    );
    Schema::new([
        Field::object("auth", false, "Webhook authentication.", auth),
        Field::array(
            "ports",
            false,
            "Listening ports.",
            Field::item(ValueType::Integer, "One port.")
                .minimum(1)
                .maximum(65535),
        ),
    ])
}

#[test]
fn nested_members_items_conditions_and_hints_reach_the_json_schema() {
    let definition = nested_definition();
    let schema = json_schema(&definition.published(), Some(&definition.details()));
    let auth = &schema["properties"]["auth"];
    assert_eq!(auth["type"], "object");
    assert_eq!(auth["required"], json!(["mode"]));
    assert_eq!(auth["additionalProperties"], false);
    assert_eq!(
        auth["properties"]["mode"]["enum"],
        json!(["none", "bearer"])
    );
    assert_eq!(auth["properties"]["mode"]["x-ui:group"], "Authentication");
    assert_eq!(auth["properties"]["token"]["writeOnly"], true);
    assert_eq!(auth["properties"]["token"]["x-ui:widget"], "password");
    assert_eq!(auth["properties"]["token"]["x-ui:order"], 2);
    assert_eq!(
        auth["allOf"],
        json!([{
            "if": {"properties": {"mode": {"enum": ["bearer"]}}, "required": ["mode"]},
            "then": {"required": ["token"]},
        }])
    );
    let ports = &schema["properties"]["ports"];
    assert_eq!(ports["items"]["type"], "integer");
    assert_eq!(ports["items"]["maximum"], 65535);
    assert_eq!(ports["items"]["description"], "One port.");
    let map = json_schema(
        &Schema::new([Field::map(
            "secretHeaders",
            false,
            "Header name to value.",
            Field::item(ValueType::String, "Header value.").secret(),
        )])
        .published(),
        None,
    );
    assert_eq!(
        map["properties"]["secretHeaders"]["additionalProperties"],
        json!({"type": "string", "writeOnly": true})
    );
    // The structure alone, as hosts enforce it, is a valid JSON Schema
    // that keeps the secret position and drops presentation.
    let structure = definition.published().fields["auth"].structure_schema();
    assert_eq!(structure["properties"]["token"]["writeOnly"], true);
    assert!(structure["properties"]["token"]
        .get("x-ui:widget")
        .is_none());
    drasi_contracts::ConfigurationConstraint::try_new(structure).expect("compiles");
}

#[test]
fn nested_values_are_validated_by_schema_and_details() -> Result<()> {
    let definition = nested_definition();
    let schema = definition.published();
    let details = definition.details();
    for value in [
        json!({}),
        json!({"auth": {"mode": "none"}, "ports": [1, 65535]}),
        json!({"auth": {"mode": "bearer", "token": "secret"}}),
    ] {
        schema.validate(&value)?;
        details.validate(&value)?;
    }
    for value in [
        json!({"auth": {}}),
        json!({"auth": {"mode": "bearer"}}),
        json!({"auth": {"mode": "none", "extra": 1}}),
        json!({"auth": {"mode": 1}}),
        json!({"ports": ["80"]}),
    ] {
        assert!(schema.validate(&value).is_err(), "{value}");
    }
    for value in [
        json!({"auth": {"mode": "basic"}}),
        json!({"ports": [0]}),
        json!({"ports": [70000]}),
    ] {
        assert!(details.validate(&value).is_err(), "{value}");
    }
    assert!(schema.contains_secret());
    Ok(())
}

#[test]
fn nested_declarations_must_be_consistent_and_described() {
    let members =
        || Schema::new([Field::new("token", ValueType::String, false, "Token.").secret()]);
    assert!(Schema::new([
        Field::new("settings", ValueType::String, false, "Not an object.",).members(members())
    ])
    .validate()
    .is_err());
    assert!(Schema::new([
        Field::object("settings", false, "Secret default.", members(),)
            .default(json!({"token": "literal"}))
    ])
    .validate()
    .is_err());
    assert!(Schema::with_conditions(
        [Field::new("mode", ValueType::String, false, "Mode.")],
        [Condition {
            field: "mode".into(),
            values: Vec::new(),
            require: vec!["missing".into()],
        }],
    )
    .validate()
    .is_err());
    assert!(
        Schema::new([Field::new("mode", ValueType::String, false, "Mode.").group("")])
            .validate()
            .is_err()
    );
    let definition = Schema::new([Field::object("settings", false, "Settings.", members())]);
    let mut details = definition.details();
    assert_eq!(details.undescribed_field(&definition.published()), None);
    details
        .fields
        .get_mut("settings")
        .expect("settings")
        .fields
        .clear();
    assert_eq!(
        details.undescribed_field(&definition.published()),
        Some("settings.token".into())
    );
    let mut schema = definition.published();
    schema
        .fields
        .get_mut("settings")
        .expect("settings")
        .properties
        .as_mut()
        .expect("members")
        .fields
        .insert(
            "snake_case".into(),
            PublishedField::new(ValueType::String, false),
        );
    assert!(ensure_camel_case(&schema).is_err());
}

#[test]
fn a_derived_setting_is_published_with_its_marker() {
    use drasi_contracts::definition::{DerivedSetting, DERIVED_KEYWORD};
    let schema = Schema::new([
        Field::new("stream", ValueType::String, true, "Output stream.")
            .derived(DerivedSetting::Stream),
        Field::new("outputs", ValueType::Object, false, "Input labels.")
            .constraint(drasi_contracts::ConfigurationConstraint::output_aliases()),
        Field::new("count", ValueType::Integer, false, "Number of items."),
    ]);
    schema.validate().unwrap();
    let published = schema.published();
    assert_eq!(
        published.fields["stream"].derived_setting(),
        Some(DerivedSetting::Stream)
    );
    assert_eq!(
        published.fields["outputs"].derived_setting(),
        Some(DerivedSetting::InputLabels)
    );
    assert_eq!(published.fields["count"].derived_setting(), None);
    let rendered = json_schema(&published, Some(&schema.details()));
    assert_eq!(
        rendered["properties"]["stream"][DERIVED_KEYWORD],
        json!("stream")
    );
    assert_eq!(
        rendered["properties"]["outputs"][DERIVED_KEYWORD],
        json!("inputLabels")
    );
    assert!(rendered["properties"]["count"]
        .get(DERIVED_KEYWORD)
        .is_none());
    // The marker travels with the published schema.
    let encoded = serde_json::to_value(&published).unwrap();
    assert_eq!(
        serde_json::from_value::<PublishedSchema>(encoded).unwrap(),
        published
    );
}

#[test]
fn a_derived_setting_cannot_be_secret() {
    let error = Schema::new([Field::new("token", ValueType::String, false, "Token.")
        .secret()
        .derived(drasi_contracts::definition::DerivedSetting::ComponentId)])
    .validate()
    .unwrap_err();
    assert!(error.to_string().contains("derived"), "{error:#}");
}

mod fingerprints {
    use super::*;
    use drasi_contracts::{definition::DerivedSetting, ChangeClass, FingerprintChange};

    fn marked() -> Schema {
        Schema::new([
            Field::new("query", ValueType::String, true, "Unmarked: state."),
            Field::new("tables", ValueType::Array, false, "State.")
                .change(ChangeClass::State)
                .items(Field::item(ValueType::String, "A table.")),
            Field::new("poolSize", ValueType::Integer, false, "Runtime.")
                .change(ChangeClass::Runtime),
            Field::new("template", ValueType::String, false, "Live.").change(ChangeClass::Live),
            Field::new("password", ValueType::String, false, "A secret.").secret(),
            Field::object(
                "connection",
                false,
                "Runtime members, with one state member.",
                Schema::new([
                    Field::new("host", ValueType::String, false, "State.")
                        .change(ChangeClass::State),
                    Field::new("timeoutMs", ValueType::Integer, false, "Inherits runtime."),
                    Field::new("token", ValueType::String, false, "A secret.").secret(),
                ]),
            )
            .change(ChangeClass::Runtime),
            Field::map(
                "labels",
                false,
                "Live values.",
                Field::item(ValueType::String, "A label.").change(ChangeClass::Live),
            ),
            Field::new("componentId", ValueType::ComponentId, false, "Derived.")
                .derived(DerivedSetting::ComponentId),
        ])
    }

    fn base() -> Value {
        json!({
            "query": "MATCH (n) RETURN n",
            "tables": ["a", "b"],
            "poolSize": 4,
            "template": "{{x}}",
            "password": "${secret:db}",
            "connection": {"host": "db", "timeoutMs": 100, "token": "${secret:token}"},
            "labels": {"team": "x"},
            "componentId": "92178c18-6de1-4403-8db3-9c9940289011"
        })
    }

    fn of(value: &Value, unresolved: &[&str]) -> drasi_contracts::Fingerprints {
        let unresolved: Vec<String> = unresolved.iter().map(|p| (*p).to_owned()).collect();
        super::super::fingerprints(&marked().published(), 1, value, &unresolved)
    }

    fn with(path: &[&str], value: Value) -> Value {
        let mut changed = base();
        let mut target = &mut changed;
        for key in &path[..path.len() - 1] {
            target = target.get_mut(*key).unwrap();
        }
        target[path[path.len() - 1]] = value;
        changed
    }

    #[test]
    fn equal_inputs_give_equal_fingerprints_in_any_key_order() {
        let reordered: Value = serde_json::from_str(
            r#"{"componentId": "92178c18-6de1-4403-8db3-9c9940289011",
                "labels": {"team": "x"},
                "connection": {"token": "${secret:token}", "timeoutMs": 100, "host": "db"},
                "password": "${secret:db}", "template": "{{x}}", "poolSize": 4,
                "tables": ["a", "b"], "query": "MATCH (n) RETURN n"}"#,
        )
        .unwrap();
        assert_eq!(of(&base(), &[]), of(&reordered, &[]));
        assert_eq!(of(&base(), &[]), of(&base(), &[]));
    }

    #[test]
    fn each_class_of_change_changes_its_fingerprints() {
        let before = of(&base(), &[]);
        let cases: [(&[&str], Value, FingerprintChange); 8] = [
            (
                &["query"],
                json!("MATCH (m) RETURN m"),
                FingerprintChange::State,
            ),
            (&["tables"], json!(["b", "a"]), FingerprintChange::State),
            (
                &["connection", "host"],
                json!("other"),
                FingerprintChange::State,
            ),
            (&["poolSize"], json!(8), FingerprintChange::Runtime),
            (
                &["connection", "timeoutMs"],
                json!(200),
                FingerprintChange::Runtime,
            ),
            (&["template"], json!("{{y}}"), FingerprintChange::None),
            (&["labels", "team"], json!("y"), FingerprintChange::None),
            // A derived setting is wiring and enters neither fingerprint.
            (
                &["componentId"],
                json!("00000000-0000-4000-8000-000000000002"),
                FingerprintChange::None,
            ),
        ];
        for (path, value, expected) in cases {
            let after = of(&with(path, value), &[]);
            assert_eq!(after.change_from(&before), expected, "{path:?}");
            match expected {
                FingerprintChange::State => {
                    assert_ne!(after.state, before.state, "{path:?}");
                }
                FingerprintChange::Runtime => {
                    assert_eq!(after.state, before.state, "{path:?}");
                    assert_ne!(after.runtime, before.runtime, "{path:?}");
                }
                FingerprintChange::None => {
                    assert_eq!(after, before, "{path:?}");
                }
            }
        }
        // An unmarked key the schema does not declare counts as state.
        let after = of(&with(&["undeclared"], json!(1)), &[]);
        assert_eq!(after.change_from(&before), FingerprintChange::State);
    }

    #[test]
    fn derived_settings_never_enter_a_fingerprint() {
        let mut without = base();
        without.as_object_mut().unwrap().remove("componentId");
        assert_eq!(of(&without, &[]), of(&base(), &[]));
        // A derived field cannot be given a change class.
        let invalid = Schema::new([Field::new("stream", ValueType::String, false, "Derived.")
            .derived(DerivedSetting::Stream)
            .change(ChangeClass::State)]);
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn secrets_never_change_a_fingerprint() {
        let before = of(&base(), &["/password", "/connection/token"]);
        // A secret's placeholder and its resolved value give the same
        // fingerprints, at a secret field or at an unresolved place.
        for (path, value) in [
            (&["password"][..], json!("hunter2")),
            (&["connection", "token"][..], json!("t0k3n")),
        ] {
            assert_eq!(
                of(&with(path, value), &["/password", "/connection/token"]),
                before
            );
        }
        let schema = Schema::new([Field::new(
            "dsn",
            ValueType::String,
            false,
            "Not marked secret.",
        )]);
        let fingerprint = |value: &str, unresolved: &[String]| {
            super::super::fingerprints(&schema.published(), 1, &json!({ "dsn": value }), unresolved)
        };
        let unresolved = vec!["/dsn".to_owned()];
        assert_eq!(
            fingerprint("${secret:dsn}", &unresolved),
            fingerprint("postgres://x", &unresolved)
        );
        assert_ne!(fingerprint("a", &[]), fingerprint("b", &[]));
    }

    #[test]
    fn unmarked_fields_count_as_state_and_the_version_is_carried() {
        let schema = Schema::new([Field::new("a", ValueType::Integer, false, "Unmarked.")]);
        let one = super::super::fingerprints(&schema.published(), 1, &json!({"a": 1}), &[]);
        let two = super::super::fingerprints(&schema.published(), 1, &json!({"a": 2}), &[]);
        assert_eq!(two.change_from(&one), FingerprintChange::State);
        let next = super::super::fingerprints(&schema.published(), 2, &json!({"a": 1}), &[]);
        assert_eq!(next.version, 2);
        assert_eq!(next.change_from(&one), FingerprintChange::State);
    }

    #[test]
    fn marks_are_published_in_the_json_schema() {
        let schema = json_schema(&marked().published(), None);
        assert_eq!(
            schema["properties"]["poolSize"][drasi_contracts::CHANGE_KEYWORD],
            json!("runtime")
        );
        assert_eq!(
            schema["properties"]["template"][drasi_contracts::CHANGE_KEYWORD],
            json!("live")
        );
        assert!(schema["properties"]["query"]
            .get(drasi_contracts::CHANGE_KEYWORD)
            .is_none());
    }
}

#[test]
fn out_of_range_values_are_refused_at_their_setting() {
    let definition = nested_definition();
    let details = definition.details();
    for (configuration, field) in [
        (json!({"ports": [80, 0]}), "ports[1]"),
        (json!({"ports": [70000]}), "ports[0]"),
        (json!({"auth": {"mode": "basic"}}), "auth.mode"),
    ] {
        let error = details.validate(&configuration).unwrap_err();
        assert_eq!(
            drasi_contracts::ConfigurationRefusal::of(&error)
                .and_then(|refusal| refusal.field.as_deref()),
            Some(field),
            "{configuration}"
        );
    }
}
