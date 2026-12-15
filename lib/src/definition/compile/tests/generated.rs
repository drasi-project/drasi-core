// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Generated components: scheduled sources (4.5).

use super::*;

fn generated(desired: &DesiredInstance, name: String) -> &DesiredComponent {
    component(desired, &name)
}

#[test]
fn a_request_allocates_the_scheduled_source_from_its_owner() {
    let definition = GraphDefinition::from_yaml(
        "version: 1\nsources:\n  orders: {kind: test.source/feed}\ncontinuousModels:\n  due: {kind: test.continuous-model/scheduled, inputs: [orders]}\n",
    )
    .unwrap();
    let factories = factories();
    let context = CompileContext::new(&factories, INSTANCE);
    let mut ids = ComponentIds::for_request(false, None);
    let desired = super::super::compile_with_ids(&definition, &context, &mut ids).unwrap();
    let due = id(&desired, "due");
    let source = generated(&desired, format!("__internal/{due}/scheduled"));
    assert_eq!(
        source.descriptor.id(),
        &ComponentId::derive_owned(&due, QUERY_SCHEDULED_HELPER).unwrap()
    );
    // A recompile against the stored state keeps the generated ID, and
    // authored entries never match a generated component.
    let again = compile_against(
        "version: 1\nsources:\n  orders: {kind: test.source/feed}\ncontinuousModels:\n  due: {kind: test.continuous-model/scheduled, inputs: [orders]}\n",
        Some(&desired),
        &[],
    )
    .unwrap();
    assert_eq!(
        generated(&again, format!("__internal/{due}/scheduled"))
            .descriptor
            .id(),
        source.descriptor.id()
    );
    assert_eq!(
        again.topology.components.len(),
        desired.topology.components.len()
    );
}

#[test]
fn a_component_that_asks_for_scheduled_work_gets_a_scheduled_source() {
    let desired = compile_yaml(
        r#"
version: 1
sources:
  orders: {kind: test.source/feed}
continuousModels:
  due: {kind: test.continuous-model/scheduled, inputs: [orders]}
"#,
    )
    .unwrap();
    let due = id(&desired, "due");
    let scheduling = ResourceId::try_new(format!("scheduling/{due}")).unwrap();
    assert_eq!(
        desired.topology.resource_configurations[&scheduling],
        ResourceEntry::Scheduling {
            component: due.clone()
        }
    );
    assert_eq!(
        desired.configuration.resource_origins[&scheduling],
        ResourceOrigin::Slot {
            component: due.clone(),
            slot: "scheduling".into()
        }
    );
    let ComponentConstruction::Factory(served) = &component(&desired, "due").construction else {
        panic!("due has a factory");
    };
    assert_eq!(
        served.dependencies,
        BTreeMap::from([(Arc::from("scheduling"), vec![scheduling.clone()])])
    );
    let source = generated(&desired, format!("__internal/{due}/scheduled"));
    let source_id = source.descriptor.id().clone();
    assert_eq!(
        source_id,
        ComponentId::derive_owned(&due, QUERY_SCHEDULED_HELPER).unwrap()
    );
    assert_eq!(
        desired.configuration.origin(&source_id).cloned(),
        Some(GeneratedFor {
            component: due.clone(),
            field: "scheduling".into()
        })
    );
    assert_eq!(source.role, ComponentRole::Source);
    assert_eq!(
        source.streams,
        BTreeMap::from([(
            PortId::try_new("out").unwrap(),
            StreamId::try_new(format!("{source_id}/out")).unwrap()
        )])
    );
    let ComponentConstruction::Factory(specification) = &source.construction else {
        panic!("the scheduled source has a factory");
    };
    assert_eq!(
        specification.implementation.name.as_ref(),
        "drasi.source/query-scheduled"
    );
    assert_eq!(
        specification.dependencies,
        BTreeMap::from([(Arc::from("scheduling"), vec![scheduling])])
    );
    let edge = desired
        .topology
        .relationships
        .iter()
        .find(|edge| edge.definition.from.component == source_id)
        .unwrap();
    assert_eq!(edge.definition.to, endpoint(&due, "in"));
    assert_eq!(edge.pipe, DesiredPipe::Bounded { capacity: 32 });
    assert_eq!(edge.policy.initial_state, Some(false));
    assert_eq!(edge.policy.activation, ActivationCoupling::RequiresRunning);
    assert!(edge.policy.propagate_failure && edge.policy.fence_producer_on_failure);

    // The source starts with the component it serves.
    let desired = compile_yaml(
        "version: 1\nsources:\n  orders: {kind: test.source/feed}\ncontinuousModels:\n  later: {kind: test.continuous-model/scheduled, inputs: [orders], autoStart: false}\n",
    )
    .unwrap();
    let later = id(&desired, "later");
    assert!(
        !generated(&desired, format!("__internal/{later}/scheduled"))
            .lifecycle
            .auto_start
    );
}

#[test]
fn a_definition_cannot_name_an_internal_kind() {
    let error =
        compile_yaml("version: 1\nsources:\n  tick: {kind: drasi.source/query-scheduled}\n")
            .unwrap_err();
    assert!(refused_at(&error, "sources.tick.kind").contains("is internal"));
}
