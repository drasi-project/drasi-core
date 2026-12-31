// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A stored configuration with a removed key is refused by name, wherever it holds the key.

use drasi_contracts::definition::{instead_of_removed_key, KeyPlace, REMOVED_KEYS};
use serde_json::{json, Value};

use crate::definition::fixtures::{component_types, providers, INSTANCE};
use crate::definition::{compile, CompileContext, GraphDefinition, GraphDefinitionExt};
use crate::management::DesiredInstance;

const DEFINITION: &str = "
version: 1
defaults: { buffer: 8 }
instance: { shutdownTimeoutMs: 5 }
sources:
  orders: { kind: test.source/feed, autoStart: true }
reactions:
  alerts: { kind: test.reaction/plain, inputs: [orders] }
";

/// The stored form of [`DEFINITION`], and the ID of `alerts` in it.
fn stored() -> (Value, String) {
    let definition = GraphDefinition::from_yaml(DEFINITION).unwrap();
    let (component_types, providers) = (component_types(), providers());
    let context =
        CompileContext::new(&component_types, INSTANCE).with_provider_registry(&providers);
    let desired = compile(&definition, &context)
        .unwrap()
        .normalized()
        .unwrap();
    let alerts = desired
        .topology
        .components
        .iter()
        .find(|component| component.name.as_str() == "alerts")
        .unwrap()
        .descriptor
        .id()
        .to_string();
    (serde_json::to_value(&desired).unwrap(), alerts)
}

/// Asserts that the stored form with the change `hold` is refused for `key` of `owner`.
#[track_caller]
fn refused(place: KeyPlace, key: &str, owner: &str, hold: impl FnOnce(&mut Value, &str)) {
    let (mut held, alerts) = stored();
    hold(&mut held, &alerts);
    let error = serde_json::from_value::<DesiredInstance>(held)
        .expect_err(key)
        .to_string();
    let instead = instead_of_removed_key(place, key).unwrap();
    let what = match place {
        KeyPlace::Kind => "kind",
        _ => "key",
    };
    assert_eq!(
        error,
        format!(
            "the stored configuration holds `{key}` of {owner}, a {what} that a definition does \
             not have: {instead}"
        )
    );
}

/// The record of the component `id`.
fn record<'a>(held: &'a mut Value, id: &str) -> &'a mut Value {
    &mut held["configuration"]["components"][id]
}

/// The component `id` in the topology.
fn component<'a>(held: &'a mut Value, id: &str) -> &'a mut Value {
    let components = held["topology"]["components"].as_array_mut().unwrap();
    let mut components = components.iter_mut();
    components
        .find(|component| component["descriptor"]["id"] == id)
        .unwrap()
}

fn specification<'a>(held: &'a mut Value, id: &str) -> &'a mut Value {
    &mut component(held, id)["construction"]["Factory"]
}

fn settings<'a>(held: &'a mut Value, id: &str) -> &'a mut Value {
    &mut specification(held, id)["configuration"]
}

const ALERTS: &str = "component `alerts`";

#[test]
fn a_stored_configuration_without_a_removed_key_is_read() {
    let (held, _) = stored();
    let read: DesiredInstance = serde_json::from_value(held.clone()).unwrap();
    assert_eq!(serde_json::to_value(read).unwrap(), held);
}

#[test]
fn every_removed_key_of_the_defaults_the_instance_and_a_component_is_refused() {
    for (place, key, _) in REMOVED_KEYS {
        match place {
            KeyPlace::Defaults => refused(place, key, "`defaults`", |held, _| {
                held["defaults"][key] = json!(1);
            }),
            KeyPlace::Instance => refused(place, key, "`instance`", |held, _| {
                held["instance"][key] = json!(true);
            }),
            KeyPlace::Telemetry => refused(place, key, "`instance.telemetry`", |held, _| {
                held["instance"]["telemetry"] = json!({key: {}});
            }),
            KeyPlace::Component => refused(place, key, ALERTS, |held, id| {
                record(held, id)["bindings"][key] = json!({});
            }),
            KeyPlace::Input => refused(place, key, ALERTS, |held, id| {
                record(held, id)["awaiting"]["inputs"] =
                    json!([{"index": 1, "entry": {"from": "absent", key: {}}}]);
            }),
            KeyPlace::Bootstrap => refused(place, key, ALERTS, |held, id| {
                record(held, id)["awaiting"]["bootstrap"] = json!({"provider": "absent", key: {}});
            }),
            KeyPlace::InputConfig => {
                refused(place, key, ALERTS, |held, id| {
                    let entry = json!({"from": "absent", "config": {key: {}}});
                    record(held, id)["awaiting"]["inputs"] = json!([{"index": 1, "entry": entry}]);
                });
                // The compiler puts the settings of a connected input in an item.
                refused(place, key, ALERTS, |held, id| {
                    let literal = |value: Value| json!({"Literal": value});
                    let item = json!({"Object": {
                        "component": literal(json!("c")),
                        "port": literal(json!("out")),
                        key: literal(json!([])),
                    }});
                    settings(held, id)["inputs"] = json!({"Array": [item]});
                });
            }
            KeyPlace::QueryConfig => refused(place, key, ALERTS, |held, id| {
                let query = "drasi.continuous-model/query";
                specification(held, id)["implementation"]["name"] = json!(query);
                settings(held, id)[key] = json!({"Literal": []});
            }),
            KeyPlace::Kind => refused(place, key, ALERTS, |held, id| {
                specification(held, id)["implementation"]["name"] = json!(key);
            }),
        }
    }
}

#[test]
fn a_removed_key_is_refused_by_what_the_record_kept_of_it() {
    for field in ["inputMerge", "waitForSubscribers"] {
        refused(KeyPlace::Component, field, ALERTS, |held, id| {
            record(held, id)["authored_fields"] = json!([field]);
        });
    }
    refused(KeyPlace::Component, "streams", ALERTS, |held, id| {
        record(held, id)["authored_fields"] = json!([{"stream": {"port": "out"}}]);
    });
    refused(KeyPlace::Input, "initialState", ALERTS, |held, id| {
        record(held, id)["authored_initial_state"] = json!([]);
    });
    for (field, key) in [
        (json!("pipeKind"), "pipe"),
        (json!("maxEntryBytes"), "pipe"),
        (json!({"setting": "Capacity"}), "pipe"),
        (json!("stateTransfer"), "policy"),
        (json!("label"), "as"),
    ] {
        refused(KeyPlace::Input, key, ALERTS, |held, id| {
            record(held, id)["authored_inputs"] = json!([{"field": field}]);
        });
    }
    for (field, place, key) in [
        ("inputs[0].pipe.capacity", KeyPlace::Input, "pipe"),
        ("inputs[0].config.nodes[1]", KeyPlace::InputConfig, "nodes"),
        ("bootstrap.pipe.capacity", KeyPlace::Bootstrap, "pipe"),
        ("snapshots.maxReaders", KeyPlace::Component, "snapshots"),
    ] {
        refused(place, key, ALERTS, |held, id| {
            held["configuration"]["references"] =
                json!([{"component": id, "field": field, "expression": "${param:A}"}]);
        });
    }
    refused(
        KeyPlace::Defaults,
        "pipeCapacity",
        "`defaults`",
        |held, _| {
            held["configuration"]["references"] =
                json!([{"field": "defaults.pipeCapacity", "expression": "${param:A}"}]);
        },
    );
    refused(
        KeyPlace::Telemetry,
        "handledBranchLatency",
        "`instance.telemetry`",
        |held, _| {
            let field = "instance.telemetry.handledBranchLatency.maxRecords";
            held["configuration"]["references"] =
                json!([{"field": field, "expression": "${param:A}"}]);
        },
    );
    refused(KeyPlace::Input, "pipe", ALERTS, |held, id| {
        held["configuration"]["resource_origins"] =
            json!({"journal": {"Pipe": {"edge": {"to": {"component": id}}}}});
    });
}

#[test]
fn a_removed_key_is_refused_by_what_the_topology_kept_of_it() {
    refused(
        KeyPlace::Component,
        "waitForSubscribers",
        ALERTS,
        |held, id| {
            held["topology"]["readiness_required"] = json!([id]);
        },
    );
    refused(KeyPlace::Component, "recovery", ALERTS, |held, id| {
        held["topology"]["recovery_requirements"] =
            json!([{"subscriber": id, "guarantees": ["Replay"], "scope": "MemoryLifetime"}]);
    });
    refused(KeyPlace::Component, "inputMerge", ALERTS, |held, id| {
        component(held, id)["input_merge"] = json!("EventTimeAcrossStreams");
    });
    // The older form of a connection always held a pipe, also when nobody had chosen one.
    for pipe in [
        json!({"Broadcast": {"capacity": 32, "lag_policy": "Report"}}),
        json!({"Bounded": {"capacity": 64}}),
        json!({"Bounded": {"capacity": 32}}),
    ] {
        refused(KeyPlace::Input, "pipe", ALERTS, |held, _| {
            held["topology"]["relationships"][0]["pipe"] = pipe.clone();
        });
        // A connection that waits for its producer is refused as a bound one is.
        refused(KeyPlace::Input, "pipe", ALERTS, |held, _| {
            let mut connection = held["topology"]["relationships"][0].take();
            connection["pipe"] = pipe;
            held["topology"]["relationships"] = json!([]);
            held["topology"]["boundary_relationships"] = json!([connection]);
        });
    }
    refused(
        KeyPlace::Defaults,
        "pipeRequirements",
        "`defaults`",
        |held, _| {
            held["topology"]["requirements"] = json!({"required": ["Backpressure"]});
        },
    );
    for (kind, place, key) in [
        ("qos", KeyPlace::Input, "pipe"),
        ("sharedQos", KeyPlace::Input, "pipe"),
        ("sharedStorage", KeyPlace::Input, "pipe"),
        ("retainedHistory", KeyPlace::Input, "pipe"),
        ("deliveryReaction", KeyPlace::Component, "delivery"),
    ] {
        refused(place, key, "resource `kept`", |held, _| {
            held["topology"]["resource_configurations"]["kept"] = json!({"kind": kind});
        });
    }
    refused(
        KeyPlace::Component,
        "streams",
        "component `orders`",
        |held, _| {
            let orders = held["topology"]["relationships"][0]["definition"]["from"]["component"]
                .as_str()
                .unwrap()
                .to_owned();
            component(held, &orders)["streams"]["out"] = json!("orders-of-the-shop");
        },
    );
}
