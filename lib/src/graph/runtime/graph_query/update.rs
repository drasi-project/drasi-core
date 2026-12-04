// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Planning a query's configuration update on the runtime.

use super::*;

pub(crate) struct GraphQueryUpdate {
    pub(crate) members: BTreeMap<ComponentId, ComponentGeneration>,
    pub(crate) changes: Vec<DesiredMutation>,
    pub(crate) bindings: TopologyBindings,
}

impl Runtime {
    pub(crate) async fn graph_query_update_plan(
        &self,
        id: &ComponentId,
        mut config: QueryConfig,
    ) -> anyhow::Result<GraphQueryUpdate> {
        anyhow::ensure!(
            &config.id == id,
            "New query ID '{}' does not match existing query ID '{id}'",
            config.id
        );
        let control = self.control()?;
        let publication = control.registry_snapshot();
        let waiting = super::super::query_assembly::bind_inputs(&mut config, &publication);
        anyhow::ensure!(
            waiting.is_empty(),
            "query replacement requires resolved input names"
        );
        self.query_observation_at(&publication, id)?;
        if self
            .query_declarations_at(&publication)?
            .contains_key(&id.clone())
        {
            return self.query_update_plan(&publication, id, config).await;
        }
        let query_id = id.clone();
        let original = publication
            .desired
            .specifications
            .get(&query_id)
            .ok_or_else(|| {
                anyhow::anyhow!("query '{id}' has no reconstructible factory configuration")
            })?;
        let factory = publication
            .factory(&original.implementation)
            .ok_or_else(|| anyhow::anyhow!("query '{id}' factory is unavailable"))?;
        anyhow::ensure!(
            factory.query_authoring().is_some(),
            "query '{id}' does not support QueryConfig replacement"
        );
        let original_config: QueryConfig = match original.configuration.get(crate::graph::QUERY_DECLARATION_FIELD) {
            Some(ConfigurationValue::Literal(value)) => serde_json::from_value(value.clone())?,
            _ => {
                return Err(crate::DrasiError::invalid_state(format!(
                    "query '{id}' has explicit graph inputs; update its factory configuration and connections through the graph desired state"
                ))
                .into())
            }
        };
        let waiting_declaration = original_config.inputs.iter().all(|input| {
            input.component.as_id().is_some_and(|source| {
                !publication
                    .desired
                    .nodes
                    .iter()
                    .any(|node| node.descriptor.id() == source)
            })
        }) && publication
            .query_api(id)
            .map(|api| api.graph_activation_recorded())
            .transpose()?
            .is_none_or(|activated| !activated);
        anyhow::ensure!(
            !publication
                .observed
                .components
                .get(id)
                .is_some_and(|node| matches!(
                    node.realization,
                    RealizationState::Created | RealizationState::Creating
                ))
                || config.inputs == original_config.inputs
                || waiting_declaration,
            "initialized query reconstruction cannot change live inputs"
        );
        if config == original_config {
            return Ok(GraphQueryUpdate {
                members: query_members(&publication, id),
                changes: Vec::new(),
                bindings: TopologyBindings::default(),
            });
        }
        let catalog_id = dependency(original, "catalog")?;
        let middleware_id = dependency(original, "middleware")?;
        let catalog = publication
            .resource(&catalog_id)?
            .get::<QueryResultsCatalog>()?;
        let middleware = publication
            .resource(&middleware_id)?
            .get::<QueryMiddlewareResource>()?;
        let mut builder = PipelineBuilder::new(
            &publication.desired.id,
            Arc::from(self.config.id.as_str()),
            middleware.0.clone(),
            self.config.index_providers.clone(),
            self.config.default_recovery_policy.unwrap_or_default(),
            self.config.global_priority_queue_capacity.unwrap_or(10_000),
            self.config.global_dispatch_buffer_capacity.unwrap_or(1_000),
        )?
        .query_factory(factory)
        .with_catalog(catalog.as_ref().clone());
        let timer = QueryScheduledSourceFactory::default()
            .descriptor()
            .implementation
            .clone();
        let outlet = QueryResultsOutletFactory::default()
            .descriptor()
            .implementation
            .clone();
        let mut graph_sources = BTreeMap::new();
        let seed_edge = original_config
            .bootstrap_provider
            .as_ref()
            .and_then(crate::config::ComponentReference::as_id)
            .map(|provider| PipelineBuilder::seed_relationship(id, provider));
        // Subscription-derived bootstrap resources cover only their source
        // inputs. A directly supplied resource is instead the query's seed.
        let supplied_seed = original
            .dependencies
            .get("bootstrap")
            .and_then(|ids| ids.first())
            .filter(|id| {
                publication
                    .desired
                    .resource_dependencies
                    .get(*id)
                    .is_none_or(BTreeMap::is_empty)
            });
        let input_queue = publication.desired.edges.iter().find_map(|edge| {
            let specification = publication
                .desired
                .specifications
                .get(&edge.definition.from.component)?;
            match &edge.pipe {
                DesiredPipe::Ranked(pipe)
                    if edge.definition.to.component == query_id
                        && specification.implementation == timer =>
                {
                    Some(pipe.queue.clone())
                }
                _ => None,
            }
        });
        for (edge, pipe, policy) in publication
            .desired
            .edges
            .iter()
            .map(|edge| (&edge.definition, &edge.pipe, &edge.policy))
            .chain(
                publication
                    .desired
                    .unbound_relationships
                    .iter()
                    .map(|edge| (&edge.definition, &edge.pipe, &edge.policy)),
            )
            .filter(|(edge, _, _)| edge.to.component == query_id)
        {
            if seed_edge.as_ref().is_some_and(|seed| {
                &seed.definition == edge && &seed.pipe == pipe && &seed.policy == policy
            }) {
                continue;
            }
            let spec = publication.desired.specifications.get(&edge.from.component);
            if spec.is_some_and(|spec| spec.implementation == timer) {
                continue;
            }
            let mut graph_input = None;
            for (rank, input) in original_config.inputs.iter().enumerate() {
                let pending = PipelineBuilder::pending_graph_endpoint(id, input.id()?)?;
                if edge.from == pending
                    || (input.component.as_id() == Some(&edge.from.component)
                        && input
                            .port
                            .as_ref()
                            .is_none_or(|port| port == &edge.from.port))
                {
                    graph_input = Some((rank, input, edge.from != pending));
                    break;
                }
            }
            if let (Some((rank, input, resolved)), DesiredPipe::Ranked(pipe)) = (graph_input, pipe)
            {
                let expected = RelationshipPolicy::query_input(
                    original_config.bootstrap_provider.is_none()
                        && supplied_seed.is_none()
                        && input.loads_initial_state(original_config.enable_bootstrap),
                );
                if edge.to.port.as_str() == "in"
                    && pipe.source_id.is_none()
                    && !pipe.drop_when_full
                    && pipe.source_rank == rank
                    && input_queue.as_ref() == Some(&pipe.queue)
                    && *policy == expected
                {
                    graph_sources.insert(input.id()?.clone(), resolved.then(|| edge.from.clone()));
                    continue;
                }
            }
            anyhow::ensure!(
                spec.is_some(),
                "query '{id}' has an externally supplied input; use graph topology operations"
            );
            anyhow::bail!(
                "query '{id}' has custom input connections; use graph topology operations"
            );
        }
        let graph_only =
            !graph_sources.is_empty() && graph_sources.len() == original_config.inputs.len();
        let mut graph_members: BTreeSet<_> = graph_sources
            .values()
            .flatten()
            .map(|output| output.component.clone())
            .collect();
        for source in &config.inputs {
            if let Some(output) = graph_sources.remove(source.id()?) {
                let component = source.id()?.clone();
                let explicit = source.port.clone();
                let output = if publication
                    .desired
                    .nodes
                    .iter()
                    .any(|node| node.descriptor.id() == &component)
                {
                    Some(publication.output_endpoint(&component, explicit.as_ref())?)
                } else {
                    explicit
                        .map(|port| Endpoint::new(component, port))
                        .or(output)
                };
                builder = match output {
                    Some(output) => builder.graph_source(output)?,
                    None => builder.pending_graph_source(source.id()?)?,
                };
                continue;
            }
            let graph_output = publication.desired.nodes.iter().any(|node| {
                source.component.as_id() == Some(node.descriptor.id())
                    && node
                        .descriptor
                        .ports()
                        .iter()
                        .any(|port| port.direction() == PortDirection::Output)
            });
            anyhow::ensure!(
                graph_output
                    || publication
                        .desired
                        .nodes
                        .iter()
                        .all(|node| source.component.as_id() != Some(node.descriptor.id())),
                "query input '{}' has no graph output port",
                source.component
            );
            let component = source.id()?.clone();
            let explicit = source.port.clone();
            builder = match (graph_output, explicit) {
                (false, Some(port)) => builder.graph_source(Endpoint::new(component, port))?,
                (false, None) => builder.pending_graph_source(source.id()?)?,
                (true, explicit) => builder
                    .graph_source(publication.output_endpoint(&component, explicit.as_ref())?)?,
            };
        }
        if graph_only && config.enable_bootstrap && config.bootstrap_provider.is_none() {
            if let Some(bootstrap) = supplied_seed {
                let bootstrap = publication
                    .resource(bootstrap)?
                    .get::<QueryBootstrapResource>()?;
                builder = builder.query_bootstrap(id, bootstrap.0.clone())?;
            }
        }
        let indexes_id = dependency(original, "indexes")?;
        if original_config.storage_backend == config.storage_backend
            && publication.desired.resources[&indexes_id].ownership == ResourceOwnership::Borrowed
        {
            let provider = publication
                .resource(&indexes_id)?
                .get::<QueryIndexProviderResource>()?;
            let publication_mode = match original.configuration.get("publication") {
                Some(ConfigurationValue::Literal(value)) if value == "nonAtomic" => {
                    QueryPublicationMode::NonAtomic
                }
                _ => QueryPublicationMode::Atomic,
            };
            builder = builder.query_provider(id, provider.0.clone(), publication_mode)?;
        }
        let mut batch = builder.query(config).build()?;
        self.bind_query_input_subscriptions(&mut batch)?;
        let generated_query = batch
            .definition
            .components
            .iter()
            .find(|node| node.descriptor.id() == &query_id)
            .ok_or_else(|| anyhow::anyhow!("replacement query declaration is missing"))?;
        let ComponentConstruction::Factory(generated_spec) = &generated_query.construction else {
            anyhow::bail!("replacement query requires its factory");
        };
        let mut remapped = BTreeMap::from([
            (dependency(generated_spec, "catalog")?, catalog_id),
            (dependency(generated_spec, "middleware")?, middleware_id),
        ]);
        for key in ["bootstrap", "indexes"] {
            if let (Some(old), Some(new)) = (
                original.dependencies.get(key).and_then(|ids| ids.first()),
                generated_spec
                    .dependencies
                    .get(key)
                    .and_then(|ids| ids.first()),
            ) {
                if publication.desired.resources[old].ownership == ResourceOwnership::Borrowed {
                    remapped.insert(new.clone(), old.clone());
                }
            }
        }
        let outlets: BTreeSet<_> = batch.definition.components.iter()
            .filter(|node| matches!(&node.construction, ComponentConstruction::Factory(spec) if spec.implementation == outlet))
            .map(|node| node.descriptor.id().clone()).collect();
        batch
            .definition
            .components
            .retain(|node| !outlets.contains(node.descriptor.id()));
        batch
            .definition
            .relationships
            .retain(|edge| !outlets.contains(&edge.definition.to.component));
        batch
            .definition
            .resources
            .retain(|resource| !remapped.contains_key(&resource.id));
        batch
            .bindings
            .resources
            .retain(|resource, _| !remapped.contains_key(resource));
        for node in &mut batch.definition.components {
            if let ComponentConstruction::Factory(spec) = &mut node.construction {
                for resource in spec.dependencies.values_mut().flatten() {
                    if let Some(existing) = remapped.get(resource) {
                        *resource = existing.clone();
                    }
                }
            }
        }
        let mut members = query_members(&publication, &query_id);
        members.retain(|member, _| {
            publication
                .desired
                .specifications
                .get(member)
                .is_none_or(|spec| spec.implementation != outlet)
        });
        let selected: BTreeSet<_> = members.keys().cloned().collect();
        let mut target = publication.desired.select(GraphSelection::All)?;
        let candidates = publication
            .desired
            .select(GraphSelection::Exact(selected.iter().cloned().collect()))?
            .resources;
        let mut changes = Vec::new();
        target.boundary_relationships.retain(|edge| {
            let affected = selected.contains(&edge.definition.from.component)
                || selected.contains(&edge.definition.to.component);
            let preserved_output = edge.definition.from.component == query_id
                && !selected.contains(&edge.definition.to.component);
            if affected && !preserved_output {
                changes.push(DesiredMutation::Unbind {
                    edge: edge.definition.clone(),
                    policy: RemovalPolicy::Reject,
                });
                false
            } else {
                true
            }
        });
        target.relationships.retain(|edge| {
            let affected = selected.contains(&edge.definition.from.component)
                || selected.contains(&edge.definition.to.component);
            let preserved_output = edge.definition.from.component == query_id
                && !selected.contains(&edge.definition.to.component);
            if affected && !preserved_output {
                changes.push(DesiredMutation::Unbind {
                    edge: edge.definition.clone(),
                    policy: RemovalPolicy::Reject,
                });
                false
            } else {
                true
            }
        });
        let replacement_ids: BTreeSet<_> = batch
            .definition
            .components
            .iter()
            .map(|node| node.descriptor.id().clone())
            .collect();
        let removed: Vec<_> = selected.difference(&replacement_ids).cloned().collect();
        if !removed.is_empty() {
            changes.push(DesiredMutation::RemoveComponents {
                selection: GraphSelection::Exact(removed),
                policy: RemovalPolicy::Reject,
            });
        }
        target
            .components
            .retain(|node| !selected.contains(node.descriptor.id()));
        target
            .component_resources
            .retain(|node, _| !selected.contains(node));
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
        for consumer in &batch.definition.components {
            let consumer = consumer.descriptor.id();
            changes.push(DesiredMutation::SetSubscriptions {
                consumer: consumer.clone(),
                producers: batch
                    .definition
                    .subscriptions
                    .iter()
                    .filter(|(_, to)| to == consumer)
                    .map(|(from, _)| from.clone())
                    .collect(),
            });
        }
        changes.extend(query_resource_changes(
            &publication,
            &mut target,
            &mut batch,
        )?);
        changes.extend(remove_unused_resources(
            &mut target,
            candidates,
            &BTreeSet::new(),
        )?);
        batch.bindings.defer_activation = true;
        for (source, _) in &batch.definition.subscriptions {
            if let Some(observed) = publication.observed.components.get(source) {
                members.insert(source.clone(), observed.generation);
            }
        }
        graph_members.extend(
            batch
                .definition
                .boundary_relationships
                .iter()
                .filter(|edge| {
                    edge.definition.to.component == query_id
                        && !replacement_ids.contains(&edge.definition.from.component)
                })
                .map(|edge| edge.definition.from.component.clone()),
        );
        for source in graph_members {
            if let Some(observed) = publication.observed.components.get(&source) {
                members.insert(source, observed.generation);
            }
        }
        Ok(GraphQueryUpdate {
            members,
            changes,
            bindings: batch.bindings,
        })
    }
}
