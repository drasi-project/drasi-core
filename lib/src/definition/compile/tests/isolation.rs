// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Isolated components (4.6): the shares each instance runs, the export and the laws,
//! moves between instances (a new component each time) and the refusals, each at its place
//! in the document.

use std::path::Path;

use super::*;
use crate::definition::{export, normalize, ExportOptions};
use crate::management::isolation::share;

const TEMPORARY: &str = "/drasi/tmp";

const ISOLATED: &str = r#"
version: 1
isolation:
  gpu: {description: GPU-bound work}
sources:
  orders: {kind: test.source/source}
  frames: {kind: test.source/source, isolation: gpu}
continuousModels:
  heavy: {kind: test.continuous-model/passthrough, isolation: gpu, inputs: [frames]}
reactions:
  alerts: {kind: test.reaction/reaction, inputs: [orders]}
"#;

/// A host that runs child instances and gives a temporary directory.
static ISOLATING: std::sync::LazyLock<crate::definition::HostFacts> =
    std::sync::LazyLock::new(|| {
        crate::definition::HostFacts::new()
            .with_temporary_directory(Path::new(TEMPORARY))
            .with_child_instances(true)
    });

fn context<'a>(
    component_types: &'a ComponentTypeRegistry,
    providers: &'a ProviderRegistry,
) -> CompileContext<'a> {
    CompileContext::new(component_types, INSTANCE)
        .with_provider_registry(providers)
        .with_host_facts(&ISOLATING)
}

/// The problems of `text` compiled and matched (check point 1) on `host`.
fn matched_on(text: &str, host: &crate::definition::HostFacts) -> DefinitionError {
    let definition = GraphDefinition::from_yaml(text).unwrap();
    let (component_types, providers) = (component_types(), providers());
    let context = CompileContext::new(&component_types, INSTANCE)
        .with_provider_registry(&providers)
        .with_host_facts(host);
    match compile(&definition, &context) {
        Err(error) => error,
        Ok(desired) => crate::definition::check_configuration(
            &desired,
            &crate::definition::CheckContext::new(&component_types, &providers, host),
        )
        .expect_err("the definition is refused"),
    }
}

fn compile_isolated(
    text: &str,
    current: Option<&DesiredInstance>,
) -> std::result::Result<DesiredInstance, DefinitionError> {
    let definition = GraphDefinition::from_yaml(text).unwrap();
    let (component_types, providers) = (component_types(), providers());
    let mut context = context(&component_types, &providers);
    if let Some(current) = current {
        context = context.with_current(current);
    }
    compile(&definition, &context).map(|desired| desired.normalized().unwrap())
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
fn each_instance_runs_its_share_of_an_isolated_definition() {
    let desired = compile_isolated(ISOLATED, None).unwrap();
    assert_eq!(record(&desired, "heavy").isolation.as_deref(), Some("gpu"));
    assert_eq!(
        desired.isolation["gpu"].description.as_deref(),
        Some("GPU-bound work")
    );
    let gpu = share(&desired, Some("gpu"));
    assert_eq!(names(&gpu), ["frames", "heavy"].map(str::to_owned).into());
    assert!(gpu
        .configuration
        .components
        .values()
        .all(|record| record.isolation.is_none()));
    assert!(gpu.isolation.is_empty());
    let local = share(&desired, None);
    assert_eq!(
        names(&local),
        ["alerts", "orders"].map(str::to_owned).into()
    );
    let heavy = id(&desired, "heavy");
    assert!(local
        .topology
        .relationships
        .iter()
        .all(|relationship| relationship.definition.to.component != heavy
            && relationship.definition.from.component != heavy));
    assert_eq!(local.isolation, desired.isolation);
}

#[test]
fn an_export_writes_isolation_and_the_laws_hold() {
    let (component_types, providers) = (component_types(), providers());
    let context = context(&component_types, &providers);
    let definition = GraphDefinition::from_yaml(ISOLATED).unwrap();
    let stored = compile_isolated(ISOLATED, None).unwrap();
    let exported = export(&stored, &context, ExportOptions::default()).unwrap();
    // Law 1.
    assert_eq!(exported, normalize(&definition, &context).unwrap());
    assert_eq!(
        exported.continuous_models["heavy"].isolation.as_deref(),
        Some("gpu")
    );
    assert_eq!(
        serde_json::to_value(&exported.continuous_models["heavy"].inputs).unwrap(),
        json!(["frames"])
    );
    assert_eq!(
        exported
            .components()
            .map(|(_, name, _)| name.as_str())
            .collect::<Vec<_>>(),
        ["frames", "orders", "heavy", "alerts"]
    );
    // Law 2.
    let second = compile(&exported, &context).unwrap().normalized().unwrap();
    assert_eq!(
        export(&second, &context, ExportOptions::default()).unwrap(),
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

    // Out of the group.
    let local =
        compile_isolated(&ISOLATED.replace(", isolation: gpu", ""), Some(&isolated)).unwrap();
    let new = replaced(&isolated, &local);
    assert!(local.configuration.isolation(&new).is_none());
    assert_eq!(local.topology.components.len(), 4);

    // Into the group again, and between groups.
    let back = compile_isolated(ISOLATED, Some(&local)).unwrap();
    assert_eq!(
        back.configuration.isolation(&replaced(&local, &back)),
        Some("gpu")
    );
    let moved = compile_isolated(
        &ISOLATED.replace("isolation: gpu", "isolation: cpu"),
        Some(&isolated),
    )
    .unwrap();
    let new = replaced(&isolated, &moved);
    assert_eq!(moved.configuration.isolation(&new), Some("cpu"));
    assert!(share(&moved, Some("gpu")).topology.components.is_empty());

    // With `id`, the component cannot move.
    let error = compile_isolated(
        &ISOLATED
            .replace("isolation: gpu,", &format!("id: {heavy}, isolation: cpu,"))
            .replace("isolation: gpu}", "isolation: cpu}"),
        Some(&isolated),
    )
    .unwrap_err();
    assert!(
        refused_at(&error, "continuousModels.heavy.isolation").contains("remove `id` to move it")
    );
}

#[test]
fn what_cannot_cross_an_isolation_boundary_is_refused_at_its_field() {
    let refused = |text: &str, location: &str| {
        let error = compile_isolated(text, None).expect_err("the definition is refused");
        refused_at(&error, location)
    };
    // A host that cannot run child instances (M1.n).
    let error = matched_on(
        ISOLATED,
        &crate::definition::HostFacts::new().with_temporary_directory(Path::new(TEMPORARY)),
    );
    let message = refused_at(&error, "continuousModels.heavy.isolation");
    assert!(
        message.contains("does not run child instances"),
        "{message}"
    );
    assert!(message.contains("[M1.n]"), "{message}");
    // No temporary directory for the bridges (M1.m).
    let error = matched_on(
        ISOLATED,
        &crate::definition::HostFacts::new().with_child_instances(true),
    );
    let message = refused_at(&error, "continuousModels.heavy.isolation");
    assert!(message.contains("temporary directory"), "{message}");
    assert!(message.contains("[M1.m]"), "{message}");
    assert!(refused(
        &ISOLATED.replace("isolation: gpu,", "isolation: a/b,"),
        "continuousModels.heavy.isolation"
    )
    .contains("isolation group's name"));
    assert!(refused(
        &ISOLATED.replace("gpu: {description", "g/pu: {description"),
        "isolation.g/pu"
    )
    .contains("isolation group's name"));
    // An input whose producer is in another group, until a bridge can carry it.
    let across = ISOLATED.replace("inputs: [frames]", "inputs: [orders]");
    let message = refused(&across, "continuousModels.heavy.inputs[0]");
    assert!(
        message.contains("cannot read `orders` in another isolation group"),
        "{message}"
    );
    let application = r#"
version: 1
reactions:
  saved: {kind: drasi.reaction/application, isolation: gpu}
"#;
    let definition = GraphDefinition::from_yaml(application).unwrap();
    let (component_types, providers) = (component_types(), providers());
    let error = compile(&definition, &context(&component_types, &providers)).unwrap_err();
    assert!(
        refused_at(&error, "reactions.saved.isolation").contains("component of the program itself")
    );
}

#[test]
fn an_authored_name_with_a_reserved_prefix_is_refused_at_the_name() {
    let definition = GraphDefinition::from_yaml(
        "version: 1\nsources:\n  drasi-server.orders: {kind: test.source/source}\n",
    )
    .unwrap();
    let (component_types, providers) = (component_types(), providers());
    let owners = BTreeSet::from(["drasi-server".to_owned()]);
    let context = context(&component_types, &providers).with_host_owners(&owners);
    let error = compile(&definition, &context).unwrap_err();
    assert!(refused_at(&error, "sources.drasi-server.orders").contains("reserved"));
}

/// M1: a logged graph has one line of writes, which one process makes. A group that nothing
/// runs in is no fault.
#[test]
fn m1_a_logged_graph_has_no_isolated_component() {
    let logged = format!("{ISOLATED}graph: {{kind: logged, stateStore: main}}\n");
    let error = compile_isolated(&logged, None).unwrap_err();
    let places: Vec<_> = error.issues.iter().map(|it| it.location.as_str()).collect();
    let isolated = ["sources.frames.isolation", "continuousModels.heavy.isolation"];
    assert_eq!(places, isolated, "{error}");
    for issue in &error.issues {
        assert!(issue.message.contains("one process"), "{}", issue.message);
    }
    compile_isolated(&logged.replace(", isolation: gpu", ""), None).unwrap();
}
