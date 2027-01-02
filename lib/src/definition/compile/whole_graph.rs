// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The one choice for the whole graph, `graph`: a memory graph or a logged graph (M1, L1).
//! What it says is checked here, and so is what a logged graph refuses of a component: a
//! store of its own, a process of its own, and an object that the program built (L5). The
//! store that `graph` names may be absent, as any part may (T2).
//!
//! An instance keeps the choice of its first configuration, and a logged graph the entry of
//! its store (T4).

use drasi_contracts::definition::{GraphDefinition, GraphEntry, GraphKind, ResourceRole};

use super::super::error::Location;
use super::super::{DefinitionError, DefinitionIssue};
use super::Compiler;
use crate::application::supplied::is_version_of_supplied;
use crate::management::DesiredInstance;

const LOGGED_NEEDS_A_STORE: &str = "a logged graph needs `stateStore`: the name of the state \
                                    store that has the log and the data of every component";
const NO_STORE_IN_MEMORY: &str = "a memory graph stores none of the data that flows, so it has \
                                  no store: take `stateStore` out. A component that keeps its \
                                  state in a store names it itself";
const NO_STEPS_IN_MEMORY: &str = "a memory graph stores none of the data that flows, so it is \
                                  not ahead of a store: take `stepsBehind` out";
const ONE_STORE: &str = "take it out: every component of a logged graph keeps its data in the \
                         store that `graph` names";
const ONE_PROCESS: &str = "take it out: a logged graph runs in one process, which writes \
                           everything that happens in it to the one log";
const NO_OBJECT: &str = "a logged graph takes no object that the program built: after a crash \
                         DrasiLib builds every component again, and it cannot build this one. \
                         Hand over a function of the program (`on_change`, \
                         `with_component_fn`), or write the kind of a registered type";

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

/// Whether this is the choice of a logged graph.
pub(crate) fn is_logged(graph: Option<&GraphEntry>) -> bool {
    graph.is_some_and(|graph| graph.kind == GraphKind::Logged)
}

/// The objects of the program in the definition of a logged graph (L5). Every component with
/// one comes through a definition: of a builder, and of a request.
fn objects(definition: &GraphDefinition) -> impl Iterator<Item = DefinitionIssue> + '_ {
    let components = definition.components().filter(|(_, _, entry)| {
        let version = entry.version.as_deref();
        version.is_some_and(is_version_of_supplied)
    });
    components.map(|(section, name, _)| {
        let location = Location::root().key(section.key()).key(name);
        DefinitionIssue::new(location.as_str(), NO_OBJECT)
    })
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

/// The choice as a definition writes it.
fn written(graph: Option<&GraphEntry>) -> String {
    let GraphEntry {
        kind,
        state_store,
        steps_behind,
    } = choice(graph);
    let store = state_store.map(|store| format!(", stateStore: {store}"));
    let steps = steps_behind.map(|steps| format!(", stepsBehind: {steps}"));
    format!(
        "{{ {}{}{} }}",
        kind_written(kind),
        store.unwrap_or_default(),
        steps.unwrap_or_default()
    )
}

fn kind_written(kind: GraphKind) -> &'static str {
    match kind {
        GraphKind::Memory => "kind: memory",
        GraphKind::Logged => "kind: logged",
    }
}

/// Why an instance that has `stored` does not take `proposed`; nothing when both say the same
/// choice. A definition that says nothing proposes a memory graph.
pub(super) fn not_as_stored(
    proposed: Option<&GraphEntry>,
    stored: Option<&GraphEntry>,
) -> Vec<DefinitionIssue> {
    if choice(proposed) == choice(stored) {
        return Vec::new();
    }
    let faults: Vec<_> = proposed.into_iter().flat_map(faults).collect();
    if !faults.is_empty() {
        return faults;
    }
    let message = format!(
        "an instance keeps the `graph` of its first configuration, and this is another one: \
         write `graph: {}`, or build a new instance",
        written(stored)
    );
    vec![DefinitionIssue::new("graph", message)]
}

/// Why the instance that has `current` does not take `proposed`, for what both say of the
/// whole graph: another choice, and a logged graph without the entry of its store, which has
/// the log (T4).
pub(crate) fn another_graph(
    proposed: &DesiredInstance,
    current: &DesiredInstance,
) -> Vec<DefinitionIssue> {
    let (graph, stored) = (proposed.graph.as_ref(), current.graph.as_ref());
    let issues = not_as_stored(graph, stored);
    let store = stored.filter(|_| is_logged(stored) && issues.is_empty());
    let Some(store) = store.and_then(|graph| graph.state_store.as_deref()) else {
        return issues;
    };
    let declares = |desired: &DesiredInstance| {
        let mut providers = desired.providers.iter();
        providers.any(|it| it.role == ResourceRole::StateStore && it.name == store)
    };
    if declares(proposed) || !declares(current) {
        return issues;
    }
    let location = Location::root().key("stateStores").key(store);
    let message = format!(
        "the store `{store}` has the log of the graph and the data of every component, so its \
         entry stays: write it as the instance has it"
    );
    vec![DefinitionIssue::new(location.as_str(), message)]
}

/// Checks the definition of a builder whose instance has the configuration `kept` already. The
/// rest of it is not used then, but no host gets another graph than the one it asks for, and
/// none loses an object without a word.
///
/// # Errors
///
/// Returns another kind of graph than the one that is kept, and each object in a logged graph.
pub(crate) fn fits_what_is_kept(
    definition: &GraphDefinition,
    kept: &DesiredInstance,
) -> Result<(), DefinitionError> {
    let mut issues = Vec::new();
    let graph = definition.graph.as_ref();
    let kept = choice(kept.graph.as_ref()).kind;
    if let Some(asked) = graph.map(|graph| graph.kind).filter(|asked| *asked != kept) {
        let (asked, kept) = (kind_written(asked), kind_written(kept));
        issues.push(DefinitionIssue::new(
            "graph.kind",
            format!(
                "the program asks for `{asked}`, and the instance has a configuration with \
                 `{kept}`, which it keeps: write `{kept}`, or build a new instance with another \
                 ID or another configuration store"
            ),
        ));
    }
    if is_logged(graph) {
        issues.extend(objects(definition));
    }
    if issues.is_empty() {
        Ok(())
    } else {
        Err(DefinitionError { issues })
    }
}

impl Compiler<'_, '_> {
    /// Whether the definition is that of a logged graph.
    pub(super) fn is_logged(&self) -> bool {
        is_logged(self.definition.graph.as_ref())
    }

    /// The name of the store that has the log of a logged graph, declared or not.
    pub(super) fn store_of_the_log(&self) -> Option<&str> {
        let graph = self.definition.graph.as_ref();
        graph.filter(|_| is_logged(graph))?.state_store.as_deref()
    }

    /// Checks `graph`, and refuses in a logged graph each object of the program, each
    /// `stateStore` of a component and of `defaults`, and each `isolation` of a component.
    pub(super) fn graph(&mut self) {
        let definition = self.definition;
        self.issues.extend(definition.graph.iter().flat_map(faults));
        if !self.is_logged() {
            return;
        }
        self.issues.extend(objects(definition));
        let defaults = definition.defaults.as_ref();
        if defaults.is_some_and(|defaults| defaults.state_store.is_some()) {
            let location = Location::root().key("defaults").key("stateStore");
            self.issue(&location, ONE_STORE);
        }
        for (section, name, entry) in definition.components() {
            let location = Location::root().key(section.key()).key(name);
            if entry.state_store.is_some() {
                self.issue(&location.key("stateStore"), ONE_STORE);
            }
            if entry.isolation.is_some() {
                self.issue(&location.key("isolation"), ONE_PROCESS);
            }
        }
    }
}
