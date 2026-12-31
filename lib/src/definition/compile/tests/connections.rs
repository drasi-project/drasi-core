// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Components, their settings, inputs and bootstrap.

use serde_json::json;

use super::*;
use crate::graph::AwaitedPart;
use drasi_contracts::{BOOTSTRAP_INPUT_PORT, BOOTSTRAP_OUTPUT_PORT};

const GRAPH: &str = r#"
version: 1
defaults:
  autoStart: false
stateStores:
  main:
    kind: test.state-store/indexes
    description: Durable indexes.
    config: {path: /data}
sources:
  orders:
    kind: test.source/source
    description: Order changes.
    config: {host: db, port: 5432}
  shipments:
    kind: test.source/feed
continuousModels:
  late:
    kind: test.continuous-model/stateful-join
    stateStore: main
    inputs:
      - orders
      - shipments
  counts:
    kind: test.continuous-model/model
    inputs: [orders]
    config: {query: MATCH (o) RETURN o}
reactions:
  notify:
    kind: test.reaction/reaction
    autoStart: true
    inputs:
      - late
      - {from: orders, port: snapshot}
"#;

#[test]
fn a_definition_compiles_to_components_connections_and_settings() {
    // `orders` has no port `snapshot`: the input waits for one (P7).
    let waits = compile_yaml(GRAPH).unwrap();
    let notify = id(&waits, "notify");
    let parts = &crate::management::awaited_parts(&waits)[&notify];
    assert_eq!(
        parts.iter().collect::<Vec<_>>(),
        [&AwaitedPart::Port {
            producer: id(&waits, "orders"),
            port: Some("snapshot".to_owned()),
            reason: "`orders` (kind `test.source/source`) has no data output port `snapshot`"
                .to_owned(),
        }]
    );
    let error = compile_yaml(&GRAPH.replace("{from: orders, port: snapshot}", "late"))
        .expect_err("two inputs read one port");
    assert_eq!(
        refused_at(&error, "reactions.notify.inputs[1]"),
        "inputs[0] already reads `late` port `out` into port `late`"
    );

    let text = GRAPH.replace("      - {from: orders, port: snapshot}\n", "");
    let desired = compile_yaml(&text).unwrap();
    let (orders, shipments, late) = (
        id(&desired, "orders"),
        id(&desired, "shipments"),
        id(&desired, "late"),
    );
    assert_eq!(desired.topology.components.len(), 5);
    assert_eq!(
        component(&desired, "orders").streams,
        BTreeMap::from([(
            PortId::try_new("out").unwrap(),
            StreamId::try_new(format!("{orders}/out")).unwrap()
        )])
    );
    let orders_config = configuration(&desired, "orders");
    assert_eq!(orders_config["host"], literal(json!("db")));
    assert_eq!(orders_config["port"], literal(json!(5432)));
    assert_eq!(
        configuration(&desired, "counts")["query"],
        literal(json!("MATCH (o) RETURN o"))
    );
    // What the graph knows of a component is no setting of it.
    assert_eq!(orders_config.len(), 2);
    assert_eq!(configuration(&desired, "counts").len(), 1);
    assert!(configuration(&desired, "late").is_empty());
    assert!(configuration(&desired, "notify").is_empty());

    // An input asks its producer for its starting state.
    let from_orders = relationship(&desired, "orders", "late");
    assert_eq!(from_orders.definition.from, endpoint(&orders, "out"));
    assert_eq!(from_orders.definition.to, endpoint(&late, "orders"));
    assert_eq!(from_orders.policy.initial_state, None);
    let from_shipments = relationship(&desired, "shipments", "late");
    assert_eq!(from_shipments.definition.from, endpoint(&shipments, "out"));
    assert_eq!(from_shipments.policy.initial_state, None);
    let to_notify = relationship(&desired, "late", "notify");
    assert_eq!(to_notify.policy.initial_state, None);
    assert_eq!(desired.topology.relationships.len(), 4);

    let late_component = component(&desired, "late");
    assert!(!late_component.lifecycle.auto_start);
    assert!(component(&desired, "notify").lifecycle.auto_start);
    let late_record = record(&desired, "late");
    assert_eq!(late_record.bindings.state_store.as_deref(), Some("main"));
    assert_eq!(
        record(&desired, "orders").description.as_deref(),
        Some("Order changes.")
    );
    // `late` keeps its data in `main`, which has an entry for that.
    let store = ResourceId::try_new("state-store/main").unwrap();
    assert!(desired
        .topology
        .resource_configurations
        .contains_key(&store));
    assert_eq!(desired.topology.resources.len(), 1);
    assert_eq!(desired.providers.len(), 1);
    assert_eq!(
        desired.providers[0].description.as_deref(),
        Some("Durable indexes.")
    );
}

#[test]
fn a_bootstrap_provider_is_connected() {
    let desired = compile_yaml(
        r#"
version: 1
sources:
  orders:
    kind: test.source/feed
bootstrapProviders:
  snapshot:
    kind: test.bootstrap-provider/provider
continuousModels:
  late:
    kind: test.continuous-model/model
    bootstrap: {provider: snapshot}
    inputs: [orders]
"#,
    )
    .unwrap();
    let edge = relationship(&desired, "snapshot", "late");
    assert_eq!(
        edge.definition.from,
        endpoint(&id(&desired, "snapshot"), BOOTSTRAP_OUTPUT_PORT)
    );
    assert_eq!(
        edge.definition.to,
        endpoint(&id(&desired, "late"), BOOTSTRAP_INPUT_PORT)
    );
    assert_eq!(
        component(&desired, "late").descriptor.flow().starts_from,
        drasi_contracts::StartsFrom::Provider(Some(id(&desired, "snapshot")))
    );
    let input = relationship(&desired, "orders", "late");
    assert_eq!(input.policy.initial_state, Some(false));
}

#[test]
fn inputs_resolve_names_and_ports() {
    let desired = compile_yaml(
        r#"
version: 1
sources:
  orders: {kind: test.source/source, config: {late: true}}
  orders.new: {kind: test.source/feed}
reactions:
  notify:
    kind: test.reaction/reaction
    inputs:
      - orders.new
      - {from: orders, port: late}
"#,
    )
    .unwrap();
    let notify = id(&desired, "notify");
    for (name, port) in [("orders.new", "out"), ("orders", "late")] {
        let edge = &relationship(&desired, name, "notify").definition;
        assert_eq!(edge.from, endpoint(&id(&desired, name), port));
        assert_eq!(edge.to, endpoint(&notify, name));
    }

    let error = compile_yaml(
        r#"
version: 1
sources:
  orders: {kind: test.source/source, config: {late: true}}
  orders.late: {kind: test.source/feed}
reactions:
  notify:
    kind: test.reaction/plain
    inputs: [orders, {from: orders, port: late, config: {shapes: [A]}}]
  audit:
    kind: test.reaction/reaction
    inputs: [notify, {from: orders, port: missing}, orders.late, {from: orders, port: late, toPort: orders.late}]
continuousModels:
  late:
    kind: test.continuous-model/model
    inputs: [{from: orders, toPort: bootstrap}]
"#,
    )
    .unwrap_err();
    assert!(refused_at(&error, "reactions.notify.inputs[1].config")
        .contains("takes no per-input settings"));
    assert_eq!(
        refused_at(&error, "reactions.audit.inputs[0]"),
        "`notify` is a reaction, which has no outputs to read"
    );
    // The producer is another part, so the entry of the reader has no fault there (T1).
    assert!(!error
        .issues
        .iter()
        .any(|issue| issue.location == "reactions.audit.inputs[1]"));
    assert_eq!(
        refused_at(&error, "reactions.audit.inputs[3]"),
        "inputs[2] already feeds port `orders.late`, and an input port has one sender"
    );
    assert!(refused_at(&error, "continuousModels.late.inputs[0].toPort")
        .contains("has no data input port `bootstrap`"));
}
