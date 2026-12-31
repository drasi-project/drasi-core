// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The store and the identity provider of a component (5.3), and the fields that do not
//! apply to it (3.3).

use super::*;

fn resource(name: impl Into<String>) -> ResourceId {
    ResourceId::try_new(name.into()).unwrap()
}

fn dependencies<'d>(
    desired: &'d DesiredInstance,
    name: &str,
) -> &'d BTreeMap<Arc<str>, Vec<ResourceId>> {
    match &component(desired, name).construction {
        ComponentConstruction::Factory(specification) => &specification.dependencies,
        ComponentConstruction::External { .. } => panic!("`{name}` has no type"),
    }
}

const SLOTS: &str = r#"
version: 1
defaults:
  identity: login
stateStores:
  main: {kind: test.state-store/indexes, config: {path: /data}}
  unused: {kind: test.state-store/indexes, config: {path: /other}}
identityProviders:
  login: {kind: test.identity-provider/identity}
sources:
  orders: {kind: test.source/feed}
  tracked: {kind: test.source/stored, stateStore: main}
continuousModels:
  totals:
    kind: test.continuous-model/stateful
    stateStore: main
    inputs: [orders]
reactions:
  alerts:
    kind: test.reaction/stored
    stateStore: main
    inputs: [totals]
"#;

#[test]
fn a_component_is_bound_to_its_store_and_its_identity_provider() {
    let desired = compile_yaml(SLOTS).unwrap();
    let topology = &desired.topology;
    let main = resource("state-store/main");
    assert_eq!(
        dependencies(&desired, "totals"),
        &BTreeMap::from([
            (
                Arc::from("identity"),
                vec![resource("identity-provider/login")]
            ),
            (Arc::from("state"), vec![main.clone()]),
        ])
    );
    for name in ["alerts", "tracked"] {
        assert_eq!(
            dependencies(&desired, name),
            &BTreeMap::from([(Arc::from("state"), vec![main.clone()])])
        );
    }
    let declared = topology.resources.iter();
    let mut declared = declared.filter(|declared| declared.id == main);
    assert_eq!(
        declared.next().unwrap().purpose,
        ResourcePurpose::StateStore
    );
    assert_eq!(
        desired.configuration.resource_origins[&main],
        ResourceOrigin::Provider {
            role: crate::definition::ResourceRole::StateStore,
            name: "main".into()
        }
    );
    // Only stores in use have entries.
    assert!(topology.resource_configurations.contains_key(&main));
    assert!(!topology
        .resource_configurations
        .contains_key(&resource("state-store/unused")));
    assert!(!topology
        .resource_configurations
        .contains_key(&resource("state-store/memory")));
}

#[test]
fn a_component_in_memory_has_no_store_and_identity_none_has_no_provider() {
    let desired = compile_yaml(
        r#"
version: 1
defaults: {identity: login}
identityProviders:
  login: {kind: test.identity-provider/identity}
sources:
  orders: {kind: test.source/feed}
continuousModels:
  totals: {kind: test.continuous-model/stateful, identity: none, inputs: [orders]}
"#,
    )
    .unwrap();
    // The indexes are in memory, and `identity: none` takes none from `defaults`.
    assert!(dependencies(&desired, "totals").is_empty());
    assert!(!desired
        .topology
        .resource_configurations
        .contains_key(&resource("state-store/memory")));
}

#[test]
fn fields_a_component_cannot_use_are_refused() {
    let error = compile_yaml(
        r#"
version: 1
identityProviders:
  login: {kind: test.identity-provider/identity}
sources:
  orders: {kind: test.source/feed, stateStore: memory}
continuousModels:
  plain:
    kind: test.continuous-model/model
    identity: login
    inputs: [orders]
"#,
    )
    .unwrap_err();
    assert_eq!(
        refused_at(&error, "continuousModels.plain.identity"),
        "kind `test.continuous-model/model` takes no credentials"
    );
    assert_eq!(
        refused_at(&error, "sources.orders.stateStore"),
        "kind `test.source/feed` keeps no state"
    );
    assert_eq!(error.issues.len(), 2, "{error}");
}
