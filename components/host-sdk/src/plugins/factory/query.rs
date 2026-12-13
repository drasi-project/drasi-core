// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::sync::{Arc, Weak};

use async_trait::async_trait;
use drasi_lib::graph::*;
use drasi_plugin_sdk::{wire::CreateRequest, wire::Scope};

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

/// The DrasiLib declaration (`QueryConfig`) a declared query's
/// specification carries beside the plugin's configuration. It stays with
/// the host; the plugin never receives it.
const DECLARATION_FIELD: &str = "queryConfig";

pub(crate) fn configuration_for_update(
    specification: &ComponentSpecification,
    volatile: Option<bool>,
    bound_edge_bootstrap: Option<bool>,
) -> anyhow::Result<serde_json::Value> {
    let mut configuration = super::literal_configuration(specification)?;
    let values = configuration
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("query configuration must be an object"))?;
    let declaration = values.remove(DECLARATION_FIELD);
    // The factory planner can run without a live instance. A declared query's
    // named seed or state-loading input still requires rebootstrap on replacement.
    // Construction independently checks that the actual bindings support the plan.
    let edge_bootstrap = match bound_edge_bootstrap {
        Some(bound) => bound,
        None => declaration
            .map(serde_json::from_value::<drasi_lib::config::AssignedQueryConfig>)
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
    anyhow::ensure!(values.contains_key("query"), "query text is missing");
    anyhow::ensure!(values.contains_key("stream"), "query stream is missing");
    for (name, default) in [
        ("language", serde_json::json!("cypher")),
        ("outboxCapacity", serde_json::json!(1000)),
        ("recovery", serde_json::json!("strict")),
        ("publication", serde_json::json!("atomic")),
        ("resetConfiguration", serde_json::json!(false)),
    ] {
        values.entry(name).or_insert(default);
    }
    values.insert(
        "bootstrap".into(),
        serde_json::json!(
            edge_bootstrap
                || specification
                    .dependencies
                    .get("bootstrap")
                    .is_some_and(|ids| !ids.is_empty())
        ),
    );
    if let Some(volatile) = volatile {
        values.insert("volatile".into(), serde_json::json!(volatile));
    }
    Ok(configuration)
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
        // both forms require. A field the plugin marks as derived keeps the
        // plugin's declaration, marker included, so a graph definition fills
        // it in.
        let mut descriptor = face.descriptor().clone();
        for (name, field) in descriptor.configuration.fields.iter_mut() {
            let own = self.descriptor.configuration.fields.get(name);
            field.required &= own.is_some_and(|own| own.required);
            if let Some(own) = own.filter(|_| {
                self.metadata
                    .configuration
                    .fields
                    .get(name.as_ref())
                    .is_some_and(|published| published.derived.is_some())
            }) {
                field.constraint = own.constraint.clone();
            }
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
    /// The `bootstrap` the query plugin is configured with: its declaration
    /// loads initial state, or it binds a bootstrap provider.
    fn starting_state(&self, specification: &ComponentSpecification) -> Option<bool> {
        configuration_for_update(specification, None, None)
            .ok()?
            .get("bootstrap")?
            .as_bool()
    }
    /// The query plugin's own fingerprints of the declared query, from its
    /// configuration as resolved now.
    fn fingerprints(
        &self,
        request: &drasi_lib::graph::DeclareContext<'_>,
    ) -> Option<drasi_contracts::Fingerprints> {
        let factory = self.factory().ok()?;
        let mut specification = request.specification.clone();
        specification.configuration = request
            .configuration
            .iter()
            .map(|(name, value)| (name.clone(), ConfigurationValue::Literal(value.clone())))
            .collect();
        let metadata = factory.metadata();
        let create = CreateRequest {
            id: specification.descriptor.id().clone(),
            implementation: metadata.implementation.clone(),
            configuration_version: metadata.configuration_version,
            configuration: configuration_for_update(&specification, None, None).ok()?,
            scope: None,
            inputs: Vec::new(),
            activation_credentials_bound: false,
            update_directive: None,
        };
        let descriptor = metadata
            .descriptor(specification.descriptor.id().clone())
            .ok()?;
        factory
            .declare_request(&create, &descriptor, Default::default(), request.unresolved)
            .ok()?
            .fingerprints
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
                construction.provider.durability().is_volatile()
                    || construction.options.publication == QueryPublicationMode::Atomic
                    || factory.metadata().capabilities.non_atomic_publication,
                "selected query factory does not support persistent non-atomic publication"
            );
            anyhow::ensure!(
                !construction.provider.durability().is_volatile()
                    || factory.metadata().capabilities.volatile_processing,
                "selected query factory does not support volatile indexed processing"
            );
            let mut configuration = serde_json::json!({
                "query": construction.definition.query,
                "volatile": construction.provider.durability().is_volatile(),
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
            if let Some(fields) = configuration.as_object_mut() {
                fields.extend(drasi_query_common::query_execution_fields(
                    &construction.execution,
                )?);
            }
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
            component.set_description(construction.declared.clone());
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
    use anyhow::Context as _;

    /// The plan the Host derives for a change of a declared query from the
    /// plugin's fingerprints (7.3), with what the live query assesses.
    fn plan(
        factory: &dyn ComponentFactory,
        current: &ComponentSpecification,
        proposed: &ComponentSpecification,
        live: Option<&Assessment>,
    ) -> ComponentUpdatePlan {
        let before = specification_fingerprints(factory, current, &[]);
        let after = specification_fingerprints(factory, proposed, &[]);
        let change = change_class(
            factory,
            UpdateSide {
                specification: current,
                fingerprints: &before,
                inputs: &[],
            },
            UpdateSide {
                specification: proposed,
                fingerprints: &after,
                inputs: &[],
            },
        );
        plan_for_change(
            change,
            state_rebuild(
                factory,
                proposed,
                current.dependencies.contains_key("bootstrap"),
            ),
            &drasi_lib::graph::LiveAnswer::Assessed(live.cloned()),
            &[],
        )
    }

    #[test]
    fn query_update_planning_uses_the_plugins_fingerprints_and_keeps_host_settings(
    ) -> anyhow::Result<()> {
        let plugin = PluginLibrary::from_definition(drasi_transformer_query::plugin()?)?;
        let factory = plugin.query_factory()?;
        let current = factory
            .query_authoring()
            .context("declared queries")?
            .query_specification(
                ComponentId::try_new("a6e2d3f0-21c4-4322-a751-9b76a553d83a")?,
                serde_json::json!({"query": "MATCH (n) RETURN n", "outboxCapacity": 2}).into(),
            )?;
        let mut proposed = current.clone();
        proposed.configuration.insert(
            "outboxCapacity".into(),
            ConfigurationValue::Literal(serde_json::json!(4)),
        );
        // `outboxCapacity` is a live setting: neither fingerprint changes,
        // so the change is applied where the live query takes it, else by
        // building the query again, keeping its state.
        let live = Assessment::supported(UpdateBoundary::Pause, ComponentUpdateData::Preserve);
        assert_eq!(
            plan(factory.as_ref(), &current, &proposed, Some(&live)),
            ComponentUpdatePlan {
                mode: ComponentUpdateMode::InPlace,
                data: ComponentUpdateData::Preserve,
            }
        );
        assert_eq!(
            plan(factory.as_ref(), &current, &proposed, None),
            ComponentUpdatePlan {
                mode: ComponentUpdateMode::Recreate,
                data: ComponentUpdateData::Preserve,
            }
        );
        // The declaration's snake_case form is not a query setting.
        proposed.configuration.insert(
            "outbox_capacity".into(),
            ConfigurationValue::Literal(serde_json::json!(4)),
        );
        assert!(factory.validate(&proposed).is_err());
        Ok(())
    }

    #[test]
    fn declared_and_direct_queries_take_the_plugins_one_configuration() -> anyhow::Result<()> {
        let plugin = PluginLibrary::from_definition(drasi_transformer_query::plugin()?)?;
        let factory = plugin.query_factory()?;
        let id = ComponentId::try_new("0f5b1c4e-8a7d-4b0e-9f3a-2c6d1e7b9a40")?;
        let configuration = serde_json::json!({
            "query": "MATCH (n:Item) RETURN n.value AS value",
            "outboxCapacity": 4,
            "resetConfiguration": true,
            "inputs": [{"component": "ad36f7ff-c730-5bd6-b6ac-c37c06772842"}],
            "sourceTransactions": {"maxChanges": 8, "maxBytes": 4096, "maxDurationMs": 1000},
        });
        let declared = factory
            .query_authoring()
            .context("declared queries")?
            .query_specification(id.clone(), configuration.clone().into())?;
        factory.validate(&declared)?;
        let mut direct = factory.specification_from_config(id.clone(), configuration.into())?;
        direct.dependencies.insert(
            "processing".into(),
            vec![ResourceId::try_new("processing")?],
        );
        factory.validate(&direct)?;

        for (name, value) in [
            ("outbox_capacity", serde_json::json!(4)),
            ("reset_configuration", serde_json::json!(true)),
            ("execution", serde_json::json!({"inputs": []})),
            ("defer_build", serde_json::json!(true)),
            ("query_config", serde_json::json!({})),
        ] {
            for specification in [&declared, &direct] {
                let mut refused = specification.clone();
                refused
                    .configuration
                    .insert(name.into(), ConfigurationValue::Literal(value.clone()));
                assert!(factory.validate(&refused).is_err(), "{name} is refused");
            }
        }
        Ok(())
    }

    #[test]
    fn semantic_query_updates_distinguish_streaming_reset_and_bootstrap() -> anyhow::Result<()> {
        let plugin = PluginLibrary::from_definition(drasi_transformer_query::plugin()?)?;
        let factory = plugin.query_factory()?;
        let mut current = factory
            .query_authoring()
            .context("declared queries")?
            .query_specification(
                ComponentId::try_new("2bf52676-2c7d-4c33-aa78-a0765a72c020")?,
                serde_json::json!({"query": "MATCH (n:Item) RETURN n.value AS value"}).into(),
            )?;
        let mut proposed = current.clone();
        proposed.configuration.insert(
            "query".into(),
            ConfigurationValue::Literal(serde_json::json!(
                "MATCH (n:Item) WHERE n.value > 3 RETURN n.value AS value"
            )),
        );
        // The query text is a state setting: the live query cannot lower
        // the plan.
        let live = Assessment::supported(UpdateBoundary::Pause, ComponentUpdateData::Preserve);
        assert_eq!(
            plan(factory.as_ref(), &current, &proposed, Some(&live)),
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
            plan(factory.as_ref(), &current, &proposed, None),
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
        let mut specification = factory
            .query_authoring()
            .context("declared queries")?
            .query_specification(
                ComponentId::try_new("6b0e3c2d-5f0a-4a8e-9a43-0b3f53d9f1a2")?,
                serde_json::json!({"query": "MATCH (n) RETURN n"}).into(),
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
        let specification = authoring
            .query_authoring()
            .context("declared queries")?
            .query_specification(
                ComponentId::try_new("585170f0-3260-46db-afcd-fc33b43573b6")?,
                serde_json::json!({
                    "query": "MATCH (n:Item) RETURN n.value AS value",
                    "inputs": [{"component": "ad36f7ff-c730-5bd6-b6ac-c37c06772842"}]
                })
                .into(),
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
