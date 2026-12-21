// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The algebra of the diff over every pair, and every triple, of a set of
//! states: each definition below and the scenarios' definitions, compiled
//! as an apply against the one before it, the empty state, and two compiled
//! as fresh instances (with IDs of their own).
//!
//! - `diff(s, s)` is empty;
//! - a diff is in the order of its keys and serializes to the same bytes
//!   when computed again;
//! - `apply_change(a, diff(a, b)) == b`;
//! - `diff(b, a)` is the inverse of `diff(a, b)`;
//! - `apply_change(apply_change(a, diff(a, b)), diff(b, c)) == c`.

use serde_json::json;

use super::*;
use crate::management::change::tests::scenarios;

const DEFINITIONS: &[&str] = &[
    r#"
version: 1
sources:
  orders: {kind: test.source/feed}
"#,
    r#"
version: 1
sources:
  orders: {kind: test.source/feed}
  stock: {kind: test.source/feed, description: Stock}
continuousModels:
  late: {kind: test.continuous-model/model, inputs: [orders, stock]}
reactions:
  alerts: {kind: test.reaction/plain, inputs: [late, orders], controlInputs: [stock]}
"#,
    r#"
version: 1
parameters:
  CAP: {default: 4}
defaults: {pipeCapacity: 16, autoStart: false}
instance: {activationTimeoutMs: 500}
sources:
  orders: {kind: test.source/source, config: {host: "${env:DRASI_CHANGE_TESTS_HOST}", password: "${secret:PG}"}}
  stock: {kind: test.source/feed, streams: {out: stock}}
secretStores:
  vault: {kind: test.secret-store/secrets, config: {path: /secrets, key: "${env:DRASI_CHANGE_TESTS_KEY}"}}
continuousModels:
  late:
    kind: test.continuous-model/model
    inputs: [{from: stock, pipe: {capacity: "${param:CAP}"}, policy: {propagateFailure: true}}, orders]
    inputMerge: eventTime
    recovery: {guarantees: [replay]}
    config: {query: "MATCH (o) WHERE o.total > ${param:CAP} RETURN o"}
reactions:
  alerts: {kind: test.reaction/reaction, inputs: [{from: late, as: tardy}, orders]}
"#,
    r#"
version: 1
stateStores:
  main: {kind: test.state-store/indexes, config: {path: /data}}
  spare: {kind: test.state-store/volatile-indexes}
identityProviders:
  login: {kind: test.identity-provider/identity, context: {tenant: a}}
defaults: {identity: login, snapshots: {maxReaders: 3}}
sources:
  orders: {kind: test.source/source}
  feed: {kind: test.source/admitting, admission: {stateStore: main}, waitForSubscribers: true}
bootstrapProviders:
  snap: {kind: test.bootstrap-provider/provider}
continuousModels:
  totals: {kind: test.continuous-model/stateful, stateStore: main, publication: nonAtomic, inputs: [{from: orders, pipe: {kind: qos, stateStore: main, capacity: 10}}]}
  plan: {kind: test.continuous-model/scheduled, inputs: [{from: orders, pipe: {kind: retained, stateStore: main, capacity: 100}}, {from: feed, pipe: {subscriber: planner}}]}
  late: {kind: test.continuous-model/model, inputs: [orders], bootstrap: {provider: snap}}
reactions:
  alerts:
    kind: test.reaction/delivering
    stateStore: main
    inputs: [totals]
    delivery: {maxStreams: 8, receiptsPerStream: 4}
"#,
    r#"
version: 1
stateStores:
  main: {kind: test.state-store/indexes, config: {path: /other}}
defaults: {stateStore: main}
sources:
  orders: {kind: test.source/source}
  feed: {kind: test.source/admitting, admission: {stateStore: main, capacity: 20}}
continuousModels:
  totals: {kind: test.continuous-model/stateful, identity: none, inputs: [{from: orders, pipe: {kind: qos, stateStore: main, capacity: 20, start: latest}}]}
reactions:
  audit: {kind: test.reaction/plain, inputs: [totals, orders]}
"#,
    r#"
version: 1
sources:
  mine: {kind: drasi.source/application}
reactions:
  audit: {kind: drasi.reaction/application, completion: handled, inputs: [mine]}
"#,
    // Parts that are absent: inputs, a bootstrap provider, a pipe's store,
    // a component's store and an identity provider, each a wait.
    r#"
version: 1
defaults: {identity: corp}
sources:
  mine: {kind: drasi.source/application}
  feed: {kind: test.source/feed}
continuousModels:
  totals: {kind: test.continuous-model/stateful, stateStore: disk, inputs: [mine, {from: orders, pipe: {kind: qos, stateStore: disk, capacity: 4}}]}
  late: {kind: test.continuous-model/model, inputs: [returns.out, mine], bootstrap: {provider: snap}}
reactions:
  audit: {kind: drasi.reaction/application, completion: handled, inputs: [mine, {from: feed, pipe: {kind: retained, stateStore: disk, capacity: 8}}]}
"#,
];

/// The states: each definition applied to the state before it, then the
/// first two compiled afresh.
fn states() -> Vec<DesiredInstance> {
    std::env::set_var("DRASI_CHANGE_TESTS_HOST", "db");
    std::env::set_var("DRASI_CHANGE_TESTS_KEY", "key");
    let mut states: Vec<DesiredInstance> = Vec::new();
    for text in DEFINITIONS {
        let mut run = Run::default();
        if text.contains("parameters:") {
            run = run.parameter("CAP", json!(6));
        }
        if text.contains("/application}") {
            run = run.application("mine").application("audit");
        }
        let state = compile_in(text, states.last(), &run);
        states.push(state);
    }
    // The scenarios' definitions, each applied to the one before it.
    let mut scenario = seed(scenarios::BASE);
    for text in [
        scenarios::STORES.to_owned(),
        scenarios::STORES.replace(
            "test.continuous-model/stateful, inputs: [orders]}",
            "test.continuous-model/stateful, inputs: [orders], stateStore: main}",
        ),
        format!(
            "{}defaults: {{stateStore: main, pipeCapacity: 8}}\n",
            scenarios::STORES
        ),
        scenarios::BASE.replace("stock:", "inventory:"),
    ] {
        states.push(scenario);
        scenario = compile_in(&text, states.last(), &Run::default());
    }
    states.push(scenario);
    states.push(DesiredInstance::default());
    for text in &DEFINITIONS[..2] {
        states.push(seed(text));
    }
    states
}

#[test]
fn a_state_has_no_change_from_itself() {
    for state in states() {
        assert_eq!(diff(&state, &state).unwrap(), vec![]);
        assert_eq!(apply_change(&state, &[]).unwrap(), state);
    }
}

#[test]
fn every_pair_obeys_the_laws_of_a_change() {
    let states = states();
    let mut pairs = 0;
    for before in &states {
        for after in &states {
            let operations = diff(before, after).unwrap();
            assert_eq!(operations.is_empty(), before == after);
            for operation in &operations {
                if let ConfigurationOperation::Updated { before, after, .. } = operation {
                    assert_ne!(before, after);
                }
            }
            check_laws(before, after, &operations);
            pairs += 1;
        }
    }
    assert_eq!(pairs, states.len() * states.len());
}

#[test]
fn changes_compose() {
    let states = states();
    let changes: Vec<Vec<_>> = states
        .iter()
        .map(|before| {
            states
                .iter()
                .map(|after| diff(before, after).unwrap())
                .collect()
        })
        .collect();
    for (a, first) in states.iter().enumerate() {
        for (b, onward) in changes.iter().enumerate() {
            let middle = apply_change(first, &changes[a][b]).unwrap();
            for (c, last) in states.iter().enumerate() {
                assert_eq!(
                    &apply_change(&middle, &onward[c]).unwrap(),
                    last,
                    "states {a}, {b}, {c}"
                );
            }
        }
    }
}
