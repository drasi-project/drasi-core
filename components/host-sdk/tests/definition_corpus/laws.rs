// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The round-trip laws of 6.4 over the tier 2 documents.
//!
//! - Law 1: exporting the state a document seeds gives the document's
//!   normal form.
//! - Law 2: seeding a second instance from an export and exporting it gives
//!   the same export.
//! - Law 3: compiling an export of a stored state gives that state back,
//!   apart from the IDs DrasiLib assigns; with an exact export, including
//!   them.
//! - Law 4 (applying `export(current)` to its own instance is an empty
//!   change) needs the apply of section 8.2; its diff side is in `diff`.
//!
//! Seeding is compiling and storing: the stored state is the compiled one in
//! the form the configuration store keeps ([`DesiredInstance::normalized`]).
//! `seeded_instances_export_and_normalize_through_the_api` checks the same
//! through a built instance.

use std::collections::{BTreeMap, BTreeSet};

use drasi_lib::definition::{
    compile, export, normalize, CompileContext, ExportOptions, GraphDefinition, GraphDefinitionExt,
};
use drasi_lib::management::DesiredInstance;
use serde_json::Value;

use crate::corpus::{documents, Document};
use crate::host::{application_components, host, instance_id, parameters, temporary_directory};

/// Runs `body` with the context a document compiles in, in the test host.
pub(crate) fn in_context<T>(
    definition: &GraphDefinition,
    temporary: &std::path::Path,
    current: Option<&DesiredInstance>,
    body: impl FnOnce(&CompileContext<'_>) -> T,
) -> T {
    let host = host();
    let parameters = parameters(definition);
    let names = application_components(definition);
    let instance = instance_id(definition);
    let mut context = CompileContext::new(&host.factories, &instance)
        .with_provider_registry(&host.providers)
        .with_application_components(&names)
        .with_parameters(&parameters)
        .with_temporary_directory(temporary);
    if let Some(current) = current {
        context = context.with_current(current);
    }
    body(&context)
}

/// The state `definition` seeds, as the configuration store keeps it.
pub(crate) fn seed(
    definition: &GraphDefinition,
    temporary: &std::path::Path,
    current: Option<&DesiredInstance>,
) -> Result<DesiredInstance, String> {
    in_context(definition, temporary, current, |context| {
        compile(definition, context).map_err(|error| error.to_string())
    })?
    .normalized()
    .map_err(|error| error.to_string())
}

pub(crate) fn exported(
    desired: &DesiredInstance,
    definition: &GraphDefinition,
    temporary: &std::path::Path,
    exact: bool,
) -> Result<GraphDefinition, String> {
    in_context(definition, temporary, None, |context| {
        export(desired, context, ExportOptions { exact }).map_err(|error| error.to_string())
    })
}

fn normalized(
    definition: &GraphDefinition,
    temporary: &std::path::Path,
) -> Result<GraphDefinition, String> {
    in_context(definition, temporary, None, |context| {
        normalize(definition, context).map_err(|error| error.to_string())
    })
}

pub(crate) fn tier_two() -> Vec<Document> {
    documents()
        .into_iter()
        .filter(|document| !document.tier_one())
        .collect()
}

/// Every JSON path at which `left` and `right` differ, with both values.
fn differences(left: &Value, right: &Value, path: &str, found: &mut Vec<String>) {
    match (left, right) {
        (Value::Object(left), Value::Object(right)) => {
            let keys: BTreeSet<&String> = left.keys().chain(right.keys()).collect();
            for key in keys {
                differences(
                    left.get(key).unwrap_or(&Value::Null),
                    right.get(key).unwrap_or(&Value::Null),
                    &format!("{path}/{key}"),
                    found,
                );
            }
        }
        (Value::Array(left), Value::Array(right)) if left.len() == right.len() => {
            for (index, (left, right)) in left.iter().zip(right).enumerate() {
                differences(left, right, &format!("{path}/{index}"), found);
            }
        }
        _ if left != right => found.push(format!("  {path}: {left} != {right}")),
        _ => {}
    }
}

fn compare<T: serde::Serialize>(name: &str, left: &T, right: &T, failures: &mut Vec<String>) {
    let (left, right) = (
        serde_json::to_value(left).expect("serializable"),
        serde_json::to_value(right).expect("serializable"),
    );
    let mut found = Vec::new();
    differences(&left, &right, "", &mut found);
    if !found.is_empty() {
        found.truncate(20);
        failures.push(format!("{name}:\n{}", found.join("\n")));
    }
}

fn report(law: &str, total: usize, failures: Vec<String>) {
    assert!(
        failures.is_empty(),
        "{law} fails for {} of {total} documents:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn law_1_the_export_of_a_seeded_document_is_its_normal_form() {
    let temporary = temporary_directory();
    let documents = tier_two();
    let mut failures = Vec::new();
    for document in &documents {
        let definition = document.load();
        let outcome = seed(&definition, temporary.path(), None).and_then(|seeded| {
            Ok((
                exported(&seeded, &definition, temporary.path(), false)?,
                normalized(&definition, temporary.path())?,
            ))
        });
        match outcome {
            Ok((export, normal)) => compare(&document.name, &export, &normal, &mut failures),
            Err(error) => failures.push(format!("{}: {error}", document.name)),
        }
    }
    report("law 1", documents.len(), failures);
}

#[test]
fn law_2_an_export_seeds_an_instance_that_exports_it_again() {
    let temporary = temporary_directory();
    let documents = tier_two();
    let mut failures = Vec::new();
    for document in &documents {
        let definition = document.load();
        let outcome = seed(&definition, temporary.path(), None).and_then(|first| {
            let export = exported(&first, &definition, temporary.path(), false)?;
            // The export goes through its text, as it would to another host.
            let text = export.to_yaml();
            let read = GraphDefinition::from_yaml(&text).map_err(|error| error.to_string())?;
            let second = seed(&read, temporary.path(), None)?;
            Ok((export, exported(&second, &read, temporary.path(), false)?))
        });
        match outcome {
            Ok((first, second)) => compare(&document.name, &first, &second, &mut failures),
            Err(error) => failures.push(format!("{}: {error}", document.name)),
        }
    }
    report("law 2", documents.len(), failures);
}

#[test]
fn law_3_an_exact_export_compiles_to_the_stored_state_it_came_from() {
    let temporary = temporary_directory();
    let documents = tier_two();
    let mut failures = Vec::new();
    for document in &documents {
        let definition = document.load();
        let outcome = seed(&definition, temporary.path(), None).and_then(|stored| {
            let export = exported(&stored, &definition, temporary.path(), true)?;
            let again = seed(&export, temporary.path(), Some(&stored))?;
            Ok((stored, again))
        });
        match outcome {
            Ok((stored, again)) => compare(&document.name, &stored, &again, &mut failures),
            Err(error) => failures.push(format!("{}: {error}", document.name)),
        }
    }
    report("law 3 (exact)", documents.len(), failures);
}

#[test]
fn law_3_an_export_compiles_to_the_stored_state_apart_from_assigned_ids() {
    let temporary = temporary_directory();
    let documents = tier_two();
    let mut failures = Vec::new();
    for document in &documents {
        let definition = document.load();
        let outcome = seed(&definition, temporary.path(), None).and_then(|stored| {
            let export = exported(&stored, &definition, temporary.path(), false)?;
            // Matched to the stored components by name, the new state keeps
            // their IDs (7.2) ...
            let matched = seed(&export, temporary.path(), Some(&stored))?;
            // ... and a fresh instance assigns its own.
            let fresh = seed(&export, temporary.path(), None)?;
            Ok((stored, matched, fresh))
        });
        match outcome {
            Ok((stored, matched, fresh)) => {
                compare(&document.name, &stored, &matched, &mut failures);
                let fresh = with_ids_of(&fresh, &stored, &definition);
                compare(
                    &format!("{} (fresh)", document.name),
                    &stored,
                    &fresh,
                    &mut failures,
                );
            }
            Err(error) => failures.push(format!("{}: {error}", document.name)),
        }
    }
    report("law 3", documents.len(), failures);
}

/// `fresh` with each ID DrasiLib assigned it replaced by the one `stored`
/// has for the same component, step or record namespace.
fn with_ids_of(
    fresh: &DesiredInstance,
    stored: &DesiredInstance,
    definition: &GraphDefinition,
) -> DesiredInstance {
    let instance = instance_id(definition);
    let mut text = serde_json::to_string(fresh).expect("serializable");
    let names = |desired: &DesiredInstance| -> BTreeMap<String, String> {
        desired
            .topology
            .components
            .iter()
            .map(|component| {
                (
                    component.name.to_string(),
                    component.descriptor.id().to_string(),
                )
            })
            .collect()
    };
    // Generated components are named after the component they serve, so
    // their names match once the components they serve do.
    for _ in 0..2 {
        let current: DesiredInstance = serde_json::from_str(&text).expect("a desired state");
        let (old, new) = (names(stored), names(&current));
        let mut replacements = Vec::new();
        for (name, new_id) in &new {
            if let Some(old_id) = old.get(name) {
                if old_id != new_id {
                    replacements.push((new_id.clone(), old_id.clone()));
                }
            }
        }
        for (name, component) in current
            .topology
            .components
            .iter()
            .map(|component| (component.name.to_string(), component))
        {
            let Some(original) = stored
                .topology
                .components
                .iter()
                .find(|stored| stored.name.as_str() == name)
            else {
                continue;
            };
            for port in component.descriptor.ports() {
                let namespace = |id| {
                    drasi_contracts::output::identity::dataset_namespace(
                        &instance,
                        &current.topology.graph_id,
                        id,
                        port.id(),
                    )
                    .ok()
                };
                if let (Some(new), Some(old)) = (
                    namespace(component.descriptor.id()),
                    namespace(original.descriptor.id()),
                ) {
                    replacements.push((new, old));
                }
            }
            replacements.extend(step_ids(component, original));
        }
        for (new, old) in replacements {
            text = text.replace(&new, &old);
        }
    }
    let remapped: DesiredInstance = serde_json::from_str(&text).expect("a desired state");
    // Components and connections are kept in the order of their IDs.
    remapped.normalized().expect("a valid desired state")
}

/// The ID of each step of `fresh` paired with the stored step of its name.
fn step_ids(
    fresh: &drasi_lib::graph::DesiredComponent,
    stored: &drasi_lib::graph::DesiredComponent,
) -> Vec<(String, String)> {
    let steps = |component: &drasi_lib::graph::DesiredComponent| -> BTreeMap<String, String> {
        let Ok(Value::Object(component)) = serde_json::to_value(&component.construction) else {
            return BTreeMap::new();
        };
        let mut found = BTreeMap::new();
        collect_steps(&Value::Object(component), &mut found);
        found
    };
    let (new, old) = (steps(fresh), steps(stored));
    new.into_iter()
        .filter_map(|(name, id)| Some((id, old.get(&name)?.clone())))
        .collect()
}

fn collect_steps(value: &Value, found: &mut BTreeMap<String, String>) {
    match value {
        Value::Object(members) => {
            if let (Some(Value::String(name)), Some(Value::String(id)), Some(_)) = (
                members.get("name"),
                members.get("id"),
                members.get("implementation"),
            ) {
                found.insert(name.clone(), id.clone());
            }
            for member in members.values() {
                collect_steps(member, found);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_steps(item, found);
            }
        }
        _ => {}
    }
}

/// `coverage/normal-form.yaml` is written in spellings an export does not
/// write; its export is the spelling of 3.13.
#[test]
fn the_normal_form_document_exports_in_normal_form() {
    let temporary = temporary_directory();
    let document = tier_two()
        .into_iter()
        .find(|document| document.name == "coverage/normal-form.yaml")
        .expect("the normal form document");
    let definition = document.load();
    let stored = seed(&definition, temporary.path(), None).expect("it seeds");
    let export = exported(&stored, &definition, temporary.path(), false).expect("it exports");
    let value = serde_json::to_value(&export).expect("serializable");
    assert_eq!(value.get("instance"), None);
    assert_eq!(value.get("defaults"), None);
    assert_eq!(value["storage"]["main"].get("temporary"), None);
    assert_eq!(value["storage"]["main"]["version"], "1");
    assert_eq!(
        value["sources"]["orders"]["config"]["password"],
        "${secret:PG_PASSWORD}"
    );
    for field in ["autoStart", "waitForReaders"] {
        assert_eq!(value["sources"]["orders"].get(field), None, "{field}");
    }
    let query = &value["transformers"]["late-orders"];
    for field in ["storage", "publication", "inputMerge"] {
        assert_eq!(query.get(field), None, "{field}");
    }
    assert_eq!(query["bootstrap"], "none");
    assert_eq!(query["inputs"], serde_json::json!(["orders"]));
    assert_eq!(value["reactions"]["log"].get("identity"), None);
    assert_eq!(
        value["reactions"]["log"]["inputs"],
        serde_json::json!(["late-orders"])
    );
}
