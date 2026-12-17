// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Predictable IDs: what they are derived from, and what leaves them alone.

use std::collections::BTreeMap;

use crate::definition::compatibility::HostFacts;
use crate::definition::fixtures::{factories, providers, INSTANCE};
use crate::definition::{compile, CompileContext, GraphDefinition, GraphDefinitionExt};
use crate::graph as g;
use crate::management::DesiredInstance;

const BASE: &str = r#"
version: 1
stateStores:
  main: {kind: test.state-store/indexes, config: {path: /data/main}}
  scratch: {kind: test.state-store/indexes, config: {path: /data/scratch}}
sources:
  feed: {kind: test.source/restartable}
  other: {kind: test.source/restartable}
continuousModels:
  upper:
    kind: test.continuous-model/fingerprinted
    inputs: [feed]
    config: {state: 1, runtime: 1, live: 1}
  lower:
    kind: test.continuous-model/fingerprinted
    inputs: [upper]
    stateStore: main
    config: {state: 1, runtime: 1, live: 1}
"#;

fn host(predictable: bool) -> HostFacts {
    HostFacts::new().with_predictable_component_ids(predictable)
}

fn compiled(text: &str, host: &HostFacts) -> DesiredInstance {
    compiled_on(text, None, host)
}

/// `text` compiled as a change of `current`, when there is one.
fn compiled_on(text: &str, current: Option<&DesiredInstance>, host: &HostFacts) -> DesiredInstance {
    let definition = GraphDefinition::from_yaml(text).unwrap_or_else(|error| panic!("{error}"));
    let (factories, providers) = (factories(), providers());
    let mut context = CompileContext::new(&factories, INSTANCE)
        .with_provider_registry(&providers)
        .with_host_facts(host);
    if let Some(current) = current {
        context = context.with_current(current);
    }
    compile(&definition, &context).unwrap_or_else(|error| panic!("{error}"))
}

/// Each component's ID, by name.
fn ids(desired: &DesiredInstance) -> BTreeMap<String, g::ComponentId> {
    desired
        .topology
        .components
        .iter()
        .map(|node| (node.name.to_string(), node.descriptor.id().clone()))
        .collect()
}

#[test]
fn predictable_ids_are_the_same_on_every_compile_and_not_recorded_as_authored() {
    let first = compiled(BASE, &host(true));
    let assigned = ids(&first);
    assert_eq!(assigned, ids(&compiled(BASE, &host(true))));
    // They are not the author's: no record keeps them as authored, so an
    // export writes none of them (P4).
    for id in assigned.values() {
        assert!(first
            .configuration
            .components
            .get(id)
            .is_none_or(|record| record.authored_ids.is_empty()));
    }
    // Without the option, every compile assigns new random IDs.
    assert_ne!(
        ids(&compiled(BASE, &host(false)))["upper"],
        ids(&compiled(BASE, &host(false)))["upper"]
    );
}

#[test]
fn a_predictable_id_changes_with_what_makes_the_component_the_same() {
    let base = ids(&compiled(BASE, &host(true)));
    let changed = |from: &str, to: &str| {
        assert!(BASE.contains(from), "the base has no `{from}`");
        ids(&compiled(&BASE.replacen(from, to, 1), &host(true)))
    };
    // A state setting of `upper` changes its ID, and so its subscriber's.
    let state = changed(
        "inputs: [feed]\n    config: {state: 1",
        "inputs: [feed]\n    config: {state: 2",
    );
    assert_ne!(state["upper"], base["upper"]);
    assert_ne!(state["lower"], base["lower"], "a producer's new ID");
    assert_eq!(state["feed"], base["feed"]);
    // Its name.
    let renamed = ids(&compiled(
        &BASE
            .replacen("  upper:\n", "  higher:\n", 1)
            .replace("[upper]", "[higher]"),
        &host(true),
    ));
    assert_ne!(renamed["higher"], base["upper"]);
    // Its producer.
    let moved = changed("inputs: [feed]", "inputs: [other]");
    assert_ne!(moved["upper"], base["upper"]);
    // The store it keeps its state in.
    let stored = changed("stateStore: main", "stateStore: scratch");
    assert_ne!(stored["lower"], base["lower"]);
    assert_eq!(stored["upper"], base["upper"]);
    // Its kind.
    let kind = ids(&compiled(
        &BASE.replacen(
            "  upper:\n    kind: test.continuous-model/fingerprinted\n    inputs: [feed]\n    config: {state: 1, runtime: 1, live: 1}\n",
            "  upper:\n    kind: test.continuous-model/passthrough\n    inputs: [feed]\n",
            1,
        ),
        &host(true),
    ));
    assert_ne!(kind["upper"], base["upper"]);
}

#[test]
fn a_predictable_id_stays_through_runtime_and_live_changes() {
    let base = ids(&compiled(BASE, &host(true)));
    for (from, to) in [
        (
            "{state: 1, runtime: 1, live: 1}",
            "{state: 1, runtime: 2, live: 1}",
        ),
        (
            "{state: 1, runtime: 1, live: 1}",
            "{state: 1, runtime: 1, live: 2}",
        ),
    ] {
        let changed = ids(&compiled(&BASE.replacen(from, to, 1), &host(true)));
        assert_eq!(changed, base, "{to}");
    }
}

/// A component's ID is the same whether its producers join in the same
/// change or were there before it: it is derived from the fingerprint the
/// component has with its producers' own IDs, on which a state fingerprint
/// that holds the inputs (as a query's does) depends.
#[test]
fn a_predictable_id_does_not_depend_on_what_joins_with_it() {
    const SOURCE: &str = "version: 1\nsources:\n  feed: {kind: test.source/restartable}\n";
    const READER: &str =
        "continuousModels:\n  reader: {kind: test.continuous-model/input-fingerprinted, inputs: [feed]}\n";
    const FOLLOWER: &str =
        "  follower: {kind: test.continuous-model/input-fingerprinted, inputs: [reader]}\n";
    let host = host(true);
    let whole = format!("{SOURCE}{READER}{FOLLOWER}");
    let at_once = ids(&compiled(&whole, &host));
    // The source first, then the reader, then the follower.
    let source = compiled(SOURCE, &host);
    let reader = compiled_on(&format!("{SOURCE}{READER}"), Some(&source), &host);
    assert_eq!(ids(&reader)["reader"], at_once["reader"]);
    assert_eq!(ids(&compiled_on(&whole, Some(&reader), &host)), at_once);
    // The source first, then both continuous models.
    assert_eq!(ids(&compiled_on(&whole, Some(&source), &host)), at_once);
}

#[test]
fn an_authored_id_equal_to_a_predictable_one_is_refused() {
    let base = ids(&compiled(BASE, &host(true)));
    let text = format!(
        "instance:\n  allowExternalComponentIds: true\n{}  extra:\n    kind: test.continuous-model/fingerprinted\n    id: {}\n    inputs: [other]\n    config: {{state: 9, runtime: 1, live: 1}}\n",
        BASE.trim_start_matches('\n'),
        base["upper"]
    );
    let definition = GraphDefinition::from_yaml(&text).unwrap_or_else(|error| panic!("{error}"));
    let (factories, providers) = (factories(), providers());
    let host = host(true);
    let context = CompileContext::new(&factories, INSTANCE)
        .with_provider_registry(&providers)
        .with_host_facts(&host);
    let error = compile(&definition, &context).expect_err("the collision is refused");
    assert!(
        error.to_string().contains(base["upper"].as_str()),
        "{error}"
    );
}

/// A control connection is left out of the derivation, as a feedback
/// connection is (the graph refuses a data cycle; a cycle through the
/// components a component generates is a strongly connected component whose
/// inner connections are left out).
#[test]
fn a_control_connection_does_not_enter_a_predictable_id() {
    let base = format!(
        "{BASE}reactions:\n  notify:\n    kind: test.reaction/reaction\n    inputs: [lower]\n"
    );
    let controlled = base.replace(
        "    inputs: [lower]\n",
        "    inputs: [lower]\n    controlInputs: [other]\n",
    );
    assert_eq!(
        ids(&compiled(&controlled, &host(true)))["notify"],
        ids(&compiled(&base, &host(true)))["notify"]
    );
}
