// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The query's kind lists, declarations, fingerprints and refusals.

use super::*;
use drasi_plugin_sdk::contracts::FingerprintChange;
use drasi_plugin_sdk::testing::{
    assert_stateful_continuous_model_claims, assert_stateful_continuous_model_marks,
    KindDeclarations,
};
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

#[test]
fn the_query_declares_the_claims_of_its_storage_profile_within_its_lists() {
    let factory = IndexedQueryFactory::default();
    assert_stateful_continuous_model_claims(&KindDeclarations::new(&factory), &base());
}

#[test]
fn shared_options_have_their_change_classes_and_retention_is_live() {
    let factory = IndexedQueryFactory::default();
    assert_stateful_continuous_model_marks(&KindDeclarations::new(&factory), &base(), true);
}

#[test]
fn each_query_setting_moves_the_fingerprint_its_meaning_requires() {
    let factory = IndexedQueryFactory::default();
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
    let factory = IndexedQueryFactory::default();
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
    let factory = IndexedQueryFactory::default();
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
