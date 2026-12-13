// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The oracle: what each recorder of a [`Spec`] receives, computed by
//! simulating the graph from the sources' script, independently of the
//! components' code. A test drives the model exactly as it drives the
//! instance (steps, and the effect of each configuration change as the
//! specification defines it) and compares what every recorder received.

use std::collections::BTreeMap;

use drasi_test_components::control::{Operation, Received};
use drasi_test_components::script::{self, Rows, ScriptSettings, Step};
use serde_json::{json, Value};

use crate::spec::{Spec, Store};

pub type Properties = BTreeMap<String, Value>;

/// One change as a recorder receives it.
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub operation: Operation,
    pub element: String,
    pub labels: Vec<String>,
    pub after: Option<Properties>,
}

impl From<&Received> for Change {
    fn from(received: &Received) -> Self {
        Self {
            operation: received.operation,
            element: received.element.clone(),
            labels: received.labels.clone(),
            after: received.after.clone(),
        }
    }
}

impl std::fmt::Display for Change {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{:?} {} {:?} {}",
            self.operation,
            self.element,
            self.labels,
            self.after
                .as_ref()
                .map(|after| serde_json::to_string(after).unwrap_or_default())
                .unwrap_or_default()
        )
    }
}

/// An element as a subscriber holds it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Image {
    pub labels: Vec<String>,
    pub properties: BTreeMap<String, String>,
}

/// The elements `changes` leave, by ID.
pub fn fold<'a>(changes: impl IntoIterator<Item = &'a Change>) -> BTreeMap<String, Image> {
    let mut state = BTreeMap::new();
    for change in changes {
        match &change.after {
            Some(after) => {
                state.insert(
                    change.element.clone(),
                    Image {
                        labels: change.labels.clone(),
                        properties: after
                            .iter()
                            .map(|(name, value)| (name.clone(), value.to_string()))
                            .collect(),
                    },
                );
            }
            None => {
                state.remove(&change.element);
            }
        }
    }
    state
}

#[derive(Debug, Clone, Default)]
struct SourceState {
    position: u64,
    rows: Rows,
    /// Every change the source emitted, in order.
    history: Vec<Change>,
}

#[derive(Debug, Clone, Default)]
struct TotalState {
    /// Each input element's group and scaled value.
    members: BTreeMap<String, (String, i64)>,
    /// Each group's total and count.
    groups: BTreeMap<String, (i64, u64)>,
}

/// The simulated graph.
#[derive(Debug, Clone)]
pub struct Model {
    pub spec: Spec,
    sources: BTreeMap<String, SourceState>,
    totals: BTreeMap<String, TotalState>,
    /// What each recorder is expected to have received since its mark.
    expected: BTreeMap<String, Vec<Change>>,
    /// The elements each recorder is expected to hold, from the start.
    held: BTreeMap<String, BTreeMap<String, Image>>,
}

fn row_change(operation: Operation, label: &str, key: u32, row: Option<&script::Row>) -> Change {
    Change {
        operation,
        element: script::element_id(key),
        labels: vec![label.to_owned()],
        after: row.map(|row| {
            BTreeMap::from([
                ("key".to_owned(), json!(script::element_id(key))),
                ("group".to_owned(), json!(row.group)),
                ("value".to_owned(), json!(row.value)),
            ])
        }),
    }
}

impl Model {
    /// A model of `spec` freshly seeded: nothing emitted.
    pub fn new(spec: &Spec) -> Self {
        let mut model = Self {
            spec: spec.clone(),
            sources: BTreeMap::new(),
            totals: BTreeMap::new(),
            expected: BTreeMap::new(),
            held: BTreeMap::new(),
        };
        for name in spec.sources.keys() {
            model.sources.insert(name.clone(), SourceState::default());
        }
        for name in spec.totals.keys() {
            model.totals.insert(name.clone(), TotalState::default());
        }
        for name in spec.recorders.keys() {
            model.expected.insert(name.clone(), Vec::new());
            model.held.insert(name.clone(), BTreeMap::new());
        }
        model
    }

    fn settings(&self, source: &str) -> ScriptSettings {
        let source = &self.spec.sources[source];
        ScriptSettings {
            seed: source.seed,
            keys: source.keys,
            groups: source.groups,
        }
    }

    pub fn position(&self, source: &str) -> u64 {
        self.sources[source].position
    }

    /// The source emits `steps` more steps.
    pub fn emit(&mut self, source: &str, steps: u64) {
        for _ in 0..steps {
            let settings = self.settings(source);
            let label = self.spec.sources[source].label.clone();
            let state = self.sources.get_mut(source).expect("a modelled source");
            let position = state.position + 1;
            let step = script::step(&settings, position, &state.rows);
            let change = match &step {
                Step::Insert { key, row } => row_change(Operation::Insert, &label, *key, Some(row)),
                Step::Update { key, row } => row_change(Operation::Update, &label, *key, Some(row)),
                Step::Delete { key } => row_change(Operation::Delete, &label, *key, None),
            };
            script::apply(&mut state.rows, &step);
            state.position = position;
            state.history.push(change.clone());
            self.deliver(source, &change);
        }
    }

    fn deliver(&mut self, producer: &str, change: &Change) {
        for reader in self.spec.subscribers_of(producer) {
            if self.spec.views.contains_key(&reader) {
                continue;
            }
            if self.spec.totals.contains_key(&reader) {
                for output in self.total_input(&reader, change) {
                    self.deliver(&reader, &output);
                }
            } else if let Some(filter) = self.spec.filters.get(&reader) {
                let Some(key) = script::key_of(&change.element) else {
                    continue;
                };
                if key % filter.modulus != filter.remainder {
                    continue;
                }
                let mut mapped = change.clone();
                mapped.labels = vec![filter.label.clone()];
                if let Some(after) = &mut mapped.after {
                    if let Some(value) = after.get("value").and_then(Value::as_i64) {
                        after.insert("value".into(), json!(value.saturating_mul(filter.scale)));
                    }
                }
                self.deliver(&reader, &mapped);
            } else {
                self.receive(&reader, change.clone());
            }
        }
    }

    fn receive(&mut self, recorder: &str, change: Change) {
        let held = self.held.entry(recorder.to_owned()).or_default();
        held.extend(fold([&change]));
        if change.after.is_none() {
            held.remove(&change.element);
        }
        self.expected
            .entry(recorder.to_owned())
            .or_default()
            .push(change);
    }

    /// Applies one input change to the total `name`; returns its outputs.
    fn total_input(&mut self, name: &str, change: &Change) -> Vec<Change> {
        let spec = self.spec.totals[name].clone();
        let contribution = change.after.as_ref().and_then(|after| {
            let group = match after.get(&spec.group_by)? {
                Value::String(group) => group.clone(),
                Value::Number(number) if number.is_i64() => number.to_string(),
                _ => return None,
            };
            let value = after.get(&spec.sum)?.as_i64()?;
            Some((group, value.saturating_mul(spec.scale)))
        });
        let state = self.totals.entry(name.to_owned()).or_default();
        let previous = match contribution.clone() {
            Some(contribution) => state.members.insert(change.element.clone(), contribution),
            None => state.members.remove(&change.element),
        };
        let mut touched: Vec<String> = Vec::new();
        let mut before: BTreeMap<String, Option<(i64, u64)>> = BTreeMap::new();
        for (group, value, sign) in previous
            .into_iter()
            .map(|(group, value)| (group, value, -1))
            .chain(contribution.map(|(group, value)| (group, value, 1)))
        {
            if !before.contains_key(&group) {
                before.insert(group.clone(), state.groups.get(&group).copied());
                touched.push(group.clone());
            }
            let entry = state.groups.entry(group).or_insert((0, 0));
            entry.0 = entry.0.saturating_add(value.saturating_mul(sign));
            entry.1 = if sign > 0 { entry.1 + 1 } else { entry.1 - 1 };
        }
        let mut outputs = Vec::new();
        for group in touched {
            let after = state.groups.get(&group).copied().unwrap_or((0, 0));
            let previous = before[&group];
            if after.1 == 0 {
                state.groups.remove(&group);
                if previous.is_some() {
                    outputs.push(total_change(&spec.label, Operation::Delete, &group, None));
                }
                continue;
            }
            match previous {
                None => outputs.push(total_change(
                    &spec.label,
                    Operation::Insert,
                    &group,
                    Some(after),
                )),
                Some(previous) if previous != after => outputs.push(total_change(
                    &spec.label,
                    Operation::Update,
                    &group,
                    Some(after),
                )),
                Some(_) => {}
            }
        }
        outputs
    }

    /// The changes that give a new subscriber of `producer` its starting state:
    /// a source's rows (from its provider, or its journal's history with a
    /// durable store), a total's groups. A map-filter supplies none.
    pub fn starting_state(&self, producer: &str) -> Vec<Change> {
        if let Some(source) = self.sources.get(producer) {
            if self.spec.store == Store::Durable {
                return source.history.clone();
            }
            let label = &self.spec.sources[producer].label;
            return source
                .rows
                .iter()
                .map(|(key, row)| row_change(Operation::Insert, label, *key, Some(row)))
                .collect();
        }
        if let Some(total) = self.totals.get(producer) {
            let label = &self.spec.totals[producer].label;
            return total
                .groups
                .iter()
                .map(|(group, totals)| total_change(label, Operation::Insert, group, Some(*totals)))
                .collect();
        }
        Vec::new()
    }

    /// The current contents of `producer`, which a results view of it
    /// holds: a source's rows, a total's groups.
    pub fn contents(&self, producer: &str) -> BTreeMap<String, Image> {
        fold(&self.starting_state(producer))
    }

    /// The total `name` (already in the spec) starts from its input's
    /// starting state, or empty with `empty`.
    pub fn start_total(&mut self, name: &str, empty: bool) {
        self.totals.insert(name.to_owned(), TotalState::default());
        if empty {
            return;
        }
        let input = self.spec.totals[name].input.clone();
        for change in self.starting_state(&input) {
            self.total_input(name, &change);
        }
    }

    /// The groups the total `name` holds, as elements.
    pub fn total_state(&self, name: &str) -> BTreeMap<String, Image> {
        let label = &self.spec.totals[name].label;
        fold(
            &self.totals[name]
                .groups
                .iter()
                .map(|(group, totals)| total_change(label, Operation::Insert, group, Some(*totals)))
                .collect::<Vec<_>>(),
        )
    }

    /// Whether a new subscriber of `producer` reads its journal from its start:
    /// `producer` is a source on a durable store.
    pub fn journaled(&self, producer: &str) -> bool {
        self.spec.store == Store::Durable && self.sources.contains_key(producer)
    }

    /// The recorder `name` (already in the spec) is added beside a producer
    /// that already ran: a subscriber of a durable source's journal reads it
    /// from its start; a recorder has no other starting state.
    pub fn attach_recorder(&mut self, name: &str) {
        self.start_recorder(name);
        let input = self.spec.recorders[name].input.clone();
        if self.journaled(&input) {
            for change in self.sources[&input].history.clone() {
                self.receive(name, change);
            }
        }
    }

    /// The total `name` (already in the spec) is added beside a source that
    /// already ran, with its subscribers: a subscriber of a durable source's journal
    /// reads it from its start, so the total's subscribers receive each output
    /// it makes on the way; otherwise it starts from the source's starting
    /// state and its subscribers receive nothing for it.
    pub fn attach_total(&mut self, name: &str) {
        let input = self.spec.totals[name].input.clone();
        if !self.journaled(&input) {
            self.start_total(name, false);
            return;
        }
        self.start_total(name, true);
        for change in self.sources[&input].history.clone() {
            for output in self.total_input(name, &change) {
                self.deliver(name, &output);
            }
        }
    }

    /// The recorder `name` starts afresh (a new component): it holds
    /// nothing, and expects nothing yet.
    pub fn start_recorder(&mut self, name: &str) {
        self.expected.insert(name.to_owned(), Vec::new());
        self.held.insert(name.to_owned(), BTreeMap::new());
    }

    /// What the recorder `name` is expected to have received since its mark.
    pub fn expected(&self, name: &str) -> &[Change] {
        &self.expected[name]
    }

    /// The elements the recorder `name` is expected to hold.
    pub fn held(&self, name: &str) -> &BTreeMap<String, Image> {
        &self.held[name]
    }

    /// Replaces what the recorder `name` is expected to hold (after a change
    /// whose exact stream the specification leaves open) and clears what it
    /// is expected to receive.
    pub fn mark(&mut self, name: &str, held: BTreeMap<String, Image>) {
        self.held.insert(name.to_owned(), held);
        self.expected.insert(name.to_owned(), Vec::new());
    }

    /// Renames component `from` to `to` in the model, keeping its state.
    pub fn rename(&mut self, from: &str, to: &str) {
        if let Some(state) = self.sources.remove(from) {
            self.sources.insert(to.to_owned(), state);
        }
        if let Some(state) = self.totals.remove(from) {
            self.totals.insert(to.to_owned(), state);
        }
        if let Some(expected) = self.expected.remove(from) {
            self.expected.insert(to.to_owned(), expected);
        }
        if let Some(held) = self.held.remove(from) {
            self.held.insert(to.to_owned(), held);
        }
    }

    /// Forgets component `name`.
    pub fn remove(&mut self, name: &str) {
        self.sources.remove(name);
        self.totals.remove(name);
        self.expected.remove(name);
        self.held.remove(name);
    }

    /// A new source `name` (already in the spec) with nothing emitted.
    pub fn start_source(&mut self, name: &str) {
        self.sources.insert(name.to_owned(), SourceState::default());
    }
}

fn total_change(
    label: &str,
    operation: Operation,
    group: &str,
    totals: Option<(i64, u64)>,
) -> Change {
    Change {
        operation,
        element: group.to_owned(),
        labels: vec![label.to_owned()],
        after: totals.map(|(total, count)| {
            BTreeMap::from([
                ("group".to_owned(), json!(group)),
                ("total".to_owned(), json!(total)),
                ("count".to_owned(), json!(count)),
            ])
        }),
    }
}
