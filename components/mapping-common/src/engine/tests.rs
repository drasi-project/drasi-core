// Copyright 2025 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::config::{ElementTemplate, SourceMapping};

fn create_test_context() -> JsonValue {
    serde_json::json!({
        "payload": {
            "id": "123",
            "name": "Test Order",
            "customer": "Alice",
            "total": 150,
            "status": "pending",
            "metadata": { "source": "webhook" }
        },
        "key": "order-123",
        "topic": "orders",
        "partition": 0,
        "offset": 42,
        "source_id": "test-source"
    })
}

#[test]
fn json_to_element_value_keeps_large_unsigned_integers_exact() {
    let big = serde_json::json!(u64::MAX);
    let converted =
        json_to_element_value(&serde_json::json!({"big": big, "small": -1})).expect("converts");
    let ElementValue::Object(properties) = converted else {
        panic!("object");
    };
    // It used to become the float 1.8446744073709552e19.
    assert_eq!(properties.get("big"), Some(&ElementValue::from(&big)));
    assert!(!matches!(
        properties.get("big"),
        Some(ElementValue::Float(_))
    ));
    assert_eq!(properties.get("small"), Some(&ElementValue::Integer(-1)));
}

#[test]
fn test_render_simple_template() {
    let engine = SourceMappingEngine::new();
    let context = create_test_context();

    let result = engine.render_string("{{payload.id}}", &context).unwrap();
    assert_eq!(result, "123");
}

#[test]
fn test_render_value_preserves_type() {
    let engine = SourceMappingEngine::new();
    let context = create_test_context();

    let result = engine.render_value("{{payload.total}}", &context).unwrap();
    assert_eq!(result, JsonValue::Number(150.into()));
}

#[test]
fn test_render_value_preserves_object() {
    let engine = SourceMappingEngine::new();
    let context = create_test_context();

    let result = engine
        .render_value("{{payload.metadata}}", &context)
        .unwrap();
    assert_eq!(result, serde_json::json!({"source": "webhook"}));
}

#[test]
fn test_process_mapping_node_insert() {
    let engine = SourceMappingEngine::new();
    let context = create_test_context();

    let mapping = SourceMapping {
        when: None,
        operation: Some(OperationType::Insert),
        operation_from: None,
        operation_map: None,
        element_type: ElementType::Node,
        effective_from: None,
        template: ElementTemplate {
            id: "{{key}}".to_string(),
            labels: vec!["Order".to_string()],
            properties: Some(JsonValue::String("{{payload}}".to_string())),
            from: None,
            to: None,
        },
    };

    let result = engine
        .process_mapping(&mapping, &context, "test-source")
        .unwrap();
    match result {
        SourceChange::Insert { element } => {
            match element {
                Element::Node {
                    metadata,
                    properties,
                } => {
                    assert_eq!(metadata.reference.element_id.as_ref(), "order-123");
                    assert_eq!(metadata.labels[0].as_ref(), "Order");
                    // Properties should contain fields from payload
                    assert!(properties.get("customer").is_some());
                    assert!(properties.get("total").is_some());
                }
                _ => panic!("Expected Node element"),
            }
        }
        _ => panic!("Expected Insert"),
    }
}

#[test]
fn test_process_mapping_with_operation_from() {
    let engine = SourceMappingEngine::new();
    let context = serde_json::json!({
        "payload": {
            "action": "updated",
            "id": "order-1",
            "total": 200
        },
        "key": "order-1"
    });

    let mut op_map = std::collections::HashMap::new();
    op_map.insert("created".to_string(), OperationType::Insert);
    op_map.insert("updated".to_string(), OperationType::Update);
    op_map.insert("deleted".to_string(), OperationType::Delete);

    let mapping = SourceMapping {
        when: None,
        operation: None,
        operation_from: Some("payload.action".to_string()),
        operation_map: Some(op_map),
        element_type: ElementType::Node,
        effective_from: None,
        template: ElementTemplate {
            id: "{{payload.id}}".to_string(),
            labels: vec!["Order".to_string()],
            properties: Some(serde_json::json!({
                "total": "{{payload.total}}"
            })),
            from: None,
            to: None,
        },
    };

    let result = engine
        .process_mapping(&mapping, &context, "test-source")
        .unwrap();
    assert!(matches!(result, SourceChange::Update { .. }));
}

#[test]
fn test_process_mapping_relation() {
    let engine = SourceMappingEngine::new();
    let context = serde_json::json!({
        "payload": {
            "id": "rel-1",
            "customer_id": "cust-1",
            "order_id": "order-1",
            "quantity": 5
        },
        "key": "rel-1"
    });

    let mapping = SourceMapping {
        when: None,
        operation: Some(OperationType::Insert),
        operation_from: None,
        operation_map: None,
        element_type: ElementType::Relation,
        effective_from: None,
        template: ElementTemplate {
            id: "{{payload.id}}".to_string(),
            labels: vec!["PURCHASED".to_string()],
            properties: Some(serde_json::json!({
                "quantity": "{{payload.quantity}}"
            })),
            from: Some("{{payload.customer_id}}".to_string()),
            to: Some("{{payload.order_id}}".to_string()),
        },
    };

    let result = engine
        .process_mapping(&mapping, &context, "test-source")
        .unwrap();
    match result {
        SourceChange::Insert { element } => match element {
            Element::Relation {
                metadata,
                out_node,
                in_node,
                ..
            } => {
                assert_eq!(metadata.reference.element_id.as_ref(), "rel-1");
                assert_eq!(metadata.labels[0].as_ref(), "PURCHASED");
                assert_eq!(out_node.element_id.as_ref(), "cust-1");
                assert_eq!(in_node.element_id.as_ref(), "order-1");
            }
            _ => panic!("Expected Relation element"),
        },
        _ => panic!("Expected Insert"),
    }
}

#[test]
fn test_json_to_element_value_types() {
    let null_val = json_to_element_value(&JsonValue::Null).unwrap();
    assert_eq!(null_val, ElementValue::Null);

    let bool_val = json_to_element_value(&JsonValue::Bool(true)).unwrap();
    assert_eq!(bool_val, ElementValue::Bool(true));

    let int_val = json_to_element_value(&serde_json::json!(42)).unwrap();
    assert_eq!(int_val, ElementValue::Integer(42));

    let str_val = json_to_element_value(&serde_json::json!("hello")).unwrap();
    assert_eq!(str_val, ElementValue::String(Arc::from("hello")));
}

#[test]
fn test_helpers_lowercase() {
    let engine = SourceMappingEngine::new();
    let context = serde_json::json!({"payload": {"name": "HELLO"}});

    let result = engine
        .render_string("{{lowercase payload.name}}", &context)
        .unwrap();
    assert_eq!(result, "hello");
}

#[test]
fn test_helpers_concat() {
    let engine = SourceMappingEngine::new();
    let context = serde_json::json!({"payload": {"id": "123"}});

    let result = engine
        .render_string("{{concat \"prefix-\" payload.id}}", &context)
        .unwrap();
    assert_eq!(result, "prefix-123");
}

#[test]
fn test_extract_simple_path_basic() {
    assert_eq!(
        extract_simple_path("{{payload.name}}"),
        Some("payload.name".to_string())
    );
}

#[test]
fn test_extract_simple_path_with_spaces_around_braces() {
    assert_eq!(extract_simple_path("{{ key }}"), Some("key".to_string()));
}

#[test]
fn test_extract_simple_path_helper_returns_none() {
    assert_eq!(extract_simple_path("{{#if x}}yes{{/if}}"), None);
}

#[test]
fn test_extract_simple_path_with_space_returns_none() {
    // Contains a space inside — indicates a helper call
    assert_eq!(extract_simple_path("{{lowercase payload.name}}"), None);
}

#[test]
fn test_extract_simple_path_not_template() {
    assert_eq!(extract_simple_path("plain-text"), None);
}

#[test]
fn test_parse_with_format_iso8601() {
    let result = parse_with_format("2024-01-15T10:30:00Z", &TimestampFormat::Iso8601).unwrap();
    assert_eq!(result, 1705314600000);
}

#[test]
fn test_parse_with_format_unix_seconds() {
    let result = parse_with_format("1705311000", &TimestampFormat::UnixSeconds).unwrap();
    assert_eq!(result, 1705311000000);
}

#[test]
fn test_parse_with_format_unix_millis() {
    let result = parse_with_format("1705311000123", &TimestampFormat::UnixMillis).unwrap();
    assert_eq!(result, 1705311000123);
}

#[test]
fn test_parse_with_format_unix_nanos() {
    let result = parse_with_format("1705311000123456789", &TimestampFormat::UnixNanos).unwrap();
    assert_eq!(result, 1705311000123);
}

#[test]
fn test_parse_with_format_negative_seconds_rejected() {
    let result = parse_with_format("-100", &TimestampFormat::UnixSeconds);
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("Negative"));
}

#[test]
fn test_parse_timestamp_auto_detect_seconds() {
    // Under 10 billion → treated as seconds
    let result = parse_timestamp("1705311000", None).unwrap();
    assert_eq!(result, 1705311000000);
}

#[test]
fn test_parse_timestamp_auto_detect_millis() {
    // Between 10B and 10T → treated as milliseconds
    let result = parse_timestamp("1705311000123", None).unwrap();
    assert_eq!(result, 1705311000123);
}

#[test]
fn test_parse_timestamp_auto_detect_nanos() {
    // Over 10T → treated as nanoseconds
    let result = parse_timestamp("1705311000123456789", None).unwrap();
    assert_eq!(result, 1705311000123);
}

#[test]
fn test_parse_timestamp_iso8601() {
    let result = parse_timestamp("2024-01-15T10:30:00Z", None).unwrap();
    assert_eq!(result, 1705314600000);
}

/// The context of the rendering pins: every JSON type, text that HTML
/// escaping changes, and a missing field.
fn rendering_context() -> JsonValue {
    serde_json::json!({
        "payload": {
            "text": "Mixed Case",
            "html": "<a href=\"x\">'Tom' & `Jerry` = 1</a>",
            "int": 42,
            "negative": -7,
            "float": 1.5,
            "big": u64::MAX,
            "yes": true,
            "no": false,
            "nothing": null,
            "empty": "",
            "list": [1, "two", null],
            "object": {"a": 1, "b": "x"},
            "numeric_text": "42",
            "bool_text": "true",
            "json_text": "{\"k\":1}",
            "items": [{"id": "i1"}, {"id": "i2"}]
        }
    })
}

/// Pins `render_string` for every helper and typed value, so the engine can
/// move without changing a rendered value.
#[test]
fn rendering_pins_render_string() {
    let engine = SourceMappingEngine::new();
    let context = rendering_context();
    let cases: &[(&str, &str)] = &[
        // Plain text and values written into text.
        ("plain", "plain"),
        ("{{payload.text}}", "Mixed Case"),
        ("v={{payload.int}}", "v=42"),
        ("v={{payload.negative}}", "v=-7"),
        ("v={{payload.float}}", "v=1.5"),
        ("v={{payload.big}}", "v=18446744073709551615"),
        ("v={{payload.yes}}/{{payload.no}}", "v=true/false"),
        ("v={{payload.nothing}}", "v="),
        ("v={{payload.empty}}", "v="),
        ("v={{payload.missing}}", "v="),
        ("v={{payload.missing.deeper}}", "v="),
        ("v={{payload.list}}", "v=[1, two, ]"),
        ("v={{payload.object}}", "v=[object]"),
        ("v={{payload.list.[1]}}", "v=two"),
        ("v={{payload.items.1.id}}", "v=i2"),
        // HTML escaping of `{{…}}`, none for `{{{…}}}`.
        (
            "v={{payload.html}}",
            "v=&lt;a href&#x3D;&quot;x&quot;&gt;&#x27;Tom&#x27; &amp; &#x60;Jerry&#x60; &#x3D; 1&lt;/a&gt;",
        ),
        (
            "v={{{payload.html}}}",
            "v=<a href=\"x\">'Tom' & `Jerry` = 1</a>",
        ),
        // lowercase and uppercase: strings only; anything else is empty.
        ("{{lowercase payload.text}}", "mixed case"),
        ("{{uppercase payload.text}}", "MIXED CASE"),
        ("[{{lowercase payload.int}}]", "[]"),
        ("[{{uppercase payload.missing}}]", "[]"),
        ("{{lowercase payload.html}}", "<a href=\"x\">'tom' & `jerry` = 1</a>"),
        // concat: strings as they are, other values as JSON.
        (
            "{{concat \"a-\" payload.text \"-\" payload.int}}",
            "a-Mixed Case-42",
        ),
        (
            "{{concat payload.yes payload.nothing payload.float}}",
            "truenull1.5",
        ),
        ("{{concat payload.object}}", "{\"a\":1,\"b\":\"x\"}"),
        ("{{concat payload.list}}", "[1,\"two\",null]"),
        ("[{{concat payload.missing}}]", "[null]"),
        ("[{{concat}}]", "[]"),
        // default: the first value unless it is null, empty or missing.
        ("{{default payload.text \"d\"}}", "Mixed Case"),
        ("{{default payload.nothing \"d\"}}", "d"),
        ("{{default payload.empty \"d\"}}", "d"),
        ("{{default payload.missing \"d\"}}", "d"),
        ("{{default payload.missing 7}}", "7"),
        ("{{default payload.int \"d\"}}", "42"),
        ("{{default payload.no \"d\"}}", "false"),
        ("{{default payload.object \"d\"}}", "{\"a\":1,\"b\":\"x\"}"),
        ("[{{default payload.missing}}]", "[null]"),
        // json: compact JSON; a missing value is `null`.
        ("{{json payload.text}}", "\"Mixed Case\""),
        ("{{json payload.object}}", "{\"a\":1,\"b\":\"x\"}"),
        ("{{json payload.list}}", "[1,\"two\",null]"),
        ("{{json payload.int}}", "42"),
        ("{{json payload.missing}}", "null"),
        ("{{json payload.html}}", "\"<a href=\\\"x\\\">'Tom' & `Jerry` = 1</a>\""),
        // Sub-expressions.
        (
            "{{lowercase (concat payload.text \"-X\")}}",
            "mixed case-x",
        ),
        // The Handlebars built-ins.
        ("{{#if payload.yes}}y{{else}}n{{/if}}", "y"),
        ("{{#if payload.missing}}y{{else}}n{{/if}}", "n"),
        ("{{#unless payload.no}}u{{/unless}}", "u"),
        ("{{#each payload.items}}{{this.id}},{{/each}}", "i1,i2,"),
        ("{{#with payload.object}}{{b}}{{/with}}", "x"),
        ("{{lookup payload \"text\"}}", "Mixed Case"),
        ("{{#if (eq payload.int 42)}}eq{{/if}}", "eq"),
        ("{{len payload.list}}", "3"),
    ];
    for (template, expected) in cases {
        assert_eq!(
            engine
                .render_string(template, &context)
                .unwrap_or_else(|error| panic!("{template}: {error:#}")),
            *expected,
            "{template}"
        );
    }
}

/// Pins `render_value`: one path keeps the referenced value's type; any
/// other template renders to text, read as JSON when it parses.
#[test]
fn rendering_pins_render_value() {
    let engine = SourceMappingEngine::new();
    let context = rendering_context();
    let cases: Vec<(&str, JsonValue)> = vec![
        ("{{payload.int}}", serde_json::json!(42)),
        ("{{payload.big}}", serde_json::json!(u64::MAX)),
        ("{{payload.float}}", serde_json::json!(1.5)),
        ("{{payload.yes}}", serde_json::json!(true)),
        ("{{payload.nothing}}", JsonValue::Null),
        ("{{payload.numeric_text}}", serde_json::json!("42")),
        ("{{payload.list}}", serde_json::json!([1, "two", null])),
        ("{{payload.object}}", serde_json::json!({"a": 1, "b": "x"})),
        ("{{payload.items.1.id}}", serde_json::json!("i2")),
        (" {{ payload.text }} ", serde_json::json!("Mixed Case")),
        ("{{payload.missing}}", JsonValue::Null),
        ("{{payload.empty}}", serde_json::json!("")),
        ("{{payload.html}}", serde_json::json!("<a href=\"x\">'Tom' & `Jerry` = 1</a>")),
        ("{{{payload.int}}}", serde_json::json!(42)),
        ("{{lowercase payload.numeric_text}}", serde_json::json!(42)),
        ("{{lowercase payload.bool_text}}", serde_json::json!(true)),
        ("{{{payload.json_text}}}", serde_json::json!({"k": 1})),
        ("{{json payload.object}}", serde_json::json!({"a": 1, "b": "x"})),
        ("{{concat payload.text \"!\"}}", serde_json::json!("Mixed Case!")),
        ("{{concat payload.missing}}", JsonValue::Null),
        ("[{{payload.int}}]", serde_json::json!([42])),
        ("{{default payload.missing \"\"}}", JsonValue::Null),
        ("x{{payload.html}}", serde_json::json!(
            "x&lt;a href&#x3D;&quot;x&quot;&gt;&#x27;Tom&#x27; &amp; &#x60;Jerry&#x60; &#x3D; 1&lt;/a&gt;"
        )),
    ];
    for (template, expected) in cases {
        assert_eq!(
            engine
                .render_value(template, &context)
                .unwrap_or_else(|error| panic!("{template}: {error:#}")),
            expected,
            "{template}"
        );
    }
}

/// Pins the helpers that read the clock and the templates that fail.
#[test]
fn rendering_pins_now_and_errors() {
    let engine = SourceMappingEngine::new();
    let context = rendering_context();
    let before = current_time_millis();
    let now: u64 = engine
        .render_string("{{now}}", &context)
        .expect("now")
        .parse()
        .expect("milliseconds");
    assert!(now >= before && now <= current_time_millis());
    assert!(engine
        .render_value("{{now}}", &context)
        .expect("now")
        .is_u64());
    for template in [
        "{{unknown_helper payload.text}}",
        "{{#if payload.yes}}unclosed",
        "{{lowercase}}",
        "{{uppercase}}",
        "{{json}}",
        "{{> partial}}",
    ] {
        assert!(
            engine.render_string(template, &context).is_err(),
            "{template} renders"
        );
    }
}
