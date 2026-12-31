// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The catalogue of 7.2 and 7.3: one scenario per rule of matching, per
//! field that makes a record updated, and per generated entry
//! that follows a field. Each lists every operation it expects, with every
//! field an update changes.

use serde_json::json;

use super::*;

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

/// A definition with stores, providers and components that use them.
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
  feed: {kind: test.source/stored}
continuousModels:
  totals: {kind: test.continuous-model/stateful, inputs: [orders]}
  plan: {kind: test.continuous-model/model, inputs: [orders]}
reactions:
  alerts: {kind: test.reaction/stored, inputs: [totals]}
  audit: {kind: test.reaction/reaction, inputs: [orders, totals]}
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
  orders: {kind: test.source/feed}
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
    inputs: [orders]
    autoStart: true
    bootstrap: inputs
sources:
  stock: {kind: test.source/feed, autoStart: true}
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
                json!(["autoStart", "bootstrap"]),
            ),
            updated(component(&base, "stock")).field(
                "/authoredFields",
                Value::Null,
                json!(["autoStart"]),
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
                .with("/policy/orphan_permitted", json!(false)),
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

/// A component that every other kind of stored fact names: the input order, and references
/// written in its own entry and in a subscriber's.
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
    inputs: [{from: orders}]
    config: {query: "TOP ${param:CAP}"}
  totals: {kind: test.continuous-model/stateful-join, inputs: [orders, stock]}
reactions:
  audit: {kind: test.reaction/reaction, inputs: [orders, totals]}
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
        .replace("[orders, stock]", "[purchases, stock]")
        .replace("inputs: [orders]", "inputs: [purchases]")
        .replace("[orders, totals]", "[purchases, totals]");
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
        "config.query".to_owned(),
        "continuousModels.late.config.query".to_owned()
    )));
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
    // `late` is the same component: its connection names its new producer.
    assert_change(
        &base,
        &next,
        vec![
            deleted(component(&base, "orders")).with("/kind", json!("test.source/feed")),
            added(component(&next, "orders")).with("/kind", json!("test.source/source")),
            deleted(connection(&base, "orders", "out", "late", "in")),
            added(connection(&next, "orders", "out", "late", "in"))
                .with("/policy/orphan_permitted", json!(false)),
        ],
    );
}

// 7.3: what makes a component updated.

#[test]
fn a_config_key_added_changed_and_removed_updates_the_component() {
    // Another key stays, so that `/config` itself is in every record.
    let text = edit(
        BASE,
        "inputs: [orders]}",
        "inputs: [orders], config: {token: \"${env:DRASI_CHANGE_TESTS_TOKEN}\"}}",
    );
    let base = seed(&text);
    let late = component(&base, "late");
    let with = |query: &str| edit(&text, "config: {", &format!("config: {{query: {query}, "));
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
    let removed = apply(&changed, &text);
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
fn auto_start_updates_the_component() {
    let base = seed(BASE);
    let next = apply(
        &base,
        &edit(
            BASE,
            "stock: {kind: test.source/feed}",
            "stock: {kind: test.source/feed, autoStart: false}",
        ),
    );
    assert_change(
        &base,
        &next,
        vec![updated(component(&base, "stock"))
            .field("/autoStart", json!(true), json!(false))
            .field("/authoredFields", Value::Null, json!(["autoStart"]))],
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
                &format!("inputs: [orders], config: {{query: \"TOP {expression}\"}}}}"),
            )
        )
    };
    let base = seed(&text("${param:CAP}"));
    let late = component(&base, "late");
    assert_change(&base, &apply(&base, &text("${param:CAP}")), vec![]);
    let next = apply(&base, &text("${param:SIZE}"));
    assert_change(
        &base,
        &next,
        vec![updated(late.clone()).field(
            "/references/0/expression",
            json!("TOP ${param:CAP}"),
            json!("TOP ${param:SIZE}"),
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
            updated(late).field("/config/query/Literal", json!("TOP 4"), json!("TOP 6")),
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
fn a_component_s_store_follows_its_entry() {
    let base = stores();
    let next = apply(
        &base,
        &edit(
            STORES,
            "totals: {kind: test.continuous-model/stateful, inputs: [orders]}",
            "totals: {kind: test.continuous-model/stateful, inputs: [orders], stateStore: main}",
        ),
    );
    // Before, its indexes were in memory, which is no store of the definition.
    assert_change(
        &base,
        &next,
        vec![
            store_in_use(resource("state-store/main")),
            updated(component(&base, "totals"))
                .field("/bindings", Value::Null, json!({"stateStore": "main"}))
                .field(
                    "/dependencies",
                    Value::Null,
                    json!({"state": ["state-store/main"]}),
                ),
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
                "/dependencies",
                Value::Null,
                json!({"identity": ["identity-provider/login"]}),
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
                "/dependencies",
                Value::Null,
                json!({"identity": ["identity-provider/login"]}),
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
                "/dependencies",
                json!({"identity": ["identity-provider/login"]}),
                Value::Null,
            )],
    );
}

// Inputs.

#[test]
fn inputs_added_removed_and_reordered() {
    let text = edit(
        BASE,
        "alerts: {kind: test.reaction/plain,",
        "alerts: {kind: test.reaction/reaction,",
    );
    let base = seed(&text);
    let alerts = component(&base, "alerts");
    // The record keeps the order of the inputs.
    let both = apply(
        &base,
        &edit(&text, "inputs: [late]}", "inputs: [late, orders]}"),
    );
    let key = |producer: &str| {
        json!({
            "subscriber": id(&base, "alerts").to_string(),
            "inputPort": producer,
            "producer": id(&base, producer).to_string(),
            "outputPort": "out"
        })
    };
    // Each input has its own IN port.
    let ports = |desired: &DesiredInstance| {
        let mut components = desired.topology.components.iter();
        let alerts = components.find(|component| component.name.as_str() == "alerts");
        json!(alerts.unwrap().descriptor.ports())
    };
    assert_change(
        &base,
        &both,
        vec![
            updated(alerts.clone())
                .field("/descriptor/ports", ports(&base), ports(&both))
                .field(
                    "/inputOrder",
                    Value::Null,
                    json!([key("late"), key("orders")]),
                ),
            added(connection(&base, "orders", "out", "alerts", "orders")),
        ],
    );
    let swapped = apply(
        &both,
        &edit(&text, "inputs: [late]}", "inputs: [orders, late]}"),
    );
    let order = |producers: [&str; 2]| producers.map(key);
    let mut reordered = updated(alerts.clone())
        .field("/descriptor/ports/0/id", json!("late"), json!("orders"))
        .field("/descriptor/ports/1/id", json!("orders"), json!("late"));
    for (path, before, after) in leaves(
        &json!({"inputOrder": order(["late", "orders"])}),
        &json!({"inputOrder": order(["orders", "late"])}),
    ) {
        reordered = reordered.field(&path, before, after);
    }
    assert_change(&both, &swapped, vec![reordered]);
    let removed = apply(&swapped, &text);
    assert_change(
        &swapped,
        &removed,
        vec![
            updated(alerts)
                .field("/descriptor/ports", ports(&swapped), ports(&removed))
                .field(
                    "/inputOrder",
                    json!([key("orders"), key("late")]),
                    Value::Null,
                ),
            deleted(connection(&base, "orders", "out", "alerts", "orders")),
        ],
    );
}

#[test]
fn a_bootstrap_provider_change_moves_its_connection() {
    use drasi_contracts::{BOOTSTRAP_INPUT_PORT as IN, BOOTSTRAP_OUTPUT_PORT as OUT};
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
    // What the reader starts from is a fact of its flow.
    let from = |name: &str| json!(id(&base, name).to_string());
    assert_change(
        &base,
        &next,
        vec![
            updated(component(&base, "late")).field(
                "/descriptor/flow/starts_from/Provider",
                from("first"),
                from("second"),
            ),
            deleted(connection(&base, "first", OUT, "late", IN)),
            added(connection(&base, "second", OUT, "late", IN)),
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
                "/descriptor/flow/starts_from",
                json!({"Provider": from("first")}),
                json!("Nothing"),
            ),
            deleted(connection(&base, "first", OUT, "late", IN)),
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
    // An entry that writes its own value is not affected.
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
}

#[test]
fn a_default_store_moves_every_component_that_names_none() {
    let base = stores();
    let next = apply(&base, &format!("{STORES}defaults: {{stateStore: main}}\n"));
    // `plan`, `audit` and `orders` keep nothing, so the store is not theirs.
    let main = json!({"state": ["state-store/main"]});
    let moved = |name: &str| {
        updated(component(&base, name)).field("/dependencies", Value::Null, main.clone())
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
            store_in_use(resource("state-store/main")),
            moved("alerts"),
            moved("totals"),
            moved("feed"),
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
