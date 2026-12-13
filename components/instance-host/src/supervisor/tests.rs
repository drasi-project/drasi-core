// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use drasi_lib::definition::{
    compile, CompileContext, DefinitionError, GraphDefinition, GraphDefinitionExt,
};
use drasi_lib::management::DesiredInstance;

fn compile_parent(text: &str) -> std::result::Result<DesiredInstance, DefinitionError> {
    let mut factories = FactoryRegistry::standard();
    factories
        .register(Arc::new(SupervisorFactory::default()))
        .expect("registration");
    compile(
        &GraphDefinition::from_yaml(text).expect("definition"),
        &CompileContext::new(&factories, "parent"),
    )
}

fn refusal(text: &str) -> DefinitionError {
    match compile_parent(text) {
        Ok(_) => panic!("the definition must be refused"),
        Err(error) => error,
    }
}

/// The parent fills its own parameters in the nested definition and leaves
/// every other reference, and every kind, for the child: the child's kind is
/// not registered here. The `owner` slot is bound to the `childSupervisor`
/// entry.
#[test]
fn the_parent_checks_only_the_nested_definitions_structure() {
    let desired = compile_parent(
        r#"
version: 1
parameters:
  marker: {default: /private/marker}
services:
  orders:
    kind: drasi.host/local-child
    config:
      manifest:
        version: 3
        instanceId: orders
        stateDir: /private/orders
        definition:
          version: 1
          services:
            plugin:
              kind: fixture/not-registered-here
              config: {marker: "${param:marker}", token: "${env:CHILD_TOKEN}"}
        stopStages: [{kind: quiesce, components: [plugin]}]
"#,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    let component = &desired.topology.components[0];
    let ComponentConstruction::Factory(specification) = &component.construction else {
        panic!("a factory component");
    };
    let Some(ConfigurationValue::Literal(manifest)) = specification.configuration.get("manifest")
    else {
        panic!("a literal manifest");
    };
    assert_eq!(
        manifest["definition"]["services"]["plugin"]["config"],
        serde_json::json!({"marker": "/private/marker", "token": "${env:CHILD_TOKEN}"})
    );
    assert_eq!(
        manifest["stopStages"],
        serde_json::json!([{"kind": "quiesce", "components": ["plugin"]}])
    );
    let owner = &specification.dependencies["owner"];
    assert_eq!(owner.len(), 1);
    assert_eq!(
        desired.topology.resource_configurations[&owner[0]],
        ResourceEntry::ChildSupervisor {}
    );
}

#[test]
fn refusals_name_their_place_in_the_nested_definition() {
    let error = refusal(
        r#"
version: 1
services:
  orders:
    kind: drasi.host/local-child
    config:
      manifest:
        version: 3
        instanceId: orders
        stateDir: /private/orders
        definition:
          version: 1
          parameters: {size: {default: 1}}
          sources:
            feed: {kind: fixture/source, inptus: []}
"#,
    );
    for location in [
        "services.orders.config.manifest.definition.parameters",
        "services.orders.config.manifest.definition.sources.feed.inptus",
    ] {
        assert!(error.at(location).is_some(), "{location}: {error}");
    }
    let error = refusal(
        r#"
version: 1
services:
  orders:
    kind: drasi.host/local-child
    config:
      manifest:
        version: 3
        instanceId: orders
        stateDir: relative/orders
        definition: {version: 1}
"#,
    );
    assert!(
        error
            .issues
            .iter()
            .any(|issue| issue.location.starts_with("services.orders.config")
                && issue.message.contains("absolute")),
        "{error}"
    );
}

/// Only a change to the definition is applied in place; a change to the
/// host settings needs a new child process.
#[test]
fn a_definition_change_is_planned_in_place() {
    let specification = |instance: &str, definition: serde_json::Value| {
        let mut config = HostConfig::empty(instance, format!("/private/{instance}"));
        config.definition = serde_json::from_value(definition).expect("definition");
        SupervisorFactory::default()
            .specification_from_config(
                ComponentId::try_new("831cb937-d2e7-4b9e-88fc-1b923bc77272").expect("id"),
                ConfigurationValue::Literal(serde_json::json!({"manifest": config})),
            )
            .expect("specification")
    };
    let factory = SupervisorFactory::default();
    let current = specification("orders", serde_json::json!({"version": 1}));
    let changed = specification(
        "orders",
        serde_json::json!({"version": 1, "services": {"plugin": {"kind": "fixture/x"}}}),
    );
    assert_eq!(
        factory.plan_update(&current, &changed).expect("plan"),
        ComponentUpdatePlan {
            mode: ComponentUpdateMode::InPlace,
            data: ComponentUpdateData::Preserve,
        }
    );
    let moved = specification("billing", serde_json::json!({"version": 1}));
    assert!(factory
        .plan_update(&current, &moved)
        .unwrap_err()
        .to_string()
        .contains("`replace`"));
}
