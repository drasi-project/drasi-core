// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;

/// A component of the same request that a query may read: its ports and
/// which of them are primary.
pub(crate) struct QueryInputDeclaration {
    pub(super) descriptor: ComponentDescriptor,
    pub(super) primary_ports: PortPrimaries,
}

impl QueryInputDeclaration {
    pub(crate) fn from_component(
        component: &DesiredComponent,
        factories: &FactoryRegistry,
    ) -> Self {
        let primary_ports = match &component.construction {
            ComponentConstruction::Factory(spec) => factories
                .get(&spec.implementation)
                .map(|factory| factory.primary_ports())
                .unwrap_or_default(),
            ComponentConstruction::External { .. } => PortPrimaries::default(),
        };
        Self {
            descriptor: component.descriptor.clone(),
            primary_ports,
        }
    }
}

impl QueryInputDeclaration {
    /// The declaration of a query of the same request, from the query
    /// factory's descriptor.
    pub(crate) fn query(
        factory: &Arc<dyn ComponentFactory>,
        id: &ComponentId,
    ) -> anyhow::Result<Self> {
        let descriptor = factory
            .query_authoring()
            .ok_or(QueryFactoryNotRegistered)?
            .query_descriptor(id.clone())?;
        anyhow::ensure!(
            descriptor.id() == id,
            "query factory substituted its assigned UUID"
        );
        Ok(Self {
            descriptor,
            primary_ports: factory.primary_ports(),
        })
    }
}

/// Merges `addition` into `target`. A component whose ID or name `target`
/// has is refused, and so is a resource both declare unless its
/// specification, recipe, dependencies and handle (when either holds one)
/// are the same, and a generated definition or binding that differs from
/// `target`'s. Requirements are joined and each recovery requirement is kept
/// once. The accepted topology is built with it, and [`check_merge`] checks
/// a process-local batch against the graph with it.
pub(crate) fn merge(target: &mut ComponentBatch, addition: ComponentBatch) -> anyhow::Result<()> {
    for component in &addition.definition.components {
        let components = &target.definition.components;
        if let Some(existing) = components
            .iter()
            .find(|current| current.descriptor.id() == component.descriptor.id())
        {
            return Err(GraphError::DuplicateComponentId {
                existing: Box::new(ComponentConflict::from_desired(existing)),
            }
            .into());
        }
        if let Some(existing) = components
            .iter()
            .find(|current| current.name == component.name)
        {
            return Err(GraphError::DuplicateComponentName {
                existing: Box::new(ComponentConflict::from_desired(existing)),
            }
            .into());
        }
    }
    for resource in addition.definition.resources {
        if let Some(existing) = target
            .definition
            .resources
            .iter()
            .find(|current| current.id == resource.id)
        {
            let id = &resource.id;
            let same_handle = match (
                target.bindings.resources.get(id),
                addition.bindings.resources.get(id),
            ) {
                (None, None) => true,
                (Some(left), Some(right)) => left.same_shared_instance(right),
                _ => false,
            };
            anyhow::ensure!(
                existing == &resource
                    && target.definition.resource_configurations.get(id)
                        == addition.definition.resource_configurations.get(id)
                    && target.definition.resource_dependencies.get(id)
                        == addition.definition.resource_dependencies.get(id)
                    && same_handle,
                "resource {id} already exists with a different declaration or binding"
            );
        } else {
            target.definition.resources.push(resource);
        }
    }
    target
        .definition
        .components
        .extend(addition.definition.components);
    target
        .definition
        .relationships
        .extend(addition.definition.relationships);
    target
        .definition
        .boundary_relationships
        .extend(addition.definition.boundary_relationships);
    target
        .definition
        .subscriptions
        .extend(addition.definition.subscriptions);
    target
        .definition
        .control_connections
        .extend(addition.definition.control_connections);
    merge_map(
        &mut target.definition.resource_configurations,
        addition.definition.resource_configurations,
    )?;
    merge_map(
        &mut target.definition.resource_dependencies,
        addition.definition.resource_dependencies,
    )?;
    merge_map(
        &mut target.definition.component_resources,
        addition.definition.component_resources,
    )?;
    merge_map(
        &mut target.definition.component_plugins,
        addition.definition.component_plugins,
    )?;
    target
        .definition
        .readiness_required
        .extend(addition.definition.readiness_required);
    target.definition.requirements = PipeRequirements::new(
        target
            .definition
            .requirements
            .required()
            .iter()
            .chain(addition.definition.requirements.required())
            .copied(),
    );
    for requirement in addition.definition.recovery_requirements {
        if !target
            .definition
            .recovery_requirements
            .contains(&requirement)
        {
            target.definition.recovery_requirements.push(requirement);
        }
    }
    target.bindings.merge(addition.bindings)?;
    Ok(())
}

/// Checks that `addition`, with the resource handles it supplies, merges
/// into `current`, with the handles the graph holds, by the rules of
/// [`merge`], and that the result is a valid topology.
pub(crate) fn check_merge(
    current: DesiredTopology,
    existing: BTreeMap<ResourceId, ResourceHandle>,
    addition: &DesiredTopology,
    supplied: &BTreeMap<ResourceId, ResourceHandle>,
) -> anyhow::Result<()> {
    addition.validate_component_identities()?;
    let mut merged = ComponentBatch {
        definition: current,
        bindings: TopologyBindings {
            resources: existing,
            ..TopologyBindings::default()
        },
    };
    merge(
        &mut merged,
        ComponentBatch {
            definition: addition.clone(),
            bindings: TopologyBindings {
                resources: supplied.clone(),
                ..TopologyBindings::default()
            },
        },
    )?;
    merged.definition.validate_structure()?;
    Ok(())
}

fn merge_map<K: Ord + std::fmt::Display, V: PartialEq>(
    target: &mut BTreeMap<K, V>,
    addition: BTreeMap<K, V>,
) -> anyhow::Result<()> {
    for (key, value) in addition {
        if let Some(existing) = target.get(&key) {
            anyhow::ensure!(
                existing == &value,
                "conflicting generated definition for {key}"
            );
        } else {
            target.insert(key, value);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn batch(components: Vec<DesiredComponent>) -> ComponentBatch {
        let mut definition = crate::management::DesiredInstance::default().topology;
        definition.components = components;
        ComponentBatch {
            definition,
            bindings: TopologyBindings::default(),
        }
    }

    fn component(name: &str, id: ComponentId) -> DesiredComponent {
        ComponentAddition::declaration(
            ComponentName::try_new(name).unwrap(),
            ComponentSpecification {
                descriptor: ComponentDescriptor::try_new(id, Vec::new()).unwrap(),
                role: ComponentRole::Service,
                completion: None,
                implementation: ImplementationIdentity::try_new("test.service/service", "1")
                    .unwrap(),
                configuration_version: 1,
                configuration: BTreeMap::new(),
                dependencies: BTreeMap::new(),
            },
        )
        .definition
    }

    /// The accepted topology refuses a component ID or name the target has,
    /// as the check of a process-local batch does: both use one merge.
    #[test]
    fn a_merge_refuses_a_component_the_target_has() {
        let id = ComponentId::generate();
        let mut target = batch(vec![component("orders", id.clone())]);
        let error = merge(&mut target, batch(vec![component("audit", id)])).unwrap_err();
        assert!(
            matches!(
                error.downcast_ref::<GraphError>(),
                Some(GraphError::DuplicateComponentId { .. })
            ),
            "{error}"
        );
        let error = merge(
            &mut target,
            batch(vec![component("orders", ComponentId::generate())]),
        )
        .unwrap_err();
        assert!(
            matches!(
                error.downcast_ref::<GraphError>(),
                Some(GraphError::DuplicateComponentName { .. })
            ),
            "{error}"
        );
        merge(
            &mut target,
            batch(vec![component("audit", ComponentId::generate())]),
        )
        .unwrap();
        assert_eq!(target.definition.components.len(), 2);
    }
}
