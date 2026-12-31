// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The one choice for the whole graph, `graph`: a memory graph or a logged graph (M1, L1).
//! What it says is checked here, and so is that no component of a logged graph names a store
//! of its own. The store that it names may be absent, as any part may (T2).

use drasi_contracts::definition::{GraphEntry, GraphKind};

use super::super::error::Location;
use super::super::DefinitionIssue;
use super::Compiler;

const LOGGED_NEEDS_A_STORE: &str = "a logged graph needs `stateStore`: the name of the state \
                                    store that has the log and the data of every component";
const NO_STORE_IN_MEMORY: &str = "a memory graph stores none of the data that flows, so it has \
                                  no store: take `stateStore` out. A component that keeps its \
                                  state in a store names it itself";
const NO_STEPS_IN_MEMORY: &str = "a memory graph stores none of the data that flows, so it is \
                                  not ahead of a store: take `stepsBehind` out";
const ONE_STORE: &str = "take it out: every component of a logged graph keeps its data in the \
                         store that `graph` names";
const NOT_AS_STORED: &str = "`graph` describes the whole instance: a merge may write it only as \
                             the instance has it";

/// What is wrong with `graph` as it is written.
fn faults(graph: &GraphEntry) -> Vec<DefinitionIssue> {
    let fault = |key: &str, message: &str| {
        DefinitionIssue::new(Location::root().key("graph").key(key).as_str(), message)
    };
    let mut faults = Vec::new();
    match graph.kind {
        GraphKind::Memory => {
            if graph.state_store.is_some() {
                faults.push(fault("stateStore", NO_STORE_IN_MEMORY));
            }
            if graph.steps_behind.is_some() {
                faults.push(fault("stepsBehind", NO_STEPS_IN_MEMORY));
            }
        }
        GraphKind::Logged => {
            if graph.state_store.as_deref().is_none_or(str::is_empty) {
                faults.push(fault("stateStore", LOGGED_NEEDS_A_STORE));
            }
        }
    }
    faults
}

/// `graph` with what it leaves out: a graph is a memory graph when nothing is said, and a
/// logged one stores every step as it happens.
fn choice(graph: Option<&GraphEntry>) -> GraphEntry {
    let mut choice = graph.cloned().unwrap_or_default();
    if choice.kind == GraphKind::Logged {
        choice.steps_behind.get_or_insert(0);
    }
    choice
}

/// Why a merge cannot write `written` into an instance that has `stored`; nothing when both
/// say the same choice.
pub(super) fn not_as_stored(
    written: &GraphEntry,
    stored: Option<&GraphEntry>,
) -> Vec<DefinitionIssue> {
    if choice(Some(written)) == choice(stored) {
        return Vec::new();
    }
    let faults = faults(written);
    if faults.is_empty() {
        vec![DefinitionIssue::new("graph", NOT_AS_STORED)]
    } else {
        faults
    }
}

impl Compiler<'_, '_> {
    /// Whether the definition is that of a logged graph.
    pub(super) fn is_logged(&self) -> bool {
        let graph = self.definition.graph.as_ref();
        graph.is_some_and(|graph| graph.kind == GraphKind::Logged)
    }

    /// The name of the store that has the log of a logged graph, declared or not.
    pub(super) fn store_of_the_log(&self) -> Option<&str> {
        let graph = self.definition.graph.as_ref();
        let graph = graph.filter(|graph| graph.kind == GraphKind::Logged)?;
        graph.state_store.as_deref()
    }

    /// Checks `graph`, and refuses each `stateStore` of a component and of `defaults` in a
    /// logged graph.
    pub(super) fn graph(&mut self) {
        let definition = self.definition;
        self.issues.extend(definition.graph.iter().flat_map(faults));
        if !self.is_logged() {
            return;
        }
        let defaults = definition.defaults.as_ref();
        if defaults.is_some_and(|defaults| defaults.state_store.is_some()) {
            let location = Location::root().key("defaults").key("stateStore");
            self.issue(&location, ONE_STORE);
        }
        for (section, name, entry) in definition.components() {
            if entry.state_store.is_some() {
                let location = Location::root().key(section.key()).key(name);
                self.issue(&location.key("stateStore"), ONE_STORE);
            }
        }
    }
}
