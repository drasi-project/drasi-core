// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The diff of two desired states: hand-written scenarios with their exact
//! expected operations (`scenarios`), the algebraic properties of the diff
//! over every pair of states (`properties`), and the records a state is
//! split into (`records`).
//!
//! A scenario compiles one definition, then a second against the first's
//! state as an apply does (7.2), stores both and diffs them. Every scenario
//! also checks the laws of the change: applying it gives the second state,
//! the diff of the reverse direction is its inverse, and two computations
//! are byte-identical.

use std::collections::{BTreeMap, BTreeSet};

use drasi_contracts::configuration_change::{ChangeRecord, ConfigurationOperation, RecordKey};
use serde_json::Value;

use super::{apply_change, diff};
use crate::definition::fixtures::{factories, providers, INSTANCE};
use crate::definition::{compile, CompileContext, GraphDefinition, GraphDefinitionExt};
use crate::graph::{ComponentId, PortId, ResourceId};
use crate::management::DesiredInstance;

mod properties;
mod records;
mod scenarios;

/// What a definition compiles with: parameter values and the application
/// components the program supplies.
#[derive(Default, Clone)]
pub(super) struct Run {
    pub(super) parameters: BTreeMap<String, Value>,
    pub(super) applications: BTreeSet<String>,
}

impl Run {
    pub(super) fn parameter(mut self, name: &str, value: Value) -> Self {
        self.parameters.insert(name.to_owned(), value);
        self
    }

    pub(super) fn application(mut self, name: &str) -> Self {
        self.applications.insert(name.to_owned());
        self
    }
}

/// `text` compiled against `current` (an apply) or alone (a seed), in the
/// form the configuration store keeps.
#[track_caller]
pub(super) fn compile_in(
    text: &str,
    current: Option<&DesiredInstance>,
    run: &Run,
) -> DesiredInstance {
    let definition = GraphDefinition::from_yaml(text).unwrap_or_else(|error| panic!("{error}"));
    let factories = factories();
    let providers = providers();
    let host = crate::definition::HostFacts::new()
        .with_application_components(run.applications.iter().cloned());
    let mut context = CompileContext::new(&factories, INSTANCE)
        .with_provider_registry(&providers)
        .with_parameters(&run.parameters)
        .with_host_facts(&host);
    if let Some(current) = current {
        context = context.with_current(current);
    }
    compile(&definition, &context)
        .unwrap_or_else(|error| panic!("{error}"))
        .normalized()
        .unwrap_or_else(|error| panic!("{error}"))
}

#[track_caller]
pub(super) fn seed(text: &str) -> DesiredInstance {
    compile_in(text, None, &Run::default())
}

#[track_caller]
pub(super) fn apply(current: &DesiredInstance, text: &str) -> DesiredInstance {
    compile_in(text, Some(current), &Run::default())
}

#[track_caller]
pub(super) fn id(desired: &DesiredInstance, name: &str) -> ComponentId {
    desired
        .topology
        .components
        .iter()
        .find(|component| component.name.as_str() == name)
        .unwrap_or_else(|| panic!("no component `{name}`"))
        .descriptor
        .id()
        .clone()
}

#[track_caller]
pub(super) fn component(desired: &DesiredInstance, name: &str) -> RecordKey {
    RecordKey::Component(id(desired, name))
}

/// The key of the connection from `producer.output` to `subscriber.input`.
#[track_caller]
pub(super) fn connection(
    desired: &DesiredInstance,
    producer: &str,
    output: &str,
    subscriber: &str,
    input: &str,
) -> RecordKey {
    RecordKey::Connection(drasi_contracts::configuration_change::ConnectionKey {
        subscriber: id(desired, subscriber),
        input_port: PortId::try_new(input).unwrap(),
        producer: id(desired, producer),
        output_port: PortId::try_new(output).unwrap(),
    })
}

pub(super) fn resource(name: &str) -> RecordKey {
    RecordKey::Resource(ResourceId::try_new(name).unwrap())
}

/// The key of the entry generated for a component: `<kind>/<its ID>`.
#[track_caller]
pub(super) fn generated(desired: &DesiredInstance, kind: &str, name: &str) -> RecordKey {
    resource(&format!("{kind}/{}", id(desired, name)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Op {
    Added,
    Updated,
    Deleted,
}

/// One expected operation. For an update, `fields` is every leaf of the
/// record that differs, with its value before and after (`null` where it is
/// absent); for an addition or deletion, values the record has.
pub(super) struct Expected {
    op: Op,
    key: RecordKey,
    fields: Vec<(String, Value, Value)>,
}

pub(super) fn added(key: RecordKey) -> Expected {
    Expected {
        op: Op::Added,
        key,
        fields: Vec::new(),
    }
}

pub(super) fn deleted(key: RecordKey) -> Expected {
    Expected {
        op: Op::Deleted,
        key,
        fields: Vec::new(),
    }
}

pub(super) fn updated(key: RecordKey) -> Expected {
    Expected {
        op: Op::Updated,
        key,
        fields: Vec::new(),
    }
}

impl Expected {
    /// For an update: the leaf at `path` changes from `before` to `after`.
    pub(super) fn field(mut self, path: &str, before: Value, after: Value) -> Self {
        assert_eq!(self.op, Op::Updated, "a changed field belongs to an update");
        self.fields.push((path.to_owned(), before, after));
        self
    }

    /// For an addition or deletion: the record has `value` at `path`.
    pub(super) fn with(mut self, path: &str, value: Value) -> Self {
        assert_ne!(self.op, Op::Updated, "use `field` for an update");
        self.fields.push((path.to_owned(), value, Value::Null));
        self
    }
}

/// Every leaf at which `before` and `after` differ, by JSON pointer. Arrays
/// of one length are compared item by item; otherwise the whole array is
/// one leaf.
pub(super) fn leaves(before: &Value, after: &Value) -> Vec<(String, Value, Value)> {
    let mut found = Vec::new();
    walk(before, after, String::new(), &mut found);
    found
}

fn walk(before: &Value, after: &Value, path: String, found: &mut Vec<(String, Value, Value)>) {
    match (before, after) {
        (Value::Object(left), Value::Object(right)) => {
            let keys: BTreeSet<&String> = left.keys().chain(right.keys()).collect();
            for key in keys {
                walk(
                    left.get(key).unwrap_or(&Value::Null),
                    right.get(key).unwrap_or(&Value::Null),
                    format!("{path}/{}", key.replace('~', "~0").replace('/', "~1")),
                    found,
                );
            }
        }
        (Value::Array(left), Value::Array(right)) if left.len() == right.len() => {
            for (index, (left, right)) in left.iter().zip(right).enumerate() {
                walk(left, right, format!("{path}/{index}"), found);
            }
        }
        _ if before != after => found.push((path, before.clone(), after.clone())),
        _ => {}
    }
}

fn json(record: &ChangeRecord) -> Value {
    serde_json::to_value(record).unwrap()
}

/// The component names of the states by ID, to make a failure readable.
fn names(states: &[&DesiredInstance]) -> Vec<(String, String)> {
    states
        .iter()
        .flat_map(|state| &state.topology.components)
        .map(|component| {
            (
                component.descriptor.id().to_string(),
                component.name.to_string(),
            )
        })
        .collect()
}

fn readable(text: String, names: &[(String, String)]) -> String {
    names.iter().fold(text, |text, (id, name)| {
        text.replace(id, &format!("<{name}>"))
    })
}

/// Every operation with what it changes, for a failure message.
pub(super) fn describe(
    operations: &[ConfigurationOperation],
    states: &[&DesiredInstance],
) -> String {
    let mut lines = Vec::new();
    for operation in operations {
        match operation {
            ConfigurationOperation::Added { record } => {
                lines.push(format!("added {}", operation.key()));
                lines.push(format!("    {}", json(record)));
            }
            ConfigurationOperation::Updated { before, after, .. } => {
                lines.push(format!("updated {}", operation.key()));
                for (path, before, after) in leaves(&json(before), &json(after)) {
                    lines.push(format!("    {path}: {before} -> {after}"));
                }
            }
            ConfigurationOperation::Deleted { before } => {
                lines.push(format!("deleted {}", operation.key()));
                lines.push(format!("    {}", json(before)));
            }
        }
    }
    readable(lines.join("\n"), &names(states))
}

/// Asserts that `diff(before, after)` is exactly `expected`, in the order of
/// their keys, and that the change obeys its laws ([`check_laws`]).
#[track_caller]
pub(super) fn assert_change(
    before: &DesiredInstance,
    after: &DesiredInstance,
    mut expected: Vec<Expected>,
) -> Vec<ConfigurationOperation> {
    let operations = diff(before, after).unwrap();
    let names = names(&[before, after]);
    // The order of the operations is the order of their keys (7.4); the
    // scenarios list them in reading order.
    assert!(
        operations
            .windows(2)
            .all(|pair| pair[0].key() < pair[1].key()),
        "the operations are not in the order of their keys"
    );
    expected.sort_by(|left, right| left.key.cmp(&right.key));
    let actual: Vec<(Op, RecordKey)> = operations
        .iter()
        .map(|operation| {
            let op = match operation {
                ConfigurationOperation::Added { .. } => Op::Added,
                ConfigurationOperation::Updated { .. } => Op::Updated,
                ConfigurationOperation::Deleted { .. } => Op::Deleted,
            };
            (op, operation.key())
        })
        .collect();
    let wanted: Vec<(Op, RecordKey)> = expected
        .iter()
        .map(|expected| (expected.op, expected.key.clone()))
        .collect();
    assert!(
        actual == wanted,
        "the operations differ.\nexpected:\n{}\nactual:\n{}",
        readable(
            wanted
                .iter()
                .map(|(op, key)| format!("{op:?} {key}"))
                .collect::<Vec<_>>()
                .join("\n"),
            &names
        ),
        describe(&operations, &[before, after])
    );
    for (operation, expected) in operations.iter().zip(&expected) {
        match operation {
            ConfigurationOperation::Updated {
                before: old,
                after: new,
                plan,
            } => {
                assert_eq!(plan, &None, "a diff attaches no plan");
                // The fingerprints follow the rest of the record (7.3);
                // `fingerprints_follow_the_component_entry` covers them.
                let mut actual: Vec<_> = leaves(&json(old), &json(new))
                    .into_iter()
                    .filter(|(path, _, _)| !path.starts_with("/fingerprints/"))
                    .collect();
                actual.sort_by(|left, right| left.0.cmp(&right.0));
                let mut wanted = expected.fields.clone();
                wanted.sort_by(|left, right| left.0.cmp(&right.0));
                assert!(
                    actual == wanted,
                    "{} changes other fields.\nexpected:\n{}\nactual:\n{}",
                    readable(operation.key().to_string(), &names),
                    readable(format!("{wanted:#?}"), &names),
                    readable(format!("{actual:#?}"), &names),
                );
            }
            ConfigurationOperation::Added { record: image }
            | ConfigurationOperation::Deleted { before: image } => {
                let image = json(image);
                for (path, value, _) in &expected.fields {
                    assert_eq!(
                        image.pointer(path),
                        Some(value),
                        "{} at {path}: {}",
                        readable(operation.key().to_string(), &names),
                        readable(image.to_string(), &names)
                    );
                }
            }
        }
    }
    check_laws(before, after, &operations);
    operations
}

/// The laws of one change from `before` to `after`:
///
/// - applying it to `before` gives `after` exactly;
/// - the diff of the reverse direction is its inverse, and applying that
///   to `after` gives `before`;
/// - a second computation serializes to the same bytes.
#[track_caller]
pub(super) fn check_laws(
    before: &DesiredInstance,
    after: &DesiredInstance,
    operations: &[ConfigurationOperation],
) {
    let applied = apply_change(before, operations).unwrap();
    assert!(
        &applied == after,
        "applying the change does not give the second state:\n{}",
        describe(&diff(after, &applied).unwrap(), &[before, after])
    );
    let reverse = diff(after, before).unwrap();
    let inverse: Vec<_> = operations
        .iter()
        .map(ConfigurationOperation::inverse)
        .collect();
    assert_eq!(reverse, inverse, "the reverse diff is not the inverse");
    assert_eq!(&apply_change(after, &reverse).unwrap(), before);
    let again = diff(before, after).unwrap();
    assert_eq!(
        serde_json::to_vec(&again).unwrap(),
        serde_json::to_vec(operations).unwrap(),
        "two computations differ"
    );
}
