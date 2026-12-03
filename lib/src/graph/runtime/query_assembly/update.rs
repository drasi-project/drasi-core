// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Planning a declared query's update.

use super::*;

impl Runtime {
    pub(in crate::graph::runtime) async fn query_update_plan(
        &self,
        publication: &GraphRegistrySnapshot,
        id: &ComponentId,
        config: QueryConfig,
    ) -> anyhow::Result<super::super::graph_query::GraphQueryUpdate> {
        anyhow::ensure!(
            &config.id == id,
            "replacement query ID does not match '{id}'"
        );
        let query = id.clone();
        let mut members = super::super::graph_query::query_members(publication, &query);
        let outlet_implementation = QueryResultsOutletFactory::default()
            .descriptor()
            .implementation
            .clone();
        let outlets: BTreeSet<_> = members
            .keys()
            .filter(|id| {
                publication
                    .desired
                    .specifications
                    .get(*id)
                    .is_some_and(|spec| spec.implementation == outlet_implementation)
            })
            .cloned()
            .collect();
        let catalog_id = publication
            .desired
            .specifications
            .get(&query)
            .and_then(|spec| spec.dependencies.get("catalog"))
            .and_then(|resources| resources.first())
            .cloned()
            .or_else(|| {
                outlets.iter().find_map(|id| {
                    publication
                        .desired
                        .specifications
                        .get(id)
                        .and_then(|spec| spec.dependencies.get("catalog"))
                        .and_then(|resources| resources.first())
                        .cloned()
                })
            });
        let catalog = catalog_id
            .as_ref()
            .map(|id| {
                publication
                    .resource(id)?
                    .get::<QueryResultsCatalog>()
                    .map(|catalog| catalog.as_ref().clone())
            })
            .transpose()?;
        members.retain(|id, _| !outlets.contains(id));
        let selected: BTreeSet<_> = members.keys().cloned().collect();
        let original = self.graph_query_configuration_at(publication, id)?;
        let seed = original
            .bootstrap_provider
            .as_ref()
            .and_then(crate::config::ComponentReference::as_id)
            .map(|provider| PipelineBuilder::seed_relationship(id, provider));
        let graph_inputs: BTreeMap<_, _> = original
            .inputs
            .iter()
            .enumerate()
            .filter(|(_, input)| {
                publication.desired.nodes.iter().any(|node| {
                    input.component.as_id() == Some(node.descriptor.id())
                        && node
                            .descriptor
                            .ports()
                            .iter()
                            .any(|port| port.direction() == PortDirection::Output)
                })
            })
            .map(|(rank, input)| {
                let explicit = input.port.clone();
                let endpoint = publication.output_endpoint(input.id()?, explicit.as_ref())?;
                let policy = RelationshipPolicy::query_input(
                    original.bootstrap_provider.is_none()
                        && input.loads_initial_state(original.enable_bootstrap),
                );
                Ok((endpoint, (rank, policy)))
            })
            .collect::<anyhow::Result<_>>()?;
        let scheduled = QueryScheduledSourceFactory::default()
            .descriptor()
            .implementation
            .clone();
        let input_queue = publication.desired.edges.iter().find_map(|edge| {
            if edge.definition.to.component == query
                && publication
                    .desired
                    .specifications
                    .get(&edge.definition.from.component)
                    .is_some_and(|spec| spec.implementation == scheduled)
            {
                if let DesiredPipe::Ranked(pipe) = &edge.pipe {
                    return Some(&pipe.queue);
                }
            }
            None
        });
        anyhow::ensure!(
            publication
                .desired
                .edges
                .iter()
                .filter(|edge| edge.definition.to.component == query)
                .all(|edge| selected.contains(&edge.definition.from.component)
                    || seed
                        .as_ref()
                        .is_some_and(|seed| seed.definition == edge.definition
                            && seed.pipe == edge.pipe
                            && seed.policy == edge.policy)
                    || graph_inputs
                        .get(&edge.definition.from)
                        .is_some_and(|(rank, policy)| edge.policy == *policy
                            && matches!(&edge.pipe, DesiredPipe::Ranked(pipe)
                            if Some(&pipe.queue) == input_queue
                                && pipe.source_rank == *rank
                                && !pipe.drop_when_full && pipe.source_id.is_none()))),
            "query '{id}' has custom input connections; use computation topology operations"
        );
        let mut batch = self.query_batch(&config, catalog).await?;
        if !outlets.is_empty() {
            let generated_outlets: BTreeSet<_> = batch.definition.components.iter()
                .filter(|node| matches!(&node.construction, ComponentConstruction::Factory(spec) if spec.implementation == outlet_implementation))
                .map(|node| node.descriptor.id().clone()).collect();
            batch
                .definition
                .components
                .retain(|node| !generated_outlets.contains(node.descriptor.id()));
            batch
                .definition
                .relationships
                .retain(|edge| !generated_outlets.contains(&edge.definition.to.component));
        }
        for resource in &batch.definition.resources {
            if (catalog_id.as_ref() == Some(&resource.id)
                || resource.role == ResourceRole::Middleware)
                && publication.desired.resources.get(&resource.id) == Some(resource)
            {
                batch
                    .bindings
                    .resources
                    .insert(resource.id.clone(), publication.resource(&resource.id)?);
            }
        }
        let candidates = publication
            .desired
            .select(GraphSelection::Exact(selected.iter().cloned().collect()))?
            .resources;
        let mut target = publication.desired.select(GraphSelection::All)?;
        let mut changes = Vec::new();
        for relationships in [&mut target.relationships, &mut target.boundary_relationships] {
            relationships.retain(|edge| {
                let touches = selected.contains(&edge.definition.from.component)
                    || selected.contains(&edge.definition.to.component);
                let external_output = edge.definition.from.component == query
                    && !selected.contains(&edge.definition.to.component);
                if touches && !external_output {
                    changes.push(DesiredMutation::Unbind {
                        edge: edge.definition.clone(),
                        policy: RemovalPolicy::Reject,
                    });
                    false
                } else {
                    true
                }
            });
        }
        let replacements: BTreeSet<_> = batch
            .definition
            .components
            .iter()
            .map(|component| component.descriptor.id().clone())
            .collect();
        let removed: Vec<_> = selected.difference(&replacements).cloned().collect();
        if !removed.is_empty() {
            changes.push(DesiredMutation::RemoveComponents {
                selection: GraphSelection::Exact(removed),
                policy: RemovalPolicy::Reject,
            });
        }
        target
            .components
            .retain(|component| !selected.contains(component.descriptor.id()));
        target
            .component_resources
            .retain(|component, _| !selected.contains(component));
        target
            .components
            .extend(batch.definition.components.iter().cloned());
        changes.extend(
            batch
                .definition
                .components
                .iter()
                .cloned()
                .map(DesiredMutation::ReplaceComponent),
        );
        target
            .relationships
            .extend(batch.definition.relationships.iter().cloned());
        target
            .boundary_relationships
            .extend(batch.definition.boundary_relationships.iter().cloned());
        changes.extend(
            batch
                .definition
                .relationships
                .iter()
                .chain(batch.definition.boundary_relationships.iter())
                .cloned()
                .map(DesiredMutation::Bind),
        );
        for consumer in &replacements {
            changes.push(DesiredMutation::SetSubscriptions {
                consumer: consumer.clone(),
                producers: batch
                    .definition
                    .subscriptions
                    .iter()
                    .filter(|(_, target)| target == consumer)
                    .map(|(source, _)| source.clone())
                    .collect(),
            });
        }
        target
            .subscriptions
            .retain(|(_, consumer)| !selected.contains(consumer));
        target
            .subscriptions
            .extend(batch.definition.subscriptions.iter().cloned());
        changes.extend(super::super::graph_query::query_resource_changes(
            publication,
            &mut target,
            &mut batch,
        )?);
        let infrastructure = self.infrastructure_resources(publication, &BTreeSet::new())?;
        changes.extend(super::super::graph_query::remove_unused_resources(
            &mut target,
            candidates,
            &infrastructure,
        )?);
        for (source, _) in &batch.definition.subscriptions {
            if let Some(observed) = publication.observed.components.get(source) {
                members.insert(source.clone(), observed.generation);
            }
            for producer in graph_inputs
                .keys()
                .map(|endpoint| &endpoint.component)
                .chain(
                    batch
                        .definition
                        .boundary_relationships
                        .iter()
                        .filter(|edge| edge.definition.to.component == query)
                        .map(|edge| &edge.definition.from.component),
                )
            {
                if let Some(observed) = publication.observed.components.get(producer) {
                    members.insert(producer.clone(), observed.generation);
                }
            }
        }
        batch.bindings.defer_activation = true;
        Ok(super::super::graph_query::GraphQueryUpdate {
            members,
            changes,
            bindings: batch.bindings,
        })
    }
}
