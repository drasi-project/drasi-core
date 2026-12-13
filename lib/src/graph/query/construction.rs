// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{any::Any, num::NonZeroUsize, result::Result, sync::Arc};

use crate::config::AssignedQueryConfig as QueryConfig;
use crate::graph::*;
use drasi_core::{graph::IndexProvider, middleware::MiddlewareTypeRegistry};
use drasi_query_common::QueryExecutionSettingsExt;

/// The field of a declared query's specification that holds its DrasiLib
/// declaration (`QueryConfig`), beside the query plugin's configuration. The
/// host keeps it for inspection, updates and recovery; the plugin never
/// receives it.
pub const QUERY_DECLARATION_FIELD: &str = "queryConfig";

#[derive(Debug, thiserror::Error)]
#[error("Query creation requires an explicitly registered query factory; use with_query_factory on DrasiLibBuilder or query_factory on PipelineBuilder")]
pub struct QueryFactoryNotRegistered;

/// Query authoring is separate from the selected execution implementation.
pub trait QueryAuthoring: Send + Sync {
    fn query_descriptor(&self, id: ComponentId) -> anyhow::Result<ComponentDescriptor>;

    /// The specification of a declared query from its configuration: the
    /// query plugin's settings and, under [`QUERY_DECLARATION_FIELD`], its
    /// declaration. Its stream defaults to `<component>/out`.
    fn query_specification(
        &self,
        id: ComponentId,
        configuration: ConfigurationValue,
    ) -> anyhow::Result<ComponentSpecification>;

    fn query_configuration(
        &self,
        specification: &ComponentSpecification,
        graph_id: &str,
    ) -> anyhow::Result<crate::config::ResolvedQueryConfig>;

    fn validate_execution(
        &self,
        execution: &QueryExecutionSettings,
        middleware: Option<&MiddlewareTypeRegistry>,
    ) -> anyhow::Result<()>;
}

/// Resolved query authoring inputs and the graph's actual declared resources.
/// Preparing this value neither creates an evaluator nor opens storage.
pub struct QueryConstruction {
    pub instance_id: Arc<str>,
    pub generation: ComponentGeneration,
    /// Graph-authorized replacement of the same immutable query identity.
    pub replacement: bool,
    /// Owner-accepted reconstruction intent, never an authoring configuration flag.
    pub update_directive: Option<ComponentUpdateDirective>,
    pub definition: ContinuousQueryDefinition,
    pub provider: Arc<dyn IndexProvider>,
    pub execution: QueryExecutionSettings,
    pub options: QueryOptions,
    pub middleware: Option<Arc<MiddlewareTypeRegistry>>,
    pub bootstrap: Option<Arc<dyn SubscriberBootstrapProvider>>,
    pub source_progress: Option<Arc<QuerySourceProgress>>,
    pub catalog: Option<QueryResultsCatalog>,
    pub transport_sequence: Option<Arc<std::sync::atomic::AtomicU64>>,
    pub scheduling: Option<Arc<QuerySchedulingResource>>,
    pub configuration: Option<QueryConfig>,
    pub default_dispatch_capacity: usize,
    pub reset_configuration: bool,
    /// Whether the query builds when it starts rather than when it is
    /// constructed: a declared query (one that carries its declaration) does.
    pub defer_build: bool,
    /// Whether the query bootstraps over graph edges instead of a resource:
    /// an edge connects a bootstrap producer to it, or a graph-authored query
    /// has no data inputs yet, so inputs connected later can initialize it.
    pub edge_bootstrap: bool,
    /// The factory's declaration for this instance; the constructed query must report it.
    pub description: drasi_contracts::ComponentDescription,
    /// The declared query's DrasiLib declaration, for the unit-test query
    /// evaluator.
    #[cfg(test)]
    pub(in crate::graph) declaration:
        Option<Arc<crate::graph::query::configuration::QueryDeclaration>>,
}

/// Execution construction behind the existing query authoring and validation path.
#[async_trait::async_trait]
pub trait QueryConstructor: Send + Sync {
    /// Whether startup completes accepted query-owned reset/bootstrap before live processing.
    fn supports_state_reconstruction(&self) -> bool {
        false
    }
    /// Assess a proposed change without constructing a query or touching its state.
    fn plan_update(
        &self,
        _current: &ComponentSpecification,
        _proposed: &ComponentSpecification,
    ) -> anyhow::Result<ComponentUpdatePlan> {
        anyhow::bail!("query constructor does not support configuration updates")
    }

    fn query_descriptor(&self, id: ComponentId) -> anyhow::Result<ComponentDescriptor> {
        Ok(drasi_query_common::query_descriptor(id))
    }

    fn validate_execution(
        &self,
        execution: &QueryExecutionSettings,
        middleware: Option<&MiddlewareTypeRegistry>,
    ) -> anyhow::Result<()> {
        execution.validate(middleware)
    }

    async fn create_query(
        &self,
        construction: QueryConstruction,
    ) -> Result<ConstructedComponent, ComponentCreationError>;
}

fn optional<T: Any + Send + Sync>(
    context: &ConstructionContext,
    name: &str,
) -> Result<Option<Arc<T>>, ComponentCreationError> {
    if context.specification.dependencies.contains_key(name) {
        Ok(context
            .resources::<T>(name)
            .map_err(ComponentCreationError::terminal)?
            .pop())
    } else {
        Ok(None)
    }
}

impl QueryConstruction {
    /// The labels the query reads, carried in its bootstrap requests over
    /// connected inputs so producers select only those elements. `None` asks
    /// for everything (see the query's middleware and unlabeled patterns).
    pub fn bootstrap_labels(&self) -> anyhow::Result<Option<drasi_contracts::BootstrapLabels>> {
        crate::graph::query::configuration::bootstrap_labels(&self.execution, &self.definition)
    }

    pub(in crate::graph) fn prepare(
        context: ConstructionContext,
    ) -> Result<Self, ComponentCreationError> {
        let description = crate::graph::query::query_description(&context);
        let provider =
            optional::<QueryIndexProviderResource>(&context, "indexes")?.ok_or_else(|| {
                ComponentCreationError::terminal(anyhow::anyhow!("missing index provider"))
            })?;
        let config = context.configuration();
        let text = config
            .get("query")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| ComponentCreationError::terminal(anyhow::anyhow!("missing query")))?;
        let stream = config
            .get("stream")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| ComponentCreationError::terminal(anyhow::anyhow!("missing stream")))?;
        let capacity = match config.get("outboxCapacity") {
            None => 1000,
            Some(value) => value.as_u64().ok_or_else(|| {
                ComponentCreationError::terminal(anyhow::anyhow!("invalid outbox capacity"))
            })?,
        };
        let capacity = usize::try_from(capacity)
            .ok()
            .and_then(NonZeroUsize::new)
            .ok_or_else(|| {
                ComponentCreationError::terminal(anyhow::anyhow!("invalid outbox capacity"))
            })?;
        let definition = ContinuousQueryDefinition {
            graph_id: context.graph_id.to_string(),
            id: context.component_id.clone(),
            query: text.to_owned(),
            language: crate::graph::query::language(config.get("language"))
                .map_err(ComponentCreationError::terminal)?,
            output_stream: StreamId::try_new(stream).map_err(ComponentCreationError::terminal)?,
            outbox_capacity: capacity,
        };
        let execution = drasi_query_common::query_execution_settings(|name| config.get(name))
            .map_err(ComponentCreationError::terminal)?;
        let middleware = optional::<QueryMiddlewareResource>(&context, "middleware")?
            .map(|resource| resource.0.clone());
        let declaration = optional::<crate::graph::query::configuration::QueryDeclaration>(
            &context,
            "declaration",
        )?;
        let default_dispatch_capacity = declaration
            .as_ref()
            .map_or(1000, |declaration| declaration.default_dispatch_capacity);
        let catalog =
            optional::<QueryResultsCatalog>(&context, "catalog")?.map(|catalog| (*catalog).clone());
        let transport_sequence = catalog
            .as_ref()
            .map(|catalog| catalog.transport_sequence(&definition.output_stream))
            .transpose()
            .map_err(ComponentCreationError::terminal)?;
        let configuration: Option<QueryConfig> = config
            .get(QUERY_DECLARATION_FIELD)
            .map(|config| serde_json::from_value(config.clone()))
            .transpose()
            .map_err(ComponentCreationError::terminal)?;
        Ok(Self {
            description,
            edge_bootstrap: !context.bootstrap_producers().is_empty()
                || (configuration.is_none() && !context.has_data_inputs()),
            instance_id: context.instance_id.clone(),
            generation: context.generation,
            replacement: context.is_replacement(),
            update_directive: context.update_directive().cloned(),
            definition,
            provider: provider.0.clone(),
            execution,
            options: crate::graph::query::options(config)
                .map_err(ComponentCreationError::terminal)?,
            middleware,
            bootstrap: optional::<QueryBootstrapResource>(&context, "bootstrap")?
                .map(|resource| resource.0.clone()),
            source_progress: optional::<QuerySourceProgressResource>(&context, "source_progress")?
                .map(|resource| resource.0.clone()),
            catalog,
            transport_sequence,
            scheduling: optional::<QuerySchedulingResource>(&context, "scheduling")?,
            // A declared query builds when it starts, once its inputs are wired.
            defer_build: configuration.is_some(),
            configuration,
            default_dispatch_capacity,
            reset_configuration: config
                .get("resetConfiguration")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            #[cfg(test)]
            declaration,
        })
    }
}
