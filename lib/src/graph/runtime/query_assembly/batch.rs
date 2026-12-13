// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Assembling declared queries into component batches.

use super::*;

impl Runtime {
    pub(crate) fn query_declarations_at(
        &self,
        publication: &GraphRegistrySnapshot,
    ) -> anyhow::Result<BTreeMap<ComponentId, Arc<QueryDeclaration>>> {
        let mut result = BTreeMap::new();
        for (id, specification) in &publication.desired.specifications {
            if !publication.has_query_authoring(specification) {
                continue;
            }
            let Some(resources) = specification.dependencies.get("declaration") else {
                continue;
            };
            anyhow::ensure!(
                resources.len() == 1,
                "query '{id}' has no unique declaration"
            );
            let declaration = publication
                .resource(&resources[0])?
                .get::<QueryDeclaration>()?;
            anyhow::ensure!(&declaration.id == id, "query declaration identity mismatch");
            result.insert(id.clone(), declaration);
        }
        Ok(result)
    }

    pub(in crate::graph::runtime) async fn query_batch(
        &self,
        config: &QueryConfig,
        catalog: Option<QueryResultsCatalog>,
    ) -> anyhow::Result<ComponentBatch> {
        self.query_batch_with_context(config, catalog, None, None)
            .await
    }

    /// Assembles one query's component batch.
    ///
    /// `declared` holds components of the same request that are not yet
    /// published; their ports resolve the query's inputs. With `ids`, the
    /// query's ID must have been allocated in that request and its helpers
    /// are derived from it.
    pub(crate) async fn query_batch_with_context(
        &self,
        config: &QueryConfig,
        catalog: Option<QueryResultsCatalog>,
        declared: Option<&BTreeMap<ComponentId, super::super::managed::QueryInputDeclaration>>,
        mut ids: Option<&mut ComponentIds>,
    ) -> anyhow::Result<ComponentBatch> {
        let factory = self.query_factory().ok_or(QueryFactoryNotRegistered)?;
        let publication = self.control()?.registry_snapshot();
        let mut bound = config.clone();
        let waiting = if declared.is_some() {
            bound
                .inputs
                .iter()
                .filter_map(|input| {
                    input
                        .component
                        .as_name()
                        .map(|name| DependencyWait::ComponentName { name: name.clone() })
                })
                .collect()
        } else {
            bind_inputs(&mut bound, &publication)
        };
        let config = &bound;
        let id = config.id.clone();
        #[cfg(feature = "test-support")]
        let test_control = self
            .query_declarations_at(&publication)?
            .get(&id)
            .and_then(|declaration| declaration.test_control.clone())
            .or_else(|| {
                self.test_controls
                    .get()
                    .and_then(|controls| controls.get(&config.name))
                    .cloned()
            });
        let prepared = async {
            anyhow::ensure!(waiting.is_empty(), "query is awaiting named inputs");
            anyhow::ensure!(
                config
                    .inputs
                    .iter()
                    .all(|input| input.component.as_id() != Some(&id)),
                "a query cannot subscribe to itself"
            );
            self.config
                .index_providers
                .resolve(config.storage_backend.as_ref())?;
            let mut builder = PipelineBuilder::new(
                &publication.desired.id,
                Arc::from(self.config.id.as_str()),
                self.middleware.clone(),
                self.config.index_providers.clone(),
                self.config.default_recovery_policy.unwrap_or_default(),
                self.config.global_priority_queue_capacity.unwrap_or(10_000),
                self.config.global_dispatch_buffer_capacity.unwrap_or(1_000),
            )?
            .query_factory(factory.clone());
            if let Some(catalog) = catalog {
                builder = builder.with_catalog(catalog);
            }
            #[cfg(feature = "test-support")]
            if let Some(control) = &test_control {
                builder = builder.with_test_control(control.clone());
            }
            for source in &config.inputs {
                if let Some(declared) = declared {
                    if let Some(component) = declared.get(source.id()?).filter(|component| {
                        component
                            .descriptor
                            .ports()
                            .iter()
                            .any(|port| port.direction() == PortDirection::Output)
                    }) {
                        let primaries = &component.primary_ports;
                        let explicit = source.port.clone();
                        let port = primaries.resolve(
                            component.descriptor.ports(),
                            PortDirection::Output,
                            explicit.as_ref(),
                        )?;
                        let output = Endpoint::new(source.id()?.clone(), port);
                        builder = builder.graph_source(output)?;
                        continue;
                    }
                }
                let declared = publication
                    .desired
                    .nodes
                    .iter()
                    .find(|node| source.component.as_id() == Some(node.descriptor.id()));
                if declared.is_none()
                    && source
                        .port
                        .as_ref()
                        .is_some_and(|port| port.as_str() != "out")
                {
                    builder = builder.graph_source(Endpoint::new(
                        source.id()?.clone(),
                        source.port.clone().context("explicit port")?,
                    ))?;
                    continue;
                }
                if publication.desired.nodes.iter().any(|node| {
                    source.component.as_id() == Some(node.descriptor.id())
                        && node
                            .descriptor
                            .ports()
                            .iter()
                            .any(|port| port.direction() == PortDirection::Output)
                }) {
                    let component = source.id()?.clone();
                    let explicit = source.port.clone();
                    let output = publication.output_endpoint(&component, explicit.as_ref())?;
                    builder = builder.graph_source(output)?;
                    continue;
                }
                anyhow::ensure!(
                    declared.is_none(),
                    "query input '{}' has no graph output port",
                    source.component
                );
                builder = builder.pending_graph_source(source.id()?)?;
            }
            let builder = builder.query(config.clone());
            let batch = match ids.as_deref_mut() {
                Some(ids) => builder.build_owned(ids)?,
                None => builder.build()?,
            };
            Ok::<_, anyhow::Error>(batch)
        }
        .await;
        let (mut batch, failure) = match prepared {
            Ok(batch) => (batch, None),
            Err(error) => {
                let factory = factory.clone();
                let mut deferred = serde_json::json!({
                    "query": config.query,
                    "language": match config.query_language {
                        crate::config::QueryLanguage::Cypher => "cypher",
                        crate::config::QueryLanguage::Gql => "gql",
                    },
                    "stream": format!("{}/out", config.id),
                    "outboxCapacity": config.outbox_capacity.clamp(1, 1_000_000),
                });
                deferred[crate::graph::QUERY_DECLARATION_FIELD] = serde_json::to_value(config)?;
                // Unresolved authoring references are not execution inputs.
                if config
                    .inputs
                    .iter()
                    .all(|input| input.component.as_id().is_some())
                {
                    if let Some(fields) = deferred.as_object_mut() {
                        fields.extend(drasi_query_common::query_execution_fields(
                            &QueryExecutionSettings::from_configuration(config)?,
                        )?);
                    }
                }
                let specification =
                    factory.specification_from_config(id.clone(), deferred.into())?;
                anyhow::ensure!(
                    specification.descriptor.id() == &id,
                    "query factory substituted its assigned UUID"
                );
                let mut definition = publication
                    .desired
                    .select(GraphSelection::Exact(Vec::new()))?;
                definition.components.push(DesiredComponent {
                    name: config.name.clone(),
                    descriptor: specification.descriptor.clone(),
                    role: ComponentRole::Transformer,
                    completion: None,
                    streams: BTreeMap::from([(
                        PortId::try_new("out")?,
                        StreamId::try_new(format!("{}/out", config.id))?,
                    )]),
                    lifecycle: LifecyclePolicy {
                        auto_start: config.auto_start,
                    },
                    input_merge: InputMergePolicy::default(),
                    construction: ComponentConstruction::Factory(specification),
                    description: None,
                    bindings: Default::default(),
                    origin: None,
                });
                let mut bindings = TopologyBindings::default();
                bindings.factories.register(factory)?;
                (
                    ComponentBatch {
                        definition,
                        bindings,
                    },
                    waiting.is_empty().then(|| {
                        Arc::new(GraphError::Creation {
                            component: id.clone(),
                            disposition: FailureDisposition::Terminal,
                            source: error,
                        })
                    }),
                )
            }
        };
        let declaration = declaration_id(&config.id)?;
        let valid = failure.is_none() && waiting.is_empty();
        let backend = self
            .config
            .index_providers
            .selected(config.storage_backend.as_ref())
            .map(|(name, provider)| (name.to_owned(), provider.clone()));
        batch.definition.resources.push(ResourceSpecification {
            id: declaration.clone(),
            role: ResourceRole::Component,
            ownership: ResourceOwnership::Graph,
            binding: Arc::from(format!("query-declaration:{}", config.id)),
        });
        batch.bindings.resources.insert(
            declaration.clone(),
            ResourceHandle::new(
                ResourceRole::Component,
                Arc::new(QueryDeclaration {
                    id: id.clone(),
                    failure,
                    waiting,
                    backend: backend.as_ref().map(|(_, provider)| provider.clone()),
                    default_dispatch_capacity: self
                        .config
                        .global_dispatch_buffer_capacity
                        .unwrap_or(1_000),
                    #[cfg(feature = "test-support")]
                    test_control,
                }),
            ),
        );
        for component in &mut batch.definition.components {
            component.lifecycle.auto_start = config.auto_start;
            if component.descriptor.id() != &id {
                continue;
            }
            let ComponentConstruction::Factory(specification) = &mut component.construction else {
                anyhow::bail!("declared query has no factory declaration");
            };
            specification
                .dependencies
                .insert("declaration".into(), vec![declaration.clone()]);
            if let Some((name, _)) = &backend {
                specification
                    .dependencies
                    .insert("backend".into(), vec![index_resource_id(name)?]);
            }
        }
        if valid && declared.is_none() {
            self.bind_query_input_subscriptions(&mut batch)?;
        }
        batch.bindings.deferred_management_validation = true;
        Ok(batch)
    }
}
