// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Starting and stopping a query's members, and the resources only a query uses.

use super::*;

pub(crate) fn query_members(
    publication: &GraphRegistrySnapshot,
    id: &ComponentId,
) -> std::collections::BTreeMap<ComponentId, ComponentGeneration> {
    let timer = QueryScheduledSourceFactory::default()
        .descriptor()
        .implementation
        .clone();
    let outlet = QueryResultsOutletFactory::default()
        .descriptor()
        .implementation
        .clone();
    let owner = std::collections::BTreeSet::from([id.clone()]);
    let mut selected = vec![id.clone()];
    for edge in publication.desired.edges.iter() {
        if &edge.definition.to.component == id {
            let helper = &edge.definition.from.component;
            if publication
                .desired
                .specifications
                .get(helper)
                .is_some_and(|spec| spec.implementation == timer)
                && publication.desired.data_dependents(helper) == owner
            {
                selected.push(helper.clone());
            }
        } else if &edge.definition.from.component == id {
            let helper = &edge.definition.to.component;
            if publication
                .desired
                .specifications
                .get(helper)
                .is_some_and(|spec| spec.implementation == outlet)
                && publication.desired.data_dependencies(helper) == owner
            {
                selected.push(helper.clone());
            }
        }
    }
    selected.sort();
    selected.dedup();
    selected
        .into_iter()
        .map(|id| {
            let generation = publication.observed.components[&id].generation;
            (id, generation)
        })
        .collect()
}

pub(in crate::graph::runtime) fn query_needs_stop(
    publication: &GraphRegistrySnapshot,
    id: &ComponentId,
) -> bool {
    query_members(publication, id)
        .keys()
        .any(|member| super::super::needs_stop(&publication.observed.components[member]))
}

pub(in crate::graph::runtime) async fn start_query(
    control: &GraphControl,
    id: &ComponentId,
    expected: Option<ComponentGeneration>,
) -> anyhow::Result<()> {
    let report = request_query_start(control, id, expected).await?;
    if report.summary != OperationSummary::Completed {
        let observed = control.observed();
        let graph_declaration = control
            .desired_snapshot()
            .specifications
            .get(id)
            .is_some_and(|spec| !spec.dependencies.contains_key("declaration"));
        if graph_declaration
            && observed.components.get(id).is_some_and(|node| {
                node.realization != RealizationState::Created && node.failure.is_none()
            })
        {
            return super::super::accept_waiting_start(report, &observed);
        }
        let waiting: BTreeSet<_> = report
            .components
            .keys()
            .filter_map(|id| {
                observed
                    .components
                    .get(id)
                    .and_then(ObservedComponent::waiting_reason)
            })
            .collect();
        if !waiting.is_empty() {
            return Err(
                anyhow::Error::new(LifecycleReportError::Start(report)).context(format!(
                    "Query '{id}' is not ready: {}",
                    waiting.into_iter().collect::<Vec<_>>().join("; ")
                )),
            );
        }
        return Err(LifecycleReportError::Start(report).into());
    }
    Ok(())
}

pub(super) async fn request_query_start(
    control: &GraphControl,
    id: &ComponentId,
    expected: Option<ComponentGeneration>,
) -> anyhow::Result<StartReport> {
    let publication = control.registry_snapshot();
    let state = publication
        .observed
        .components
        .get(id)
        .ok_or(GraphError::StaleGeneration)?;
    anyhow::ensure!(
        expected.is_none_or(|expected| expected == state.generation),
        GraphError::StaleGeneration
    );
    anyhow::ensure!(
        !matches!(
            state.lifecycle,
            ComponentLifecycle::Running | ComponentLifecycle::Stopping
        ),
        "Query '{id}' cannot start while it is {:?}",
        state.lifecycle
    );
    let members = query_members(&publication, id);
    let declaration = publication
        .desired
        .specifications
        .get(id)
        .filter(|spec| publication.has_query_authoring(spec))
        .and_then(|spec| spec.dependencies.get("declaration"))
        .and_then(|resources| resources.first())
        .map(|resource| publication.resource(resource)?.get::<QueryDeclaration>())
        .transpose()?;
    if let Some(cause) = declaration.and_then(|declaration| declaration.failure.clone()) {
        return Err(GraphError::Reported { cause }.into());
    }
    Ok(control.start_members(members).await?)
}

pub(in crate::graph::runtime) async fn stop_query(
    control: &GraphControl,
    id: &ComponentId,
    expected: Option<ComponentGeneration>,
) -> anyhow::Result<()> {
    let publication = control.registry_snapshot();
    let state = publication
        .observed
        .components
        .get(id)
        .ok_or(GraphError::StaleGeneration)?;
    anyhow::ensure!(
        expected.is_none_or(|expected| expected == state.generation),
        GraphError::StaleGeneration
    );
    let members = query_members(&publication, id);
    // The evaluator may stop before its subscription and output helpers.
    if state.lifecycle != ComponentLifecycle::Stopped
        || !members
            .keys()
            .any(|member| super::super::needs_stop(&publication.observed.components[member]))
    {
        super::super::ensure_stoppable("query", id, state)?;
    }
    let report = control.stop_members(members).await?;
    if report.summary != OperationSummary::Completed {
        return Err(LifecycleReportError::Stop(report).into());
    }
    Ok(())
}

pub(super) fn dependency(
    specification: &ComponentSpecification,
    name: &str,
) -> anyhow::Result<ResourceId> {
    specification
        .dependencies
        .get(name)
        .filter(|resources| resources.len() == 1)
        .and_then(|resources| resources.first())
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("query has no unique '{name}' resource"))
}

pub(in crate::graph::runtime) fn resource_users(
    topology: &DesiredTopology,
    resource: &ResourceId,
) -> BTreeSet<ComponentId> {
    let mut users = topology.component_resource_users(resource);
    let mut affected = BTreeSet::from([resource.clone()]);
    topology.include_resource_dependents(&mut affected);
    for relationship in topology
        .relationships
        .iter()
        .chain(&topology.boundary_relationships)
    {
        if relationship
            .pipe
            .resource_dependencies()
            .keys()
            .any(|id| affected.contains(id))
        {
            users.insert(relationship.definition.from.component.clone());
            users.insert(relationship.definition.to.component.clone());
        }
    }
    users
}

pub(in crate::graph::runtime) fn remove_unused_resources(
    target: &mut DesiredTopology,
    candidates: Vec<ResourceSpecification>,
    preserved: &BTreeSet<ResourceId>,
) -> anyhow::Result<Vec<DesiredMutation>> {
    let mut unused: BTreeSet<_> = candidates
        .into_iter()
        .filter(|resource| {
            !preserved.contains(&resource.id) && resource_users(target, &resource.id).is_empty()
        })
        .map(|resource| resource.id)
        .collect();
    loop {
        let previous = unused.len();
        let required: BTreeSet<_> = target
            .resource_dependencies
            .iter()
            .filter(|(id, _)| !unused.contains(*id))
            .flat_map(|(_, dependencies)| dependencies.keys().cloned())
            .collect();
        unused.retain(|id| !required.contains(id));
        if previous == unused.len() {
            break;
        }
    }
    let changes = target
        .resource_construction_order()?
        .into_iter()
        .rev()
        .filter(|id| unused.contains(id))
        .map(|resource| DesiredMutation::RemoveResource {
            resource,
            policy: RemovalPolicy::Reject,
        })
        .collect();
    target
        .resources
        .retain(|resource| !unused.contains(&resource.id));
    target
        .resource_configurations
        .retain(|id, _| !unused.contains(id));
    target.resource_origins.retain(|id, _| !unused.contains(id));
    target
        .resource_dependencies
        .retain(|id, _| !unused.contains(id));
    Ok(changes)
}

pub(in crate::graph::runtime) fn query_resource_changes(
    publication: &GraphRegistrySnapshot,
    target: &mut DesiredTopology,
    batch: &mut ComponentBatch,
) -> anyhow::Result<Vec<DesiredMutation>> {
    let mut changes = Vec::new();
    for resource in &batch.definition.resources {
        if let Some(existing) = target
            .resources
            .iter_mut()
            .find(|existing| existing.id == resource.id)
        {
            *existing = resource.clone();
        } else {
            target.resources.push(resource.clone());
        }
        let same_declaration = publication.desired.resources.get(&resource.id) == Some(resource);
        let unchanged = if !same_declaration {
            false
        } else if let Some(supplied) = batch.bindings.resources.get(&resource.id) {
            if publication.observed.resources[&resource.id].realization
                == ResourceRealization::Created
            {
                publication
                    .resource(&resource.id)?
                    .same_shared_instance(supplied)
            } else {
                false
            }
        } else {
            !batch
                .bindings
                .resource_constructors
                .contains_key(&resource.id)
                && publication.observed.resources[&resource.id].realization
                    == ResourceRealization::Pending
                && publication.observed.resources[&resource.id]
                    .failure
                    .is_none()
        };
        if unchanged {
            batch.bindings.resources.remove(&resource.id);
        } else {
            changes.push(DesiredMutation::PutResource(resource.clone()));
            if publication.desired.resources.contains_key(&resource.id) {
                changes.push(DesiredMutation::RebindResource(resource.id.clone()));
            }
        }
        if unchanged
            && !batch
                .definition
                .resource_dependencies
                .contains_key(&resource.id)
        {
            continue;
        }
        let dependencies = batch
            .definition
            .resource_dependencies
            .get(&resource.id)
            .cloned()
            .unwrap_or_default();
        if target
            .resource_dependencies
            .get(&resource.id)
            .cloned()
            .unwrap_or_default()
            != dependencies
        {
            changes.push(DesiredMutation::SetResourceDependencies {
                resource: resource.id.clone(),
                dependencies: dependencies.clone(),
            });
            if dependencies.is_empty() {
                target.resource_dependencies.remove(&resource.id);
            } else {
                target
                    .resource_dependencies
                    .insert(resource.id.clone(), dependencies);
            }
        }
    }
    Ok(changes)
}
