// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use drasi_contracts::definition::DerivedSetting;
use drasi_contracts::ComponentRole;
use serde_json::json;

use super::generate::{self, Kind};
use crate::config::{Field, Schema, ValueType::*};
use drasi_contracts::definition::{Entry, InputEntry};
use sample::{
    PrinterReaction, PrinterReactionLevel, TickerSource, TickerSourceFormat,
    TickerSourceMethodsItem, TickerSourceMode, TickerSourceRoutesItem, TickerSourceTls,
};
use serde_json::Value;

/// Generated from [`ticker`] and [`printer`] by `the_sample_is_current`.
mod sample;

/// A source whose schema has every shape the generator knows.
fn ticker() -> Schema {
    let tls = Schema::new([
        Field::new("certificatePem", String, true, "The certificate."),
        Field::new("verify", Boolean, false, "Whether peers are verified.").default(true),
    ]);
    let route = Schema::new([
        Field::new("path", String, true, "The route's path."),
        Field::array(
            "methods",
            false,
            "The methods the route takes.",
            Field::item(String, "One method.").allowed([json!("get"), json!("post")]),
        ),
    ]);
    Schema::new([
        Field::new("stream", String, true, "The output stream.").derived(DerivedSetting::Stream),
        Field::new(
            "intervalMs",
            Integer,
            false,
            "Delay between ticks, such as [1, 2] or <none>.",
        )
        .default(1000)
        .minimum(0),
        Field::new("port", Integer, false, "The port to listen on.")
            .default(8080)
            .minimum(1)
            .maximum(65535),
        Field::new("offset", Integer, false, "The first value.").default(0),
        Field::new("label", String, false, "The label of each tick.").default("Tick"),
        Field::new(
            "paused",
            Boolean,
            false,
            "Whether the source starts paused.",
        )
        .default(false),
        Field::new("format", String, false, "How a tick is written.")
            .allowed([json!("json"), json!("compact")])
            .default("json"),
        Field::new("mode", String, false, "The delivery mode.")
            .allowed([json!("at-least-once"), json!("exactly-once")]),
        Field::new(
            "pattern",
            String,
            false,
            "The names to take; `*` takes all.",
        )
        .allowed([json!("*"), json!("own")]),
        Field::new("token", String, false, "The token callers present.").secret(),
        Field::array(
            "tags",
            false,
            "Tags on every tick.",
            Field::item(String, "One tag."),
        )
        .default(json!([])),
        Field::map(
            "headers",
            false,
            "Headers to send.",
            Field::item(String, "One header."),
        ),
        Field::new("extra", Json, false, "Anything else."),
        Field::new("type", String, false, "The type of tick."),
        Field::new("maxHTTPSize", Integer, false, "The largest request.").minimum(0),
        Field::object("tls", false, "TLS settings.", tls),
        Field::array(
            "routes",
            false,
            "The routes to serve.",
            Field::item(Object, "One route.").members(route),
        ),
    ])
}

/// A reaction with a required setting.
fn printer() -> Schema {
    Schema::new([
        Field::new("template", String, true, "The line to print."),
        Field::new("level", String, false, "The level to print at.")
            .allowed([json!("error"), json!("warn"), json!("info")])
            .default("info"),
        Field::new("retries", Integer, false, "Attempts after the first.")
            .default(3)
            .minimum(0)
            .maximum(10),
    ])
}

fn sample_source() -> std::string::String {
    let (ticker, printer, service) = (ticker(), printer(), Schema::new([]));
    for schema in [&ticker, &printer, &service] {
        schema.validate().expect("a valid schema");
    }
    let kind = |name, version, role, schema: &Schema| {
        (name, version, role, schema.published(), schema.details())
    };
    let kinds = [
        kind("example.source/ticker", "1", ComponentRole::Source, &ticker),
        kind(
            "example.reaction/printer",
            "2",
            ComponentRole::Reaction,
            &printer,
        ),
        kind(
            "example.service/helper",
            "1",
            ComponentRole::Service,
            &service,
        ),
    ];
    let kinds: Vec<_> = kinds
        .iter()
        .map(|(name, version, role, schema, details)| Kind {
            name,
            version,
            role: *role,
            schema,
            details,
        })
        .collect();
    generate::source(&kinds).expect("the sample generates")
}

#[test]
fn the_sample_is_current() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/settings/tests/sample.rs");
    generate::keep_current(&sample_source(), std::path::Path::new(path)).expect("a current sample");
}

/// The settings an entry writes.
fn written(entry: impl Into<Entry>) -> Value {
    Value::Object(
        entry
            .into()
            .into_component_entry()
            .expect("an entry")
            .config
            .unwrap_or_default(),
    )
}

#[test]
fn a_struct_writes_its_kind_and_the_version_it_was_generated_from() {
    let entry = TickerSource::default()
        .entry()
        .into_component_entry()
        .expect("an entry");
    assert_eq!(entry.kind, "example.source/ticker");
    assert_eq!(entry.version.as_deref(), Some("1"));
    assert_eq!(PrinterReaction::VERSION, "2");
}

#[test]
fn a_field_left_at_its_default_is_not_written() {
    assert_eq!(written(TickerSource::default()), json!({}));
    assert_eq!(
        written(TickerSource {
            interval_ms: 1000,
            label: "Tick".into(),
            format: TickerSourceFormat::Json,
            ..Default::default()
        }),
        json!({})
    );
}

#[test]
fn the_defaults_are_the_schema_defaults() {
    let ticker = TickerSource::default();
    assert_eq!(ticker.interval_ms, 1000);
    assert_eq!(ticker.port, 8080);
    assert_eq!(ticker.label, "Tick");
    assert_eq!(ticker.format, TickerSourceFormat::Json);
    assert!(!ticker.paused);
    assert_eq!(ticker.mode, None);
}

#[test]
fn a_changed_field_is_written_under_the_schema_key() {
    let ticker = TickerSource {
        interval_ms: 250,
        port: 9000,
        offset: -5,
        label: "Beat".into(),
        paused: true,
        format: TickerSourceFormat::Compact,
        mode: Some(TickerSourceMode::AtLeastOnce),
        pattern: Some("*".into()),
        token: Some("${secret:ticker}".into()),
        tags: vec!["a".into()],
        headers: Some([("x-one".to_owned(), "1".to_owned())].into()),
        extra: Some(json!({"any": [1, 2]})),
        r#type: Some("fast".into()),
        max_http_size: Some(4096),
        tls: Some(TickerSourceTls {
            verify: false,
            ..TickerSourceTls::new("PEM")
        }),
        routes: Some(vec![TickerSourceRoutesItem {
            methods: Some(vec![TickerSourceMethodsItem::Post]),
            ..TickerSourceRoutesItem::new("/ticks")
        }]),
    };
    assert_eq!(
        written(ticker),
        json!({
            "intervalMs": 250,
            "port": 9000,
            "offset": -5,
            "label": "Beat",
            "paused": true,
            "format": "compact",
            "mode": "at-least-once",
            "pattern": "*",
            "token": "${secret:ticker}",
            "tags": ["a"],
            "headers": {"x-one": "1"},
            "extra": {"any": [1, 2]},
            "type": "fast",
            "maxHTTPSize": 4096,
            "tls": {"certificatePem": "PEM", "verify": false},
            "routes": [{"path": "/ticks", "methods": ["post"]}],
        })
    );
}

#[test]
fn a_nested_struct_leaves_out_its_defaults_too() {
    let ticker = TickerSource {
        tls: Some(TickerSourceTls::new("PEM")),
        ..Default::default()
    };
    assert_eq!(written(ticker), json!({"tls": {"certificatePem": "PEM"}}));
}

#[test]
fn required_settings_are_the_arguments_of_new() {
    let entry = PrinterReaction {
        level: PrinterReactionLevel::Warn,
        ..PrinterReaction::new("{{value}}")
    }
    .input("ticks")
    .input("other.out")
    .into_component_entry()
    .expect("an entry");
    assert_eq!(entry.kind, "example.reaction/printer");
    assert_eq!(entry.version.as_deref(), Some("2"));
    assert_eq!(
        entry.inputs,
        vec![
            InputEntry::Name("ticks".into()),
            InputEntry::Name("other.out".into())
        ]
    );
    assert_eq!(
        Value::Object(entry.config.unwrap_or_default()),
        json!({"template": "{{value}}", "level": "warn"})
    );
}

#[test]
fn the_entry_takes_what_a_struct_has_no_field_for() {
    let entry = TickerSource {
        label: "Beat".into(),
        ..Default::default()
    }
    .entry()
    .setting("port", "${param:port}")
    .state_store("durable")
    .auto_start(false)
    .into_component_entry()
    .expect("an entry");
    assert_eq!(
        Value::Object(entry.config.unwrap_or_default()),
        json!({"label": "Beat", "port": "${param:port}"})
    );
    assert_eq!(entry.state_store.as_deref(), Some("durable"));
    assert_eq!(entry.auto_start, Some(false));
}

#[test]
fn a_derived_setting_and_another_role_get_nothing() {
    let source = sample_source();
    assert!(
        !source.contains("stream"),
        "the derived setting has a field"
    );
    assert!(!source.contains("HelperService"), "a service has a struct");
}

#[test]
fn allowed_values_that_name_no_variant_stay_text() {
    // `*` is no identifier, so `pattern` is text and not an enum.
    assert!(!sample_source().contains("TickerSourcePattern"));
}

fn generate(name: &str, schema: &Schema) -> anyhow::Result<std::string::String> {
    let (published, details) = (schema.published(), schema.details());
    generate::source(&[Kind {
        name,
        version: "1",
        role: ComponentRole::Source,
        schema: &published,
        details: &details,
    }])
}

#[test]
fn two_settings_with_one_field_name_are_refused() {
    let schema = Schema::new([
        Field::new("maxSize", Integer, false, "One."),
        Field::new("max_size", Integer, false, "Another."),
    ]);
    let error = generate("example.source/twice", &schema).expect_err("one name");
    assert!(error.to_string().contains("max_size"), "{error}");
}

#[test]
fn a_kind_without_settings_is_an_empty_struct() {
    let source = generate("drasi.source/example-plain", &Schema::new([])).expect("a struct");
    assert!(
        source.contains("pub struct ExamplePlainSource {"),
        "{source}"
    );
    assert!(source.contains("PartialEq, Default)]"), "{source}");
}

#[test]
fn two_versions_of_a_kind_are_named_by_version() {
    let schema = Schema::new([]);
    let (published, details) = (schema.published(), schema.details());
    let kind = |version| Kind {
        name: "drasi.reaction/example-twice",
        version,
        role: ComponentRole::Reaction,
        schema: &published,
        details: &details,
    };
    let source = generate::source(&[kind("1"), kind("2")]).expect("two structs");
    assert!(
        source.contains("pub struct ExampleTwiceReactionV1 {"),
        "{source}"
    );
    assert!(
        source.contains("pub struct ExampleTwiceReactionV2 {"),
        "{source}"
    );
}

/// A fresh directory for one test's files.
fn directory(test: &str) -> std::path::PathBuf {
    let directory =
        std::env::temp_dir().join(format!("drasi-settings-{}-{test}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).expect("a directory");
    directory
}

#[test]
fn a_stale_file_is_rewritten_once_and_keeps_its_header() {
    let directory = directory("stale");
    let path = directory.join("settings.rs");
    std::fs::write(&path, "// A license header.\n").expect("a file");
    let source = generate("example.source/one", &ticker()).expect("a source");

    let error = generate::keep_current(&source, &path).expect_err("a stale file");
    assert!(error.to_string().contains("has been rewritten"), "{error}");
    let text = std::fs::read_to_string(&path).expect("the file");
    assert!(
        text.starts_with("// A license header.\n\n// @generated"),
        "{text}"
    );
    assert!(text.contains("pub struct OneSource {"), "{text}");

    generate::keep_current(&source, &path).expect("a current file");
    assert_eq!(std::fs::read_to_string(&path).expect("the file"), text);

    // Another schema makes it stale again.
    let other = generate("example.source/one", &printer()).expect("a source");
    generate::keep_current(&other, &path).expect_err("a stale file");
    let text = std::fs::read_to_string(&path).expect("the file");
    assert!(
        text.starts_with("// A license header.\n\n// @generated"),
        "{text}"
    );
    assert!(text.contains("pub template: String"), "{text}");
    let _ = std::fs::remove_dir_all(&directory);
}

#[test]
fn a_file_that_was_not_generated_is_left_alone() {
    let directory = directory("foreign");
    let path = directory.join("settings.rs");
    std::fs::write(&path, "pub fn mine() {}\n").expect("a file");
    let source = generate("example.source/one", &printer()).expect("a source");
    let error = generate::keep_current(&source, &path).expect_err("not generated");
    assert!(
        error.to_string().contains("not a generated settings file"),
        "{error}"
    );
    assert_eq!(
        std::fs::read_to_string(&path).expect("the file"),
        "pub fn mine() {}\n"
    );
    let _ = std::fs::remove_dir_all(&directory);
}
