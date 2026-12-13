// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Composing, normalizing and comparing desired definitions, and their ownership checks.

use super::*;

pub(super) fn graph_converged(
    desired: &DesiredTopology,
    observed: &ObservedGraph,
    running: bool,
) -> bool {
    desired.resources.iter().all(|resource| {
        observed.resources.get(&resource.id).is_some_and(|state| {
            state.realization == ResourceRealization::Created && state.failure.is_none()
        })
    }) && desired.components.iter().all(|node| {
        observed
            .components
            .get(node.descriptor.id())
            .is_some_and(|actual| {
                actual.realization == RealizationState::Created
                    && actual.failure.is_none()
                    && match actual.lifecycle {
                        ComponentLifecycle::Running => true,
                        ComponentLifecycle::Stopped => {
                            actual.lifecycle_requested || !running || !node.lifecycle.auto_start
                        }
                        _ => false,
                    }
            })
    }) && desired.relationships.iter().all(|edge| {
        observed
            .relationships
            .get(&edge.definition)
            .is_some_and(|state| state.binding == BindingState::Bound)
    })
}

pub(super) fn resource_errors(
    observed: &ObservedGraph,
    desired: &DesiredTopology,
) -> BTreeMap<ResourceId, String> {
    observed
        .resources
        .iter()
        .filter(|(id, _)| desired.resources.iter().any(|resource| &resource.id == *id))
        .filter_map(|(id, resource)| {
            let reason = resource
                .failure
                .as_ref()
                .map(|failure| failure.cause.to_string())
                .or_else(|| {
                    let missing: Vec<_> = desired
                        .resource_dependencies
                        .get(id)
                        .into_iter()
                        .flat_map(|dependencies| dependencies.keys())
                        .filter(|dependency| {
                            !observed.resources.get(*dependency).is_some_and(|state| {
                                state.realization == ResourceRealization::Created
                                    && state.failure.is_none()
                            })
                        })
                        .map(|dependency| format!("resource '{dependency}'"))
                        .collect();
                    (!missing.is_empty()).then(|| format!("Waiting for {}", missing.join(", ")))
                });
            reason.map(|reason| (id.clone(), reason))
        })
        .collect()
}

pub(super) fn observed_definition(
    control: &GraphControl,
    desired: &DesiredInstance,
) -> Result<Option<DesiredTopology>> {
    let publication = control.registry_snapshot();
    let ids: BTreeSet<_> = super::super::declarations::identities(desired)
        .into_iter()
        .map(|identity| identity.id)
        .collect();
    if ids
        .iter()
        .any(|id| publication.desired.component_by_id(id).is_none())
    {
        return Ok(None);
    }
    let mut definition = publication
        .desired
        .select(GraphSelection::Exact(ids.into_iter().collect()))?;
    let all = publication.desired.select(GraphSelection::All)?;
    let mut resources: BTreeSet<_> = definition
        .resources
        .iter()
        .chain(&desired.topology.resources)
        .map(|resource| resource.id.clone())
        .collect();
    all.include_resource_dependencies(&mut resources);
    if resources
        .iter()
        .any(|id| !publication.desired.resources.contains_key(id))
    {
        return Ok(None);
    }
    definition.resources = all
        .resources
        .into_iter()
        .filter(|resource| resources.contains(&resource.id))
        .collect();
    definition.resource_configurations = all
        .resource_configurations
        .into_iter()
        .filter(|(id, _)| resources.contains(id))
        .collect();
    definition.resource_origins = all
        .resource_origins
        .into_iter()
        .filter(|(id, _)| resources.contains(id))
        .collect();
    definition.resource_dependencies = all
        .resource_dependencies
        .into_iter()
        .filter(|(id, _)| resources.contains(id))
        .collect();
    Ok(Some(definition))
}

pub(super) fn valid_name(name: &str) -> Result<()> {
    anyhow::ensure!(
        !name.is_empty() && name.len() <= 1024,
        "configuration record name must contain 1..=1024 bytes"
    );
    Ok(())
}

pub(crate) fn equivalent(left: &DesiredTopology, right: &DesiredTopology) -> Result<bool> {
    let mut left = left.clone();
    let mut right = right.clone();
    canonical_graph(&mut left);
    canonical_graph(&mut right);
    Ok(left == right)
}

pub(super) fn canonical_graph(graph: &mut DesiredTopology) {
    graph.revision = GraphRevision(0);
    graph
        .resource_dependencies
        .retain(|_, dependencies| !dependencies.is_empty());
    graph
        .components
        .sort_by(|left, right| left.descriptor.id().cmp(right.descriptor.id()));
    graph
        .resources
        .sort_by(|left, right| left.id.cmp(&right.id));
    graph
        .relationships
        .sort_by(|left, right| left.definition.cmp(&right.definition));
    graph
        .boundary_relationships
        .sort_by(|left, right| left.definition.cmp(&right.definition));
    graph.control_connections.sort();
    graph.subscriptions.sort();
}

pub(in crate::management) fn normalize(desired: DesiredInstance) -> Result<DesiredInstance> {
    normalize_for_store(desired, ConfigurationStoreGuarantees::DURABLE)
}

pub(in crate::management) fn normalize_for_store(
    mut desired: DesiredInstance,
    guarantees: ConfigurationStoreGuarantees,
) -> Result<DesiredInstance> {
    if desired.version != super::super::DESIRED_INSTANCE_VERSION {
        return Err(super::super::UnsupportedDesiredInstanceVersion {
            found: Some(u64::from(desired.version)),
        }
        .into());
    }
    if let Some(authorization) = &desired.retirement {
        authorization.validate_removed(&desired.topology)?;
    }
    desired
        .providers
        .sort_by(|left, right| (left.section, &left.name).cmp(&(right.section, &right.name)));
    if let Some(duplicate) = desired
        .providers
        .windows(2)
        .find(|pair| pair[0].section == pair[1].section && pair[0].name == pair[1].name)
    {
        anyhow::bail!(
            "{} declares '{}' more than once",
            duplicate[0].section.key(),
            duplicate[0].name
        );
    }
    // Stores, secret stores and identity providers share one namespace.
    let mut sections = BTreeMap::new();
    for provider in &desired.providers {
        if let Some(first) = sections.insert(provider.name.as_str(), provider.section) {
            anyhow::bail!(
                "'{}' is declared in both {} and {}; store, secret store and identity provider names are unique across the three sections",
                provider.name,
                first.key(),
                provider.section.key()
            );
        }
    }
    {
        let topology = &mut desired.topology;
        anyhow::ensure!(
            topology.graph_id == crate::graph::instance::components::INSTANCE_GRAPH_ID,
            "definition does not belong to the instance ComputationGraph"
        );
        topology.validate_structure()?;
        topology.resolve_required_relationships();
        anyhow::ensure!(
            !guarantees.requires_reconstructible_definitions
                || topology
                    .components
                    .iter()
                    .all(|node| matches!(node.construction, ComponentConstruction::Factory(_))),
            "managed components require reconstruction factories, not opaque object bindings"
        );
        anyhow::ensure!(
            !guarantees.requires_reconstructible_definitions
                || topology
                    .relationships
                    .iter()
                    .chain(&topology.boundary_relationships)
                    .all(|edge| !matches!(edge.pipe, DesiredPipe::External { .. })),
            "managed pipes require reconstructible definitions"
        );
        anyhow::ensure!(
            !guarantees.requires_reconstructible_definitions
                || topology
                    .resources
                    .iter()
                    .all(|resource| topology.resource_configurations.contains_key(&resource.id)),
            "managed resources require construction recipes"
        );
        canonical_graph(topology);
    }
    super::super::declarations::normalize(&mut desired)?;
    Ok(desired)
}

pub(super) fn check_instance_ownership(
    control: &GraphControl,
    previous: &DesiredTopology,
    desired: &DesiredInstance,
) -> Result<()> {
    check_ownership(control, previous, &desired.topology)?;
    let current = control.registry_snapshot();
    let owned: BTreeSet<_> = previous
        .components
        .iter()
        .map(|node| node.descriptor.id())
        .collect();
    for identity in super::super::declarations::identities(desired) {
        if current.desired.component_by_id(&identity.id).is_some() && !owned.contains(&identity.id)
        {
            control.check_new_component(&identity.id, &identity.name, true)?;
        }
        if let Some(existing) = current.desired.component_by_name(&identity.name) {
            if existing.descriptor.id() != &identity.id && !owned.contains(existing.descriptor.id())
            {
                return Err(GraphError::DuplicateComponentName {
                    existing: Box::new(current.desired.conflict(existing, &current.observed)),
                }
                .into());
            }
        }
    }
    Ok(())
}
pub(super) fn check_ownership(
    control: &GraphControl,
    previous: &DesiredTopology,
    desired: &DesiredTopology,
) -> Result<()> {
    let current = control.desired_snapshot();
    for node in &desired.components {
        let id = node.descriptor.id();
        anyhow::ensure!(
            !current.nodes.iter().any(|node| node.descriptor.id() == id)
                || previous
                    .components
                    .iter()
                    .any(|node| node.descriptor.id() == id),
            "desired configuration cannot adopt unmanaged component {id}"
        );
    }
    for resource in &desired.resources {
        anyhow::ensure!(
            !current.resources.contains_key(&resource.id)
                || previous.resources.iter().any(|old| old.id == resource.id),
            "desired configuration cannot adopt unmanaged resource {}",
            resource.id
        );
    }
    Ok(())
}

pub(crate) fn compose_definition(
    mut current: DesiredTopology,
    previous: &DesiredTopology,
    desired: &DesiredTopology,
    observation_resources: &BTreeSet<ResourceId>,
) -> Result<DesiredTopology> {
    let old_nodes: BTreeSet<_> = previous
        .components
        .iter()
        .map(|node| node.descriptor.id().clone())
        .collect();
    let old_resources: BTreeSet<_> = previous
        .resources
        .iter()
        .map(|resource| resource.id.clone())
        .collect();
    let changed: BTreeSet<_> = previous
        .components
        .iter()
        .filter(|node| {
            match desired
                .components
                .iter()
                .find(|next| next.descriptor.id() == node.descriptor.id())
            {
                Some(next) => {
                    let mut previous = (**node).clone();
                    previous.name = next.name.clone();
                    previous != *next
                }
                None => true,
            }
        })
        .map(|node| node.descriptor.id().clone())
        .collect();
    let detached: BTreeSet<_> = changed
        .iter()
        .flat_map(|id| {
            current
                .component_resources
                .get(id)
                .into_iter()
                .flatten()
                .cloned()
        })
        .collect();
    current
        .components
        .retain(|node| !old_nodes.contains(node.descriptor.id()));
    current
        .components
        .extend(desired.components.iter().cloned());
    current
        .resources
        .retain(|resource| !old_resources.contains(&resource.id));
    current.resources.extend(desired.resources.iter().cloned());
    current
        .resource_configurations
        .retain(|id, _| !old_resources.contains(id));
    current
        .resource_origins
        .retain(|id, _| !old_resources.contains(id));
    current
        .resource_configurations
        .extend(desired.resource_configurations.clone());
    current
        .resource_origins
        .extend(desired.resource_origins.clone());
    current
        .resource_dependencies
        .retain(|id, _| !old_resources.contains(id));
    current
        .resource_dependencies
        .extend(desired.resource_dependencies.clone());
    // A previously unbound owned edge may now be bound in the live graph.
    for relationships in [&mut current.relationships, &mut current.boundary_relationships] {
        relationships.retain(|edge| {
            !previous.relationships.contains(edge)
                && !previous.boundary_relationships.contains(edge)
        });
    }
    current
        .relationships
        .extend(desired.relationships.iter().cloned());
    current
        .boundary_relationships
        .extend(desired.boundary_relationships.iter().cloned());
    current
        .control_connections
        .retain(|edge| !previous.control_connections.contains(edge));
    current
        .control_connections
        .extend(desired.control_connections.iter().cloned());
    current
        .subscriptions
        .retain(|edge| !previous.subscriptions.contains(edge));
    current
        .subscriptions
        .extend(desired.subscriptions.iter().cloned());
    current
        .readiness_required
        .retain(|id| !old_nodes.contains(id));
    current
        .readiness_required
        .extend(desired.readiness_required.iter().cloned());
    current
        .component_resources
        .retain(|id, _| !changed.contains(id));
    current
        .component_resources
        .extend(desired.component_resources.clone());
    current
        .component_plugins
        .retain(|id, _| !changed.contains(id));
    current
        .component_plugins
        .extend(desired.component_plugins.clone());
    current
        .recovery_requirements
        .retain(|requirement| !previous.recovery_requirements.contains(requirement));
    current
        .recovery_requirements
        .extend(desired.recovery_requirements.iter().cloned());
    current.requirements = PipeRequirements::new(
        current
            .requirements
            .required()
            .iter()
            .chain(desired.requirements.required())
            .copied(),
    );
    let referenced: BTreeSet<_> = current
        .component_resources
        .values()
        .flatten()
        .cloned()
        .chain(current.components.iter().flat_map(|node| {
            match &node.construction {
                ComponentConstruction::Factory(spec) => spec
                    .dependencies
                    .values()
                    .flatten()
                    .cloned()
                    .chain(
                        spec.configuration
                            .values()
                            .flat_map(ConfigurationValue::resources)
                            .cloned(),
                    )
                    .collect::<Vec<_>>(),
                ComponentConstruction::External { .. } => Vec::new(),
            }
        }))
        .chain(
            current
                .relationships
                .iter()
                .chain(&current.boundary_relationships)
                .flat_map(|edge| edge.pipe.resource_dependencies().into_keys()),
        )
        .chain(
            current
                .resource_dependencies
                .values()
                .flat_map(|dependencies| dependencies.keys().cloned()),
        )
        .collect();
    let unused: BTreeSet<_> = detached
        .into_iter()
        .filter(|id| observation_resources.contains(id) && !referenced.contains(id))
        .collect();
    current
        .resources
        .retain(|resource| !unused.contains(&resource.id));
    current
        .resource_configurations
        .retain(|id, _| !unused.contains(id));
    current
        .resource_origins
        .retain(|id, _| !unused.contains(id));
    current
        .resource_dependencies
        .retain(|id, _| !unused.contains(id));
    current.resolve_required_relationships();
    current.validate_structure()?;
    Ok(current)
}
