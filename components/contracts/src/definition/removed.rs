// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The keys and the kinds that a definition had and has no more, each with what its author
//! writes now. This table is the only place that knows them: a definition that writes one is
//! refused, and so is a stored configuration that holds one. The schema of a definition
//! finds the keys of the format itself, and the compiler finds the kinds and the keys in a
//! `config`, which the schema does not look into.

/// Where in a definition a key stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyPlace {
    /// `instance`.
    Instance,
    /// `instance.telemetry`.
    Telemetry,
    /// `defaults`.
    Defaults,
    /// The entry of a component.
    Component,
    /// An input of a component, written as a map.
    Input,
    /// The `bootstrap` of a component, written as a map.
    Bootstrap,
    /// The `config` of an input of a component.
    InputConfig,
    /// The `config` of a component of the kind `drasi.continuous-model/query`.
    QueryConfig,
    /// The `kind` of a component: the table has the value, not the key.
    Kind,
}

const BUFFER: &str = "write `ports.<port>.buffer` at the producer: all readers of an output port \
                      share its buffer";
const BUFFER_AND_BOOTSTRAP: &str = "write `ports.<port>.buffer` at the producer and `bootstrap` \
                                    at the component that reads it: a connection has no settings";
const BOOTSTRAP: &str = "write `bootstrap` at the component: it says for all its inputs how the \
                         component starts";
const DEFAULT_BUFFER: &str = "write `defaults.buffer`";
// It does not name the key `graph`: an instance refuses `kind: logged` until the logged graph
// can run (step 16 of stage 7 of the overhaul).
const WHOLE_GRAPH: &str = "take it out: what a graph keeps across a failure is one choice for \
                           the whole graph, not a setting of a component";
const READ_AS_INPUT: &str = "write the component that it reads in `inputs`, with \
                             `bootstrap: inputs`";

const TRANSFORMS: &str = "write `ports.<in>.transforms`: a transform belongs to the input port";
const LABELS: &str = "write `config.labels.<in>` of the query: what it takes from each input port";
const COMPONENT_FN: &str = "give the type with `with_component_fn`";

/// Each key, with what its author does now.
pub const REMOVED_KEYS: [(KeyPlace, &str, &str); 31] = [
    (KeyPlace::Input, "pipe", BUFFER),
    (KeyPlace::Input, "policy", BUFFER_AND_BOOTSTRAP),
    (KeyPlace::Input, "initialState", BOOTSTRAP),
    (
        KeyPlace::Input,
        "as",
        "write `toPort`: an input has the name of the input port that it goes to",
    ),
    (KeyPlace::InputConfig, "pipeline", TRANSFORMS),
    (KeyPlace::InputConfig, "nodes", LABELS),
    (KeyPlace::InputConfig, "relations", LABELS),
    (KeyPlace::QueryConfig, "middleware", TRANSFORMS),
    (KeyPlace::Component, "publication", WHOLE_GRAPH),
    (KeyPlace::Component, "admission", WHOLE_GRAPH),
    (KeyPlace::Component, "delivery", WHOLE_GRAPH),
    (KeyPlace::Component, "recovery", WHOLE_GRAPH),
    (KeyPlace::Component, "snapshots", READ_AS_INPUT),
    (KeyPlace::Component, "controlInputs", READ_AS_INPUT),
    (
        KeyPlace::Component,
        "inputMerge",
        "write `reorderWindowMs`: how long the component waits for an input that is behind",
    ),
    (
        KeyPlace::Component,
        "waitForSubscribers",
        "take it out: a producer does not depend on its subscribers",
    ),
    (
        KeyPlace::Component,
        "streams",
        "take it out: the graph numbers the records of each output port",
    ),
    (
        KeyPlace::Component,
        "completion",
        "take it out: a reaction returns when it has delivered",
    ),
    (
        KeyPlace::Bootstrap,
        "pipe",
        "take it out: the component reads the data of its bootstrap provider as it comes",
    ),
    (KeyPlace::Defaults, "pipeCapacity", DEFAULT_BUFFER),
    (KeyPlace::Defaults, "bootstrapPipeCapacity", DEFAULT_BUFFER),
    (KeyPlace::Defaults, "pipeRequirements", DEFAULT_BUFFER),
    (KeyPlace::Defaults, "snapshots", DEFAULT_BUFFER),
    (
        KeyPlace::Instance,
        "feedbackShutdown",
        "take it out: a graph has no cycle, so there is no feedback",
    ),
    (
        KeyPlace::Kind,
        "drasi.continuous-model/application",
        COMPONENT_FN,
    ),
    (
        KeyPlace::Kind,
        "drasi.bootstrap-provider/application",
        COMPONENT_FN,
    ),
    (KeyPlace::Kind, "drasi.service/application", COMPONENT_FN),
    (
        KeyPlace::Kind,
        "drasi.continuous-model/source-time-merge",
        "every component orders its inputs itself; write `reorderWindowMs` on the component \
         that reads them",
    ),
    (
        KeyPlace::Telemetry,
        "requirePluginQueryObservations",
        "take it out: a query reports no observations of its transactions",
    ),
    (
        KeyPlace::Telemetry,
        "handledBranchLatency",
        "take it out: no time from a source to a reaction is measured",
    ),
    (
        KeyPlace::Kind,
        "drasi.source/query-scheduled",
        "take the entry out: a query does its delayed work itself",
    ),
];

/// What the author of a definition does instead of `key` at `place`; `None` for a key that no
/// definition ever had there.
pub fn instead_of_removed_key(place: KeyPlace, key: &str) -> Option<&'static str> {
    REMOVED_KEYS
        .iter()
        .find(|(at, name, _)| *at == place && *name == key)
        .map(|(_, _, instead)| *instead)
}

/// What is wrong with a key that the format does not have, at `pointer` of a definition.
#[cfg(feature = "schema")]
pub(super) fn unknown_key(pointer: &str) -> String {
    let tokens: Vec<&str> = pointer.split('/').skip(1).collect();
    let section = |name: &str| {
        super::RoleSection::ALL
            .iter()
            .any(|section| section.key() == name)
    };
    let found = match tokens.as_slice() {
        ["instance", "telemetry", key] => Some((KeyPlace::Telemetry, *key)),
        ["instance", key] => Some((KeyPlace::Instance, *key)),
        ["defaults", key] => Some((KeyPlace::Defaults, *key)),
        [role, _, key] if section(role) => Some((KeyPlace::Component, *key)),
        [role, _, "inputs", _, key] if section(role) => Some((KeyPlace::Input, *key)),
        [role, _, "bootstrap", key] if section(role) => Some((KeyPlace::Bootstrap, *key)),
        _ => None,
    };
    match found.and_then(|(place, key)| instead_of_removed_key(place, key)) {
        Some(instead) => format!("{UNKNOWN_KEY}: {instead}"),
        None => UNKNOWN_KEY.to_owned(),
    }
}

/// How the message for a key that the format does not have begins.
#[cfg(feature = "schema")]
pub const UNKNOWN_KEY: &str = "unknown key";
