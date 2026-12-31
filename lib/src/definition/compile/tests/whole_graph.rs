// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The one choice for the whole graph, `graph` (M1, L1): what it takes, what a logged graph
//! refuses of a component, and what a merge may write.

use super::*;
use crate::definition::{compile_merge, GraphEntry};
use crate::management::apply::overlay;

/// The definition with this `graph`, these `defaults` and these fields of `totals`.
fn text(graph: &str, defaults: &str, totals: &str) -> String {
    format!(
        "
version: 1
graph: {graph}
defaults: {defaults}
stateStores:
  main: {{kind: test.state-store/indexes, config: {{path: /data}}}}
sources:
  orders: {{kind: test.source/feed}}
continuousModels:
  totals: {{kind: test.continuous-model/stateful, {totals} inputs: [orders]}}
"
    )
}

const LOGGED: &str = "{kind: logged, stateStore: main}";

/// Every problem of the definition, as its place and its text.
fn problems(text: &str) -> Vec<(String, String)> {
    let error = compile_yaml(text).expect_err("the definition is refused");
    let issues = error.issues.into_iter();
    issues.map(|it| (it.location, it.message)).collect()
}

#[track_caller]
fn one_problem(text: &str, place: &str) -> String {
    let mut problems = problems(text);
    assert_eq!(problems.len(), 1, "{problems:?}");
    let (at, message) = problems.remove(0);
    assert_eq!(at, place);
    message
}

#[test]
fn m1_steps_behind_left_out_is_no_fault_and_says_every_step_is_stored() {
    let left_out = compile_yaml(&text(LOGGED, "{}", "")).unwrap();
    let graph = left_out.graph.clone().unwrap();
    assert_eq!(graph.steps_behind, None, "stored as written");
    // It is the same choice as 0, and another one than 100.
    for (steps, same) in [(0, true), (100, false)] {
        let written = GraphEntry {
            steps_behind: Some(steps),
            ..graph.clone()
        };
        let merged = merged(&left_out, Some(written));
        assert_eq!(merged.is_ok(), same, "{steps}");
        if let Ok(merged) = merged {
            assert_eq!(merged, left_out);
        }
    }
}

#[test]
fn m1_each_shape_that_says_too_little_or_too_much_is_refused_at_its_key() {
    for (graph, place) in [
        ("{kind: logged}", "graph.stateStore"),
        ("{kind: logged, stateStore: ''}", "graph.stateStore"),
        ("{kind: memory, stateStore: main}", "graph.stateStore"),
        ("{kind: memory, stepsBehind: 0}", "graph.stepsBehind"),
        (
            "{kind: logged, stateStore: '${param:STORE}'}",
            "graph.stateStore",
        ),
    ] {
        let mut text = text(graph, "{}", "");
        text.push_str("parameters: {STORE: {default: main}}\n");
        one_problem(&text, place);
    }
}

/// T2: an absent part is never a fault.
#[test]
fn m1_t2_the_store_that_a_logged_graph_names_may_be_absent() {
    compile_yaml(&text("{kind: logged, stateStore: disk}", "{}", "")).unwrap();
}

/// No component names the store of the log, and every one of them uses it.
#[test]
fn m1_the_store_of_the_log_has_an_entry_and_is_in_no_slot() {
    let main = ResourceId::try_new("state-store/main").unwrap();
    let steps = "{kind: logged, stateStore: main, stepsBehind: 5}";
    let logged = compile_yaml(&text(steps, "{}", "")).unwrap().topology;
    let log = logged.log.clone().unwrap();
    assert_eq!((&log.store, log.steps_behind), (&main, 5));
    assert!(logged.resource_configurations.contains_key(&main));
    for component in &logged.components {
        let crate::graph::ComponentConstruction::Factory(specification) = &component.construction
        else {
            panic!("{} has a type", component.name);
        };
        let bound: Vec<_> = specification.dependencies.values().flatten().collect();
        assert!(!bound.contains(&&main), "{bound:?}");
    }
    assert_eq!(
        logged.component_resource_users(&main).len(),
        logged.components.len()
    );

    // The same definition of a memory graph uses it for nothing.
    let memory = compile_yaml(&text("{kind: memory}", "{}", "")).unwrap();
    assert!(memory.topology.log.is_none());
    let entries = &memory.topology.resource_configurations;
    assert!(!entries.contains_key(&main));
}

#[test]
fn m1_l1_a_logged_graph_refuses_the_store_of_a_component_and_of_the_defaults() {
    let own = "continuousModels.totals.stateStore";
    for store in ["main", "memory"] {
        let own_store = format!("stateStore: {store},");
        let message = one_problem(&text(LOGGED, "{}", &own_store), own);
        assert!(message.contains("take it out"), "{message}");
        assert!(message.contains("`graph`"), "{message}");
        compile_yaml(&text("{kind: memory}", "{}", &own_store)).unwrap();
        for defaults in [
            format!("{{stateStore: {store}}}"),
            format!("{{stateStore: {{reactions: {store}}}}}"),
        ] {
            let message = one_problem(&text(LOGGED, &defaults, ""), "defaults.stateStore");
            assert!(message.contains("`graph`"), "{message}");
            compile_yaml(&text("{kind: memory}", &defaults, "")).unwrap();
        }
    }
    // A kind that keeps no state gets this one text, and not a second one.
    let feed = "kind: test.source/feed";
    let of_a_source = text(LOGGED, "{}", "").replace(feed, &format!("{feed}, stateStore: main"));
    let message = one_problem(&of_a_source, "sources.orders.stateStore");
    assert!(message.contains("`graph`"), "{message}");
}

/// A merge that writes only this `graph`, laid over `current`.
fn merged(
    current: &DesiredInstance,
    graph: Option<GraphEntry>,
) -> std::result::Result<DesiredInstance, DefinitionError> {
    let mut definition = GraphDefinition::new();
    definition.graph = graph;
    let (component_types, providers) = (component_types(), providers());
    let context = CompileContext::new(&component_types, INSTANCE)
        .with_provider_registry(&providers)
        .with_current(current);
    let compiled = compile_merge(
        &definition,
        &context,
        &mut ComponentIds::for_request(false, None),
    )?;
    Ok(overlay(current, compiled))
}

#[test]
fn m1_a_merge_keeps_the_stored_choice_and_writes_no_other() {
    let entry = |graph: &str| yaml_serde::from_str::<GraphEntry>(graph).unwrap();
    let logged = compile_yaml(&text(LOGGED, "{}", "")).unwrap();
    let memory = compile_yaml(&text("{kind: memory}", "{stateStore: main}", "")).unwrap();
    let mut nothing_said = memory.clone();
    nothing_said.graph = None;
    for current in [&logged, &memory, &nothing_said] {
        assert_eq!(&merged(current, None).unwrap(), current);
        assert_eq!(&merged(current, current.graph.clone()).unwrap(), current);
    }
    // To say nothing and to say `memory` is one choice, and the stored words stay.
    let said = merged(&nothing_said, Some(entry("{kind: memory}"))).unwrap();
    assert_eq!(said, nothing_said);
    for (current, graph, place) in [
        (&memory, LOGGED, "graph"),
        (&nothing_said, LOGGED, "graph"),
        (&logged, "{kind: memory}", "graph"),
        (&logged, "{kind: logged, stateStore: other}", "graph"),
        (&memory, "{kind: logged}", "graph.stateStore"),
    ] {
        let error = merged(current, Some(entry(graph))).expect_err("another choice");
        let places: Vec<_> = error.issues.iter().map(|it| it.location.as_str()).collect();
        assert_eq!(places, [place], "{error}");
    }
}

/// An entry of a merge is held to the choice that is stored, and not to the one it writes.
#[test]
fn m1_l1_a_merge_into_a_logged_graph_cannot_name_a_store_for_a_component() {
    let logged = compile_yaml(&text(LOGGED, "{}", "")).unwrap();
    let more = "version: 1\ncontinuousModels:\n  more: {kind: test.continuous-model/stateful, stateStore: main, inputs: [orders]}\n";
    let (component_types, providers) = (component_types(), providers());
    let context = CompileContext::new(&component_types, INSTANCE)
        .with_provider_registry(&providers)
        .with_current(&logged);
    let more = GraphDefinition::from_yaml(more).unwrap();
    let error =
        compile_merge(&more, &context, &mut ComponentIds::for_request(false, None)).unwrap_err();
    assert_eq!(error.issues.len(), 1, "{error}");
    refused_at(&error, "continuousModels.more.stateStore");
}

/// What a merge has compiled is laid over the stored state with its choice, as each other
/// part of the whole instance is.
#[test]
fn m1_the_choice_of_a_merge_is_laid_over_the_stored_state() {
    let current = compile_yaml(&text("{kind: memory}", "{}", "")).unwrap();
    let mut compiled = current.clone();
    compiled.graph = Some(yaml_serde::from_str(LOGGED).unwrap());
    let laid_over = overlay(&current, compiled.clone());
    assert_eq!(laid_over.graph, compiled.graph);
}
