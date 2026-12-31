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
//! - the entry that reverses the change from `a` to `b` gives `a` from `b`;
//! - `apply_change(apply_change(a, diff(a, b)), diff(b, c)) == c`.

use drasi_contracts::configuration_change::{ChangeMode, PutBackReason};
use serde_json::json;

use super::*;
use crate::management::{
    change::tests::scenarios, configuration_change, journal::reversal, CommittedConfiguration,
};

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
  late: {kind: test.continuous-model/join, inputs: [orders, stock]}
reactions:
  alerts: {kind: test.reaction/reaction, inputs: [late, orders, stock]}
"#,
    r#"
version: 1
parameters:
  CAP: {default: 4}
defaults: {buffer: 16, autoStart: false}
instance: {activationTimeoutMs: 500}
sources:
  orders: {kind: test.source/source, config: {host: "${env:DRASI_CHANGE_TESTS_HOST}", password: "${secret:PG}"}}
  stock: {kind: test.source/feed}
secretStores:
  vault: {kind: test.secret-store/secrets, config: {path: /secrets, key: "${env:DRASI_CHANGE_TESTS_KEY}"}}
continuousModels:
  late:
    kind: test.continuous-model/join
    inputs: [{from: stock, port: out}, orders]
    config: {query: "MATCH (o) WHERE o.total > ${param:CAP} RETURN o"}
reactions:
  alerts: {kind: test.reaction/reaction, inputs: [{from: late}, orders]}
"#,
    r#"
version: 1
stateStores:
  main: {kind: test.state-store/indexes, config: {path: /data}}
  spare: {kind: test.state-store/volatile-indexes}
identityProviders:
  login: {kind: test.identity-provider/identity, context: {tenant: a}}
defaults: {identity: login}
sources:
  orders: {kind: test.source/source}
  feed: {kind: test.source/stored, stateStore: main, autoStart: true}
bootstrapProviders:
  snap: {kind: test.bootstrap-provider/provider}
continuousModels:
  totals: {kind: test.continuous-model/stateful, stateStore: main, inputs: [orders]}
  plan: {kind: test.continuous-model/join, inputs: [orders, feed]}
  late: {kind: test.continuous-model/model, inputs: [orders], bootstrap: {provider: snap}}
reactions:
  alerts:
    kind: test.reaction/stored
    stateStore: main
    inputs: [totals]
"#,
    r#"
version: 1
stateStores:
  main: {kind: test.state-store/indexes, config: {path: /other}}
defaults: {stateStore: main}
sources:
  orders: {kind: test.source/source}
  feed: {kind: test.source/stored, description: Orders of a file.}
continuousModels:
  totals: {kind: test.continuous-model/stateful, identity: none, inputs: [orders]}
reactions:
  audit: {kind: test.reaction/reaction, inputs: [totals, orders]}
"#,
    r#"
version: 1
sources:
  mine: {kind: test.source/feed}
reactions:
  audit: {kind: test.reaction/plain, inputs: [mine]}
"#,
    // Parts that are absent: inputs, a bootstrap provider,
    // a component's store and an identity provider, each a wait.
    r#"
version: 1
defaults: {identity: corp}
sources:
  mine: {kind: test.source/feed}
  feed: {kind: test.source/feed}
continuousModels:
  totals: {kind: test.continuous-model/stateful-join, stateStore: disk, inputs: [mine, orders]}
  late: {kind: test.continuous-model/join, inputs: [{from: returns, port: out}, mine], bootstrap: {provider: snap}}
reactions:
  audit: {kind: test.reaction/reaction, inputs: [mine, feed]}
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
            "{}defaults: {{stateStore: main, buffer: 8}}\n",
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
fn the_reversal_of_an_entry_gives_the_configuration_before_it() {
    let states = states();
    let mut entries = 0;
    for before in &states {
        for after in &states {
            let current = CommittedConfiguration {
                revision: 4,
                desired: before.clone(),
                ..CommittedConfiguration::default()
            };
            let change = configuration_change(&current, after, "change", &[], Vec::new()).unwrap();
            let Some(change) = change else {
                assert_eq!(before, after);
                continue;
            };
            let back = reversal(&change, "back", PutBackReason::Withdrawn, false).unwrap();
            assert_eq!(&apply_change(after, &back.operations).unwrap(), before);
            assert_eq!(back.operations, diff(after, before).unwrap());
            assert_eq!((back.from_revision, back.revision), (5, 6));
            assert_eq!(back.request_id, "back");
            assert_eq!(back.mode, ChangeMode::BestEffort);
            assert_eq!(back.reverses, Some(5));
            assert_eq!(back.reason, Some(PutBackReason::Withdrawn));
            entries += 1;
        }
    }
    assert!(entries > states.len());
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
