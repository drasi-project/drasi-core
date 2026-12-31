// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Refusals, each at its place in the document.

use super::*;

#[test]
fn kinds_versions_and_role_sections() {
    let error = compile_yaml(
        r#"
version: 1
sources:
  a: {kind: test.source/missing}
  b: {kind: test.source/versioned}
  c: {kind: test.source/versioned, version: "3"}
  d: {kind: test.reaction/reaction}
  e: {kind: drasi.source/query-scheduled}
  f: {kind: test.source/versioned, version: "2"}
continuousModels:
  g: {kind: test.continuous-model/stateful}
"#,
    )
    .unwrap_err();
    assert_eq!(
        refused_at(&error, "sources.a.kind"),
        "kind `test.source/missing` is not registered"
    );
    assert_eq!(
        refused_at(&error, "sources.b.kind"),
        "kind `test.source/versioned` has several registered versions (1, 2); write `version`"
    );
    assert_eq!(
        refused_at(&error, "sources.c.version"),
        "kind `test.source/versioned` has no registered version `3`; registered: 1, 2"
    );
    assert_eq!(
        refused_at(&error, "sources.d.kind"),
        "kind `test.reaction/reaction` is a reaction kind; declare it under `reactions`"
    );
    assert_eq!(
        refused_at(&error, "sources.e.kind"),
        "kind `drasi.source/query-scheduled` is not registered: take the entry out: a query \
         does its delayed work itself"
    );
    assert!(error.at("sources.f").is_none() && error.at("sources.f.kind").is_none());
    assert!(
        error.at("continuousModels.g").is_none() && error.at("continuousModels.g.kind").is_none()
    );
    assert_eq!(error.issues.len(), 5, "{error}");
}

#[test]
fn names_of_components_stores_and_providers() {
    let error = compile_yaml(
        r#"
version: 1
stateStores:
  memory: {kind: drasi.state-store/memory}
  vault: {kind: test.state-store/indexes, config: {path: /x}}
secretStores:
  vault: {kind: test.secret-store/secrets, config: {path: /y}}
identityProviders:
  a/b: {kind: test.identity-provider/identity}
sources:
  orders: {kind: test.source/feed}
continuousModels:
  orders: {kind: test.continuous-model/model}
"#,
    )
    .unwrap_err();
    assert!(refused_at(&error, "continuousModels.orders").contains("also declared under sources"));
    assert!(refused_at(&error, "stateStores.memory").contains("`memory` is reserved"));
    assert!(refused_at(&error, "stateStores.vault").contains("also declared under secretStores"));
    assert!(refused_at(&error, "identityProviders.a/b").contains("contains no `/`"));
}

#[test]
fn undeclared_names_and_fields_that_do_not_apply() {
    let error = compile_yaml(
        r#"
version: 1
instance: {id: elsewhere}
defaults: {stateStore: {reactions: nowhere}, identity: nobody}
sources:
  orders:
    kind: test.source/feed
    inputs: [orders]
    bootstrap: none
continuousModels:
  late:
    kind: test.continuous-model/model
    identity: someone
    inputs: [orders]
  kept: {kind: test.continuous-model/stateful, stateStore: missing}
"#,
    )
    .unwrap_err();
    for (location, expected) in [
        ("instance.id", "the definition is for instance `elsewhere`"),
        ("sources.orders.inputs", "has no input port"),
        (
            "sources.orders.bootstrap",
            "a source gives its present state itself",
        ),
    ] {
        let message = refused_at(&error, location);
        assert!(message.contains(expected), "{location}: {message}");
    }
    // `identity` is still refused for a fault of its own.
    assert_eq!(
        refused_at(&error, "continuousModels.late.identity"),
        "kind `test.continuous-model/model` takes no credentials"
    );
    // A store or identity provider that is absent is no fault: the
    // component waits for it (`graph_topology.qnt`, T2).
    for location in [
        "defaults.stateStore.reactions",
        "defaults.identity",
        "continuousModels.kept.stateStore",
    ] {
        assert!(error.at(location).is_none(), "{location}: {error}");
    }
}

#[test]
fn providers_are_checked_against_the_host_s_provider_factories() {
    let error = compile_yaml(
        r#"
version: 1
stateStores:
  main: {kind: test.state-store/indexes, config: {}}
  other: {kind: test.state-store/unknown}
  ram: {kind: drasi.state-store/memory, config: {size: 4}}
secretStores:
  vault: {kind: test.secret-store/secrets, version: "9", config: {path: /x}}
"#,
    )
    .unwrap_err();
    assert!(
        refused_at(&error, "stateStores.main.config").contains("missing configuration field path")
    );
    assert_eq!(
        refused_at(&error, "stateStores.other.kind"),
        "kind `test.state-store/unknown` is not a registered state store"
    );
    assert!(refused_at(&error, "stateStores.ram.config.size").contains("`enableArchive`"));
    assert!(refused_at(&error, "secretStores.vault.version").contains("no registered version `9`"));
}

/// Each input that closes a cycle is refused, whatever else is wrong.
#[test]
fn every_cycle_is_refused_at_the_input_that_closes_it() {
    let error = compile_yaml(
        r#"
version: 1
sources:
  orders: {kind: test.source/feed}
continuousModels:
  a: {kind: test.continuous-model/join, inputs: [orders, a]}
  b: {kind: test.continuous-model/join, inputs: [orders, {from: d, port: out}]}
  c: {kind: test.continuous-model/join, inputs: [b, a]}
  d: {kind: test.continuous-model/join, inputs: [orders, c]}
  late: {kind: test.continuous-model/none}
reactions:
  email: {kind: test.reaction/reaction, inputs: [a, b, c, d]}
"#,
    )
    .unwrap_err();
    assert_eq!(
        refused_at(&error, "continuousModels.a.inputs[1]"),
        "`a` reads itself. The connections of a graph make no cycle: it would wait for its own \
         starting data. Remove this input"
    );
    assert_eq!(
        refused_at(&error, "continuousModels.d.inputs[1]"),
        "`d` reads `c`, which reads `b`, which reads `d`. The connections of a graph make no \
         cycle: each of these components would wait for the starting data of the next. Remove \
         one of these inputs"
    );
    refused_at(&error, "continuousModels.late.kind");
    assert_eq!(error.issues.len(), 3, "{error}");
}

/// A component with an IN port for each input has none without an input. One with an IN
/// port of its own can go without.
#[test]
fn a_component_whose_inputs_are_its_ports_needs_one() {
    let error = compile_yaml(
        r#"
version: 1
continuousModels:
  big-orders: {kind: test.continuous-model/join}
  counts: {kind: test.continuous-model/model}
reactions:
  email: {kind: test.reaction/reaction}
"#,
    )
    .unwrap_err();
    assert_eq!(
        refused_at(&error, "continuousModels.big-orders.inputs"),
        "kind `test.continuous-model/join` needs an input: name the component that it reads"
    );
    refused_at(&error, "reactions.email.inputs");
    assert_eq!(error.issues.len(), 2, "{error}");
}
