// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Isolated components (4.6): the generated bridge pairs, the shares each
//! instance runs, the export and the laws, moves between instances (a new
//! component each time) and the refusals, each at its place in the
//! document.

use std::path::Path;

use super::*;
use crate::definition::{export, normalize, ExportOptions};
use crate::management::isolation::{place_bridges, share};

const TEMPORARY: &str = "/drasi/tmp";

const ISOLATED: &str = r#"
version: 1
isolation:
  gpu: {description: GPU-bound work}
sources:
  orders: {kind: test/source}
transformers:
  heavy: {kind: test/passthrough, isolation: gpu, inputs: [orders]}
reactions:
  alerts: {kind: test/reaction, inputs: [heavy]}
"#;

fn context<'a>(
    factories: &'a FactoryRegistry,
    providers: &'a ProviderRegistry,
) -> CompileContext<'a> {
    CompileContext::new(factories, INSTANCE)
        .with_provider_registry(providers)
        .with_temporary_directory(Path::new(TEMPORARY))
        .with_isolation(true)
}

fn compile_isolated(
    text: &str,
    current: Option<&DesiredInstance>,
) -> std::result::Result<DesiredInstance, DefinitionError> {
    let definition = GraphDefinition::from_yaml(text).unwrap();
    let (factories, providers) = (factories(), providers());
    let mut context = context(&factories, &providers);
    if let Some(current) = current {
        context = context.with_current(current);
    }
    compile(&definition, &context).map(|desired| desired.normalized().unwrap())
}

/// The bridge components generated for the input of `reader`: its source
/// and its reaction.
fn bridges<'d>(
    desired: &'d DesiredInstance,
    reader: &str,
) -> (&'d DesiredComponent, &'d DesiredComponent) {
    let reader = id(desired, reader);
    let generated: Vec<_> = desired
        .topology
        .components
        .iter()
        .filter(|component| {
            desired
                .configuration
                .origin(component.descriptor.id())
                .is_some_and(|origin| origin.component == reader)
        })
        .collect();
    assert_eq!(generated.len(), 2, "one bridge pair for the one input");
    let source = generated
        .iter()
        .find(|component| component.role == ComponentRole::Source)
        .unwrap();
    let reaction = generated
        .iter()
        .find(|component| component.role == ComponentRole::Reaction)
        .unwrap();
    (source, reaction)
}

fn setting(component: &DesiredComponent, key: &str) -> Value {
    match &component.construction {
        ComponentConstruction::Factory(specification) => specification.configuration[key]
            .literal()
            .unwrap_or_else(|| panic!("`{key}` is literal")),
        ComponentConstruction::External { .. } => panic!("a bridge has a factory"),
    }
}

fn names(desired: &DesiredInstance) -> BTreeSet<String> {
    desired
        .topology
        .components
        .iter()
        .map(|component| component.name.to_string())
        .collect()
}

#[test]
fn a_connection_across_an_isolation_boundary_reads_through_a_generated_bridge_pair() {
    let desired = compile_isolated(ISOLATED, None).unwrap();
    let (orders, heavy, alerts) = (
        id(&desired, "orders"),
        id(&desired, "heavy"),
        id(&desired, "alerts"),
    );
    assert_eq!(record(&desired, "heavy").isolation.as_deref(), Some("gpu"));
    assert_eq!(
        desired.isolation["gpu"].description.as_deref(),
        Some("GPU-bound work")
    );

    // Into the group: orders -> reaction (parent), source (gpu) -> heavy.
    let (source, reaction) = bridges(&desired, "heavy");
    let (source_id, reaction_id) = (source.descriptor.id(), reaction.descriptor.id());
    assert_eq!(desired.configuration.isolation(source_id), Some("gpu"));
    assert_eq!(desired.configuration.isolation(reaction_id), None);
    let edges: Vec<_> = desired
        .topology
        .relationships
        .iter()
        .map(|relationship| &relationship.definition)
        .collect();
    assert!(edges.contains(&&EdgeDefinition::new(
        endpoint(&orders, "out"),
        endpoint(reaction_id, "in")
    )));
    assert!(edges.contains(&&EdgeDefinition::new(
        endpoint(source_id, "out"),
        endpoint(&heavy, "in")
    )));
    assert!(!edges
        .iter()
        .any(|edge| edge.from.component == orders && edge.to.component == heavy));
    // The bridge reaction asks for the producer's current contents as the
    // reader asks for them, so starting state crosses the boundary.
    let policy = |from: &ComponentId, to: &ComponentId| {
        desired
            .topology
            .relationships
            .iter()
            .find(|relationship| {
                &relationship.definition.from.component == from
                    && &relationship.definition.to.component == to
            })
            .map(|relationship| relationship.policy.clone())
            .unwrap()
    };
    let (carried, read) = (policy(&orders, reaction_id), policy(source_id, &heavy));
    assert_eq!(carried.initial_state, read.initial_state);
    assert_eq!(carried.activation, read.activation);
    assert_ne!(read.initial_state, Some(false));
    // The reader's derived settings name the bridge it reads.
    assert_eq!(
        configuration(&desired, "heavy")["inputs"],
        literal(json!([{"component": source_id.to_string(), "port": "out"}]))
    );
    assert_eq!(setting(source, "stream"), json!(format!("{source_id}/out")));
    assert_eq!(
        setting(source, "peerStream"),
        json!(format!("{orders}/out"))
    );
    assert_eq!(setting(reaction, "profile"), json!("volatile"));
    assert_eq!(setting(source, "receiverInstance"), json!(INSTANCE));
    assert_eq!(setting(reaction, "senderInstance"), json!(INSTANCE));
    assert_eq!(
        setting(source, "namespace"),
        json!({"version": 1, "sourcePrefixes": [orders.to_string()]})
    );

    // Out of the group: a passthrough carries the namespaces of its inputs.
    let (back, _) = bridges(&desired, "alerts");
    assert_eq!(
        setting(back, "namespace"),
        json!({"version": 1, "sourcePrefixes": [orders.to_string()]})
    );
    assert_eq!(desired.configuration.isolation(back.descriptor.id()), None);

    // Each instance runs its share; a group's components are its own.
    let gpu = share(&desired, Some("gpu"));
    assert!(names(&gpu).contains("heavy") && names(&gpu).len() == 3);
    assert!(gpu
        .configuration
        .components
        .values()
        .all(|record| record.isolation.is_none()));
    assert!(gpu.isolation.is_empty());
    let local = share(&desired, None);
    assert!(!names(&local).contains("heavy") && names(&local).len() == 4);
    assert!(local
        .topology
        .relationships
        .iter()
        .all(|relationship| relationship.definition.to.component != heavy
            && relationship.definition.from.component != heavy));
    assert!(names(&local).contains("alerts"));
    assert_eq!(local.isolation, desired.isolation);
    let _ = alerts;

    // A run puts the bridge sockets in its own directory.
    let mut placed = share(&desired, Some("gpu"));
    place_bridges(&mut placed, &desired, &mut || {
        Ok(Path::new("/run/db").to_path_buf())
    })
    .unwrap();
    let (source, _) = bridges(&desired, "heavy");
    let placed_source = component(&placed, source.name.as_str());
    let transport = setting(placed_source, "transport");
    assert!(transport["dataPath"]
        .as_str()
        .unwrap()
        .starts_with("/run/db/"));
}

#[test]
fn an_export_writes_isolation_never_the_bridges_and_the_laws_hold() {
    let (factories, providers) = (factories(), providers());
    let context = context(&factories, &providers);
    let definition = GraphDefinition::from_yaml(ISOLATED).unwrap();
    let stored = compile_isolated(ISOLATED, None).unwrap();
    let exported = export(&stored, &context, ExportOptions { exact: false }).unwrap();
    // Law 1.
    assert_eq!(exported, normalize(&definition, &context).unwrap());
    assert_eq!(
        exported.transformers["heavy"].isolation.as_deref(),
        Some("gpu")
    );
    assert_eq!(
        serde_json::to_value(&exported.transformers["heavy"].inputs).unwrap(),
        json!(["orders"])
    );
    assert_eq!(
        exported
            .components()
            .map(|(_, name, _)| name.as_str())
            .collect::<Vec<_>>(),
        ["orders", "heavy", "alerts"]
    );
    // Law 2.
    let second = compile(&exported, &context).unwrap().normalized().unwrap();
    assert_eq!(
        export(&second, &context, ExportOptions { exact: false }).unwrap(),
        exported
    );
    // Laws 3 and 4.
    let again = compile(&exported, &context.with_current(&stored))
        .unwrap()
        .normalized()
        .unwrap();
    assert_eq!(again, stored);
    assert!(crate::management::diff(&stored, &again).unwrap().is_empty());
}

/// Moving a component to another instance deletes it and creates a new
/// one: a removal and an addition with a new ID, as for a kind change
/// without `id` (4.6, 7.2).
#[test]
fn a_component_that_moves_into_out_of_or_between_groups_is_a_new_component() {
    use drasi_contracts::configuration_change::{ChangeRecord, ConfigurationOperation};
    let isolated = compile_isolated(ISOLATED, None).unwrap();
    let heavy = id(&isolated, "heavy");
    let replaced = |before: &DesiredInstance, after: &DesiredInstance| {
        let new = id(after, "heavy");
        let old = id(before, "heavy");
        assert_ne!(new, old);
        let operations = crate::management::diff(before, after).unwrap();
        assert!(operations.iter().any(|operation| matches!(
            operation,
            ConfigurationOperation::Deleted { before: ChangeRecord::Component(record) }
                if record.id == old
        )));
        assert!(operations.iter().any(|operation| matches!(
            operation,
            ConfigurationOperation::Added { record: ChangeRecord::Component(record) }
                if record.id == new
        )));
        new
    };

    // Out of the group: the bridges go with the old component.
    let local =
        compile_isolated(&ISOLATED.replace(", isolation: gpu", ""), Some(&isolated)).unwrap();
    let new = replaced(&isolated, &local);
    assert!(local.configuration.isolation(&new).is_none());
    assert_eq!(local.topology.components.len(), 3);

    // Into the group again, and between groups.
    let back = compile_isolated(ISOLATED, Some(&local)).unwrap();
    assert_eq!(
        back.configuration.isolation(&replaced(&local, &back)),
        Some("gpu")
    );
    let moved = compile_isolated(
        &ISOLATED.replace("isolation: gpu,", "isolation: cpu,"),
        Some(&isolated),
    )
    .unwrap();
    let new = replaced(&isolated, &moved);
    assert_eq!(moved.configuration.isolation(&new), Some("cpu"));
    assert!(share(&moved, Some("gpu")).topology.components.is_empty());

    // With `id`, the component cannot move.
    let error = compile_isolated(
        &ISOLATED.replace("isolation: gpu,", &format!("id: {heavy}, isolation: cpu,")),
        Some(&isolated),
    )
    .unwrap_err();
    assert!(refused_at(&error, "transformers.heavy.isolation").contains("remove `id` to move it"));
}

#[test]
fn what_cannot_cross_an_isolation_boundary_is_refused_at_its_field() {
    let refused = |text: &str, location: &str| {
        let error = compile_isolated(text, None).expect_err("the definition is refused");
        refused_at(&error, location)
    };
    // A host that cannot run child instances.
    let error = compile_yaml(ISOLATED).unwrap_err();
    assert!(
        refused_at(&error, "transformers.heavy.isolation").contains("cannot run child instances")
    );
    // No temporary directory for the bridges.
    let definition = GraphDefinition::from_yaml(ISOLATED).unwrap();
    let (factories, providers) = (factories(), providers());
    let error = compile(
        &definition,
        &CompileContext::new(&factories, INSTANCE)
            .with_provider_registry(&providers)
            .with_isolation(true),
    )
    .unwrap_err();
    assert!(refused_at(&error, "transformers.heavy.isolation").contains("temporary directory"));
    assert!(refused(
        &ISOLATED.replace("isolation: gpu,", "isolation: a/b,"),
        "transformers.heavy.isolation"
    )
    .contains("isolation group's name"));
    assert!(refused(
        &ISOLATED.replace("gpu: {description", "g/pu: {description"),
        "isolation.g/pu"
    )
    .contains("isolation group's name"));
    let qos = ISOLATED
        .replace(
            "inputs: [orders]}",
            "inputs: [{from: orders, pipe: {kind: qos, storage: main, capacity: 8}}]}",
        )
        .replace(
            "sources:",
            "storage:\n  main: {kind: test/indexes, config: {path: /data}}\nsources:",
        );
    assert!(refused(&qos, "transformers.heavy.inputs[0].pipe.kind").contains("volatile bridge"));
    let control = ISOLATED.replace(
        "inputs: [orders]}",
        "inputs: [orders], controlInputs: [orders]}",
    );
    assert!(refused(&control, "transformers.heavy.controlInputs[0]")
        .contains("does not cross an isolation boundary"));
    let application = r#"
version: 1
reactions:
  saved: {kind: application, isolation: gpu}
"#;
    let definition = GraphDefinition::from_yaml(application).unwrap();
    let names = BTreeSet::from(["saved".to_owned()]);
    let error = compile(
        &definition,
        &context(&factories, &providers).with_application_components(&names),
    )
    .unwrap_err();
    assert!(refused_at(&error, "reactions.saved.isolation").contains("application component"));
}
