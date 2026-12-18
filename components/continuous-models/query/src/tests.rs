// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The query's kind lists, declarations, fingerprints and refusals.

use super::*;
use drasi_plugin_sdk::contracts::FingerprintChange;
use drasi_plugin_sdk::testing::{ContinuousModelConformance, KindDeclarations};
use serde_json::{json, Value};

const PRODUCER: &str = "0b7c3a52-6c0e-4f83-9e3a-2d1f5c8b7a40";
const OTHER: &str = "5d2e8f1a-7b4c-4c1d-8e6f-9a0b1c2d3e4f";

fn base() -> Value {
    json!({
        "query": "MATCH (n:Item) RETURN n.id AS id",
        "stream": "q/out",
        "inputs": [{"component": PRODUCER, "nodes": ["Item"]}],
    })
}

fn with(changes: Value) -> Value {
    let mut configuration = base();
    configuration
        .as_object_mut()
        .unwrap()
        .extend(changes.as_object().unwrap().clone());
    configuration
}

/// The query declares the stateful runtime's claims and shared options,
/// with retention applied live.
#[test]
fn the_query_declares_the_stateful_runtime() -> anyhow::Result<()> {
    let factory = ContinuousQueryFactory::default();
    let suite = ContinuousModelConformance::new(&factory, OTHER, Vec::new())?;
    suite.stateful_declaration(&base(), true)?;
    suite.change_matrix(
        &base(),
        &[
            (
                with(json!({"stream": "other/out"})),
                Some(FingerprintChange::None),
            ),
            (with(json!({"language": "sql"})), None),
        ],
    )
}

#[test]
fn each_query_setting_moves_the_fingerprint_its_meaning_requires() {
    let factory = ContinuousQueryFactory::default();
    let declarations = KindDeclarations::new(&factory);
    let bound: &[(&str, bool)] = &[("processing", true)];
    let transactions = json!({"maxChanges": 10, "maxBytes": 1000, "maxDurationMs": 100});
    for (changes, expected) in [
        (
            json!({"query": "MATCH (n:Item) RETURN n.id AS key"}),
            FingerprintChange::State,
        ),
        (json!({"language": "gql"}), FingerprintChange::State),
        (
            json!({"joins": [{"id": "J", "keys": [
                {"label": "A", "property": "x"}, {"label": "B", "property": "y"}]}]}),
            FingerprintChange::State,
        ),
        (
            json!({"result": {"label": "Row"}}),
            FingerprintChange::State,
        ),
        (
            json!({"sourceTransactions": transactions}),
            FingerprintChange::State,
        ),
        // The labels an input reads decide the results, though DrasiLib
        // derives `inputs`.
        (
            json!({"inputs": [{"component": PRODUCER, "nodes": ["Item", "Order"]}]}),
            FingerprintChange::State,
        ),
        (
            json!({"inputs": [{"component": OTHER, "nodes": ["Item"]}]}),
            FingerprintChange::State,
        ),
        // Whether an input bootstraps decides only first initialization.
        (
            json!({"inputs": [{"component": PRODUCER, "nodes": ["Item"], "enableBootstrap": false}]}),
            FingerprintChange::None,
        ),
        // The stream is wiring DrasiLib derives from the component's ID.
        (json!({"stream": "other/out"}), FingerprintChange::None),
    ] {
        assert_eq!(
            declarations.change(base(), with(changes.clone()), bound),
            expected,
            "{changes}"
        );
    }
    // Transaction limits only bound admission.
    let limited = with(json!({"sourceTransactions": transactions}));
    let mut raised = limited.clone();
    raised["sourceTransactions"]["maxChanges"] = json!(20);
    assert_eq!(
        declarations.change(limited, raised, bound),
        FingerprintChange::Runtime
    );
}

#[test]
fn a_placeholder_never_moves_a_fingerprint() {
    let factory = ContinuousQueryFactory::default();
    let declarations = KindDeclarations::new(&factory);
    let bound: &[(&str, bool)] = &[("processing", true)];
    let placeholder = |label: &str| {
        declarations.fingerprints(
            with(json!({"result": {"label": label}})),
            bound,
            &["/result"],
        )
    };
    assert_eq!(placeholder("${secret:a}"), placeholder("${secret:b}"));
}

#[test]
fn each_refusal_lands_at_its_setting() {
    let factory = ContinuousQueryFactory::default();
    let declarations = KindDeclarations::new(&factory);
    let bound: &[(&str, bool)] = &[("processing", true)];
    let transactions = json!({"maxChanges": 10, "maxBytes": 1000, "maxDurationMs": 100});
    for (changes, field) in [
        (json!({"query": "MATCH (n RETURN n"}), "query"),
        (json!({"language": "sql"}), "language"),
        (
            json!({"joins": [{"id": "J", "keys": [{"label": "A", "property": "x"}]}]}),
            "joins",
        ),
        (
            json!({"middleware": [
                {"name": "m", "kind": "map", "config": {}},
                {"name": "m", "kind": "map", "config": {}}]}),
            "middleware",
        ),
        (json!({"result": {"label": ""}}), "result"),
        (
            json!({"inputs": [{"component": PRODUCER, "pipeline": ["missing"]}]}),
            "inputs",
        ),
        (
            json!({"sourceTransactions": transactions, "publication": "nonAtomic"}),
            "sourceTransactions",
        ),
        (
            json!({"sourceTransactions": transactions, "volatile": true}),
            "sourceTransactions",
        ),
        (json!({"recovery": "autoReset"}), "recovery"),
        (json!({"publication": "eventually"}), "publication"),
        (json!({"outboxCapacity": 0}), "outboxCapacity"),
    ] {
        let refusal = declarations.refusal(with(changes.clone()), bound);
        assert_eq!(
            refusal.field.as_deref(),
            Some(field),
            "{changes}: {refusal}"
        );
    }
    // AutoReset rebuilds from a configured bootstrap.
    declarations.declare(
        with(json!({"recovery": "autoReset", "bootstrap": true})),
        bound,
    );
}

#[test]
fn the_settings_structs_are_current() -> anyhow::Result<()> {
    drasi_plugin_sdk::settings::check(
        &plugin()?,
        concat!(env!("CARGO_MANIFEST_DIR"), "/src/settings.rs"),
    )
}

fn with_middleware(kind: &str) -> serde_json::Value {
    json!({"query": "MATCH (n) RETURN n",
           "middleware": [{"name": "m", "kind": kind, "config": {}}]})
}

#[test]
fn the_factory_declares_exactly_the_registered_middleware_kinds() {
    let factory = ContinuousQueryFactory::default();
    let schema = factory.metadata().configuration;
    for kind in default_middleware_registry().kinds() {
        assert!(schema.validate(&with_middleware(kind)).is_ok(), "{kind}");
    }
    assert!(schema.validate(&with_middleware("unregistered")).is_err());
    assert!(schema
        .validate(&json!({"query": "MATCH (n) RETURN n",
                          "middleware": [{"name": "m", "kind": "map"}]}))
        .is_err());

    let mut registry = MiddlewareTypeRegistry::new();
    registry.register(Arc::new(
        drasi_middleware::relabel::RelabelMiddlewareFactory::new(),
    ));
    let narrowed = ContinuousQueryFactory::new(Arc::new(registry))
        .metadata()
        .configuration;
    assert!(narrowed.validate(&with_middleware("relabel")).is_ok());
    assert!(narrowed.validate(&with_middleware("map")).is_err());
}

#[test]
fn retention_defaults_to_drasi_libs_declared_query_default() -> anyhow::Result<()> {
    let factory = ContinuousQueryFactory::default();
    let id =
        drasi_plugin_sdk::contracts::ComponentId::try_new("b42ba71c-93dc-40ce-bb84-a191fb06bbf3")?;
    let request = drasi_plugin_sdk::testing::create_request(
        &factory,
        &id,
        json!({"query": "MATCH (n) RETURN n"}),
    );
    let (definition, _) = config::parse(&request, &default_middleware_registry())?;
    assert_eq!(definition.outbox_capacity.get(), 1000);
    Ok(())
}

#[test]
fn the_query_publishes_the_runtimes_shared_options() {
    // A query keeps more retention, and grows it in place.
    let shared = Schema::new(continuous_model::configuration_fields(
        continuous_model::OutputRetention {
            default: std::num::NonZeroUsize::new(1000).unwrap(),
            live: true,
        },
    ));
    let query = ContinuousQueryFactory::default().configuration();
    let (published, details) = (query.published(), query.details());
    for name in shared.published().fields.keys() {
        assert_eq!(
            &published.fields[name],
            &shared.published().fields[name],
            "{name}"
        );
        assert_eq!(
            details.fields[name],
            shared.details().fields[name],
            "{name}"
        );
    }
    assert_eq!(
        details.fields["outboxCapacity"].default,
        Some(serde_json::json!(1000))
    );
}
