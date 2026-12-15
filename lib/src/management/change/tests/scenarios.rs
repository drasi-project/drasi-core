// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The catalogue of 7.2 and 7.3: one scenario per rule of matching, per
//! field that makes a record updated, and per generated component or entry
//! that follows a field. Each lists every operation it expects, with every
//! field an update changes.

use serde_json::json;

use super::*;
use crate::management::diff_in_run;

pub(super) const BASE: &str = r#"
version: 1
sources:
  orders: {kind: test.source/feed}
  stock: {kind: test.source/feed}
continuousModels:
  late: {kind: test.continuous-model/model, inputs: [orders]}
reactions:
  alerts: {kind: test.reaction/plain, inputs: [late]}
"#;

/// A definition with stores, providers, slots and generated entries.
pub(super) const STORES: &str = r#"
version: 1
stateStores:
  main: {kind: test.state-store/indexes, config: {path: /data}}
secretStores:
  vault: {kind: test.secret-store/secrets, config: {path: /secrets, key: "${env:DRASI_CHANGE_TESTS_KEY}"}}
identityProviders:
  login: {kind: test.identity-provider/identity}
sources:
  orders: {kind: test.source/source, config: {password: "${secret:PG}"}}
  feed: {kind: test.source/admitting}
continuousModels:
  totals: {kind: test.continuous-model/stateful, inputs: [orders]}
  plan: {kind: test.continuous-model/scheduled, inputs: [orders]}
reactions:
  alerts:
    kind: test.reaction/delivering
    inputs: [totals]
    delivery: {maxStreams: 8, receiptsPerStream: 4}
  audit: {kind: test.reaction/plain, inputs: [orders, totals]}
"#;

fn stores() -> DesiredInstance {
    std::env::set_var("DRASI_CHANGE_TESTS_KEY", "key");
    seed(STORES)
}

/// `text` with `from` replaced by `to`, which must occur in it.
#[track_caller]
fn edit(text: &str, from: &str, to: &str) -> String {
    assert!(text.contains(from), "`{from}` is not in the definition");
    text.replacen(from, to, 1)
}

/// The stream of a component's `out` port, as stored.
fn out(desired: &DesiredInstance, name: &str) -> Value {
    json!(format!("{}/out", id(desired, name)))
}

fn input(desired: &DesiredInstance, name: &str) -> Value {
    json!({"component": id(desired, name).to_string(), "port": "out"})
}

/// The default bounded pipe of a connection.
fn bounded(capacity: u64) -> Value {
    json!({"capacity": capacity})
}

/// The entry, origin and declaration a store in use gains.
fn store_in_use(key: RecordKey) -> Expected {
    updated(key)
        .field(
            "/entry",
            Value::Null,
            json!({"kind": "stateStore", "provider": {
                "configuration": {"path": {"Literal": "/data"}},
                "configurationVersion": 1,
                "kind": "test.state-store/indexes",
                "version": "1"
            }}),
        )
        .field(
            "/origin",
            Value::Null,
            json!({"provider": {"name": "main", "role": "stateStore"}}),
        )
        .field(
            "/specification",
            Value::Null,
            json!({"binding": "main", "ownership": "Graph", "purpose": "StateStore"}),
        )
}

// 7.2: matching names and IDs.

#[test]
fn an_identical_definition_is_an_empty_change() {
    let base = seed(BASE);
    assert_change(&base, &apply(&base, BASE), vec![]);
    let stores = stores();
    assert_change(&stores, &apply(&stores, STORES), vec![]);
}

#[test]
fn a_definition_in_an_equivalent_form_is_an_empty_change() {
    let base = seed(BASE);
    let longhand = r#"
version: 1
reactions:
  alerts:
    kind: test.reaction/plain
    version: "1"
    inputs: [{from: late, port: out, toPort: in}]
continuousModels:
  late:
    kind: test.continuous-model/model
    inputs: [{from: orders, port: out}]
sources:
  stock: {kind: test.source/feed, config: {}}
  orders: {kind: test.source/feed, controlInputs: []}
"#;
    assert_change(&base, &apply(&base, longhand), vec![]);
}

#[test]
fn a_structural_field_written_equal_to_its_default_changes_only_the_record() {
    // 3.13 rule 5: the author's fields are kept, so writing one equal to
    // its default is recorded, and the stored component does not change.
    let base = seed(BASE);
    let written = r#"
version: 1
defaults: {autoStart: true}
reactions:
  alerts: {kind: test.reaction/plain, inputs: [late]}
continuousModels:
  late:
    kind: test.continuous-model/model
    inputs: [{from: orders, pipe: {kind: bounded, capacity: 32}}]
    inputMerge: arrival
    autoStart: true
    bootstrap: inputs
sources:
  stock: {kind: test.source/feed, waitForSubscribers: false}
  orders: {kind: test.source/feed}
"#;
    assert_change(
        &base,
        &apply(&base, written),
        vec![
            updated(RecordKey::Graph).field("/defaults", Value::Null, json!({"autoStart": true})),
            updated(component(&base, "late")).field(
                "/authoredFields",
                Value::Null,
                json!(["autoStart", "inputMerge", "bootstrap"]),
            ),
            updated(component(&base, "stock")).field(
                "/authoredFields",
                Value::Null,
                json!(["waitForSubscribers"]),
            ),
            updated(connection(&base, "orders", "out", "late", "in")).field(
                "/authored",
                Value::Null,
                json!(["pipeKind", {"setting": "Capacity"}]),
            ),
        ],
    );
}

#[test]
fn a_new_entry_is_added_with_its_connections() {
    let base = seed(BASE);
    let next = apply(
        &base,
        &format!("{BASE}  extra: {{kind: test.reaction/plain, inputs: [stock]}}\n"),
    );
    assert_change(
        &base,
        &next,
        vec![
            added(component(&next, "extra"))
                .with("/name", json!("extra"))
                .with("/kind", json!("test.reaction/plain"))
                .with("/role", json!("reaction"))
                .with("/autoStart", json!(true)),
            added(connection(&next, "stock", "out", "extra", "in"))
                .with("/pipe/Bounded", bounded(32))
                .with("/policy/activation", json!("Independent")),
        ],
    );
}

#[test]
fn an_omitted_entry_is_deleted_with_its_connections() {
    let base = seed(BASE);
    let next = apply(
        &base,
        &edit(
            BASE,
            "reactions:\n  alerts: {kind: test.reaction/plain, inputs: [late]}\n",
            "",
        ),
    );
    assert_change(
        &base,
        &next,
        vec![
            deleted(component(&base, "alerts")).with("/name", json!("alerts")),
            deleted(connection(&base, "late", "out", "alerts", "in")),
        ],
    );
}

#[test]
fn a_rename_with_id_updates_only_the_name() {
    let base = seed(BASE);
    let stock = id(&base, "stock");
    let next = apply(
        &base,
        &edit(
            BASE,
            "stock: {kind: test.source/feed}",
            &format!("inventory: {{kind: test.source/feed, id: {stock}}}"),
        ),
    );
    assert_eq!(id(&next, "inventory"), stock);
    // The author now writes the ID, which the record keeps.
    assert_change(
        &base,
        &next,
        vec![updated(component(&base, "stock"))
            .field("/name", json!("stock"), json!("inventory"))
            .field("/authoredIds", json!(null), json!([stock.to_string()]))],
    );
}

/// A component that every other kind of stored fact names: inputs in
/// derived settings and in the input order, a `snapshots` output, a control
/// input, a component position in a plugin's `config`, and references
/// written in its own entry and in a subscriber's input.
const NAMED: &str = r#"
version: 1
parameters:
  CAP: {default: 8}
  PORT: {default: 5432}
sources:
  orders: {kind: test.source/source, config: {port: "${param:PORT}"}}
  stock: {kind: test.source/feed}
continuousModels:
  late:
    kind: test.continuous-model/model
    inputs: [{from: orders, pipe: {capacity: "${param:CAP}"}}]
    config: {target: orders}
  totals: {kind: test.continuous-model/stateful, inputs: [orders], snapshots: {outputs: [orders, stock.out]}}
reactions:
  audit: {kind: test.reaction/plain, inputs: [orders, totals], controlInputs: [orders]}
"#;

#[test]
fn a_rename_with_id_touches_only_the_renamed_component() {
    let base = seed(NAMED);
    let orders = id(&base, "orders");
    let renamed = NAMED
        .replace(
            "  orders: {kind: test.source/source,",
            &format!("  purchases: {{id: {orders}, kind: test.source/source,"),
        )
        .replace("from: orders", "from: purchases")
        .replace("target: orders", "target: purchases")
        .replace("[orders, stock.out]", "[purchases, stock.out]")
        .replace("inputs: [orders]", "inputs: [purchases]")
        .replace("[orders, totals]", "[purchases, totals]")
        .replace("controlInputs: [orders]", "controlInputs: [purchases]");
    let next = apply(&base, &renamed);
    assert_eq!(id(&next, "purchases"), orders);
    // Every fact that names the component names it by ID, so nothing that
    // refers to it changes; the record keeps the ID the author now writes.
    assert_change(
        &base,
        &next,
        vec![updated(component(&base, "orders"))
            .field("/name", json!("orders"), json!("purchases"))
            .field("/authoredIds", json!(null), json!([orders.to_string()]))],
    );
    // The snapshots binding keeps the outputs by ID, with the port only
    // where one was written.
    let totals = &next.configuration.components[&id(&next, "totals")];
    let outputs = &totals.bindings.snapshots.as_ref().unwrap().outputs;
    assert_eq!(
        serde_json::to_value(outputs).unwrap(),
        json!([
            {"component": orders.to_string(), "port": null},
            {"component": id(&next, "stock").to_string(), "port": "out"}
        ])
    );
    // A reference written in an entry is kept relative to that component.
    let sites: Vec<_> = next
        .configuration
        .references
        .iter()
        .map(|site| {
            (
                site.component.clone(),
                site.field.clone(),
                site.location(&next.topology),
            )
        })
        .collect();
    assert!(sites.contains(&(
        Some(orders.clone()),
        "config.port".to_owned(),
        "sources.purchases.config.port".to_owned()
    )));
    assert!(sites.contains(&(
        Some(id(&next, "late")),
        "inputs[0].pipe.capacity".to_owned(),
        "continuousModels.late.inputs[0].pipe.capacity".to_owned()
    )));
}

#[test]
fn an_application_component_is_renamed_in_place_with_id() {
    let text = r#"
version: 1
sources:
  orders: {kind: drasi.source/application}
reactions:
  audit: {kind: drasi.reaction/application, completion: handled, inputs: [orders]}
"#;
    let run = Run::default().application("orders").application("audit");
    let base = compile_in(text, None, &run);
    let audit = id(&base, "audit");
    let renamed = text.replace("  audit: {", &format!("  watch: {{id: {audit}, "));
    let next = compile_in(
        &renamed,
        Some(&base),
        &Run::default().application("orders").application("watch"),
    );
    assert_eq!(id(&next, "watch"), audit);
    // The stored component does not name itself: its constructor is found
    // by its current name, so a rename is only a rename (and the record
    // keeps the ID the author now writes).
    assert_change(
        &base,
        &next,
        vec![updated(component(&base, "audit"))
            .field("/name", json!("audit"), json!("watch"))
            .field("/authoredIds", json!(null), json!([audit.to_string()]))],
    );
}

#[test]
fn a_rename_without_id_is_a_deletion_and_an_addition_with_a_new_id() {
    let base = seed(BASE);
    let next = apply(&base, &edit(BASE, "stock:", "inventory:"));
    assert_ne!(id(&next, "inventory"), id(&base, "stock"));
    assert_change(
        &base,
        &next,
        vec![
            deleted(component(&base, "stock")).with("/name", json!("stock")),
            added(component(&next, "inventory"))
                .with("/name", json!("inventory"))
                .with("/streams/out", out(&next, "inventory")),
        ],
    );
}

#[test]
fn an_entry_kept_by_name_keeps_its_id_wherever_it_is_written() {
    let base = seed(BASE);
    let moved = r#"
version: 1
reactions:
  alerts: {kind: test.reaction/plain, inputs: [late]}
continuousModels:
  late: {kind: test.continuous-model/model, inputs: [orders]}
sources:
  stock: {kind: test.source/feed, autoStart: false}
  orders: {kind: test.source/feed}
"#;
    let next = apply(&base, moved);
    for name in ["orders", "stock", "late", "alerts"] {
        assert_eq!(id(&next, name), id(&base, name), "{name}");
    }
    assert_change(
        &base,
        &next,
        vec![updated(component(&base, "stock"))
            .field("/autoStart", json!(true), json!(false))
            .field("/authoredFields", Value::Null, json!(["autoStart"]))],
    );
}

#[test]
fn a_kind_change_without_id_is_a_deletion_and_an_addition() {
    let base = seed(BASE);
    let next = apply(
        &base,
        &edit(
            BASE,
            "orders: {kind: test.source/feed}",
            "orders: {kind: test.source/source}",
        ),
    );
    assert_ne!(id(&next, "orders"), id(&base, "orders"));
    // The new source has a snapshot port, so `late` now asks it for its
    // starting state, and `late` names the new ID among its inputs.
    assert_change(
        &base,
        &next,
        vec![
            deleted(component(&base, "orders")).with("/kind", json!("test.source/feed")),
            added(component(&next, "orders")).with("/kind", json!("test.source/source")),
            updated(component(&base, "late"))
                .field("/config/bootstrap/Literal", json!(false), json!(true))
                .field(
                    "/config/inputs/Literal/0/component",
                    json!(id(&base, "orders").to_string()),
                    json!(id(&next, "orders").to_string()),
                ),
            deleted(connection(&base, "orders", "out", "late", "in")),
            added(connection(&next, "orders", "out", "late", "in"))
                .with("/policy/activation", json!("RequiresRunning"))
                .with("/policy/initial_state", json!(true)),
        ],
    );
}

// 7.3: what makes a component updated.

#[test]
fn a_config_key_added_changed_and_removed_updates_the_component() {
    let base = seed(BASE);
    let late = component(&base, "late");
    let with = |query: &str| {
        edit(
            BASE,
            "inputs: [orders]}",
            &format!("inputs: [orders], config: {{query: {query}}}}}"),
        )
    };
    let added_key = apply(&base, &with("MATCH (a)"));
    assert_change(
        &base,
        &added_key,
        vec![updated(late.clone()).field(
            "/config/query",
            Value::Null,
            json!({"Literal": "MATCH (a)"}),
        )],
    );
    let changed = apply(&added_key, &with("MATCH (b)"));
    assert_change(
        &added_key,
        &changed,
        vec![updated(late.clone()).field(
            "/config/query/Literal",
            json!("MATCH (a)"),
            json!("MATCH (b)"),
        )],
    );
    let removed = apply(&changed, BASE);
    assert_change(
        &changed,
        &removed,
        vec![updated(late).field(
            "/config/query",
            json!({"Literal": "MATCH (b)"}),
            Value::Null,
        )],
    );
}

#[test]
fn a_description_alone_is_an_update_without_a_plan() {
    let base = seed(BASE);
    let next = apply(
        &base,
        &edit(
            BASE,
            "stock: {kind: test.source/feed}",
            "stock: {kind: test.source/feed, description: Stock levels}",
        ),
    );
    // `assert_change` also checks that a diff attaches no plan: a new name
    // or description restarts nothing.
    assert_change(
        &base,
        &next,
        vec![updated(component(&base, "stock")).field(
            "/description",
            Value::Null,
            json!("Stock levels"),
        )],
    );
}

#[test]
fn streams_auto_start_input_merge_recovery_and_wait_for_subscribers_update_the_component() {
    let base = seed(BASE);
    let stock = component(&base, "stock");
    let late = component(&base, "late");
    let cases: Vec<(&str, &str, Expected)> =
        vec![
        (
            "stock: {kind: test.source/feed}",
            "stock: {kind: test.source/feed, streams: {out: stock-stream}}",
            updated(stock.clone())
                .field("/streams/out", out(&base, "stock"), json!("stock-stream"))
                .field("/config/stream/Literal", out(&base, "stock"), json!("stock-stream"))
                .field(
                    "/authoredFields",
                    Value::Null,
                    json!([{"stream": {"port": "out"}}]),
                ),
        ),
        (
            "stock: {kind: test.source/feed}",
            "stock: {kind: test.source/feed, autoStart: false}",
            updated(stock.clone())
                .field("/autoStart", json!(true), json!(false))
                .field("/authoredFields", Value::Null, json!(["autoStart"])),
        ),
        (
            "inputs: [orders]}",
            "inputs: [orders], inputMerge: eventTime}",
            updated(late.clone())
                .field("/inputMerge", json!("arrival"), json!("eventTime"))
                .field("/authoredFields", Value::Null, json!(["inputMerge"])),
        ),
        (
            "inputs: [orders]}",
            "inputs: [orders], recovery: {guarantees: [replay]}}",
            updated(late.clone()).field(
                "/recovery",
                Value::Null,
                json!([{
                    "subscriber": id(&base, "late").to_string(),
                    "guarantees": ["Replay"],
                    "scope": "MemoryLifetime"
                }]),
            ),
        ),
        (
            "stock: {kind: test.source/feed}",
            "stock: {kind: test.source/feed, waitForSubscribers: true}",
            updated(stock.clone())
                .field("/waitForSubscribers", Value::Null, json!(true))
                .field("/authoredFields", Value::Null, json!(["waitForSubscribers"])),
        ),
        (
            "alerts: {kind: test.reaction/plain, inputs: [late]}",
            "alerts: {kind: test.reaction/plain, inputs: [late], controlInputs: [orders, stock]}",
            // Control connections are stored as a set, in the order of
            // their IDs.
            updated(component(&base, "alerts")).field("/controlInputs", Value::Null, {
                let mut producers = [id(&base, "orders"), id(&base, "stock")];
                producers.sort();
                json!(producers.map(|id| id.to_string()))
            }),
        ),
    ];
    for (from, to, expected) in cases {
        let next = apply(&base, &edit(BASE, from, to));
        assert_change(&base, &next, vec![expected]);
    }
    // A recovery scope change updates the requirement in place.
    let replay = apply(
        &base,
        &edit(
            BASE,
            "inputs: [orders]}",
            "inputs: [orders], recovery: {guarantees: [replay]}}",
        ),
    );
    let scoped = apply(
        &replay,
        &edit(BASE, "inputs: [orders]}", "inputs: [orders], recovery: {failureScope: processRestart, guarantees: [replay, acceptance]}}"),
    );
    assert_change(
        &replay,
        &scoped,
        vec![updated(late)
            .field(
                "/recovery/0/guarantees",
                json!(["Replay"]),
                json!(["Acceptance", "Replay"]),
            )
            .field(
                "/recovery/0/scope",
                json!("MemoryLifetime"),
                json!({"Failure": "processRestart"}),
            )],
    );
}

#[test]
fn control_inputs_change_with_their_producers() {
    let text = edit(
        BASE,
        "alerts: {kind: test.reaction/plain, inputs: [late]}",
        "alerts: {kind: test.reaction/plain, inputs: [late], controlInputs: [orders]}",
    );
    let base = seed(&text);
    let next = apply(
        &base,
        &edit(&text, "controlInputs: [orders]", "controlInputs: [stock]"),
    );
    assert_change(
        &base,
        &next,
        vec![updated(component(&base, "alerts")).field(
            "/controlInputs/0",
            json!(id(&base, "orders").to_string()),
            json!(id(&base, "stock").to_string()),
        )],
    );
    let removed = apply(&next, BASE);
    assert_change(
        &next,
        &removed,
        vec![updated(component(&base, "alerts")).field(
            "/controlInputs",
            json!([id(&base, "stock").to_string()]),
            Value::Null,
        )],
    );
}

// References: compared by expression; the record holds a secret's
// reference, never its value.

#[test]
fn a_changed_reference_in_config_is_an_update_and_an_unchanged_one_is_not() {
    std::env::set_var("DRASI_CHANGE_TESTS_HOST", "db");
    std::env::set_var("DRASI_CHANGE_TESTS_HOST2", "db");
    let text = edit(
        BASE,
        "orders: {kind: test.source/feed}",
        "orders: {kind: test.source/source, config: {host: \"${env:DRASI_CHANGE_TESTS_HOST}\"}}",
    );
    let base = seed(&text);
    assert_change(&base, &apply(&base, &text), vec![]);
    let next = apply(&base, &edit(&text, "TESTS_HOST}", "TESTS_HOST2}"));
    assert_change(
        &base,
        &next,
        vec![updated(component(&base, "orders")).field(
            "/config/host/Reference/key",
            json!("env:DRASI_CHANGE_TESTS_HOST"),
            json!("env:DRASI_CHANGE_TESTS_HOST2"),
        )],
    );
    // The first environment reference in a `config` adds the entry that
    // resolves it; the last one removes it.
    let plain = seed(BASE);
    let first = apply(&plain, &edit(BASE, "orders: {kind: test.source/feed}", "orders: {kind: test.source/feed, config: {}}\n  db: {kind: test.source/source, config: {host: \"${env:DRASI_CHANGE_TESTS_HOST}\"}}"));
    assert_change(
        &plain,
        &first,
        vec![
            added(resource("configuration"))
                .with("/entry/kind", json!("configuration"))
                .with("/origin", json!("graph"))
                .with("/specification/purpose", json!("SecretStore")),
            added(component(&first, "db")).with(
                "/config/host",
                json!({"Reference": {
                    "resource": "configuration",
                    "key": "env:DRASI_CHANGE_TESTS_HOST",
                    "secret": false
                }}),
            ),
        ],
    );
}

#[test]
fn a_changed_setting_reference_is_an_update_even_when_its_value_is_unchanged() {
    let text = |expression: &str| {
        format!(
            "{}parameters:\n  CAP: {{default: 4}}\n  SIZE: {{default: 4}}\n",
            edit(
                BASE,
                "inputs: [orders]}",
                &format!("inputs: [{{from: orders, pipe: {{capacity: \"{expression}\"}}}}]}}"),
            )
        )
    };
    let base = seed(&text("${param:CAP}"));
    let late = connection(&base, "orders", "out", "late", "in");
    assert_change(&base, &apply(&base, &text("${param:CAP}")), vec![]);
    let next = apply(&base, &text("${param:SIZE}"));
    assert_change(
        &base,
        &next,
        vec![updated(late.clone()).field(
            "/references/0/expression",
            json!("${param:CAP}"),
            json!("${param:SIZE}"),
        )],
    );
    // A parameter's declaration is the graph's; the values it fills follow.
    let raised = apply(
        &base,
        &edit(
            &text("${param:CAP}"),
            "CAP: {default: 4}",
            "CAP: {default: 6}",
        ),
    );
    assert_change(
        &base,
        &raised,
        vec![
            updated(RecordKey::Graph).field("/parameters/CAP/default", json!(4), json!(6)),
            updated(late).field("/pipe/Bounded/capacity", json!(4), json!(6)),
        ],
    );
}

#[test]
fn a_reference_in_a_config_string_follows_its_parameter() {
    let text = |default: u64| {
        format!(
            "{}parameters:\n  LIMIT: {{default: {default}}}\n",
            edit(
                BASE,
                "inputs: [orders]}",
                "inputs: [orders], config: {query: \"MATCH (o) WHERE o.total > ${param:LIMIT} RETURN o\"}}",
            )
        )
    };
    let base = seed(&text(25));
    let next = apply(&base, &text(30));
    assert_change(
        &base,
        &next,
        vec![
            updated(RecordKey::Graph).field("/parameters/LIMIT/default", json!(25), json!(30)),
            updated(component(&base, "late")).field(
                "/config/query/Literal",
                json!("MATCH (o) WHERE o.total > 25 RETURN o"),
                json!("MATCH (o) WHERE o.total > 30 RETURN o"),
            ),
        ],
    );
}

#[test]
fn a_value_that_changed_only_between_runs_is_not_a_difference() {
    let text = format!(
        "{}parameters:\n  CAP: {{default: 4}}\n",
        edit(
            BASE,
            "inputs: [orders]}",
            "inputs: [{from: orders, pipe: {capacity: \"${param:CAP}\"}}]}",
        )
    );
    let first = Run::default().parameter("CAP", json!(8));
    let second = Run::default().parameter("CAP", json!(16));
    let stored = compile_in(&text, None, &first);
    let proposed = compile_in(&text, Some(&stored), &second);
    let late = connection(&stored, "orders", "out", "late", "in");
    // Compared as stored, the values each run resolved differ ...
    assert_change(
        &stored,
        &proposed,
        vec![updated(late.clone()).field("/pipe/Bounded/capacity", json!(8), json!(16))],
    );
    // ... and resolved with the values of one run, nothing differs.
    assert_eq!(
        diff_in_run(&stored, &proposed, &second.parameters).unwrap(),
        vec![]
    );
    // A changed expression still is a difference in that run.
    let changed = compile_in(
        &format!(
            "{}  SIZE: {{default: 4}}\n",
            text.replace("${param:CAP}", "${param:SIZE}")
        ),
        Some(&stored),
        &second,
    );
    let operations = diff_in_run(&stored, &changed, &second.parameters).unwrap();
    assert_eq!(
        operations
            .iter()
            .map(|operation| operation.key())
            .collect::<Vec<_>>(),
        [RecordKey::Graph, late]
    );
    let ConfigurationOperation::Updated { before, after, .. } = &operations[1] else {
        panic!("an update");
    };
    assert_eq!(
        leaves(&json(before), &json(after)),
        [
            ("/pipe/Bounded/capacity".to_owned(), json!(16), json!(4)),
            (
                "/references/0/expression".to_owned(),
                json!("${param:CAP}"),
                json!("${param:SIZE}")
            ),
        ]
    );
}

#[test]
fn a_secret_reference_is_recorded_as_written_never_as_its_value() {
    let base = stores();
    let orders = component(&base, "orders");
    let secret = |key: &str| json!({"Reference": {"resource": "secret-store/vault", "key": key, "secret": true}});
    let next = apply(
        &base,
        &edit(STORES, "${secret:PG}", "${secret:vault/OTHER}"),
    );
    let operations = assert_change(
        &base,
        &next,
        vec![updated(orders.clone()).field(
            "/config/password/Reference/key",
            json!("secret:PG"),
            json!("secret:OTHER"),
        )],
    );
    let ConfigurationOperation::Updated { after, .. } = &operations[0] else {
        panic!("an update");
    };
    assert_eq!(json(after)["config"]["password"], secret("secret:OTHER"));
    // An environment reference at a secret setting is stored as a secret
    // reference to the configuration's own resolver, which the secret
    // store's `key` already uses.
    std::env::set_var("DRASI_CHANGE_TESTS_PASSWORD", "hunter2");
    let environment = apply(
        &base,
        &edit(STORES, "${secret:PG}", "${env:DRASI_CHANGE_TESTS_PASSWORD}"),
    );
    let operations = assert_change(
        &base,
        &environment,
        vec![updated(orders)
            .field(
                "/config/password/Reference/resource",
                json!("secret-store/vault"),
                json!("configuration"),
            )
            .field(
                "/config/password/Reference/key",
                json!("secret:PG"),
                json!("env:DRASI_CHANGE_TESTS_PASSWORD"),
            )],
    );
    assert!(!serde_json::to_string(&operations)
        .unwrap()
        .contains("hunter2"));
}

// 7.3: bindings, with the entries that follow them.

#[test]
fn a_component_s_store_moves_its_slot_entries() {
    let base = stores();
    let next = apply(
        &base,
        &edit(
            STORES,
            "totals: {kind: test.continuous-model/stateful, inputs: [orders]}",
            "totals: {kind: test.continuous-model/stateful, inputs: [orders], stateStore: main}",
        ),
    );
    let moved = |key: RecordKey| {
        updated(key)
            .field(
                "/dependencies/state-store~1main",
                Value::Null,
                json!("StateStore"),
            )
            .field(
                "/dependencies/state-store~1memory",
                json!("StateStore"),
                Value::Null,
            )
    };
    assert_change(
        &base,
        &next,
        vec![
            moved(generated(&base, "processing", "totals")),
            moved(generated(&base, "source-progress", "totals")).field(
                "/entry/stateStore",
                json!("state-store/memory"),
                json!("state-store/main"),
            ),
            store_in_use(resource("state-store/main")),
            updated(component(&base, "totals"))
                .field("/bindings", Value::Null, json!({"stateStore": "main"}))
                .field("/config/volatile/Literal", json!(true), json!(false)),
        ],
    );
}

#[test]
fn an_identity_binds_the_identity_slot() {
    let base = stores();
    let totals = component(&base, "totals");
    let named = apply(
        &base,
        &edit(
            STORES,
            "totals: {kind: test.continuous-model/stateful, inputs: [orders]}",
            "totals: {kind: test.continuous-model/stateful, inputs: [orders], identity: login}",
        ),
    );
    assert_change(
        &base,
        &named,
        vec![updated(totals.clone())
            .field(
                "/bindings",
                Value::Null,
                json!({"identity": {"provider": "login"}}),
            )
            .field(
                "/dependencies/identity",
                Value::Null,
                json!(["identity-provider/login"]),
            )],
    );
    // `identity: none` opts out of the defaults' identity.
    let defaulted = format!("{STORES}defaults: {{identity: login}}\n");
    let with_default = apply(&base, &defaulted);
    assert_change(
        &base,
        &with_default,
        vec![
            updated(RecordKey::Graph).field("/defaults", Value::Null, json!({"identity": "login"})),
            updated(totals.clone()).field(
                "/dependencies/identity",
                Value::Null,
                json!(["identity-provider/login"]),
            ),
        ],
    );
    let opted_out = apply(
        &with_default,
        &edit(
            &defaulted,
            "totals: {kind: test.continuous-model/stateful, inputs: [orders]}",
            "totals: {kind: test.continuous-model/stateful, inputs: [orders], identity: none}",
        ),
    );
    assert_change(
        &with_default,
        &opted_out,
        vec![updated(totals)
            .field("/bindings", Value::Null, json!({"identity": "none"}))
            .field(
                "/dependencies/identity",
                json!(["identity-provider/login"]),
                Value::Null,
            )],
    );
}

#[test]
fn delivery_snapshots_and_publication_update_the_component_and_its_entry() {
    let base = stores();
    let totals = component(&base, "totals");
    let delivery = apply(&base, &edit(STORES, "maxStreams: 8", "maxStreams: 9"));
    assert_change(
        &base,
        &delivery,
        vec![
            updated(generated(&base, "delivery", "alerts")).field(
                "/entry/maxStreams",
                json!(8),
                json!(9),
            ),
            updated(component(&base, "alerts")).field(
                "/bindings/delivery/maxStreams",
                json!(8),
                json!(9),
            ),
        ],
    );
    let snapshots = apply(
        &base,
        &edit(
            STORES,
            "totals: {kind: test.continuous-model/stateful, inputs: [orders]}",
            "totals: {kind: test.continuous-model/stateful, inputs: [orders], snapshots: {maxReaders: 3}}",
        ),
    );
    assert_change(
        &base,
        &snapshots,
        vec![
            updated(generated(&base, "output-snapshots", "totals")).field(
                "/entry/maxReaders",
                json!(16),
                json!(3),
            ),
            updated(totals.clone()).field(
                "/bindings",
                Value::Null,
                json!({"snapshots": {"maxReaders": 3}}),
            ),
        ],
    );
    let publication = apply(
        &base,
        &edit(
            STORES,
            "totals: {kind: test.continuous-model/stateful, inputs: [orders]}",
            "totals: {kind: test.continuous-model/stateful, inputs: [orders], publication: nonAtomic}",
        ),
    );
    assert_change(
        &base,
        &publication,
        vec![
            updated(generated(&base, "processing", "totals")).field(
                "/entry/publication",
                json!("atomic"),
                json!("nonAtomic"),
            ),
            updated(totals)
                .field(
                    "/bindings",
                    Value::Null,
                    json!({"publication": "nonAtomic"}),
                )
                .field(
                    "/config/publication/Literal",
                    json!("atomic"),
                    json!("nonAtomic"),
                ),
        ],
    );
}

#[test]
fn admission_generates_a_journal_in_its_store() {
    let base = stores();
    let next = apply(
        &base,
        &edit(
            STORES,
            "feed: {kind: test.source/admitting}",
            "feed: {kind: test.source/admitting, admission: {stateStore: main, capacity: 50}}",
        ),
    );
    let feed = id(&base, "feed").to_string();
    let journal = format!("qos/{feed}/out/main");
    assert_change(
        &base,
        &next,
        vec![
            added(resource(&journal))
                .with("/entry/kind", json!("qos"))
                .with("/entry/channel/capacity", json!(50))
                .with("/entry/recovery/kind", json!("admission"))
                .with("/dependencies", json!({"state-store/main": "StateStore"}))
                .with(
                    "/origin",
                    json!({"channel": {"component": feed, "port": "out", "stateStore": "main"}}),
                ),
            store_in_use(resource("state-store/main")),
            updated(component(&base, "feed"))
                .field(
                    "/bindings",
                    Value::Null,
                    json!({"admission": {"stateStore": "main", "capacity": 50}}),
                )
                .field("/dependencies/admission", Value::Null, json!([journal]))
                .field(
                    "/dependencies/state",
                    json!(["state-store/memory"]),
                    Value::Null,
                ),
        ],
    );
    // A change to the journal's settings updates the journal and the source.
    let larger = apply(
        &next,
        &edit(
            STORES,
            "feed: {kind: test.source/admitting}",
            "feed: {kind: test.source/admitting, admission: {stateStore: main, capacity: 60}}",
        ),
    );
    assert_change(
        &next,
        &larger,
        vec![
            updated(resource(&journal)).field("/entry/channel/capacity", json!(50), json!(60)),
            updated(component(&base, "feed")).field(
                "/bindings/admission/capacity",
                json!(50),
                json!(60),
            ),
        ],
    );
}

// Inputs, pipes and policies.

#[test]
fn inputs_added_removed_and_reordered() {
    let base = seed(BASE);
    let late = component(&base, "late");
    let two = apply(
        &base,
        &edit(BASE, "inputs: [orders]}", "inputs: [orders, stock]}"),
    );
    assert_change(
        &base,
        &two,
        vec![
            updated(late.clone()).field(
                "/config/inputs/Literal",
                json!([input(&base, "orders")]),
                json!([input(&base, "orders"), input(&base, "stock")]),
            ),
            added(connection(&base, "stock", "out", "late", "in")),
        ],
    );
    // The plugin keeps the order in its derived `inputs`.
    let reordered = apply(
        &two,
        &edit(BASE, "inputs: [orders]}", "inputs: [stock, orders]}"),
    );
    assert_change(
        &two,
        &reordered,
        vec![updated(late.clone())
            .field(
                "/config/inputs/Literal/0/component",
                input(&base, "orders")["component"].clone(),
                input(&base, "stock")["component"].clone(),
            )
            .field(
                "/config/inputs/Literal/1/component",
                input(&base, "stock")["component"].clone(),
                input(&base, "orders")["component"].clone(),
            )],
    );
    let removed = apply(&reordered, BASE);
    assert_change(
        &reordered,
        &removed,
        vec![
            updated(late).field(
                "/config/inputs/Literal",
                json!([input(&base, "stock"), input(&base, "orders")]),
                json!([input(&base, "orders")]),
            ),
            deleted(connection(&base, "stock", "out", "late", "in")),
        ],
    );
    // A plugin without such a setting has its order kept in the record.
    let alerts = component(&base, "alerts");
    let both = apply(
        &base,
        &edit(BASE, "inputs: [late]}", "inputs: [late, orders]}"),
    );
    let key = |producer: &str| {
        json!({
            "subscriber": id(&base, "alerts").to_string(),
            "inputPort": "in",
            "producer": id(&base, producer).to_string(),
            "outputPort": "out"
        })
    };
    assert_change(
        &base,
        &both,
        vec![
            updated(alerts.clone()).field(
                "/inputOrder",
                Value::Null,
                json!([key("late"), key("orders")]),
            ),
            added(connection(&base, "orders", "out", "alerts", "in")),
        ],
    );
    let swapped = apply(
        &both,
        &edit(BASE, "inputs: [late]}", "inputs: [orders, late]}"),
    );
    assert_change(
        &both,
        &swapped,
        vec![updated(alerts)
            .field(
                "/inputOrder/0/producer",
                key("late")["producer"].clone(),
                key("orders")["producer"].clone(),
            )
            .field(
                "/inputOrder/1/producer",
                key("orders")["producer"].clone(),
                key("late")["producer"].clone(),
            )],
    );
}

#[test]
fn an_input_label_is_a_derived_setting_of_its_subscriber() {
    let text = edit(
        BASE,
        "alerts: {kind: test.reaction/plain, inputs: [late]}",
        "alerts: {kind: test.reaction/reaction, inputs: [{from: late, as: lateOrders}]}",
    );
    let base = seed(&text);
    let next = apply(&base, &edit(&text, "as: lateOrders", "as: tardy"));
    let late = id(&base, "late").to_string();
    assert_change(
        &base,
        &next,
        vec![updated(component(&base, "alerts"))
            .field(
                "/config/outputs/Literal/lateOrders",
                json!({"component": late, "port": "out"}),
                Value::Null,
            )
            .field(
                "/config/outputs/Literal/tardy",
                Value::Null,
                json!({"component": late, "port": "out"}),
            )],
    );
}

#[test]
fn pipe_kind_capacity_and_settings_update_the_connection() {
    let base = seed(BASE);
    let late = connection(&base, "orders", "out", "late", "in");
    let with = |pipe: &str| {
        edit(
            BASE,
            "inputs: [orders]}",
            &format!("inputs: [{{from: orders, pipe: {pipe}}}]}}"),
        )
    };
    let capacity = apply(&base, &with("{capacity: 4}"));
    assert_change(
        &base,
        &capacity,
        vec![updated(late.clone())
            .field("/pipe/Bounded/capacity", json!(32), json!(4))
            .field("/authored", Value::Null, json!([{"setting": "Capacity"}]))],
    );
    let bytes = apply(&capacity, &with("{capacity: 4, maxBytes: 4096}"));
    assert_change(
        &capacity,
        &bytes,
        vec![updated(late.clone())
            .field("/pipe/Bounded", bounded(4), Value::Null)
            .field(
                "/pipe/ByteBounded",
                Value::Null,
                json!({"capacity": 4, "max_bytes": 4096}),
            )
            .field(
                "/authored",
                json!([{"setting": "Capacity"}]),
                json!([{"setting": "Capacity"}, {"setting": "MaxBytes"}]),
            )],
    );
    let broadcast = apply(
        &bytes,
        &with("{kind: broadcast, capacity: 4, lagPolicy: skipWithNotification}"),
    );
    assert_change(
        &bytes,
        &broadcast,
        vec![updated(late)
            .field(
                "/pipe/ByteBounded",
                json!({"capacity": 4, "max_bytes": 4096}),
                Value::Null,
            )
            .field(
                "/pipe/Broadcast",
                Value::Null,
                json!({"capacity": 4, "lag_policy": "SkipWithNotification"}),
            )
            .field(
                "/authored",
                json!([{"setting": "Capacity"}, {"setting": "MaxBytes"}]),
                json!(["pipeKind", {"setting": "Capacity"}, {"setting": "LagPolicy"}]),
            )],
    );
}

#[test]
fn qos_and_retained_pipes_bring_their_entries() {
    let base = stores();
    let totals = connection(&base, "orders", "out", "totals", "in");
    let orders = id(&base, "orders").to_string();
    let channel = format!("qos/{orders}/out/main");
    let with = |pipe: &str| {
        edit(
            STORES,
            "totals: {kind: test.continuous-model/stateful, inputs: [orders]}",
            &format!("totals: {{kind: test.continuous-model/stateful, inputs: [{{from: orders, pipe: {pipe}}}]}}"),
        )
    };
    let qos = apply(&base, &with("{kind: qos, stateStore: main, capacity: 10}"));
    let definition = |capacity: u64| json!({"capacity": capacity, "durable": true, "retention": "Backpressure", "stream": format!("{orders}/out")});
    assert_change(
        &base,
        &qos,
        vec![
            added(resource(&channel))
                .with("/entry/channel/capacity", json!(10))
                .with(
                    "/origin",
                    json!({"channel": {"component": orders, "port": "out", "stateStore": "main"}}),
                ),
            store_in_use(resource("state-store/main")),
            updated(totals.clone())
                .field("/pipe/Bounded", bounded(32), Value::Null)
                .field(
                    "/pipe/Qos",
                    Value::Null,
                    json!({
                        "definition": definition(10),
                        "gap_policy": "Strict",
                        "resource": channel,
                        "start": "Earliest",
                        "subscriber": id(&base, "totals").to_string()
                    }),
                )
                .field(
                    "/authored",
                    Value::Null,
                    json!(["pipeKind", {"setting": "Capacity"}]),
                ),
        ],
    );
    // A channel setting updates the channel and every pipe that shares it;
    // a subscription setting only its own pipe.
    let larger = apply(&qos, &with("{kind: qos, stateStore: main, capacity: 20}"));
    assert_change(
        &qos,
        &larger,
        vec![
            updated(resource(&channel)).field("/entry/channel/capacity", json!(10), json!(20)),
            updated(totals.clone()).field("/pipe/Qos/definition/capacity", json!(10), json!(20)),
        ],
    );
    let latest = apply(
        &qos,
        &with("{kind: qos, stateStore: main, capacity: 10, subscriber: reader, start: latest}"),
    );
    assert_change(
        &qos,
        &latest,
        vec![updated(totals.clone())
            .field("/pipe/Qos/start", json!("Earliest"), json!("Latest"))
            .field(
                "/pipe/Qos/subscriber",
                json!(id(&base, "totals").to_string()),
                json!("reader"),
            )
            .field(
                "/authored",
                json!(["pipeKind", {"setting": "Capacity"}]),
                json!([
                    "pipeKind",
                    {"setting": "Capacity"},
                    {"setting": "Subscriber"},
                    {"setting": "Start"}
                ]),
            )],
    );
    let history = format!("retained/{}/in/{orders}/out", id(&base, "totals"));
    let retained = apply(
        &qos,
        &with("{kind: retained, stateStore: main, capacity: 100}"),
    );
    assert_change(
        &qos,
        &retained,
        vec![
            deleted(resource(&channel)),
            added(resource(&history))
                .with("/entry/kind", json!("retainedHistory"))
                .with("/origin/pipe/stateStore", json!("main"))
                .with("/origin/pipe/connection/producer", json!(orders)),
            updated(totals)
                .field("/pipe/Qos", qos_pipe(&qos), Value::Null)
                .field(
                    "/pipe/Retained",
                    Value::Null,
                    json!({
                        "capacity": 100,
                        "durable": true,
                        "gap_policy": "Strict",
                        "resource": history,
                        "retention": "Backpressure"
                    }),
                ),
        ],
    );
}

fn qos_pipe(desired: &DesiredInstance) -> Value {
    let orders = id(desired, "orders").to_string();
    json!({
        "definition": {"capacity": 10, "durable": true, "retention": "Backpressure", "stream": format!("{orders}/out")},
        "gap_policy": "Strict",
        "resource": format!("qos/{orders}/out/main"),
        "start": "Earliest",
        "subscriber": id(desired, "totals").to_string()
    })
}

#[test]
fn policy_keys_update_the_connection() {
    let base = seed(BASE);
    let late = connection(&base, "orders", "out", "late", "in");
    for (policy, path, before, after, setting) in [
        (
            "{propagateFailure: true}",
            "/policy/propagate_failure",
            json!(false),
            json!(true),
            "PropagateFailure",
        ),
        (
            "{activation: requiresRunning}",
            "/policy/activation",
            json!("Independent"),
            json!("RequiresRunning"),
            "Activation",
        ),
        (
            "{requiredForCreation: true}",
            "/policy/required_for_creation",
            json!(false),
            json!(true),
            "RequiredForCreation",
        ),
        (
            "{orphanPermitted: true}",
            "/policy/orphan_permitted",
            json!(false),
            json!(true),
            "OrphanPermitted",
        ),
        (
            "{bootstrapWindow: {maxEnvelopes: 10}}",
            "/policy/bootstrap_window/max_envelopes",
            json!(1024),
            json!(10),
            "BootstrapWindowEnvelopes",
        ),
    ] {
        let next = apply(
            &base,
            &edit(
                BASE,
                "inputs: [orders]}",
                &format!("inputs: [{{from: orders, policy: {policy}}}]}}"),
            ),
        );
        assert_change(
            &base,
            &next,
            vec![updated(late.clone()).field(path, before, after).field(
                "/authored",
                Value::Null,
                json!([{ "setting": setting }]),
            )],
        );
    }
}

#[test]
fn a_bootstrap_provider_change_moves_its_connection() {
    let text = r#"
version: 1
sources:
  orders: {kind: test.source/feed}
bootstrapProviders:
  first: {kind: test.bootstrap-provider/provider}
  second: {kind: test.bootstrap-provider/provider}
continuousModels:
  late: {kind: test.continuous-model/model, inputs: [orders], bootstrap: {provider: first}}
"#;
    let base = seed(text);
    let next = apply(&base, &edit(text, "provider: first", "provider: second"));
    assert_change(
        &base,
        &next,
        vec![
            deleted(connection(&base, "first", "snapshot", "late", "bootstrap")),
            added(connection(&base, "second", "snapshot", "late", "bootstrap")),
        ],
    );
    // Without a provider, `late` asks its inputs for nothing.
    let none = apply(
        &base,
        &edit(text, "bootstrap: {provider: first}", "bootstrap: none"),
    );
    assert_change(
        &base,
        &none,
        vec![
            updated(component(&base, "late")).field(
                "/config/bootstrap/Literal",
                json!(true),
                json!(false),
            ),
            deleted(connection(&base, "first", "snapshot", "late", "bootstrap")),
        ],
    );
}

// Declared stores and providers, defaults, instance and parameters.

#[test]
fn a_declared_store_is_a_resource_before_anything_uses_it() {
    let base = seed(BASE);
    let declared = format!(
        "{BASE}stateStores:\n  main: {{kind: test.state-store/indexes, config: {{path: /data}}}}\n"
    );
    let added_store = apply(&base, &declared);
    assert_change(
        &base,
        &added_store,
        vec![added(resource("state-store/main")).with(
            "/declaration",
            json!({"config": {"path": {"Literal": "/data"}}, "kind": "test.state-store/indexes", "name": "main", "role": "stateStore", "version": "1"}),
        )],
    );
    let moved = apply(
        &added_store,
        &edit(&declared, "path: /data", "path: /other"),
    );
    assert_change(
        &added_store,
        &moved,
        vec![updated(resource("state-store/main")).field(
            "/declaration/config/path/Literal",
            json!("/data"),
            json!("/other"),
        )],
    );
    let described = apply(
        &added_store,
        &edit(
            &declared,
            "kind: test.state-store/indexes,",
            "kind: test.state-store/indexes, description: Disk,",
        ),
    );
    assert_change(
        &added_store,
        &described,
        vec![updated(resource("state-store/main")).field(
            "/declaration/description",
            Value::Null,
            json!("Disk"),
        )],
    );
    assert_change(
        &added_store,
        &apply(&added_store, BASE),
        vec![deleted(resource("state-store/main"))],
    );
}

#[test]
fn a_store_in_use_changes_its_entry_and_declaration_together() {
    let base = stores();
    let used = apply(
        &base,
        &edit(
            STORES,
            "totals: {kind: test.continuous-model/stateful, inputs: [orders]}",
            "totals: {kind: test.continuous-model/stateful, inputs: [orders], stateStore: main}",
        ),
    );
    let moved = apply(
        &used,
        &edit(
            &edit(
                STORES,
                "totals: {kind: test.continuous-model/stateful, inputs: [orders]}",
                "totals: {kind: test.continuous-model/stateful, inputs: [orders], stateStore: main}",
            ),
            "path: /data",
            "path: /other",
        ),
    );
    assert_change(
        &used,
        &moved,
        vec![updated(resource("state-store/main"))
            .field(
                "/declaration/config/path/Literal",
                json!("/data"),
                json!("/other"),
            )
            .field(
                "/entry/provider/configuration/path/Literal",
                json!("/data"),
                json!("/other"),
            )],
    );
}

#[test]
fn secret_stores_and_identity_providers_change_their_entries() {
    std::env::set_var("DRASI_CHANGE_TESTS_KEY2", "key");
    let base = stores();
    let key = apply(&base, &edit(STORES, "TESTS_KEY}", "TESTS_KEY2}"));
    assert_change(
        &base,
        &key,
        vec![updated(resource("secret-store/vault"))
            .field(
                "/declaration/config/key/Reference/key",
                json!("env:DRASI_CHANGE_TESTS_KEY"),
                json!("env:DRASI_CHANGE_TESTS_KEY2"),
            )
            .field(
                "/entry/provider/configuration/key/Reference/key",
                json!("env:DRASI_CHANGE_TESTS_KEY"),
                json!("env:DRASI_CHANGE_TESTS_KEY2"),
            )],
    );
    let context = apply(
        &base,
        &edit(
            STORES,
            "login: {kind: test.identity-provider/identity}",
            "login: {kind: test.identity-provider/identity, context: {tenant: a}}",
        ),
    );
    assert_change(
        &base,
        &context,
        vec![updated(resource("identity-provider/login"))
            .field("/declaration/context", Value::Null, json!({"tenant": "a"}))
            .field("/entry/context", Value::Null, json!({"tenant": "a"}))],
    );
    let second = apply(
        &base,
        &edit(
            STORES,
            "login: {kind: test.identity-provider/identity}",
            "login: {kind: test.identity-provider/identity}\n  backup: {kind: test.identity-provider/identity}",
        ),
    );
    assert_change(
        &base,
        &second,
        vec![added(resource("identity-provider/backup"))
            .with("/declaration/name", json!("backup"))
            .with("/entry/kind", json!("identityProvider"))
            .with("/specification/purpose", json!("Identity"))],
    );
    let removed = apply(&second, STORES);
    assert_change(
        &second,
        &removed,
        vec![deleted(resource("identity-provider/backup"))],
    );
    // A second secret store; the reference names its store, because an
    // unqualified one needs a single store.
    let two = apply(
        &base,
        &edit(
            &edit(STORES, "${secret:PG}", "${secret:vault/PG}"),
            "identityProviders:",
            "  spare: {kind: test.secret-store/secrets, config: {path: /spare, key: \"${env:DRASI_CHANGE_TESTS_KEY}\"}}\nidentityProviders:",
        ),
    );
    assert_change(
        &base,
        &two,
        vec![added(resource("secret-store/spare"))
            .with("/declaration/config/path", json!({"Literal": "/spare"}))
            .with("/entry/kind", json!("secretStore"))
            .with("/specification/purpose", json!("SecretStore"))],
    );
    assert_change(
        &two,
        &apply(&two, STORES),
        vec![deleted(resource("secret-store/spare"))],
    );
}

#[test]
fn defaults_update_the_graph_and_every_value_they_fill() {
    let base = seed(BASE);
    let capacity = apply(&base, &format!("{BASE}defaults: {{pipeCapacity: 64}}\n"));
    assert_change(
        &base,
        &capacity,
        vec![
            updated(RecordKey::Graph).field("/defaults", Value::Null, json!({"pipeCapacity": 64})),
            updated(connection(&base, "orders", "out", "late", "in")).field(
                "/pipe/Bounded/capacity",
                json!(32),
                json!(64),
            ),
            updated(connection(&base, "late", "out", "alerts", "in")).field(
                "/pipe/Bounded/capacity",
                json!(32),
                json!(64),
            ),
        ],
    );
    // An entry that writes its own value is not affected.
    let pinned = edit(
        BASE,
        "inputs: [orders]}",
        "inputs: [{from: orders, pipe: {capacity: 32}}]}",
    );
    let pinned_base = seed(&pinned);
    let pinned_next = apply(
        &pinned_base,
        &format!("{pinned}defaults: {{pipeCapacity: 64}}\n"),
    );
    assert_change(
        &pinned_base,
        &pinned_next,
        vec![
            updated(RecordKey::Graph).field("/defaults", Value::Null, json!({"pipeCapacity": 64})),
            updated(connection(&pinned_base, "late", "out", "alerts", "in")).field(
                "/pipe/Bounded/capacity",
                json!(32),
                json!(64),
            ),
        ],
    );
    let stopped = apply(
        &base,
        &format!(
            "{}defaults: {{autoStart: false}}\n",
            edit(
                BASE,
                "stock: {kind: test.source/feed}",
                "stock: {kind: test.source/feed, autoStart: true}"
            )
        ),
    );
    assert_change(
        &base,
        &stopped,
        vec![
            updated(RecordKey::Graph).field("/defaults", Value::Null, json!({"autoStart": false})),
            updated(component(&base, "orders")).field("/autoStart", json!(true), json!(false)),
            updated(component(&base, "stock")).field(
                "/authoredFields",
                Value::Null,
                json!(["autoStart"]),
            ),
            updated(component(&base, "late")).field("/autoStart", json!(true), json!(false)),
            updated(component(&base, "alerts")).field("/autoStart", json!(true), json!(false)),
        ],
    );
    let bootstrap = "version: 1\nsources:\n  orders: {kind: test.source/feed}\nbootstrapProviders:\n  first: {kind: test.bootstrap-provider/provider}\ncontinuousModels:\n  late: {kind: test.continuous-model/model, inputs: [orders], bootstrap: {provider: first}}\n";
    let provided = seed(bootstrap);
    let smaller = apply(
        &provided,
        &format!("{bootstrap}defaults: {{bootstrapPipeCapacity: 2}}\n"),
    );
    assert_change(
        &provided,
        &smaller,
        vec![
            updated(RecordKey::Graph).field(
                "/defaults",
                Value::Null,
                json!({"bootstrapPipeCapacity": 2}),
            ),
            updated(connection(
                &provided,
                "first",
                "snapshot",
                "late",
                "bootstrap",
            ))
            .field("/pipe/Bounded/capacity", json!(32), json!(2)),
        ],
    );
    let stores = stores();
    let readers = apply(
        &stores,
        &format!("{STORES}defaults: {{snapshots: {{maxReaders: 2}}}}\n"),
    );
    assert_change(
        &stores,
        &readers,
        vec![
            updated(RecordKey::Graph).field(
                "/defaults",
                Value::Null,
                json!({"snapshots": {"maxReaders": 2}}),
            ),
            updated(generated(&stores, "output-snapshots", "totals")).field(
                "/entry/maxReaders",
                json!(16),
                json!(2),
            ),
        ],
    );
    let required = apply(
        &base,
        &format!("{BASE}defaults: {{pipeRequirements: [fifoPerStream]}}\n"),
    );
    assert_change(
        &base,
        &required,
        vec![updated(RecordKey::Graph)
            .field(
                "/defaults",
                Value::Null,
                json!({"pipeRequirements": ["fifoPerStream"]}),
            )
            .field("/pipeRequirements", Value::Null, json!(["FifoPerStream"]))],
    );
}

#[test]
fn a_default_store_moves_every_component_that_names_none() {
    let base = stores();
    let next = apply(&base, &format!("{STORES}defaults: {{stateStore: main}}\n"));
    let moved = |key: RecordKey| {
        updated(key)
            .field(
                "/dependencies/state-store~1main",
                Value::Null,
                json!("StateStore"),
            )
            .field(
                "/dependencies/state-store~1memory",
                json!("StateStore"),
                Value::Null,
            )
    };
    assert_change(
        &base,
        &next,
        vec![
            updated(RecordKey::Graph).field(
                "/defaults",
                Value::Null,
                json!({"stateStore": "main"}),
            ),
            moved(generated(&base, "delivery", "alerts")),
            moved(generated(&base, "processing", "totals")),
            moved(generated(&base, "source-progress", "totals")).field(
                "/entry/stateStore",
                json!("state-store/memory"),
                json!("state-store/main"),
            ),
            store_in_use(resource("state-store/main")),
            deleted(resource("state-store/memory")).with("/entry/kind", json!("memoryStateStore")),
            updated(component(&base, "alerts")).field(
                "/dependencies/state/0",
                json!("state-store/memory"),
                json!("state-store/main"),
            ),
            updated(component(&base, "totals")).field(
                "/config/volatile/Literal",
                json!(true),
                json!(false),
            ),
            updated(component(&base, "feed")).field(
                "/dependencies/state/0",
                json!("state-store/memory"),
                json!("state-store/main"),
            ),
        ],
    );
}

#[test]
fn instance_settings_and_parameter_declarations_update_their_records() {
    let base = seed(BASE);
    let timed = apply(
        &base,
        &format!("{BASE}instance: {{activationTimeoutMs: 1000}}\n"),
    );
    assert_change(
        &base,
        &timed,
        vec![updated(RecordKey::Instance).field(
            "/settings",
            Value::Null,
            json!({"activationTimeoutMs": 1000}),
        )],
    );
    let longer = apply(
        &timed,
        &format!("{BASE}instance: {{activationTimeoutMs: 2000, shutdownTimeoutMs: 5}}\n"),
    );
    assert_change(
        &timed,
        &longer,
        vec![updated(RecordKey::Instance)
            .field("/settings/activationTimeoutMs", json!(1000), json!(2000))
            .field("/settings/shutdownTimeoutMs", Value::Null, json!(5))],
    );
    let declared = apply(
        &base,
        &format!("{BASE}parameters: {{LIMIT: {{default: 5}}}}\n"),
    );
    assert_change(
        &base,
        &declared,
        vec![updated(RecordKey::Graph).field(
            "/parameters",
            Value::Null,
            json!({"LIMIT": {"default": 5}}),
        )],
    );
    let described = apply(
        &declared,
        &format!("{BASE}parameters: {{LIMIT: {{default: 5, description: The limit}}}}\n"),
    );
    assert_change(
        &declared,
        &described,
        vec![updated(RecordKey::Graph).field(
            "/parameters/LIMIT/description",
            Value::Null,
            json!("The limit"),
        )],
    );
    assert_change(
        &described,
        &apply(&described, BASE),
        vec![updated(RecordKey::Graph).field(
            "/parameters",
            json!({"LIMIT": {"default": 5, "description": "The limit"}}),
            Value::Null,
        )],
    );
}

// Generated components and entries appear and go with what asks for them.

#[test]
fn a_scheduled_source_goes_with_the_component_it_serves() {
    let base = stores();
    let next = apply(
        &base,
        &edit(
            STORES,
            "  plan: {kind: test.continuous-model/scheduled, inputs: [orders]}\n",
            "",
        ),
    );
    let plan = id(&base, "plan");
    let scheduled = base
        .topology
        .components
        .iter()
        .find(|component| {
            base.configuration
                .origin(component.descriptor.id())
                .is_some_and(|origin| origin.component == plan)
        })
        .unwrap()
        .name
        .to_string();
    assert_change(
        &base,
        &next,
        vec![
            deleted(generated(&base, "scheduling", "plan"))
                .with("/entry/kind", json!("scheduling")),
            deleted(component(&base, &scheduled))
                .with("/kind", json!("drasi.source/query-scheduled"))
                .with(
                    "/origin",
                    json!({"component": plan.to_string(), "field": "scheduling"}),
                ),
            deleted(component(&base, "plan")),
            deleted(connection(&base, "orders", "out", "plan", "in")),
            deleted(connection(&base, &scheduled, "out", "plan", "in")),
        ],
    );
}

#[test]
fn a_new_stateful_component_brings_its_slot_entries() {
    let base = stores();
    let next = apply(
        &base,
        &edit(
            STORES,
            "  plan:",
            "  more: {kind: test.continuous-model/stateful, inputs: [orders]}\n  plan:",
        ),
    );
    assert_change(
        &base,
        &next,
        vec![
            added(generated(&next, "output-snapshots", "more"))
                .with("/origin/slot/slot", json!("output_snapshots")),
            added(generated(&next, "processing", "more"))
                .with("/origin/slot/slot", json!("processing"))
                .with("/dependencies", json!({"state-store/memory": "StateStore"})),
            added(generated(&next, "source-progress", "more"))
                .with("/origin/slot/slot", json!("input_progress")),
            added(component(&next, "more")).with("/kind", json!("test.continuous-model/stateful")),
            added(connection(&next, "orders", "out", "more", "in")),
        ],
    );
}
