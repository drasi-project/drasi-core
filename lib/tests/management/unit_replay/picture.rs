// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What is compared.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Value};

use super::runs::{Stretch, NAMES};

/// What a host can read at rest, and what it was answered: by the name of the thing.
pub(super) type Picture = BTreeMap<&'static str, Value>;

pub(super) fn by_name<T: Into<Value>>(
    of: impl IntoIterator<Item = (&'static str, T)>,
) -> BTreeMap<&'static str, Value> {
    of.into_iter()
        .map(|(name, value)| (name, value.into()))
        .collect()
}

/// The picture that the model has at the end of the stretch.
pub(super) fn of_the_model(stretch: &Stretch<'_>) -> Picture {
    let (state, first) = (stretch.after(), stretch.first());
    let named = || NAMES.into_iter().zip(&state.nodes);
    let mut picture = Picture::from([
        ("life", json!(state.life)),
        ("the settings of the objects", json!(stretch.objects())),
        ("told to erase their data", json!(stretch.removed()[0])),
        ("failures that no call had", json!([])),
    ]);
    if first.action != "init" {
        picture.insert("the answer", json!(first.outcome));
    }
    if stretch.asks_for_nothing() {
        picture.insert("the calls of the request", json!([]));
    }
    if first.action == "start" && !stretch.is_interrupted() {
        let meanwhile = stretch.failed_meanwhile();
        let failed = stretch.seen.failed.iter();
        let failed = failed.filter(|c| !meanwhile.contains(c));
        let failed: Vec<_> = failed.map(|c| NAMES[*c]).collect();
        picture.insert("did not start", json!(sorted(failed)));
    }
    if stretch.ends_a_change() {
        let mut steps = stretch.steps.iter();
        let end = match steps.find(|step| step.outcome == "PutBack") {
            None => json!(["Applied", state.revision]),
            Some(step) => {
                let why = step.picks.c.map_or(&step.action[..], |c| NAMES[c]);
                json!(["PutBack", state.revision, why])
            }
        };
        picture.insert("the end of the change", end);
    }
    if state.life == "ShutDown" {
        return picture;
    }
    let config = NAMES.into_iter().zip(state.config.iter().copied());
    let config = json!(by_name(config.filter(|(_, setting)| *setting != 0)));
    let in_graph = || named().filter(|(_, node)| node.state != "NotInGraph");
    let updates = state.nodes.iter().enumerate();
    // An update of a change that is open is no update of its own yet, and one of a component that
    // leaves is none any more.
    let updates = updates.filter(|(c, node)| !node.update.is_empty() && !state.is_changing(*c));
    let updates = updates.filter(|(_, node)| !node.leaving);
    let updates: Vec<_> = updates.map(|(c, _)| NAMES[c]).collect();
    let problems = stretch.seen.needs_fixing.iter();
    let problems = problems.map(|it| (NAMES[it.component].to_owned(), it.problem.clone()));
    let journal = state.journal.iter();
    let journal = journal.map(|it| json!([it.revision, it.request, it.mode, it.reverses]));
    let is_open = !state.change.phase.is_empty();
    let states = in_graph().map(|(name, node)| {
        // The model has no state for a removal that goes on.
        let is_kept = node.failure == "Removal";
        let state = if is_kept { "Disposing" } else { &node.state };
        (name, state.to_owned())
    });
    let failures = in_graph().map(|(name, node)| (name, node.failure.clone()));
    picture.extend([
        ("the entries", config.clone()),
        ("the export", config),
        ("the revision", json!(state.revision)),
        (
            "the applied revision",
            json!((!is_open).then_some(state.revision)),
        ),
        ("the journal", journal.collect()),
        ("the states", json!(by_name(states))),
        ("the failures", json!(by_name(failures))),
        ("the updates that are not complete", json!(sorted(updates))),
        ("what needs fixing", json!(sorted(problems.collect()))),
        ("the change status", json!(stretch.seen.graph_status)),
        (
            "where the configuration is",
            json!(if state.keeping { "Kept" } else { "Memory" }),
        ),
    ]);
    picture
}

pub(super) fn sorted<T: Ord>(mut list: Vec<T>) -> Vec<T> {
    list.sort_unstable();
    list
}

/// Each thing that differs, with both values.
pub(super) fn differences(model: &Picture, code: &Picture) -> Vec<String> {
    let names: BTreeSet<_> = model.keys().chain(code.keys()).collect();
    let differ = names
        .into_iter()
        .filter(|name| model.get(*name) != code.get(*name));
    let text = |value: Option<&Value>| value.map_or("nothing".to_owned(), Value::to_string);
    differ
        .map(|name| {
            let (model, code) = (text(model.get(name)), text(code.get(name)));
            format!("{name}: the model says {model}, DrasiLib {code}")
        })
        .collect()
}
