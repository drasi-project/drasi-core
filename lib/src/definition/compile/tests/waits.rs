// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A part that is absent is a wait, not a fault (`lib/spec/graph_topology.qnt`,
//! T1-T4): the entry is accepted, kept as written, and resolved by the
//! request that adds the part.

use super::*;
use crate::definition::{export, normalize, ExportOptions};
use crate::management::{AwaitedInput, Awaiting};

const WAITING: &str = r#"
version: 1
sources:
  stock: {kind: test.source/feed}
continuousModels:
  late:
    kind: test.continuous-model/model
    inputs: [stock, orders, returns.out, {from: refunds, pipe: {kind: bounded, capacity: 4}}]
"#;

fn merge(
    text: &str,
    current: &DesiredInstance,
) -> std::result::Result<DesiredInstance, DefinitionError> {
    let definition = GraphDefinition::from_yaml(text).unwrap();
    let (factories, providers) = (factories(), providers());
    let context = CompileContext::new(&factories, INSTANCE)
        .with_provider_registry(&providers)
        .with_current(current);
    let mut ids = ComponentIds::for_request(false, None);
    let compiled = crate::definition::compile_merge(&definition, &context, &mut ids)?;
    Ok(crate::management::apply::overlay(current, compiled)
        .normalized()
        .unwrap())
}

#[test]
fn an_input_from_an_absent_producer_is_kept_as_written_at_its_place() {
    let desired = compile_yaml(WAITING).unwrap();
    let awaiting = &record(&desired, "late").awaiting;
    let written = GraphDefinition::from_yaml(WAITING)
        .unwrap()
        .continuous_models["late"]
        .inputs
        .clone();
    assert_eq!(
        awaiting,
        &Awaiting {
            inputs: vec![
                AwaitedInput {
                    position: 1,
                    entry: written[1].clone(),
                    producer: None,
                },
                AwaitedInput {
                    position: 2,
                    entry: written[2].clone(),
                    producer: None,
                },
                AwaitedInput {
                    position: 3,
                    entry: written[3].clone(),
                    producer: None,
                },
            ],
            bootstrap: None,
            scope: Default::default(),
        }
    );
    // Only the input from `stock` is connected.
    assert_eq!(
        desired
            .topology
            .relationships
            .iter()
            .filter(|edge| edge.definition.to.component == id(&desired, "late"))
            .count(),
        1
    );
    // The export writes the inputs as written, and applying it changes
    // nothing.
    let (factories, providers) = (factories(), providers());
    let context = CompileContext::new(&factories, INSTANCE).with_provider_registry(&providers);
    let exported = export(&desired, &context, ExportOptions::default()).unwrap();
    assert_eq!(exported.continuous_models["late"].inputs, written);
    let definition = GraphDefinition::from_yaml(WAITING).unwrap();
    assert_eq!(exported, normalize(&definition, &context).unwrap());
    let again = compile(&exported, &context.with_current(&desired))
        .unwrap()
        .normalized()
        .unwrap();
    assert_eq!(again, desired.clone().normalized().unwrap());
}

#[test]
fn a_waiting_input_still_has_its_own_faults_refused() {
    let error = compile_yaml(
        r#"
version: 1
continuousModels:
  late:
    kind: test.continuous-model/model
    inputs:
      - {from: orders, toPort: nowhere}
      - {from: orders, pipe: {kind: bounded, stateStore: memory}}
      - {from: orders, pipe: {kind: qos, capacity: 0}}
"#,
    )
    .unwrap_err();
    assert!(refused_at(&error, "continuousModels.late.inputs[0].toPort").contains("`nowhere`"));
    assert!(
        refused_at(&error, "continuousModels.late.inputs[1].pipe.stateStore")
            .contains("does not apply to a bounded pipe")
    );
    assert!(
        refused_at(&error, "continuousModels.late.inputs[2].pipe.stateStore")
            .contains("names its `stateStore`")
    );
    assert_eq!(
        refused_at(&error, "continuousModels.late.inputs[2].pipe.capacity"),
        "capacity is at least 1"
    );
}

#[test]
fn a_merge_that_adds_the_producer_connects_the_waiting_input_and_keeps_its_id() {
    let current = compile_yaml(WAITING).unwrap();
    let late = id(&current, "late");
    let next = merge(
        "version: 1\nsources:\n  orders: {kind: test.source/feed}\n",
        &current,
    )
    .unwrap();
    assert_eq!(
        id(&next, "late"),
        late,
        "the arrival does not change the ID"
    );
    assert_eq!(
        relationship(&next, "orders", "late").definition.from,
        endpoint(&id(&next, "orders"), "out")
    );
    let awaiting = &record(&next, "late").awaiting;
    assert_eq!(
        awaiting
            .inputs
            .iter()
            .map(|input| input.position)
            .collect::<Vec<_>>(),
        [2, 3],
        "`returns` and `refunds` still wait"
    );
    // Bound once by ID: a rename of `orders` with its `id` keeps the
    // connection, and a new `orders` does not take it.
    let orders = id(&next, "orders");
    let renamed = merge(
        &format!("version: 1\nsources:\n  sales: {{kind: test.source/feed, id: {orders}}}\n"),
        &next,
    )
    .unwrap();
    let renamed = merge(
        "version: 1\nsources:\n  orders: {kind: test.source/feed}\n",
        &renamed,
    )
    .unwrap();
    assert_eq!(id(&renamed, "sales"), orders);
    assert_eq!(
        relationship(&renamed, "sales", "late")
            .definition
            .from
            .component,
        orders
    );
    let new_orders = id(&renamed, "orders");
    assert!(renamed
        .topology
        .relationships
        .iter()
        .all(|edge| edge.definition.from.component != new_orders
            || edge.definition.to.component != late));
}

#[test]
fn a_dotted_name_waits_for_the_component_before_its_last_dot() {
    let current = compile_yaml(WAITING).unwrap();
    let next = merge(
        "version: 1\nsources:\n  returns: {kind: test.source/feed}\n",
        &current,
    )
    .unwrap();
    assert_eq!(
        relationship(&next, "returns", "late").definition.from,
        endpoint(&id(&next, "returns"), "out")
    );
}

#[test]
fn an_absent_store_or_identity_provider_is_bound_by_its_id() {
    let desired = compile_yaml(
        r#"
version: 1
sources:
  orders: {kind: test.source/feed}
  api: {kind: test.source/needs-identity, identity: corp}
continuousModels:
  big: {kind: test.continuous-model/stateful, stateStore: disk, inputs: [orders]}
"#,
    )
    .unwrap();
    // `big`'s processing state is kept in the store it names.
    let processing = desired
        .topology
        .resource_dependencies
        .iter()
        .find(|(resource, _)| resource.as_str().starts_with("processing/"))
        .map(|(_, dependencies)| dependencies)
        .expect("a processing resource");
    assert!(
        processing
            .keys()
            .any(|resource| resource.as_str() == "state-store/disk"),
        "{processing:?}"
    );
    assert!(desired
        .topology
        .resources
        .iter()
        .all(|resource| resource.id.as_str() != "state-store/disk"));
    match &component(&desired, "api").construction {
        ComponentConstruction::Factory(specification) => assert!(specification
            .dependencies
            .values()
            .flatten()
            .any(|resource| resource.as_str() == "identity-provider/corp")),
        ComponentConstruction::External { .. } => panic!("`api` has no factory"),
    }
}

#[test]
fn a_cycle_closed_through_a_waiting_name_is_refused_at_the_closing_entry() {
    let current = compile_yaml(
        "version: 1\ncontinuousModels:\n  a: {kind: test.continuous-model/model, inputs: [b]}\n",
    )
    .unwrap();
    let error = merge(
        "version: 1\ncontinuousModels:\n  b: {kind: test.continuous-model/model, inputs: [a]}\n",
        &current,
    )
    .unwrap_err();
    assert!(error.to_string().contains("cycle"), "{error}");
    assert!(
        error
            .issues
            .iter()
            .any(|issue| issue.location.starts_with("continuousModels.b")),
        "{error}"
    );
}
