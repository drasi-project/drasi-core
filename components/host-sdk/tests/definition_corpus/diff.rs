// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The configuration change (7.3) over the corpus.
//!
//! - Round trip: compiling a document's export against the state the
//!   document seeds is an empty change (the diff side of law 4).
//! - Pairs: every pair of tier 2 states obeys the laws of a change: the
//!   diff of a state with itself is empty, applying `diff(a, b)` to `a`
//!   gives `b`, `diff(b, a)` is its inverse, a second computation is
//!   byte-identical, and changes compose.
//! - Mutations: single-edit variants of every tier 2 document, each
//!   compiled against the document's state as an apply would; the change
//!   touches exactly the records its edit should, derived ones included,
//!   and nothing else. The generator is deterministic: each operator edits
//!   the first and the last eligible target in name order.

use drasi_contracts::configuration_change::{
    ChangeRecord, ConfigurationOperation, RecordKey, ResourceOrigin,
};
use drasi_lib::definition::{
    ComponentEntry, GraphDefinition, InputEntry, InputSettings, PipeEntry, PipeKind, PolicyEntry,
    RoleSection, Setting, StoreEntry,
};
use drasi_lib::graph::{ComponentConstruction, ComponentId, ResourceId};
use drasi_lib::management::{apply_change, diff, DesiredInstance};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

use crate::corpus::Document;
use crate::host::temporary_directory;
use crate::laws::{exported, seed, tier_two};

/// Every leaf at which two records differ, by JSON pointer.
fn leaves(before: &ChangeRecord, after: &ChangeRecord) -> Vec<(String, Value, Value)> {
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
    let mut found = Vec::new();
    walk(
        &serde_json::to_value(before).expect("serializable"),
        &serde_json::to_value(after).expect("serializable"),
        String::new(),
        &mut found,
    );
    found
}

/// The laws of one change, as a list of what fails.
fn laws(
    before: &DesiredInstance,
    after: &DesiredInstance,
    operations: &[ConfigurationOperation],
) -> Result<(), String> {
    let applied = apply_change(before, operations).map_err(|error| error.to_string())?;
    if &applied != after {
        return Err("applying the change does not give the second state".into());
    }
    let reverse = diff(after, before).map_err(|error| error.to_string())?;
    let inverse: Vec<_> = operations
        .iter()
        .map(ConfigurationOperation::inverse)
        .collect();
    if reverse != inverse {
        return Err("the reverse diff is not the inverse".into());
    }
    if &apply_change(after, &reverse).map_err(|error| error.to_string())? != before {
        return Err("applying the reverse change does not give the first state".into());
    }
    let again = diff(before, after).map_err(|error| error.to_string())?;
    if serde_json::to_vec(&again).expect("serializable")
        != serde_json::to_vec(operations).expect("serializable")
    {
        return Err("two computations differ".into());
    }
    if !operations
        .windows(2)
        .all(|pair| pair[0].key() < pair[1].key())
    {
        return Err("the operations are not in the order of their keys".into());
    }
    Ok(())
}

/// The record an operation carries: its after-image, or its before-image
/// for a deletion.
fn image(operation: &ConfigurationOperation) -> &ChangeRecord {
    match operation {
        ConfigurationOperation::Added { record } => record,
        ConfigurationOperation::Updated { after, .. } => after,
        ConfigurationOperation::Deleted { before } => before,
    }
}

fn kind(operation: &ConfigurationOperation) -> &'static str {
    match operation {
        ConfigurationOperation::Added { .. } => "added",
        ConfigurationOperation::Updated { .. } => "updated",
        ConfigurationOperation::Deleted { .. } => "deleted",
    }
}

fn changed(operation: &ConfigurationOperation) -> Vec<(String, Value, Value)> {
    match operation {
        ConfigurationOperation::Updated { before, after, .. } => leaves(before, after),
        _ => Vec::new(),
    }
}

/// The component a generated resource or component was generated for, or
/// the subscriber of the connection a retained history keeps.
fn owner(record: &ChangeRecord) -> Option<&ComponentId> {
    match record {
        ChangeRecord::Resource(record) => match record.origin.as_ref()? {
            ResourceOrigin::Slot { component, .. } | ResourceOrigin::Channel { component, .. } => {
                Some(component)
            }
            ResourceOrigin::Pipe { connection, .. } => Some(&connection.subscriber),
            ResourceOrigin::Provider { .. } | ResourceOrigin::Graph => None,
        },
        ChangeRecord::Component(record) => record.origin.as_ref().map(|origin| &origin.component),
        _ => None,
    }
}

fn is_store(record: &ChangeRecord) -> bool {
    matches!(
        record,
        ChangeRecord::Resource(record) if matches!(
            record.origin,
            Some(ResourceOrigin::Provider { role: drasi_lib::definition::ResourceRole::StateStore, .. })
        ) || record.declaration.as_ref().is_some_and(|declaration| declaration.role == drasi_lib::definition::ResourceRole::StateStore)
    )
}

/// A store's first or last use: its entry, origin and specification appear
/// or go, or the memory store's whole record.
fn store_use(operation: &ConfigurationOperation) -> bool {
    is_store(image(operation))
        && match operation {
            ConfigurationOperation::Updated { .. } => changed(operation)
                .iter()
                .all(|(path, ..)| ["/entry", "/origin", "/specification"].contains(&path.as_str())),
            _ => true,
        }
}

/// Whether every leaf `operation` changes is under one of `prefixes`. A
/// component's recorded fingerprints (7.3) follow what they are computed
/// from, so they may change with any of it.
fn all_under(operation: &ConfigurationOperation, prefixes: &[&str]) -> bool {
    let changed = changed(operation);
    let under =
        |path: &str, prefix: &str| path == prefix || path.starts_with(&format!("{prefix}/"));
    changed
        .iter()
        .any(|(path, ..)| !under(path, "/fingerprints"))
        && changed.iter().all(|(path, ..)| {
            under(path, "/fingerprints") || prefixes.iter().any(|prefix| under(path, prefix))
        })
}

fn component_key(operation: &ConfigurationOperation) -> Option<ComponentId> {
    match operation.key() {
        RecordKey::Component(id) => Some(id),
        _ => None,
    }
}

fn connection(operation: &ConfigurationOperation) -> Option<(ComponentId, ComponentId)> {
    match operation.key() {
        RecordKey::Connection(key) => Some((key.producer, key.subscriber)),
        _ => None,
    }
}

/// A bootstrap provider whose `source_progress` lists the components that
/// bootstrap from it.
fn provider_progress(operation: &ConfigurationOperation) -> bool {
    matches!(image(operation), ChangeRecord::Component(record) if record.role == drasi_lib::graph::ComponentRole::BootstrapProvider)
        && all_under(operation, &["/dependencies/source_progress"])
}

fn id(state: &DesiredInstance, name: &str) -> Option<ComponentId> {
    state
        .topology
        .components
        .iter()
        .find(|component| component.name.as_str() == name)
        .map(|component| component.descriptor.id().clone())
}

/// The components generated for `owner`, and `owner` itself.
fn family(state: &DesiredInstance, owner: &ComponentId) -> BTreeSet<ComponentId> {
    let mut family = BTreeSet::from([owner.clone()]);
    for component in &state.topology.components {
        if state
            .configuration
            .origin(component.descriptor.id())
            .is_some_and(|origin| &origin.component == owner)
        {
            family.insert(component.descriptor.id().clone());
        }
    }
    family
}

/// What a variant's change must be, given the state before and after.
type Check = Box<
    dyn Fn(&DesiredInstance, &DesiredInstance, &[ConfigurationOperation]) -> Result<(), String>,
>;

pub(crate) struct Variant {
    pub(crate) operator: &'static str,
    pub(crate) target: String,
    pub(crate) definition: GraphDefinition,
    check: Check,
}

/// Requires each of `required` to be present and every operation to be
/// one of them or `allowed`.
fn expect(
    operations: &[ConfigurationOperation],
    required: &[(&str, RecordKey)],
    allowed: impl Fn(&ConfigurationOperation) -> bool,
) -> Result<(), String> {
    for (op, key) in required {
        if !operations
            .iter()
            .any(|operation| kind(operation) == *op && &operation.key() == key)
        {
            return Err(format!("no {op} {key}"));
        }
    }
    for operation in operations {
        let listed = required
            .iter()
            .any(|(op, key)| kind(operation) == *op && &operation.key() == key);
        if !listed && !allowed(operation) {
            return Err(format!(
                "unexpected {} {}: {:?}",
                kind(operation),
                operation.key(),
                changed(operation)
            ));
        }
    }
    Ok(())
}

/// Requires exactly one operation, updating `key`, with every changed leaf
/// under one of `prefixes`.
fn only_update(
    operations: &[ConfigurationOperation],
    key: &RecordKey,
    prefixes: &[&str],
) -> Result<(), String> {
    match operations {
        [operation] if kind(operation) == "updated" && &operation.key() == key => {
            if all_under(operation, prefixes) {
                Ok(())
            } else {
                Err(format!(
                    "{key} changes outside {prefixes:?}: {:?}",
                    changed(operation)
                ))
            }
        }
        _ => Err(format!(
            "expected one update of {key}, got {:?}",
            operations
                .iter()
                .map(|operation| format!("{} {}", kind(operation), operation.key()))
                .collect::<Vec<_>>()
        )),
    }
}

/// The first and the last of `candidates`.
fn ends<T: Clone>(candidates: Vec<T>) -> Vec<T> {
    match candidates.len() {
        0 => Vec::new(),
        1 => candidates,
        _ => vec![
            candidates[0].clone(),
            candidates[candidates.len() - 1].clone(),
        ],
    }
}

fn named(definition: &GraphDefinition) -> Vec<(RoleSection, String)> {
    definition
        .components()
        .map(|(section, name, _)| (section, name.clone()))
        .collect()
}

fn entry_mut<'d>(
    definition: &'d mut GraphDefinition,
    section: RoleSection,
    name: &str,
) -> &'d mut ComponentEntry {
    definition
        .section_mut(section)
        .get_mut(name)
        .expect("a declared component")
}

/// The producer an input reads.
fn producer(input: &InputEntry) -> &str {
    match input {
        InputEntry::Name(name) => name.split('.').next().unwrap_or(name),
        InputEntry::Map(settings) => &settings.from,
    }
}

/// An input written as a map.
fn as_map(input: &InputEntry) -> InputSettings {
    match input {
        InputEntry::Map(settings) => settings.clone(),
        InputEntry::Name(name) => match name.split_once('.') {
            Some((from, port)) => InputSettings {
                from: from.to_owned(),
                port: Some(port.to_owned()),
                ..InputSettings::default()
            },
            None => InputSettings {
                from: name.clone(),
                ..InputSettings::default()
            },
        },
    }
}

/// Components that nothing names: no input, control input or bootstrap
/// provider of another component, and no component reference in a
/// `config`.
fn unreferenced(definition: &GraphDefinition, section: RoleSection) -> Vec<String> {
    let text = serde_json::to_string(definition).expect("serializable");
    definition
        .section(section)
        .keys()
        .filter(|name| text.matches(&format!("\"{name}")).count() == 1)
        .cloned()
        .collect()
}

/// `definition` with every input, control input, bootstrap provider and
/// `snapshots` output that names `old` naming `new` instead.
fn rename_references(definition: &GraphDefinition, old: &str, new: &str) -> GraphDefinition {
    let rename = |text: &mut String| {
        if text == old {
            *text = new.to_owned();
        } else if let Some(port) = text.strip_prefix(&format!("{old}.")) {
            *text = format!("{new}.{port}");
        }
    };
    let mut edited = definition.clone();
    for section in RoleSection::ALL {
        for entry in edited.section_mut(section).values_mut() {
            for input in &mut entry.inputs {
                match input {
                    InputEntry::Name(text) => rename(text),
                    InputEntry::Map(settings) => rename(&mut settings.from),
                }
            }
            entry.control_inputs.iter_mut().for_each(&rename);
            if let Some(drasi_lib::definition::BootstrapEntry::Provider(provider)) =
                &mut entry.bootstrap
            {
                rename(&mut provider.provider);
            }
            if let Some(snapshots) = &mut entry.snapshots {
                snapshots.outputs.iter_mut().for_each(&rename);
            }
        }
    }
    edited
}

pub(crate) fn variants(definition: &GraphDefinition, stored: &DesiredInstance) -> Vec<Variant> {
    let mut variants = Vec::new();
    let components = named(definition);

    // Add a component.
    if !components.iter().any(|(_, name)| name == "mutation-added") {
        let mut edited = definition.clone();
        edited.sources.insert(
            "mutation-added".into(),
            ComponentEntry {
                kind: "drasi.source/mock".into(),
                ..ComponentEntry::default()
            },
        );
        variants.push(Variant {
            operator: "add a component",
            target: "mutation-added".into(),
            definition: edited,
            check: Box::new(|_, after, operations| {
                let added = id(after, "mutation-added").ok_or("not added")?;
                expect(
                    operations,
                    &[("added", RecordKey::Component(added.clone()))],
                    |operation| {
                        (kind(operation) == "added" && owner(image(operation)) == Some(&added))
                            || (kind(operation) != "deleted" && store_use(operation))
                    },
                )
            }),
        });
    }

    // Remove a component, rename it with and without `id`: a reaction or
    // service nothing names.
    let removable: Vec<(RoleSection, String)> = [RoleSection::Reactions, RoleSection::Services]
        .into_iter()
        .flat_map(|section| {
            unreferenced(definition, section)
                .into_iter()
                .map(move |name| (section, name))
        })
        .collect();
    for (section, name) in ends(removable) {
        let Some(old) = id(stored, &name) else {
            continue;
        };
        let mut removed = definition.clone();
        removed.section_mut(section).remove(&name);
        let gone = family(stored, &old);
        let removed_id = old.clone();
        variants.push(Variant {
            operator: "remove a component",
            target: name.clone(),
            definition: removed,
            check: Box::new(move |_, _, operations| {
                expect(
                    operations,
                    &[("deleted", RecordKey::Component(removed_id.clone()))],
                    |operation| {
                        if kind(operation) == "deleted" {
                            component_key(operation).is_some_and(|id| gone.contains(&id))
                                || connection(operation).is_some_and(|(producer, subscriber)| {
                                    gone.contains(&producer) || gone.contains(&subscriber)
                                })
                                || owner(image(operation)).is_some_and(|id| gone.contains(id))
                                || matches!(image(operation), ChangeRecord::Resource(record) if matches!(record.origin, Some(ResourceOrigin::Channel { .. } | ResourceOrigin::Graph)))
                                || store_use(operation)
                        } else {
                            store_use(operation) || provider_progress(operation)
                        }
                    },
                )
            }),
        });

        let renamed = format!("{name}-renamed");
        let mut with_id = definition.clone();
        let mut entry = with_id
            .section_mut(section)
            .remove(&name)
            .expect("declared");
        entry.id = Some(old.clone());
        with_id.section_mut(section).insert(renamed.clone(), entry);
        let kept = old.clone();
        variants.push(Variant {
            operator: "rename with id",
            target: name.clone(),
            definition: with_id,
            check: Box::new(move |_, _, operations| {
                // Nothing stored names a component by its name, not even an
                // application component's constructor. The record keeps the
                // ID the author now writes.
                only_update(
                    operations,
                    &RecordKey::Component(kept.clone()),
                    &["/name", "/authoredIds"],
                )
            }),
        });

        let mut without_id = definition.clone();
        let mut entry = without_id
            .section_mut(section)
            .remove(&name)
            .expect("declared");
        entry.id = None;
        without_id
            .section_mut(section)
            .insert(renamed.clone(), entry);
        let old_family = family(stored, &old);
        variants.push(Variant {
            operator: "rename without id",
            target: name.clone(),
            definition: without_id,
            check: Box::new(move |_, after, operations| {
                let new = id(after, &renamed).ok_or("not added")?;
                if new == old {
                    return Err("the renamed component kept its ID".into());
                }
                let new_family = family(after, &new);
                let ours = |id: &ComponentId| old_family.contains(id) || new_family.contains(id);
                expect(
                    operations,
                    &[
                        ("deleted", RecordKey::Component(old.clone())),
                        ("added", RecordKey::Component(new.clone())),
                    ],
                    |operation| {
                        if kind(operation) == "updated" {
                            // Another component that names it by ID, such
                            // as a bootstrap provider's progress or a
                            // replay's reader, follows the new ID.
                            let (old, new) = (old.to_string(), new.to_string());
                            return changed(operation).iter().all(|(_, before, after)| {
                                before.to_string().contains(&old)
                                    && after.to_string().contains(&new)
                            });
                        }
                        component_key(operation).is_some_and(|id| ours(&id))
                            || connection(operation).is_some_and(|(producer, subscriber)| {
                                ours(&producer) || ours(&subscriber)
                            })
                            || owner(image(operation)).is_some_and(ours)
                    },
                )
            }),
        });
    }

    // Rename with `id` a component other components name, and rename it
    // where they name it.
    let text = serde_json::to_string(definition).expect("serializable");
    let named_elsewhere: Vec<(RoleSection, String)> = components
        .iter()
        .filter(|(section, name)| {
            *section != RoleSection::Reactions && text.matches(&format!("\"{name}")).count() > 1
        })
        .cloned()
        .collect();
    for (section, name) in ends(named_elsewhere) {
        let Some(kept) = id(stored, &name) else {
            continue;
        };
        let renamed = format!("{name}-renamed");
        let mut edited = rename_references(definition, &name, &renamed);
        let mut entry = edited.section_mut(section).remove(&name).expect("declared");
        entry.id = Some(kept.clone());
        edited.section_mut(section).insert(renamed.clone(), entry);
        variants.push(Variant {
            operator: "rename a named component with id",
            target: name.clone(),
            definition: edited,
            check: Box::new(move |_, _, operations| {
                let key = RecordKey::Component(kept.clone());
                let segment =
                    |text: &str| format!("/{}", text.replace('~', "~0").replace('/', "~1"));
                let (old, new) = (segment(&name), segment(&renamed));
                expect(operations, &[], |operation| {
                    kind(operation) == "updated"
                        && if operation.key() == key {
                            all_under(operation, &["/name", "/authoredIds"])
                        } else {
                            // An input label written by default is the
                            // producer's name, a value the subscriber's plugin
                            // receives; it follows the name.
                            component_key(operation).is_some()
                                && changed(operation).iter().all(|(path, ..)| {
                                    path.contains(&format!("{old}/"))
                                        || path.ends_with(&old)
                                        || path.contains(&format!("{new}/"))
                                        || path.ends_with(&new)
                                })
                        }
                })?;
                if operations.iter().any(|operation| operation.key() == key) {
                    Ok(())
                } else {
                    Err("the component is not renamed".into())
                }
            }),
        });
    }

    for (section, name) in ends(components.clone()) {
        let Some(component) = id(stored, &name) else {
            continue;
        };
        let key = RecordKey::Component(component.clone());
        let entry = &definition.section(section)[&name];

        // Change a config value: the first literal scalar.
        let scalar = entry.config.as_ref().and_then(|config| {
            config.iter().find_map(|(field, value)| match value {
                Value::String(text) if !text.contains("${") => {
                    Some((field.clone(), Value::String(format!("{text}x"))))
                }
                Value::Number(number) => number
                    .as_u64()
                    .map(|number| (field.clone(), Value::from(number + 1))),
                Value::Bool(flag) => Some((field.clone(), Value::Bool(!flag))),
                _ => None,
            })
        });
        if let Some((field, value)) = scalar {
            let mut edited = definition.clone();
            entry_mut(&mut edited, section, &name)
                .config
                .as_mut()
                .expect("a config")
                .insert(field.clone(), value);
            let key = key.clone();
            variants.push(Variant {
                operator: "change a config value",
                target: format!("{name}.config.{field}"),
                definition: edited,
                check: Box::new(move |_, _, operations| {
                    only_update(operations, &key, &["/config", "/descriptor", "/streams"])
                }),
            });
        }

        // Change autoStart.
        let stored_component = stored
            .topology
            .components
            .iter()
            .find(|candidate| candidate.descriptor.id() == &component)
            .expect("stored");
        let mut edited = definition.clone();
        entry_mut(&mut edited, section, &name).auto_start =
            Some(!stored_component.lifecycle.auto_start);
        let generated = family(stored, &component);
        variants.push(Variant {
            operator: "change autoStart",
            target: name.clone(),
            definition: edited,
            check: Box::new(move |_, _, operations| {
                expect(
                    operations,
                    &[("updated", RecordKey::Component(component.clone()))],
                    |operation| {
                        component_key(operation).is_some_and(|id| generated.contains(&id))
                            && changed(operation)
                                .iter()
                                .all(|(path, ..)| path == "/autoStart")
                    },
                )?;
                // Writing `autoStart` also records that the author wrote it
                // (3.13 rule 5).
                for operation in operations {
                    if changed(operation)
                        .iter()
                        .any(|(path, ..)| path != "/autoStart" && path != "/authoredFields")
                    {
                        return Err(format!("{} changes more than autoStart", operation.key()));
                    }
                }
                Ok(())
            }),
        });

        // Change the description.
        let mut edited = definition.clone();
        entry_mut(&mut edited, section, &name).description = Some("mutated".into());
        if entry.description.as_deref() != Some("mutated") {
            let key = key.clone();
            variants.push(Variant {
                operator: "change a description",
                target: name.clone(),
                definition: edited,
                check: Box::new(move |_, _, operations| {
                    only_update(operations, &key, &["/description"])
                }),
            });
        }

        // Change a binding: `waitForSubscribers` on a component with outputs.
        if matches!(
            section,
            RoleSection::Sources | RoleSection::ContinuousModels
        ) {
            let waits = stored
                .topology
                .readiness_required
                .contains(stored_component.descriptor.id());
            let mut edited = definition.clone();
            entry_mut(&mut edited, section, &name).wait_for_subscribers = Some(!waits);
            let key = key.clone();
            variants.push(Variant {
                operator: "change a binding",
                target: format!("{name}.waitForSubscribers"),
                definition: edited,
                check: Box::new(move |_, _, operations| {
                    only_update(
                        operations,
                        &key,
                        &["/waitForSubscribers", "/authoredFields"],
                    )
                }),
            });
        }
    }

    // Inputs: add, remove and reorder, and change a pipe or a policy.
    let subscribers: Vec<(RoleSection, String)> = components
        .iter()
        .filter(|(section, name)| {
            let entry = &definition.section(*section)[name];
            matches!(
                section,
                RoleSection::ContinuousModels | RoleSection::Reactions
            ) && !entry.inputs.is_empty()
                && ["drasi.continuous-model/query", "drasi.reaction/log"]
                    .contains(&entry.kind.as_str())
        })
        .cloned()
        .collect();
    for (section, name) in ends(subscribers) {
        let Some(subscriber) = id(stored, &name) else {
            continue;
        };
        let entry = &definition.section(section)[&name];
        let read: BTreeSet<&str> = entry.inputs.iter().map(producer).collect();
        if let Some(source) = definition
            .sources
            .keys()
            .find(|source| !read.contains(source.as_str()))
        {
            let mut edited = definition.clone();
            entry_mut(&mut edited, section, &name)
                .inputs
                .push(InputEntry::Name(source.clone()));
            let (source, subscriber) = (source.clone(), subscriber.clone());
            variants.push(Variant {
                operator: "add an input",
                target: format!("{name} <- {source}"),
                definition: edited,
                check: Box::new(move |_, after, operations| {
                    let producer = id(after, &source).ok_or("no producer")?;
                    let added = operations.iter().any(|operation| {
                        kind(operation) == "added"
                            && connection(operation) == Some((producer.clone(), subscriber.clone()))
                    });
                    if !added {
                        return Err("no connection is added".into());
                    }
                    expect(operations, &[], |operation| {
                        (kind(operation) == "added"
                            && (connection(operation)
                                == Some((producer.clone(), subscriber.clone()))
                                || owner(image(operation)) == Some(&subscriber)
                                || owner(image(operation)) == Some(&producer)))
                            || (component_key(operation) == Some(subscriber.clone())
                                && all_under(operation, &["/config", "/inputOrder"]))
                            || (kind(operation) == "updated"
                                && owner(image(operation)) == Some(&subscriber))
                            || store_use(operation)
                    })
                }),
            });
        }
        if entry.inputs.len() > 1 {
            let mut edited = definition.clone();
            entry_mut(&mut edited, section, &name).inputs.pop();
            let subscriber_removed = subscriber.clone();
            variants.push(Variant {
                operator: "remove an input",
                target: name.clone(),
                definition: edited,
                check: Box::new(move |_, _, operations| {
                    let subscriber = &subscriber_removed;
                    let deleted = operations
                        .iter()
                        .filter(|operation| {
                            kind(operation) == "deleted"
                                && connection(operation)
                                    .is_some_and(|(_, into)| &into == subscriber)
                        })
                        .count();
                    if deleted != 1 {
                        return Err(format!("{deleted} connections are deleted"));
                    }
                    expect(operations, &[], |operation| {
                        (kind(operation) == "deleted"
                            && (connection(operation).is_some_and(|(_, into)| &into == subscriber)
                                || owner(image(operation)) == Some(subscriber)
                                || matches!(image(operation), ChangeRecord::Resource(record) if matches!(record.origin, Some(ResourceOrigin::Channel { .. } | ResourceOrigin::Graph)))))
                            || (component_key(operation).as_ref() == Some(subscriber)
                                && all_under(operation, &["/config", "/inputOrder"]))
                            || (kind(operation) == "updated"
                                && owner(image(operation)) == Some(subscriber))
                            || store_use(operation)
                    })
                }),
            });

            let mut edited = definition.clone();
            entry_mut(&mut edited, section, &name).inputs.reverse();
            let subscriber_reordered = subscriber.clone();
            variants.push(Variant {
                operator: "reorder inputs",
                target: name.clone(),
                definition: edited,
                check: Box::new(move |_, _, operations| {
                    let subscriber = &subscriber_reordered;
                    expect(
                        operations,
                        &[("updated", RecordKey::Component(subscriber.clone()))],
                        |operation| {
                            kind(operation) == "updated"
                                && owner(image(operation)) == Some(subscriber)
                        },
                    )?;
                    let component = operations
                        .iter()
                        .find(|operation| component_key(operation).as_ref() == Some(subscriber))
                        .expect("required");
                    if all_under(component, &["/config", "/inputOrder"]) {
                        Ok(())
                    } else {
                        Err(format!("the subscriber changes {:?}", changed(component)))
                    }
                }),
            });
        }

        // The first input's pipe and policy.
        let first = as_map(&entry.inputs[0]);
        let from = first.from.clone();
        let pipe_target = format!("{name} <- {from}");
        let mut capacity = first.clone();
        capacity.pipe = Some(PipeEntry {
            capacity: Some(Setting::Value(13)),
            ..first.pipe.clone().unwrap_or_default()
        });
        let mut kind_change = first.clone();
        kind_change.pipe = Some(PipeEntry {
            kind: Some(PipeKind::Broadcast),
            ..PipeEntry::default()
        });
        let propagates = first
            .policy
            .as_ref()
            .and_then(|policy| policy.propagate_failure.as_ref())
            .and_then(Setting::value)
            .copied()
            .unwrap_or(false);
        let mut policy = first.clone();
        policy.policy = Some(PolicyEntry {
            propagate_failure: Some(Setting::Value(!propagates)),
            ..first.policy.clone().unwrap_or_default()
        });
        // Each also records the input fields the author wrote (3.13 rule 5).
        for (operator, input, prefixes) in [
            (
                "change a pipe capacity",
                capacity,
                vec!["/pipe", "/authored"],
            ),
            (
                "change a pipe kind",
                kind_change,
                vec!["/pipe", "/authored"],
            ),
            (
                "change a policy key",
                policy,
                vec!["/policy/propagate_failure", "/authored"],
            ),
        ] {
            if first.pipe.as_ref().and_then(|pipe| pipe.kind) != Some(PipeKind::Bounded)
                && first.pipe.as_ref().and_then(|pipe| pipe.kind).is_some()
                && operator == "change a pipe kind"
            {
                continue;
            }
            let mut edited = definition.clone();
            entry_mut(&mut edited, section, &name).inputs[0] = InputEntry::Map(input);
            let subscriber = subscriber.clone();
            let from = from.clone();
            variants.push(Variant {
                operator,
                target: pipe_target.clone(),
                definition: edited,
                check: Box::new(move |before, _, operations| {
                    let producer = id(before, &from).ok_or("no producer")?;
                    let edge = |operation: &ConfigurationOperation| {
                        connection(operation) == Some((producer.clone(), subscriber.clone()))
                    };
                    if !operations.iter().any(&edge) {
                        return Err("the connection is not updated".into());
                    }
                    expect(operations, &[], |operation| {
                        kind(operation) == "updated"
                            && if connection(operation).is_some() {
                                // A `qos` channel's settings are shared by
                                // every pipe that reads it. A reference that
                                // filled the replaced setting no longer lands
                                // there.
                                (all_under(operation, &prefixes)
                                    || (operator == "change a pipe capacity"
                                        && all_under(
                                            operation,
                                            &["/pipe", "/references", "/authored"],
                                        )))
                                    && (edge(operation) || operator == "change a pipe capacity")
                            } else {
                                operator == "change a pipe capacity"
                                    && matches!(image(operation), ChangeRecord::Resource(record) if matches!(record.origin, Some(ResourceOrigin::Channel { .. } | ResourceOrigin::Pipe { .. })))
                                    && all_under(operation, &["/entry"])
                            }
                    })
                }),
            });
        }
    }

    // A declared store: add one, and remove one nothing uses.
    let mut edited = definition.clone();
    edited.state_stores.insert(
        "mutation-store".into(),
        StoreEntry {
            kind: "drasi.state-store/memory".into(),
            ..StoreEntry::default()
        },
    );
    variants.push(Variant {
        operator: "add a declared store",
        target: "mutation-store".into(),
        definition: edited,
        check: Box::new(|_, _, operations| match operations {
            [ConfigurationOperation::Added { record }]
                if record.key()
                    == RecordKey::Resource(
                        ResourceId::try_new("state-store/mutation-store").expect("an ID"),
                    ) =>
            {
                Ok(())
            }
            _ => Err(format!("{} operations", operations.len())),
        }),
    });
    for name in definition.state_stores.keys() {
        let resource = format!("state-store/{name}");
        // A store something uses is not one nothing uses: removing it makes
        // its users wait for it, which changes their records too.
        let used = stored
            .topology
            .resource_dependencies
            .values()
            .any(|dependencies| dependencies.keys().any(|id| id.as_str() == resource))
            || stored.configuration.resource_origins.values().any(|origin| {
                matches!(origin,
                    drasi_lib::management::ResourceOrigin::Channel { state_store, .. }
                    | drasi_lib::management::ResourceOrigin::Pipe { state_store, .. }
                        if state_store == name)
            })
            || stored.topology.components.iter().any(|component| {
                matches!(&component.construction, ComponentConstruction::Factory(specification)
                    if specification.dependencies.values().flatten().any(|id| id.as_str() == resource))
            });
        if used
            || stored
                .topology
                .resource_configurations
                .keys()
                .any(|id| id.as_str() == resource)
        {
            continue;
        }
        let mut edited = definition.clone();
        edited.state_stores.remove(name);
        variants.push(Variant {
            operator: "remove a declared store",
            target: name.clone(),
            definition: edited,
            check: Box::new(move |_, _, operations| match operations {
                [ConfigurationOperation::Deleted { before }]
                    if before.key()
                        == RecordKey::Resource(
                            ResourceId::try_new(resource.as_str()).expect("an ID"),
                        ) =>
                {
                    Ok(())
                }
                _ => Err(format!("{} operations", operations.len())),
            }),
        });
        break;
    }

    // `defaults.pipeCapacity`.
    let mut edited = definition.clone();
    edited
        .defaults
        .get_or_insert_with(Default::default)
        .pipe_capacity = Some(Setting::Value(13));
    variants.push(Variant {
        operator: "change defaults.pipeCapacity",
        target: "defaults".into(),
        definition: edited,
        check: Box::new(|_, _, operations| {
            expect(operations, &[("updated", RecordKey::Graph)], |operation| {
                // A reference that filled the old default no longer lands in
                // the connections it filled.
                kind(operation) == "updated"
                    && connection(operation).is_some()
                    && changed(operation).iter().all(|(path, ..)| {
                        (path.starts_with("/pipe/") && path.ends_with("/capacity"))
                            || path.starts_with("/references")
                    })
            })?;
            let graph = operations
                .iter()
                .find(|operation| operation.key() == RecordKey::Graph)
                .expect("required");
            if all_under(graph, &["/defaults"]) {
                Ok(())
            } else {
                Err(format!("the graph changes {:?}", changed(graph)))
            }
        }),
    });

    // An instance timeout.
    let mut edited = definition.clone();
    edited
        .instance
        .get_or_insert_with(Default::default)
        .shutdown_timeout_ms = Some(Setting::Value(4321));
    variants.push(Variant {
        operator: "change an instance timeout",
        target: "instance.shutdownTimeoutMs".into(),
        definition: edited,
        check: Box::new(|_, _, operations| {
            only_update(operations, &RecordKey::Instance, &["/settings"])
        }),
    });

    // A reference expression: the first `${env:NAME...}`, renamed to a
    // variable that holds the same value.
    let text = serde_json::to_string(definition).expect("serializable");
    if let Some(start) = text.find("${env:") {
        let name: String = text[start + 6..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        let renamed = format!("{name}_DRASI_MUTATED");
        if let Ok(value) = std::env::var(&name) {
            std::env::set_var(&renamed, value);
        }
        let from = format!("${{env:{name}");
        let to = format!("${{env:{renamed}");
        let edited: GraphDefinition =
            serde_json::from_str(&text.replacen(&from, &to, 1)).expect("a definition");
        variants.push(Variant {
            operator: "change a reference expression",
            target: name.clone(),
            definition: edited,
            check: Box::new(move |_, _, operations| {
                if operations.is_empty() {
                    return Err("no change".into());
                }
                for operation in operations {
                    let changed = changed(operation);
                    let renames =
                        |(_, before, after): &(String, Value, Value)| match (before, after) {
                            (Value::String(before), Value::String(after)) => {
                                before.replace(&name, &renamed) == *after && before != after
                            }
                            _ => false,
                        };
                    if kind(operation) != "updated" || !changed.iter().all(renames) {
                        return Err(format!(
                            "{} {} changes {changed:?}",
                            kind(operation),
                            operation.key()
                        ));
                    }
                }
                Ok(())
            }),
        });
    }
    variants
}

/// The tier 2 documents with their states, as the configuration store
/// keeps them.
fn states(temporary: &std::path::Path) -> Vec<(Document, GraphDefinition, DesiredInstance)> {
    tier_two()
        .into_iter()
        .map(|document| {
            let definition = document.load();
            let state = seed(&definition, temporary, None)
                .unwrap_or_else(|error| panic!("{}: {error}", document.name));
            (document, definition, state)
        })
        .collect()
}

#[test]
fn an_export_compiled_against_its_state_is_an_empty_change() {
    let temporary = temporary_directory();
    let mut failures = Vec::new();
    let states = states(temporary.path());
    for (document, definition, stored) in &states {
        for exact in [false, true] {
            let outcome = exported(stored, definition, temporary.path(), exact)
                .and_then(|export| seed(&export, temporary.path(), Some(stored)))
                .and_then(|again| diff(stored, &again).map_err(|error| error.to_string()));
            match outcome {
                Ok(operations) if operations.is_empty() => {}
                // An exact export writes every ID, so the record then counts
                // each as authored; nothing else changes.
                Ok(operations)
                    if exact
                        && operations.iter().all(|operation| {
                            kind(operation) == "updated" && all_under(operation, &["/authoredIds"])
                        }) => {}
                Ok(operations) => failures.push(format!(
                    "{} (exact: {exact}): {:?}",
                    document.name,
                    operations
                        .iter()
                        .map(|operation| format!(
                            "{} {} {:?}",
                            kind(operation),
                            operation.key(),
                            changed(operation)
                        ))
                        .collect::<Vec<_>>()
                )),
                Err(error) => failures.push(format!("{}: {error}", document.name)),
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} documents:\n{}",
        failures.len(),
        states.len(),
        failures.join("\n")
    );
}

#[test]
fn every_pair_of_corpus_states_obeys_the_laws_of_a_change() {
    let temporary = temporary_directory();
    let states = states(temporary.path());
    let mut failures = Vec::new();
    for (first, _, before) in &states {
        if !diff(before, before).expect("a diff").is_empty() {
            failures.push(format!("{}: a state differs from itself", first.name));
        }
        for (second, _, after) in &states {
            let operations = diff(before, after).expect("a diff");
            if let Err(error) = laws(before, after, &operations) {
                failures.push(format!("{} -> {}: {error}", first.name, second.name));
            }
        }
    }
    // Composition, over each state and the next two in path order.
    for window in states.windows(3) {
        let [(_, _, a), (_, _, b), (third, _, c)] = window else {
            continue;
        };
        let middle = apply_change(a, &diff(a, b).expect("a diff")).expect("applies");
        if &apply_change(&middle, &diff(b, c).expect("a diff")).expect("applies") != c {
            failures.push(format!("composing up to {}", third.name));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} pairs:\n{}",
        failures.len(),
        states.len() * states.len(),
        failures.join("\n")
    );
    println!("{} pairs", states.len() * states.len());
}

#[test]
fn every_single_edit_changes_exactly_the_records_it_should() {
    let temporary = temporary_directory();
    let states = states(temporary.path());
    let mut failures = Vec::new();
    let mut counts: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    let mut labels_follow = 0;
    for (document, definition, stored) in &states {
        for variant in variants(definition, stored) {
            let count = counts.entry(variant.operator).or_default();
            let Ok(after) = seed(&variant.definition, temporary.path(), Some(stored)) else {
                // An edit the document's plugins refuse is not a variant.
                count.1 += 1;
                continue;
            };
            count.0 += 1;
            let outcome = diff(stored, &after)
                .map_err(|error| error.to_string())
                .and_then(|operations| {
                    laws(stored, &after, &operations)?;
                    (variant.check)(stored, &after, &operations)?;
                    if variant.operator == "rename a named component with id"
                        && operations.len() > 1
                    {
                        labels_follow += 1;
                    }
                    Ok(())
                });
            if let Err(error) = outcome {
                failures.push(format!(
                    "{} / {} ({}): {error}",
                    document.name, variant.operator, variant.target
                ));
            }
        }
    }
    let total: usize = counts.values().map(|(ran, _)| ran).sum();
    let summary: Vec<String> = counts
        .iter()
        .map(|(operator, (ran, refused))| format!("{operator}: {ran} ran, {refused} refused"))
        .collect();
    println!(
        "{total} variants\n{}\nrenames whose subscribers' default input labels follow the name: {labels_follow}",
        summary.join("\n")
    );
    assert!(
        failures.is_empty(),
        "{} of {total} variants:\n{}",
        failures.len(),
        failures.join("\n")
    );
    for operator in OPERATORS {
        assert!(
            counts.get(operator).is_some_and(|(ran, _)| *ran > 0),
            "no variant of `{operator}` compiled"
        );
    }
}

/// Every mutation operator.
const OPERATORS: [&str; 20] = [
    "add a component",
    "remove a component",
    "rename with id",
    "rename a named component with id",
    "rename without id",
    "change a config value",
    "change autoStart",
    "change a description",
    "change a binding",
    "add an input",
    "remove an input",
    "reorder inputs",
    "change a pipe capacity",
    "change a pipe kind",
    "change a policy key",
    "add a declared store",
    "remove a declared store",
    "change defaults.pipeCapacity",
    "change an instance timeout",
    "change a reference expression",
];
