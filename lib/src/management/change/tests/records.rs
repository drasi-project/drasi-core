// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The records a state is split into: each reference site in the record its
//! value lands in, every stored fact of a state the low-level API can hold,
//! a change read back as it would be from a journal, and the operations
//! `apply_change` refuses.

use std::collections::BTreeSet;

use drasi_contracts::configuration_change::{
    ChangeRecord, ComponentRecord, ConfigurationOperation, InstanceRecord, RecordKey,
};
use serde_json::json;

use super::*;
use crate::graph::{
    BindingToken, ComponentConstruction, DesiredRelationship, EdgeDefinition, Endpoint,
    PluginIdentity, RecoveryGuarantee, RecoveryRequirement, RecoveryScope,
};
use crate::management::{configuration_records, RecoveryRetirementAuthorization};

const SITES: &str = r#"
version: 1
parameters:
  CAP: {default: 16}
  DIR: {default: /data}
  PORT: {default: 5432}
storage:
  main: {kind: test/indexes, config: {path: "${param:DIR}/indexes"}}
sources:
  orders: {kind: test/source, config: {port: "${param:PORT}"}}
  feed: {kind: test/admitting, admission: {storage: main, capacity: "${param:CAP}"}}
transformers:
  late:
    kind: test/transformer
    inputs: [{from: orders, pipe: {capacity: "${param:CAP}"}}, feed]
"#;

/// Each site of `record`: its field in the definition `desired` was compiled
/// from, and its expression.
fn expressions(desired: &DesiredInstance, record: &ChangeRecord) -> Vec<(String, String)> {
    let references = match record {
        ChangeRecord::Component(record) => &record.references,
        ChangeRecord::Connection(record) => &record.references,
        ChangeRecord::Resource(record) => &record.references,
        ChangeRecord::Instance(_) | ChangeRecord::Graph(_) => return Vec::new(),
    };
    references
        .iter()
        .map(|site| {
            let location = match &site.component {
                Some(component) => {
                    let name = &desired
                        .topology
                        .components
                        .iter()
                        .find(|candidate| candidate.descriptor.id() == component)
                        .unwrap()
                        .name;
                    format!("{}.{name}.{}", section(desired, component), site.field)
                }
                None => site.field.clone(),
            };
            (location, site.expression.clone())
        })
        .collect()
}

fn section(desired: &DesiredInstance, id: &ComponentId) -> &'static str {
    let component = desired
        .topology
        .components
        .iter()
        .find(|candidate| candidate.descriptor.id() == id)
        .unwrap();
    crate::definition::RoleSection::of(component.role).key()
}

#[test]
fn each_reference_site_is_in_the_record_its_value_lands_in() {
    let desired = seed(SITES);
    let records = configuration_records(&desired).unwrap();
    let feed = id(&desired, "feed");
    let site = |field: &str, expression: &str| vec![(field.to_owned(), expression.to_owned())];
    assert_eq!(
        expressions(&desired, &records[&component(&desired, "orders")]),
        site("sources.orders.config.port", "${param:PORT}")
    );
    assert_eq!(
        expressions(
            &desired,
            &records[&connection(&desired, "orders", "out", "late", "in")]
        ),
        site("transformers.late.inputs[0].pipe.capacity", "${param:CAP}")
    );
    // The admission capacity fills the journal and the pipe that reads it.
    assert_eq!(
        expressions(
            &desired,
            &records[&resource(&format!("qos/{feed}/out/main"))]
        ),
        site("sources.feed.admission.capacity", "${param:CAP}")
    );
    assert_eq!(
        expressions(
            &desired,
            &records[&connection(&desired, "feed", "out", "late", "in")]
        ),
        site("sources.feed.admission.capacity", "${param:CAP}")
    );
    // A declared store's site is in its resource, with its declaration.
    assert_eq!(
        expressions(&desired, &records[&resource("storage/main")]),
        site("storage.main.config.path", "${param:DIR}/indexes")
    );
    let total: usize = records
        .values()
        .map(|record| expressions(&desired, record).len())
        .sum();
    assert_eq!(total, desired.configuration.references.len());
    assert_eq!(
        records.keys().take(2).collect::<Vec<_>>(),
        [&RecordKey::Instance, &RecordKey::Graph]
    );
}

/// `base` with every fact a state the low-level API accepts may hold beyond
/// what a definition compiles to.
fn hand_built(base: &DesiredInstance) -> DesiredInstance {
    let mut desired = base.clone();
    let (orders, stock, late, alerts) = (
        id(&desired, "orders"),
        id(&desired, "stock"),
        id(&desired, "late"),
        id(&desired, "alerts"),
    );
    let topology = &mut desired.topology;
    // An object the program built.
    let built = topology
        .components
        .iter_mut()
        .find(|component| component.descriptor.id() == &stock)
        .unwrap();
    built.construction = ComponentConstruction::External {
        binding: BindingToken::generate(),
    };
    // A required connection waiting for a component nothing declares.
    let missing = ComponentId::generate();
    let mut waiting: DesiredRelationship = topology.relationships[0].clone();
    waiting.definition = EdgeDefinition::new(
        Endpoint::new(missing, PortId::try_new("out").unwrap()),
        Endpoint::new(alerts.clone(), PortId::try_new("in").unwrap()),
    );
    topology.boundary_relationships.push(waiting);
    topology.subscriptions.push((orders.clone(), late.clone()));
    topology.subscriptions.sort();
    topology.component_resources.insert(
        late.clone(),
        BTreeSet::from([ResourceId::try_new("host/cache").unwrap()]),
    );
    topology.component_plugins.insert(
        orders.clone(),
        PluginIdentity {
            id: "drasi-source-test".into(),
            version: "1.0.0".into(),
        },
    );
    for guarantees in [
        BTreeSet::from([RecoveryGuarantee::Replay]),
        BTreeSet::from([RecoveryGuarantee::Acceptance]),
    ] {
        topology.recovery_requirements.push(RecoveryRequirement {
            consumer: late.clone(),
            scope: RecoveryScope::MemoryLifetime,
            guarantees,
        });
    }
    desired.retirement = Some(RecoveryRetirementAuthorization {
        from_revision: 3,
        allow_data_loss: true,
        resources: BTreeSet::from([ResourceId::try_new("gone").unwrap()]),
        components: BTreeSet::new(),
    });
    desired
}

#[test]
fn every_fact_of_a_low_level_state_is_in_a_record() {
    let base = seed(scenarios::BASE);
    let built = hand_built(&base);
    assert_eq!(apply_change(&built, &[]).unwrap(), built);
    let operations = diff(&base, &built).unwrap();
    let keys: Vec<RecordKey> = operations.iter().map(|op| op.key()).collect();
    let missing = built.topology.boundary_relationships[0].definition.clone();
    let mut expected = vec![
        component(&base, "orders"),
        component(&base, "stock"),
        component(&base, "late"),
        RecordKey::Connection(drasi_contracts::configuration_change::ConnectionKey {
            consumer: missing.to.component,
            input_port: missing.to.port,
            producer: missing.from.component,
            output_port: missing.from.port,
        }),
    ];
    expected.sort();
    assert_eq!(keys, expected);
    let images: Vec<Value> = operations
        .iter()
        .map(|operation| match operation {
            ConfigurationOperation::Updated { before, after, .. } => {
                json!(leaves(&json(before), &json(after)))
            }
            ConfigurationOperation::Added { record } => json(record),
            ConfigurationOperation::Deleted { .. } => panic!("nothing is deleted"),
        })
        .collect();
    let text = serde_json::to_string(&images).unwrap();
    for fact in [
        "\"/binding\"",
        "\"/hostPlugin\"",
        "\"/subscriptions\"",
        "\"/resources\"",
        "\"/recovery\"",
        "\"unbound\":true",
    ] {
        assert!(text.contains(fact), "{fact} in {text}");
    }
    // The change leaves the retirement authorization to the `retire`
    // directive: applying it keeps the one the state has.
    let applied = apply_change(&base, &operations).unwrap();
    assert_eq!(applied.retirement, None);
    let mut without = built.clone();
    without.retirement = None;
    assert_eq!(applied, without);
    check_laws(&base, &without, &operations);
}

#[test]
fn a_change_read_back_from_its_json_applies_the_same() {
    std::env::set_var("DRASI_CHANGE_TESTS_KEY", "key");
    let before = seed(scenarios::BASE);
    let after = compile_in(scenarios::STORES, Some(&before), &Run::default());
    let operations = diff(&before, &after).unwrap();
    let text = serde_json::to_string(&operations).unwrap();
    let read: Vec<ConfigurationOperation> = serde_json::from_str(&text).unwrap();
    assert_eq!(read, operations);
    assert_eq!(apply_change(&before, &read).unwrap(), after);
}

#[test]
fn an_operation_that_does_not_match_the_state_is_refused() {
    let before = seed(scenarios::BASE);
    let records = configuration_records(&before).unwrap();
    let orders = records[&component(&before, "orders")].clone();
    let ChangeRecord::Component(mut renamed) = orders.clone() else {
        panic!("a component record");
    };
    renamed.name = "renamed".into();
    let renamed = ChangeRecord::Component(renamed);
    let refused = |operations: Vec<ConfigurationOperation>| {
        apply_change(&before, &operations).unwrap_err().to_string()
    };
    assert!(refused(vec![ConfigurationOperation::Added {
        record: orders.clone()
    }])
    .contains("is added, and the configuration already has it"));
    assert!(refused(vec![ConfigurationOperation::Updated {
        before: renamed.clone(),
        after: orders.clone(),
        plan: None,
    }])
    .contains("is updated from a record that differs"));
    assert!(refused(vec![ConfigurationOperation::Deleted {
        before: renamed.clone()
    }])
    .contains("is deleted as a record that differs"));
    let ChangeRecord::Component(other) = renamed else {
        panic!("a component record");
    };
    let other = ChangeRecord::Component(ComponentRecord {
        id: ComponentId::generate(),
        ..other
    });
    assert!(refused(vec![ConfigurationOperation::Deleted {
        before: other.clone()
    }])
    .contains("is deleted, and the configuration lacks it"));
    assert!(refused(vec![ConfigurationOperation::Updated {
        before: orders.clone(),
        after: other,
        plan: None,
    }])
    .contains("changes the record's key"));
    let instance = ChangeRecord::Instance(InstanceRecord::default());
    assert!(refused(vec![ConfigurationOperation::Added {
        record: instance.clone()
    }])
    .contains("the instance record is never added"));
    assert!(
        refused(vec![ConfigurationOperation::Deleted { before: instance }])
            .contains("the instance record is never deleted")
    );
    // An addition that cannot be stored: a component whose name is not one.
    let ChangeRecord::Component(mut nameless) = orders else {
        panic!("a component record");
    };
    let fresh = ComponentId::generate();
    nameless.id = fresh.clone();
    nameless.name = String::new();
    nameless.descriptor = crate::graph::ComponentDescriptor::try_new(fresh, Vec::new()).unwrap();
    assert!(refused(vec![ConfigurationOperation::Added {
        record: ChangeRecord::Component(nameless)
    }])
    .contains("cannot be stored"));
}

#[test]
fn a_fact_that_names_nothing_is_refused() {
    let base = seed(scenarios::BASE);
    let mut desired = base.clone();
    desired
        .topology
        .recovery_requirements
        .push(RecoveryRequirement {
            consumer: ComponentId::generate(),
            scope: RecoveryScope::MemoryLifetime,
            guarantees: BTreeSet::new(),
        });
    let error = diff(&base, &desired).unwrap_err();
    assert!(error
        .to_string()
        .contains("a recovery requirement names component"));
}
