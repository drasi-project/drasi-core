// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::management::QueryRecord;

pub(super) struct ManagedQueryContext<'a> {
    pub(super) record: &'a QueryRecord,
    pub(super) components: &'a BTreeMap<ComponentId, QueryInputDeclaration>,
}

pub(super) struct QueryInputDeclaration {
    pub(super) descriptor: ComponentDescriptor,
    pub(super) primary_ports: PortPrimaries,
}

impl QueryInputDeclaration {
    fn from_component(component: &DesiredComponent, factories: &FactoryRegistry) -> Self {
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

impl Runtime {
    /// Compile committed recipes into the existing graph's declarations and
    /// resources. This does not invoke Host constructors or grant public admission.
    pub(crate) async fn managed_components(
        self: &Arc<Self>,
        query_records: &[QueryRecord],
        graph_topology: &DesiredTopology,
        previous: &DesiredTopology,
        factories: &FactoryRegistry,
        updates: &[crate::management::AcceptedComponentUpdate],
    ) -> anyhow::Result<ComponentBatch> {
        let publication = self.control()?.registry_snapshot();
        let queries = self.query_declarations_at(&publication)?;
        let mut batch = ComponentBatch {
            definition: crate::management::DesiredInstance::default().topology,
            bindings: TopologyBindings::default(),
        };
        let mut projected: BTreeMap<_, _> = graph_topology
            .components
            .iter()
            .map(|component| {
                (
                    component.descriptor.id().clone(),
                    QueryInputDeclaration::from_component(component, factories),
                )
            })
            .collect();

        for record in query_records {
            let factory = self.query_factory().ok_or(QueryFactoryNotRegistered)?;
            let descriptor = factory
                .query_authoring()
                .ok_or(QueryFactoryNotRegistered)?
                .query_descriptor(record.id.clone())?;
            anyhow::ensure!(
                descriptor.id() == &record.id,
                "query factory substituted its assigned UUID"
            );
            projected.insert(
                record.id.clone(),
                QueryInputDeclaration {
                    descriptor,
                    primary_ports: factory.primary_ports(),
                },
            );
        }

        for record in query_records {
            let update = updates
                .iter()
                .find(|update| update.component_id == record.id);
            let retaining =
                update.is_some_and(|update| update.plan.mode != ComponentUpdateMode::Recreate);
            let failed = publication
                .observed
                .components
                .get(&record.id)
                .is_some_and(|state| {
                    state.realization == RealizationState::CreationFailed && state.failure.is_some()
                });
            let reusable = queries
                .get(&record.id)
                .filter(|_| !failed)
                .and_then(|declaration| declaration.managed.as_ref())
                .is_some_and(|old| record.same_construction(old));
            let mut query = if reusable {
                let members = graph_query::query_members(&publication, &record.id)
                    .into_keys()
                    .collect();
                let inputs = record
                    .references()
                    .into_iter()
                    .filter_map(|input| input.as_id().cloned())
                    .collect();
                retain_members(previous, &publication, &members, &inputs)?
            } else {
                let config = record.query_configuration();
                let catalog = publication
                    .desired
                    .specifications
                    .get(&record.id)
                    .and_then(|spec| spec.dependencies.get("catalog"))
                    .and_then(|ids| ids.first())
                    .map(|id| publication.resource(id)?.get::<QueryResultsCatalog>())
                    .transpose()?
                    .map(|catalog| (*catalog).clone());
                let context = ManagedQueryContext {
                    record,
                    components: &projected,
                };
                self.query_batch_with_context(&config, catalog, Some(&context))
                    .await?
            };
            if retaining && publication.desired.component_by_id(&record.id).is_some() && !failed {
                let members = graph_query::query_members(&publication, &record.id)
                    .into_keys()
                    .collect();
                let inputs = record
                    .references()
                    .into_iter()
                    .filter_map(|input| input.as_id().cloned())
                    .collect();
                let mut retained = retain_members(previous, &publication, &members, &inputs)?;
                for proposed in &query.definition.components {
                    if proposed.descriptor.id() != &record.id {
                        let current = retained
                            .definition
                            .components
                            .iter()
                            .find(|current| current.descriptor.id() == proposed.descriptor.id())
                            .ok_or_else(|| {
                                anyhow::anyhow!(
                                    "retained query update changes its owned component group"
                                )
                            })?;
                        anyhow::ensure!(
                            current.construction == proposed.construction
                                && current.descriptor == proposed.descriptor
                                && current.streams == proposed.streams,
                            "retained query update changes an owned helper"
                        );
                    }
                }
                let proposed = query
                    .definition
                    .components
                    .iter()
                    .find(|node| node.descriptor.id() == &record.id)
                    .ok_or_else(|| anyhow::anyhow!("query update has no target component"))?
                    .clone();
                let current = retained
                    .definition
                    .components
                    .iter_mut()
                    .find(|node| node.descriptor.id() == &record.id)
                    .ok_or_else(|| anyhow::anyhow!("retained query component is missing"))?;
                *current = proposed;
                query = retained;
            }
            for node in &mut query.definition.components {
                node.lifecycle.auto_start = record.auto_start;
                if node.descriptor.id() == &record.id {
                    node.name = record.name.clone();
                }
            }
            merge(&mut batch, query)?;
        }
        let infrastructure = self.infrastructure_resources(&publication, &BTreeSet::new())?;
        batch
            .definition
            .resources
            .retain(|resource| !infrastructure.contains(&resource.id));
        batch
            .definition
            .resource_dependencies
            .retain(|id, _| !infrastructure.contains(id));
        batch
            .bindings
            .resources
            .retain(|id, _| !infrastructure.contains(id));
        batch
            .bindings
            .resource_constructors
            .retain(|id, _| !infrastructure.contains(id));
        batch.definition.subscriptions.sort();
        batch.definition.subscriptions.dedup();
        batch.bindings.defer_activation = true;
        batch.bindings.deferred_management_validation = true;
        Ok(batch)
    }
}

fn retain_members(
    previous: &DesiredTopology,
    publication: &GraphRegistrySnapshot,
    members: &BTreeSet<ComponentId>,
    inputs: &BTreeSet<ComponentId>,
) -> anyhow::Result<ComponentBatch> {
    let mut definition = previous.clone();
    definition
        .components
        .retain(|component| members.contains(component.descriptor.id()));
    definition.relationships.retain(|edge| {
        members.contains(&edge.definition.to.component)
            && (members.contains(&edge.definition.from.component)
                || inputs.contains(&edge.definition.from.component))
    });
    definition.boundary_relationships.retain(|edge| {
        members.contains(&edge.definition.to.component)
            && inputs.contains(&edge.definition.from.component)
    });
    definition
        .subscriptions
        .retain(|(from, to)| members.contains(to) && inputs.contains(from));
    definition.control_connections.clear();
    definition
        .readiness_required
        .retain(|id| members.contains(id));
    definition
        .component_plugins
        .retain(|id, _| members.contains(id));
    definition
        .component_resources
        .retain(|id, _| members.contains(id));
    definition
        .recovery_requirements
        .retain(|requirement| members.contains(&requirement.consumer));
    let mut resources: BTreeSet<_> = definition
        .components
        .iter()
        .filter_map(|component| match &component.construction {
            ComponentConstruction::Factory(spec) => Some(spec),
            _ => None,
        })
        .flat_map(|spec| spec.dependencies.values().flatten().cloned())
        .collect();
    for edge in definition
        .relationships
        .iter()
        .chain(&definition.boundary_relationships)
    {
        resources.extend(edge.pipe.resource_dependencies().into_keys());
    }
    resources.extend(definition.component_resources.values().flatten().cloned());
    previous.include_resource_dependencies(&mut resources);
    definition
        .resources
        .retain(|resource| resources.contains(&resource.id));
    definition
        .resource_configurations
        .retain(|id, _| resources.contains(id));
    definition
        .resource_dependencies
        .retain(|id, _| resources.contains(id));
    let mut bindings = TopologyBindings::default();
    for resource in &definition.resources {
        if publication
            .observed
            .resources
            .get(&resource.id)
            .is_some_and(|state| {
                state.realization == ResourceRealization::Created && state.failure.is_none()
            })
        {
            bindings
                .resources
                .insert(resource.id.clone(), publication.resource(&resource.id)?);
        }
    }
    Ok(ComponentBatch {
        definition,
        bindings,
    })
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
