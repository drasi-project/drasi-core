// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Refreshing the inputs of pending queries.

use super::*;

impl Runtime {
    /// Whether a query declared through the query adapter waits for a named
    /// input.
    pub(crate) fn has_pending_query_inputs(&self) -> anyhow::Result<bool> {
        let publication = self.control()?.registry_snapshot();
        Ok(self
            .query_declarations_at(&publication)?
            .values()
            .any(|declaration| !declaration.waiting.is_empty()))
    }

    pub(crate) async fn refresh_pending_query_inputs(&self) -> anyhow::Result<()> {
        let _mutation = self.mutations.lock().await;
        self.refresh_pending_query_inputs_locked().await
    }

    pub(in crate::graph::runtime) async fn refresh_pending_query_inputs_locked(
        &self,
    ) -> anyhow::Result<()> {
        let control = self.control()?;
        let mut attempted = BTreeSet::new();
        loop {
            let publication = control.registry_snapshot();
            let mut candidate = None;
            for (query, declaration) in self.query_declarations_at(&publication)? {
                if attempted.contains(&query)
                    || declaration.failure.is_some()
                    || publication
                        .observed
                        .components
                        .get(&query)
                        .is_some_and(|observed| {
                            super::super::is_active(observed) || observed.failure.is_some()
                        })
                {
                    continue;
                }
                let mut config = self.graph_query_configuration_at(&publication, &query)?;
                let original_inputs = config.inputs.clone();
                let unresolved = bind_inputs(&mut config, &publication);
                // A query is reassembled once all its names resolve.
                if original_inputs != config.inputs && unresolved.is_empty() {
                    candidate = Some((query, config, Vec::new(), true));
                    break;
                }
                let waiting_for_graph_input = config.inputs.iter().any(|input| {
                    let available = publication.desired.nodes.iter().any(|node| {
                        input.component.as_id() == Some(node.descriptor.id())
                            && node
                                .descriptor
                                .ports()
                                .iter()
                                .any(|port| port.direction() == PortDirection::Output)
                    });
                    let connected = publication.desired.edges.iter().any(|edge| {
                        input.component.as_id() == Some(&edge.definition.from.component)
                            && edge.definition.to.component == query
                    }) || publication.desired.unbound_relationships.iter().any(
                        |edge| {
                            input.component.as_id() == Some(&edge.definition.from.component)
                                && edge.definition.to.component == query
                        },
                    );
                    available && !connected
                });
                if waiting_for_graph_input {
                    let producers: Vec<_> = config
                        .inputs
                        .iter()
                        .filter(|input| {
                            publication.desired.nodes.iter().any(|node| {
                                input.component.as_id() == Some(node.descriptor.id())
                                    && node
                                        .descriptor
                                        .ports()
                                        .iter()
                                        .any(|port| port.direction() == PortDirection::Output)
                            })
                        })
                        .filter_map(|input| input.component.as_id().cloned())
                        .collect();
                    candidate = Some((query, config, producers, true));
                    break;
                }
            }
            if candidate.is_none() {
                for (query, specification) in &publication.desired.specifications {
                    if attempted.contains(query)
                        || !publication.has_query_authoring(specification)
                        || !specification
                            .configuration
                            .contains_key(crate::graph::QUERY_DECLARATION_FIELD)
                        || publication
                            .observed
                            .components
                            .get(query)
                            .is_some_and(|observed| {
                                super::super::is_active(observed) || observed.failure.is_some()
                            })
                    {
                        continue;
                    }
                    let config = self.graph_query_configuration_at(&publication, query)?;
                    let mut producers = Vec::new();
                    for input in &config.inputs {
                        if input.component.as_id().is_none() {
                            continue;
                        }
                        let pending = PipelineBuilder::pending_graph_endpoint(query, input.id()?)?;
                        if publication
                            .desired
                            .unbound_relationships
                            .iter()
                            .any(|edge| {
                                edge.definition.from == pending
                                    && edge.definition.to.component == *query
                            })
                            && publication.desired.nodes.iter().any(|node| {
                                input.component.as_id() == Some(node.descriptor.id())
                                    && node
                                        .descriptor
                                        .ports()
                                        .iter()
                                        .any(|port| port.direction() == PortDirection::Output)
                            })
                        {
                            producers.push(input.id()?.to_owned());
                        }
                    }
                    if !producers.is_empty() {
                        candidate = Some((query.clone(), config, producers, false));
                        break;
                    }
                }
            }
            let Some((query, config, producers, _assigned)) = candidate else {
                return Ok(());
            };
            let generation = control.component_handle_by_id(&query)?.generation();
            let owner = self.configuration_owner()?;
            let owner = owner
                .get()
                .ok_or_else(|| anyhow::anyhow!("configuration owner is unavailable"))?;
            owner
                .accept_auto(crate::management::AuthoringOperation::QueryUpdate {
                    id: query.clone(),
                    generation,
                    configuration: config,
                })
                .await?;
            let report = owner.reconcile().await?;
            anyhow::ensure!(
                report.applied && report.error.is_none(),
                "resolving query input endpoints is incomplete: {report:?}"
            );
            attempted.insert(query.clone());
            let resolved = control.registry_snapshot();
            let failed_declaration = self
                .query_declarations_at(&resolved)?
                .get(&query)
                .is_some_and(|declaration| declaration.failure.is_some());
            if !failed_declaration {
                for producer in producers {
                    anyhow::ensure!(
                        resolved
                            .desired
                            .edges
                            .iter()
                            .map(|edge| &edge.definition)
                            .chain(
                                resolved
                                    .desired
                                    .unbound_relationships
                                    .iter()
                                    .map(|edge| &edge.definition)
                            )
                            .any(|edge| edge.from.component == producer
                                && edge.to.component == query),
                        "resolved query '{query}' omitted its input connection from '{producer}'"
                    );
                }
            }
        }
    }
}
