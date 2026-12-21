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
  g: {kind: test.continuous-model/slotted}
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
    assert!(refused_at(&error, "sources.e.kind").contains("is internal"));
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
    streams: {late: x}
    bootstrap: none
    admission: {stateStore: memory}
    completion: handled
continuousModels:
  late:
    kind: test.continuous-model/model
    stateStore: missing
    identity: someone
    controlInputs: [ghost]
    inputs: [{from: orders, pipe: {kind: retained, stateStore: memory, capacity: 4}}]
  tail:
    kind: test.continuous-model/model
    inputs: [{from: orders, pipe: {kind: bounded, stateStore: memory, capacity: 0}}]
reactions:
  log:
    kind: test.reaction/plain
    publication: atomic
    delivery: {maxStreams: 1, receiptsPerStream: 1}
    inputs: [{from: orders, pipe: {kind: qos, capacity: 4}}]
"#,
    )
    .unwrap_err();
    for (location, expected) in [
        ("instance.id", "the definition is for instance `elsewhere`"),
        ("sources.orders.inputs", "has no input port"),
        ("sources.orders.streams.late", "is not a data output port"),
        ("sources.orders.bootstrap", "a source has no inputs"),
        (
            "sources.orders.admission",
            "does not admit writes from outside the graph",
        ),
        ("sources.orders.completion", "declares its own"),
        (
            "continuousModels.late.controlInputs[0]",
            "declares no component `ghost`",
        ),
        (
            "continuousModels.tail.inputs[0].pipe.stateStore",
            "does not apply to a bounded pipe",
        ),
        ("reactions.log.publication", "takes no `publication`"),
        (
            "reactions.log.inputs[0].pipe.stateStore",
            "a qos pipe names its `stateStore`",
        ),
    ] {
        let message = refused_at(&error, location);
        assert!(message.contains(expected), "{location}: {message}");
    }
    assert_eq!(
        refused_at(&error, "reactions.log.delivery"),
        "kind `test.reaction/plain` has no delivery tracking"
    );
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
        "continuousModels.late.stateStore",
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

#[test]
fn application_components_take_no_version_and_need_a_constructor() {
    let error = compile_against(
        "version: 1\ncontinuousModels:\n  mine: {kind: drasi.continuous-model/application, version: \"1\"}\n",
        None,
        &["mine"],
    )
    .unwrap_err();
    assert!(refused_at(&error, "continuousModels.mine.version").contains("takes no `version`"));

    let error = compile_against(
        "version: 1\nsources:\n  feed: {kind: drasi.source/application}\n",
        None,
        &["other"],
    )
    .unwrap_err();
    assert!(refused_at(&error, "sources.feed.kind").contains("supplies no constructor for `feed`"));
    assert!(
        refused_at(&error, "").contains("the definition declares no application component `other`")
    );

    let error = compile_against(
        "version: 1\nreactions:\n  mine: {kind: drasi.reaction/application}\n",
        None,
        &["mine"],
    )
    .unwrap_err();
    assert!(refused_at(&error, "reactions.mine.completion").contains("`accepted` or `handled`"));
}

/// A setting keyed by input label (`x-drasi-keys`) is refused at a key that
/// selects no input, fully or by its last dotted segment: a producer renamed
/// under a subscriber whose routes still name it is refused before anything is
/// committed.
#[test]
fn keys_that_select_no_input() {
    const GRAPH: &str = r#"
version: 1
sources:
  orders: {kind: test.source/feed}
  returns: {kind: test.source/feed}
reactions:
  notify:
    kind: test.reaction/reaction
    inputs: [orders, {from: returns, as: east.returns}]
    config:
      routes: {orders: {}, returns: {}, east.returns: {}}
"#;
    compile_yaml(GRAPH).unwrap();
    let renamed = GRAPH
        .replace("  orders: {kind", "  sales: {kind")
        .replace("inputs: [orders,", "inputs: [sales,");
    assert_eq!(
        refusal(&renamed, "reactions.notify.config.routes.orders"),
        "`orders` selects no input of `notify`: a key is an input's label or the last dotted segment of one (labels: sales, east.returns)"
    );
}

#[test]
fn committed_processing_with_non_atomic_publication() {
    let text = r#"
version: 1
stateStores:
  main: {kind: drasi.state-store/application}
sources:
  orders: {kind: test.source/feed}
continuousModels:
  late:
    kind: test.continuous-model/model
    stateStore: main
    publication: nonAtomic
    recovery: {guarantees: [committedProcessing]}
    inputs: [orders]
    config: {query: MATCH (o) RETURN o}
"#;
    assert_eq!(
        refusal(text, "continuousModels.late.recovery.guarantees[0]"),
        "`committedProcessing` requires `atomicCommit` of the component itself [M1.e]; with `publication: nonAtomic` it publishes its output outside the commit of its state"
    );
}
