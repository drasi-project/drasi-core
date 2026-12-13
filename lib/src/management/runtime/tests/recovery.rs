// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::super::*;

struct TestService(ComponentDescriptor);

#[async_trait]
impl Component for TestService {
    fn description(&self) -> crate::graph::ComponentDescription {
        crate::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.0
    }
    crate::passive_component_lifecycle!();
}

#[async_trait]
impl Service for TestService {
    async fn run(&mut self) -> anyhow::Result<()> {
        std::future::pending().await
    }
}

fn component(number: u128) -> ComponentId {
    ComponentId::from_uuid(uuid::Uuid::from_u128(number))
}

fn definition(ids: &[(u128, &str)]) -> DesiredTopology {
    let mut builder = Graph::builder("managed-recovery");
    for (number, name) in ids {
        builder = builder.service(
            ComponentName::try_new(*name).unwrap(),
            Box::new(TestService(
                ComponentDescriptor::try_new(component(*number), vec![]).unwrap(),
            )),
        );
    }
    builder
        .build()
        .unwrap()
        .snapshot()
        .select(GraphSelection::All)
        .unwrap()
}

fn requirement(number: u128) -> RecoveryRequirement {
    RecoveryRequirement {
        subscriber: component(number),
        scope: RecoveryScope::MemoryLifetime,
        guarantees: [RecoveryGuarantee::Acceptance].into(),
    }
}

fn connected_definition(ids: &[(u128, &str)]) -> DesiredTopology {
    let mut topology = definition(ids);
    for node in &mut topology.components {
        node.descriptor = ComponentDescriptor::try_new(
            node.descriptor.id().clone(),
            [("in", PortDirection::Input), ("out", PortDirection::Output)]
                .into_iter()
                .map(|(port, direction)| {
                    PortDescriptor::new(
                        PortId::try_new(port).unwrap(),
                        direction,
                        GraphChangeCodec::schema().descriptor().clone(),
                        PipeRequirements::default(),
                    )
                })
                .collect(),
        )
        .unwrap();
        node.role = ComponentRole::ContinuousModel;
        node.streams.insert(
            PortId::try_new("out").unwrap(),
            StreamId::try_new(format!("{}/out", node.descriptor.id())).unwrap(),
        );
    }
    topology
}

fn relationship(from: u128, to: u128) -> DesiredRelationship {
    DesiredRelationship {
        definition: EdgeDefinition::new(
            Endpoint::new(component(from), PortId::try_new("out").unwrap()),
            Endpoint::new(component(to), PortId::try_new("in").unwrap()),
        ),
        policy: RelationshipPolicy::default(),
        pipe: DesiredPipe::Bounded { capacity: 8 },
    }
}

#[test]
fn managed_composition_tracks_edge_ownership_across_binding() {
    let owned = relationship(1, 2);
    let unmanaged = relationship(3, 4);
    let mut previous = connected_definition(&[(1, "producer"), (2, "subscriber")]);
    previous.boundary_relationships.push(owned.clone());
    let mut current = connected_definition(&[
        (1, "producer"),
        (2, "subscriber"),
        (3, "manual-producer"),
        (4, "manual-subscriber"),
    ]);
    current.relationships = vec![owned, unmanaged.clone()];
    let mut desired = previous.clone();
    let repeated = compose_definition(current, &previous, &desired, &BTreeSet::new()).unwrap();
    assert_eq!(repeated.relationships.len(), 2);
    assert!(repeated.boundary_relationships.is_empty());
    assert!(repeated.relationships.contains(&unmanaged));
    assert!(repeated
        .relationships
        .contains(&desired.boundary_relationships[0]));

    desired.boundary_relationships[0].pipe = DesiredPipe::Bounded { capacity: 16 };
    let updated = compose_definition(repeated, &previous, &desired, &BTreeSet::new()).unwrap();
    assert_eq!(updated.relationships.len(), 2);
    assert!(updated.boundary_relationships.is_empty());
    assert!(updated.relationships.contains(&unmanaged));
    assert!(updated
        .relationships
        .contains(&desired.boundary_relationships[0]));

    previous = desired.clone();
    desired.boundary_relationships.clear();
    let removed = compose_definition(updated, &previous, &desired, &BTreeSet::new()).unwrap();
    assert_eq!(removed.relationships, vec![unmanaged]);
    assert!(removed.boundary_relationships.is_empty());
}

#[test]
fn managed_composition_retains_pending_edges_and_unmanaged_optional_boundaries() {
    let owned = relationship(1, 2);
    let mut unmanaged = relationship(3, 4);
    unmanaged.policy.required_for_binding = false;
    unmanaged.policy.orphan_permitted = true;
    let mut current = connected_definition(&[(3, "manual-producer")]);
    current.boundary_relationships.push(unmanaged.clone());
    let previous = definition(&[]);
    let mut desired = connected_definition(&[(1, "producer")]);
    desired.relationships.push(owned.clone());
    let pending = compose_definition(current, &previous, &desired, &BTreeSet::new()).unwrap();
    assert!(pending.relationships.is_empty());
    assert_eq!(
        pending.boundary_relationships,
        vec![unmanaged.clone(), owned.clone()]
    );

    let previous = desired.clone();
    desired
        .components
        .extend(connected_definition(&[(2, "subscriber")]).components);
    let bound = compose_definition(pending, &previous, &desired, &BTreeSet::new()).unwrap();
    assert_eq!(bound.relationships, vec![owned]);
    assert_eq!(bound.boundary_relationships, vec![unmanaged]);
}

#[test]
fn managed_composition_preserves_unmanaged_assertions_and_applies_managed_assertions() {
    let mut previous = definition(&[(1, "managed")]);
    previous.recovery_requirements.push(requirement(1));
    let mut current = definition(&[(1, "managed"), (2, "manual")]);
    current.recovery_requirements = vec![requirement(1), requirement(2)];
    let mut desired = previous.clone();
    desired.recovery_requirements[0]
        .guarantees
        .insert(RecoveryGuarantee::Replay);
    let composed = compose_definition(current, &previous, &desired, &BTreeSet::new()).unwrap();
    assert_eq!(composed.recovery_requirements.len(), 2);
    assert!(composed.recovery_requirements.contains(&requirement(2)));
    assert!(composed
        .recovery_requirements
        .contains(&desired.recovery_requirements[0]));
    assert!(!composed.recovery_requirements.contains(&requirement(1)));
}

#[tokio::test]
async fn detached_dependent_resources_leave_no_dangling_recipes_or_dependencies() {
    let previous = definition(&[(1, "managed")]);
    let mut current = previous.clone();
    let parent = ResourceId::try_new("parent").unwrap();
    let child = ResourceId::try_new("attached/child").unwrap();
    for id in [&parent, &child] {
        current.resources.push(ResourceSpecification {
            id: id.clone(),
            role: ResourceRole::StateStore,
            ownership: ResourceOwnership::Borrowed,
            binding: id.as_str().into(),
        });
    }
    current.resource_configurations.insert(
        child.clone(),
        crate::graph::ResourceEntry::custom("test.lib/child", serde_json::json!({})).unwrap(),
    );
    current.resource_dependencies.insert(
        child.clone(),
        BTreeMap::from([(parent.clone(), ResourceRole::StateStore)]),
    );
    current
        .component_resources
        .insert(component(1), BTreeSet::from([child.clone()]));
    current.validate_structure().unwrap();
    let mut target = previous.clone();
    target.components.clear();
    let declared =
        compose_definition(current.clone(), &previous, &target, &BTreeSet::new()).unwrap();
    assert_eq!(declared.resources.len(), 2);
    assert_eq!(
        declared.resource_dependencies,
        current.resource_dependencies
    );
    assert_eq!(
        declared.resource_configurations,
        current.resource_configurations
    );
    let composed = compose_definition(
        current.clone(),
        &previous,
        &target,
        &BTreeSet::from([child.clone()]),
    )
    .unwrap();
    assert!(composed.resource_dependencies.is_empty());
    assert!(composed.resource_configurations.is_empty());
    assert_eq!(composed.resources.len(), 1);
    assert_eq!(composed.resources[0].id, parent);

    let ComponentConstruction::External { binding } = &current.components[0].construction else {
        panic!("external test component");
    };
    let mut bindings = TopologyBindings::default();
    bindings.components.insert(
        binding.clone(),
        ConstructedComponent::service(Box::new(TestService(
            current.components[0].descriptor.clone(),
        ))),
    );
    let mut graph = current.build(bindings).unwrap();
    let run = graph.run().unwrap();
    let control = run.control();
    let (outcome, preview) = tokio::join!(run, async {
        let retained = control
            .preview(
                control.desired_snapshot().revision,
                vec![DesiredMutation::RemoveComponents {
                    selection: GraphSelection::All,
                    policy: RemovalPolicy::Cascade,
                }],
            )
            .await
            .unwrap();
        assert_eq!(retained.desired().resources.len(), 2);
        assert_eq!(
            retained.desired().resource_dependencies,
            current.resource_dependencies
        );
        let preview = control
            .preview(
                control.desired_snapshot().revision,
                vec![DesiredMutation::RemoveResource {
                    resource: child,
                    policy: RemovalPolicy::Cascade,
                }],
            )
            .await;
        control.cancel();
        preview
    });
    assert!(matches!(outcome, Err(GraphError::Cancelled)));
    let preview = preview.unwrap();
    assert!(preview.desired().resource_dependencies.is_empty());
    assert!(preview.desired().resource_configurations.is_empty());
    assert_eq!(preview.desired().resources.len(), 1);
    assert_eq!(preview.desired().resources[0].id, parent);
    graph.dispose().await.unwrap();
}
