// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::sync::{Arc, Weak};

use async_trait::async_trait;
use drasi_lib::graph::*;
use drasi_plugin_sdk::{wire::CreateRequest, wire::Scope, wire::UpdateRequest};

use crate::plugins::{PluginComponentFactory, PluginLibrary};

pub(crate) fn select_query_factory<'a>(
    factories: impl IntoIterator<Item = &'a Arc<PluginComponentFactory>>,
) -> anyhow::Result<Option<Arc<dyn ComponentFactory>>> {
    let mut candidates = factories
        .into_iter()
        .filter(|factory| factory.supports_query_authoring());
    let Some(factory) = candidates.next() else {
        return Ok(None);
    };
    if let Some(other) = candidates.next() {
        anyhow::bail!(
            "multiple query factories are loaded ('{}' and '{}'); explicitly select a query factory for this instance",
            factory.metadata().implementation.name, other.metadata().implementation.name,
        );
    }
    Ok(Some(factory.clone()))
}

impl PluginLibrary {
    /// Returns this plugin's query factory, for
    /// [`drasi_lib::DrasiLibBuilder::with_query_factory`].
    ///
    /// # Errors
    ///
    /// Returns an error if the plugin has no query factory or more than one.
    pub fn query_factory(&self) -> anyhow::Result<Arc<dyn ComponentFactory>> {
        select_query_factory(self.factories())?
            .ok_or_else(|| anyhow::anyhow!("plugin has no query factory"))
    }
}

/// Builds a declared query's component through the plugin factory it
/// belongs to. It holds the factory weakly: the factory owns it.
struct PluginQueryConstructor {
    factory: Weak<PluginComponentFactory>,
}

impl PluginQueryConstructor {
    fn factory(&self) -> anyhow::Result<Arc<PluginComponentFactory>> {
        self.factory
            .upgrade()
            .ok_or_else(|| anyhow::anyhow!("the query factory was released"))
    }
}

fn add_execution(
    configuration: &mut serde_json::Value,
    execution: &QueryExecutionSettings,
) -> anyhow::Result<()> {
    let settings = serde_json::to_value(execution)?;
    let settings = settings
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("query execution settings are not an object"))?;
    for (key, value) in settings.iter().filter(|(_, value)| !value.is_null()) {
        // The native query plugin's keys are camelCase at every level; only
        // the source-transaction limits have multi-word names.
        if key == "source_transactions" {
            configuration["sourceTransactions"] = serde_json::json!({
                "maxChanges": value["max_changes"],
                "maxBytes": value["max_bytes"],
                "maxDurationMs": value["max_duration_ms"],
            });
        } else {
            configuration[key] = value.clone();
        }
    }
    Ok(())
}

pub(crate) fn configuration_for_update(
    specification: &ComponentSpecification,
    volatile: Option<bool>,
    bound_edge_bootstrap: Option<bool>,
) -> anyhow::Result<serde_json::Value> {
    let configuration = super::literal_configuration(specification)?;
    let values = configuration
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("query configuration must be an object"))?;
    // The factory planner can run without a live instance. An authored query's
    // named seed or state-loading input still requires rebootstrap on replacement.
    // Construction independently checks that the actual bindings support the plan.
    let edge_bootstrap = match bound_edge_bootstrap {
        Some(bound) => bound,
        None => values
            .get("query_config")
            .map(|value| {
                serde_json::from_value::<drasi_lib::config::AssignedQueryConfig>(value.clone())
            })
            .transpose()?
            .is_some_and(|query| {
                query.enable_bootstrap
                    && (query.bootstrap_provider.is_some()
                        || query
                            .inputs
                            .iter()
                            .any(|input| input.loads_initial_state(query.enable_bootstrap)))
            }),
    };
    let mut configuration = serde_json::json!({
        "query": values.get("query").ok_or_else(|| anyhow::anyhow!("query text is missing"))?,
        "stream": values.get("stream").ok_or_else(|| anyhow::anyhow!("query stream is missing"))?,
        "language": values.get("language").cloned().unwrap_or_else(|| serde_json::json!("cypher")),
        "outboxCapacity": values.get("outbox_capacity").cloned().unwrap_or_else(|| serde_json::json!(1000)),
        "recovery": values.get("recovery").cloned().unwrap_or_else(|| serde_json::json!("strict")),
        "publication": values.get("publication").cloned().unwrap_or_else(|| serde_json::json!("atomic")),
        "resetConfiguration": values.get("reset_configuration").cloned().unwrap_or(serde_json::json!(false)),
        "bootstrap": edge_bootstrap
            || specification.dependencies.get("bootstrap").is_some_and(|ids| !ids.is_empty()),
    });
    if let Some(volatile) = volatile {
        configuration["volatile"] = serde_json::json!(volatile);
    }
    let execution = values
        .get("execution")
        .map(|value| serde_json::from_value::<QueryExecutionSettings>(value.clone()))
        .transpose()?
        .unwrap_or_default();
    add_execution(&mut configuration, &execution)?;
    Ok(configuration)
}

fn retained_host_configuration_matches(
    current: &ComponentSpecification,
    proposed: &ComponentSpecification,
) -> bool {
    let host_only = |specification: &ComponentSpecification| {
        specification
            .configuration
            .iter()
            .filter(|(name, _)| {
                !matches!(
                    name.as_ref(),
                    "query"
                        | "stream"
                        | "language"
                        | "outbox_capacity"
                        | "execution"
                        | "recovery"
                        | "publication"
                        | "reset_configuration"
                )
            })
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    current.dependencies == proposed.dependencies && host_only(current) == host_only(proposed)
}

pub(crate) struct QueryBinding {
    pub(crate) construction: QueryConstruction,
    pub(crate) session: Option<QuerySchedulingSession>,
    pub(crate) observer: Option<QuerySchedulingObservation>,
    pub(crate) draining: bool,
}

impl PluginComponentFactory {
    pub fn supports_query_authoring(&self) -> bool {
        self.metadata().role == ComponentRole::Transformer
            && self.metadata().capabilities.semantic_kind == Some(ComponentSemanticKind::Query)
            && self.metadata().capabilities.indexed_processing
            && self
                .metadata()
                .capabilities
                .committed_input_progress
                .is_some()
            && self.metadata().capabilities.durable_output
    }

    /// Makes a query factory also accept declared queries (`QueryConfig`)
    /// and their graph resources, including the result catalog, under its
    /// own kind: the graph creates, updates and recovers them through this
    /// factory, which translates each declaration into the plugin's
    /// configuration. Middleware implementations belong to the plugin;
    /// host-process Rust factories are not transferred through the plugin
    /// ABI. Does nothing for other factories.
    pub(crate) fn bind_query_authoring(self: &Arc<Self>) {
        if !self.supports_query_authoring() {
            return;
        }
        let face = ContinuousQueryFactory::with_constructor(
            self.metadata().implementation.clone(),
            Arc::new(PluginQueryConstructor {
                factory: Arc::downgrade(self),
            }),
        );
        // One kind describes both forms: the plugin's own fields and
        // `processing` binding, and the declaration's fields and resources.
        // Each form checks its own fields; the kind requires only the fields
        // both forms require.
        let mut descriptor = face.descriptor().clone();
        for (name, field) in descriptor.configuration.fields.iter_mut() {
            field.required &= self
                .descriptor
                .configuration
                .fields
                .get(name)
                .is_some_and(|own| own.required);
        }
        for (name, field) in &self.descriptor.configuration.fields {
            descriptor
                .configuration
                .fields
                .entry(name.clone())
                .or_insert_with(|| ConfigurationField {
                    required: false,
                    ..field.clone()
                });
        }
        for (name, requirement) in &self.descriptor.dependencies {
            let mut requirement = requirement.clone();
            requirement.minimum = 0;
            descriptor
                .dependencies
                .entry(name.clone())
                .or_insert(requirement);
        }
        let _ = self
            .query_authoring
            .set(DeclaredQueries { face, descriptor });
    }

    /// The declared-query face for `specification`: present for a query
    /// factory's specification that does not bind host processing
    /// (`processing`).
    pub(crate) fn declared_query(
        &self,
        specification: &ComponentSpecification,
    ) -> Option<&ContinuousQueryFactory> {
        self.query_authoring
            .get()
            .filter(|_| !specification.dependencies.contains_key("processing"))
            .map(|query| &query.face)
    }
}

/// A query factory's declared-query face and the descriptor of its one kind.
pub(crate) struct DeclaredQueries {
    pub(crate) face: ContinuousQueryFactory,
    pub(crate) descriptor: FactoryDescriptor,
}

#[async_trait]
impl QueryConstructor for PluginQueryConstructor {
    fn supports_state_reconstruction(&self) -> bool {
        self.factory
            .upgrade()
            .is_some_and(|factory| factory.supports_query_authoring())
    }
    fn plan_update(
        &self,
        current: &ComponentSpecification,
        proposed: &ComponentSpecification,
    ) -> anyhow::Result<ComponentUpdatePlan> {
        let factory = self.factory()?;
        let metadata = factory.metadata();
        let implementation = &metadata.implementation;
        anyhow::ensure!(
            &current.implementation == implementation
                && &proposed.implementation == implementation
                && current.configuration_version == proposed.configuration_version
                && current.descriptor == proposed.descriptor
                && current.role == ComponentRole::Transformer
                && proposed.role == ComponentRole::Transformer
                && current.completion.is_none()
                && proposed.completion.is_none(),
            "query update cannot change its factory, identity or ports"
        );
        let request = |specification: &ComponentSpecification| -> anyhow::Result<CreateRequest> {
            Ok(CreateRequest {
                id: specification.descriptor.id().clone(),
                implementation: metadata.implementation.clone(),
                configuration_version: metadata.configuration_version,
                configuration: configuration_for_update(specification, None, None)?,
                scope: None,
                inputs: Vec::new(),
                activation_credentials_bound: false,
                update_directive: None,
            })
        };
        let plan = factory.plan_update_request(&UpdateRequest {
            current: request(current)?,
            proposed: request(proposed)?,
        })?;
        anyhow::ensure!(
            plan.mode == ComponentUpdateMode::Recreate
                || retained_host_configuration_matches(current, proposed),
            "retained query updates cannot change host resources, declaration or dispatch settings"
        );
        Ok(plan)
    }

    fn query_descriptor(&self, id: ComponentId) -> anyhow::Result<ComponentDescriptor> {
        self.factory()?.metadata().descriptor(id)
    }

    fn validate_execution(
        &self,
        execution: &QueryExecutionSettings,
        _: Option<&drasi_core::middleware::MiddlewareTypeRegistry>,
    ) -> anyhow::Result<()> {
        drasi_query_common::QueryExecutionSettingsExt::validate(execution, None)
    }

    async fn create_query(
        &self,
        construction: QueryConstruction,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        let create = async {
            let factory = self.factory()?;
            anyhow::ensure!(
                construction.provider.is_volatile()
                    || construction.options.publication == QueryPublicationMode::Atomic
                    || factory.metadata().capabilities.non_atomic_publication,
                "selected query factory does not support persistent non-atomic publication"
            );
            anyhow::ensure!(
                !construction.provider.is_volatile()
                    || factory.metadata().capabilities.volatile_processing,
                "selected query factory does not support volatile indexed processing"
            );
            let mut configuration = serde_json::json!({
                "query": construction.definition.query,
                "volatile": construction.provider.is_volatile(),
                "publication": match construction.options.publication {
                    QueryPublicationMode::Atomic => "atomic",
                    QueryPublicationMode::NonAtomic => "nonAtomic",
                },
                "language": match construction.definition.language {
                    GraphQueryLanguage::Cypher => "cypher",
                    GraphQueryLanguage::Gql => "gql",
                },
                "stream": construction.definition.output_stream,
                "outboxCapacity": construction.definition.outbox_capacity,
                // A bootstrap edge is bound at start in place of a resource.
                "bootstrap": construction.bootstrap.is_some() || construction.edge_bootstrap,
                "resetConfiguration": construction.reset_configuration,
                "recovery": match construction.options.recovery {
                    QueryRecoveryPolicy::Strict => "strict",
                    QueryRecoveryPolicy::AutoReset => "autoReset",
                },
            });
            add_execution(&mut configuration, &construction.execution)?;
            let resource =
                crate::plugins::PluginProcessingResource::new(construction.provider.clone())
                    .with_publication(construction.options.publication);
            // A reconstruction that preserves the query's data is a plain
            // replacement over the same state, not a reset or rebootstrap.
            let directive = construction
                .update_directive
                .as_ref()
                .filter(|directive| directive.plan.data != ComponentUpdateData::Preserve);
            let replacement = construction.replacement && directive.is_none();
            let mut component = factory.create_processing_component(
                construction.definition.id.clone(),
                configuration,
                Scope {
                    instance_id: construction.instance_id.to_string(),
                    graph_id: construction.definition.graph_id.clone(),
                    generation: construction.generation.0,
                },
                &resource,
                super::ProcessingCreation {
                    owner: construction.source_progress.clone(),
                    replacement,
                    update_directive: directive.map(super::update_directive),
                },
            )?;
            // The graph checks the instance against the query factory's declaration.
            component.set_description(construction.description.clone());
            let defer_build = construction.defer_build;
            component.bind_query_construction(construction)?;
            if !defer_build {
                component.prepare_processing().await?;
            }
            Ok::<_, anyhow::Error>(ConstructedComponent::transformer(Box::new(component)))
        };
        create.await.map_err(ComponentCreationError::terminal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_update_planning_uses_the_plugin_factory_and_keeps_host_settings() -> anyhow::Result<()>
    {
        let plugin = PluginLibrary::from_definition(drasi_transformer_query::plugin()?)?;
        let factory = plugin.query_factory()?;
        let current = factory.specification_from_config(
            ComponentId::try_new("a6e2d3f0-21c4-4322-a751-9b76a553d83a")?,
            serde_json::json!({"query": "MATCH (n) RETURN n", "outbox_capacity": 2}),
        )?;
        let mut proposed = current.clone();
        proposed.configuration.insert(
            "outbox_capacity".into(),
            ConfigurationValue::Literal(serde_json::json!(4)),
        );
        assert_eq!(
            factory.plan_update(&current, &proposed)?,
            ComponentUpdatePlan {
                mode: ComponentUpdateMode::InPlace,
                data: ComponentUpdateData::Preserve,
            }
        );
        proposed.configuration.insert(
            "default_dispatch_capacity".into(),
            ConfigurationValue::Literal(serde_json::json!(32)),
        );
        assert!(factory.plan_update(&current, &proposed).is_err());
        Ok(())
    }

    #[test]
    fn semantic_query_updates_distinguish_streaming_reset_and_bootstrap() -> anyhow::Result<()> {
        let plugin = PluginLibrary::from_definition(drasi_transformer_query::plugin()?)?;
        let factory = plugin.query_factory()?;
        let mut current = factory.specification_from_config(
            ComponentId::try_new("2bf52676-2c7d-4c33-aa78-a0765a72c020")?,
            serde_json::json!({"query": "MATCH (n:Item) RETURN n.value AS value"}),
        )?;
        let mut proposed = current.clone();
        proposed.configuration.insert(
            "query".into(),
            ConfigurationValue::Literal(serde_json::json!(
                "MATCH (n:Item) WHERE n.value > 3 RETURN n.value AS value"
            )),
        );
        assert_eq!(
            factory.plan_update(&current, &proposed)?,
            ComponentUpdatePlan {
                mode: ComponentUpdateMode::Recreate,
                data: ComponentUpdateData::Reset,
            }
        );
        let bootstrap = vec![ResourceId::try_new("bootstrap")?];
        current
            .dependencies
            .insert("bootstrap".into(), bootstrap.clone());
        proposed.dependencies.insert("bootstrap".into(), bootstrap);
        assert_eq!(
            factory.plan_update(&current, &proposed)?,
            ComponentUpdatePlan {
                mode: ComponentUpdateMode::Recreate,
                data: ComponentUpdateData::Rebootstrap,
            }
        );
        Ok(())
    }

    #[test]
    fn the_query_factory_accepts_a_catalog_binding_under_its_own_kind() -> anyhow::Result<()> {
        let plugin = PluginLibrary::from_definition(drasi_transformer_query::plugin()?)?;
        let factory = plugin.query_factory()?;
        let mut specification = factory.specification_from_config(
            ComponentId::try_new("6b0e3c2d-5f0a-4a8e-9a43-0b3f53d9f1a2")?,
            serde_json::json!({"query": "MATCH (n) RETURN n"}),
        )?;
        assert_eq!(
            specification.implementation.name.as_ref(),
            drasi_transformer_query::QUERY_INDEXED
        );
        specification
            .dependencies
            .insert("catalog".into(), vec![ResourceId::try_new("results")?]);
        factory.validate(&specification)?;
        Ok(())
    }

    #[test]
    fn registered_plugins_restore_declared_queries() -> anyhow::Result<()> {
        let plugin = PluginLibrary::from_definition(drasi_transformer_query::plugin()?)?;
        let authoring = plugin.query_factory()?;
        let specification = authoring.specification_from_config(
            ComponentId::try_new("585170f0-3260-46db-afcd-fc33b43573b6")?,
            serde_json::json!({
                "query": "MATCH (n:Item) RETURN n.value AS value",
                "execution": {
                    "inputs": [{"component": "ad36f7ff-c730-5bd6-b6ac-c37c06772842"}]
                }
            }),
        )?;
        let mut plugins = crate::PluginRegistry::new();
        plugins.register_plugin(plugin.clone())?;
        let registry = plugins.factory_registry()?;
        let registered = registry
            .get(&specification.implementation)
            .ok_or_else(|| anyhow::anyhow!("query factory is not registered"))?;
        assert!(Arc::ptr_eq(registered, &authoring));
        drop(authoring);
        drop(plugins);
        drop(plugin);

        let restored: ComponentSpecification =
            serde_json::from_value(serde_json::to_value(specification)?)?;
        let configuration = registered
            .query_authoring()
            .ok_or_else(|| anyhow::anyhow!("the registered query factory lost its declarations"))?
            .query_configuration(&restored, "restored-graph")?;
        assert_eq!(
            configuration.id.as_str(),
            "585170f0-3260-46db-afcd-fc33b43573b6"
        );
        assert_eq!(
            configuration.query,
            "MATCH (n:Item) RETURN n.value AS value"
        );
        assert_eq!(
            configuration.inputs[0].component,
            ComponentId::try_new("ad36f7ff-c730-5bd6-b6ac-c37c06772842")?
        );
        Ok(())
    }

    #[test]
    fn query_selection_is_explicit_unambiguous_and_reuses_the_registered_factory(
    ) -> anyhow::Result<()> {
        let plugin = PluginLibrary::from_definition(drasi_transformer_query::plugin()?)?;
        let first = plugin.query_factory()?;
        assert_eq!(
            first.descriptor().implementation.name.as_ref(),
            drasi_transformer_query::QUERY_INDEXED
        );
        assert!(Arc::ptr_eq(&first, &plugin.query_factory()?));
        let mut registry = crate::PluginRegistry::new();
        registry.register_plugin(plugin.clone())?;
        assert!(Arc::ptr_eq(
            &first,
            &registry.query_factory()?.expect("registered")
        ));
        assert!(select_query_factory(std::iter::empty())?.is_none());
        let indexed = plugin
            .factories()
            .iter()
            .find(|factory| factory.supports_query_authoring())
            .expect("indexed factory");
        assert!(select_query_factory([indexed, indexed]).is_err());
        Ok(())
    }
}
