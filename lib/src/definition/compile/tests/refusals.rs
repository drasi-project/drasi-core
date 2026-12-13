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
  a: {kind: test/missing}
  b: {kind: test/versioned}
  c: {kind: test/versioned, version: "3"}
  d: {kind: test/reaction}
  e: {kind: drasi.lib/query-results-outlet}
  f: {kind: test/versioned, version: "2"}
transformers:
  g: {kind: test/slotted}
"#,
    )
    .unwrap_err();
    assert_eq!(
        refused_at(&error, "sources.a.kind"),
        "kind `test/missing` is not registered"
    );
    assert_eq!(
        refused_at(&error, "sources.b.kind"),
        "kind `test/versioned` has several registered versions (1, 2); write `version`"
    );
    assert_eq!(
        refused_at(&error, "sources.c.version"),
        "kind `test/versioned` has no registered version `3`; registered: 1, 2"
    );
    assert_eq!(
        refused_at(&error, "sources.d.kind"),
        "kind `test/reaction` is a Reaction component; declare it under reactions"
    );
    assert!(refused_at(&error, "sources.e.kind").contains("is internal"));
    assert!(error.at("sources.f").is_none() && error.at("sources.f.kind").is_none());
    assert!(error.at("transformers.g").is_none() && error.at("transformers.g.kind").is_none());
    assert_eq!(error.issues.len(), 5, "{error}");
}

#[test]
fn names_of_components_stores_and_providers() {
    let error = compile_yaml(
        r#"
version: 1
storage:
  memory: {kind: memory}
  vault: {kind: test/indexes, config: {path: /x}}
secretStores:
  vault: {kind: test/secret-store, config: {path: /y}}
identityProviders:
  a/b: {kind: test/identity}
sources:
  orders: {kind: test/feed}
transformers:
  orders: {kind: test/transformer}
"#,
    )
    .unwrap_err();
    assert!(refused_at(&error, "transformers.orders").contains("also declared under sources"));
    assert!(refused_at(&error, "storage.memory").contains("`memory` is reserved"));
    assert!(refused_at(&error, "storage.vault").contains("also declared under secretStores"));
    assert!(refused_at(&error, "identityProviders.a/b").contains("contains no `/`"));
}

#[test]
fn undeclared_names_and_fields_that_do_not_apply() {
    let error = compile_yaml(
        r#"
version: 1
instance: {id: elsewhere}
defaults: {storage: {reactions: nowhere}, identity: nobody}
sources:
  orders:
    kind: test/feed
    inputs: [orders]
    streams: {late: x}
    bootstrap: none
    admission: {storage: memory}
    completion: handled
transformers:
  late:
    kind: test/transformer
    storage: missing
    identity: someone
    results: true
    controlInputs: [ghost]
    inputs: [{from: orders, pipe: {kind: retained, storage: memory, capacity: 4}}]
  tail:
    kind: test/transformer
    inputs: [{from: orders, pipe: {kind: bounded, storage: memory, capacity: 0}}]
reactions:
  log:
    kind: test/plain-reaction
    publication: atomic
    delivery: {failureScope: processRestart, maxStreams: 1, receiptsPerStream: 1}
    inputs: [{from: orders, pipe: {kind: qos, capacity: 4}}]
"#,
    )
    .unwrap_err();
    for (location, expected) in [
        ("instance.id", "the definition is for instance `elsewhere`"),
        (
            "defaults.storage.reactions",
            "store `nowhere` is not declared",
        ),
        (
            "defaults.identity",
            "identity provider `nobody` is not declared",
        ),
        ("sources.orders.inputs", "has no input port"),
        ("sources.orders.streams.late", "is not a data output port"),
        ("sources.orders.bootstrap", "a source has no inputs"),
        (
            "sources.orders.admission",
            "does not admit writes from outside the graph",
        ),
        ("sources.orders.completion", "declares its own"),
        (
            "transformers.late.storage",
            "store `missing` is not declared",
        ),
        (
            "transformers.late.identity",
            "identity provider `someone` is not declared",
        ),
        (
            "transformers.late.results",
            "results reads are not yet available from a definition",
        ),
        (
            "transformers.late.controlInputs[0]",
            "`ghost` names no component",
        ),
        (
            "transformers.tail.inputs[0].pipe.storage",
            "does not apply to a bounded pipe",
        ),
        ("reactions.log.publication", "takes no `publication`"),
        (
            "reactions.log.inputs[0].pipe.storage",
            "a qos pipe names its `storage`",
        ),
    ] {
        let message = refused_at(&error, location);
        assert!(message.contains(expected), "{location}: {message}");
    }
    assert_eq!(
        refused_at(&error, "reactions.log.delivery"),
        "kind `test/plain-reaction` has no delivery tracking"
    );
}

#[test]
fn providers_are_checked_against_the_host_s_provider_factories() {
    let error = compile_yaml(
        r#"
version: 1
storage:
  main: {kind: test/indexes, config: {}}
  other: {kind: test/unknown}
  ram: {kind: memory, config: {size: 4}}
secretStores:
  vault: {kind: test/secret-store, version: "9", config: {path: /x}}
"#,
    )
    .unwrap_err();
    assert!(refused_at(&error, "storage.main.config").contains("missing configuration field path"));
    assert_eq!(
        refused_at(&error, "storage.other.kind"),
        "kind `test/unknown` is not a registered index provider"
    );
    assert!(refused_at(&error, "storage.ram.config.size").contains("`enableArchive`"));
    assert!(refused_at(&error, "secretStores.vault.version").contains("no registered version `9`"));
}

#[test]
fn application_components_take_no_version_and_need_a_constructor() {
    let error = compile_against(
        "version: 1\ntransformers:\n  mine: {kind: application, version: \"1\"}\n",
        None,
        &["mine"],
    )
    .unwrap_err();
    assert!(refused_at(&error, "transformers.mine.version").contains("takes no `version`"));

    let error = compile_against(
        "version: 1\nsources:\n  feed: {kind: application}\n",
        None,
        &["other"],
    )
    .unwrap_err();
    assert!(
        refused_at(&error, "sources.feed.kind").contains("no application component named `feed`")
    );
    assert!(refused_at(&error, "").contains("does not declare: other"));

    let error = compile_against(
        "version: 1\nreactions:\n  mine: {kind: application}\n",
        None,
        &["mine"],
    )
    .unwrap_err();
    assert!(refused_at(&error, "reactions.mine.completion").contains("`accepted` or `handled`"));
}

/// A setting keyed by input label (`x-drasi-keys`) is refused at a key that
/// selects no input, fully or by its last dotted segment: a producer renamed
/// under a reader whose routes still name it is refused before anything is
/// committed.
#[test]
fn keys_that_select_no_input() {
    const GRAPH: &str = r#"
version: 1
sources:
  orders: {kind: test/feed}
  returns: {kind: test/feed}
reactions:
  notify:
    kind: test/reaction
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
storage:
  main: {kind: application}
sources:
  orders: {kind: test/feed}
transformers:
  late:
    kind: test/transformer
    storage: main
    publication: nonAtomic
    recovery: {guarantees: [committedProcessing]}
    inputs: [orders]
    config: {query: MATCH (o) RETURN o}
"#;
    assert_eq!(
        refusal(text, "transformers.late.recovery.guarantees[0]"),
        "`committedProcessing` cannot be met: with `publication: nonAtomic` the component publishes its output outside the commit of its state"
    );
}
