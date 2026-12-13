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

pub(crate) fn merge(target: &mut ComponentBatch, addition: ComponentBatch) -> anyhow::Result<()> {
    for resource in addition.definition.resources {
        if let Some(existing) = target
            .definition
            .resources
            .iter()
            .find(|current| current.id == resource.id)
        {
            anyhow::ensure!(
                existing == &resource,
                "conflicting generated resource {}",
                resource.id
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
        &mut target.definition.resource_origins,
        addition.definition.resource_origins,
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
