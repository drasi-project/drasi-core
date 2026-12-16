// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Continuous Query (`drasi.continuous-model/query`, factory
//! [`ContinuousQueryFactory`]).
//!
//! Runs a Cypher (default) or GQL continuous query with the Drasi Core
//! evaluator as a stateful continuous model: the SDK's stateful continuous model
//! runtime owns storage, bootstrap, recovery and the output, and the query's
//! indexes live in the state store bound as its `processing` resource.
//! A query's source middleware is declared in its configuration and must
//! name a kind of the factory's middleware registry ([`plugin`] uses
//! [`default_middleware_registry`]). See `README.md` in this crate.
#![warn(unreachable_pub)]
// No panics in library code (see the root AGENTS.md); test code is exempt.
#![cfg_attr(
    not(test),
    warn(
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented,
        clippy::undocumented_unsafe_blocks,
        clippy::print_stderr
    )
)]
mod component;
mod config;
mod indexed;
mod observations;
pub mod settings;
#[cfg(test)]
mod tests;
mod update;
mod view;

use std::sync::Arc;

use drasi_core::{middleware::MiddlewareTypeRegistry, query::QueryEvaluator};
use drasi_plugin_sdk::contracts::{
    ComponentUpdateMode, GraphChangeCodec, GraphQueryLanguage as QueryLanguage, PortId,
    QueryDescription, QueryExecutionSettings, QueryRecoveryPolicy,
};
use drasi_plugin_sdk::{
    config::Schema, continuous_model, wire::CreateRequest, wire::UpdateRequest, Capabilities,
    Component, ControlSender, CreatedComponent, Factory, FactoryMetadata, HostProcessing,
    PluginDefinition, ServiceBindings,
};
use drasi_query_common::{query_builder, query_execution_settings};

/// The query factory's kind. Declared queries (`QueryConfig`) and their graph
/// resources, including the result catalog, are created under this kind.
pub const QUERY_INDEXED: &str = "drasi.continuous-model/query";

/// Returns the plugin definition with the default middleware registry,
/// linked statically or exported by the dynamic library.
///
/// # Errors
///
/// Returns an error if the SDK refuses the definition.
pub fn plugin() -> anyhow::Result<PluginDefinition> {
    plugin_with_middleware_registry(default_middleware_registry())
}

/// Returns a registry of every source middleware kind `drasi-middleware`
/// provides in this build (this crate's `middleware-*` features enable
/// them).
pub fn default_middleware_registry() -> Arc<MiddlewareTypeRegistry> {
    let mut registry = MiddlewareTypeRegistry::new();
    for factory in drasi_middleware::source_middleware_factories() {
        registry.register(factory);
    }
    Arc::new(registry)
}

/// Returns the plugin definition with `middleware` as the query factory's
/// middleware registry.
///
/// # Errors
///
/// Returns an error if the SDK refuses the definition.
pub fn plugin_with_middleware_registry(
    middleware: Arc<MiddlewareTypeRegistry>,
) -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new(
        env!("CARGO_PKG_NAME"),
        env!("CARGO_PKG_VERSION"),
        vec![Arc::new(ContinuousQueryFactory::new(middleware))],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

/// Creates `drasi.continuous-model/query` continuous queries.
pub struct ContinuousQueryFactory {
    middleware: Arc<MiddlewareTypeRegistry>,
}

impl ContinuousQueryFactory {
    /// Creates the factory with `middleware` as its middleware registry.
    pub fn new(middleware: Arc<MiddlewareTypeRegistry>) -> Self {
        Self { middleware }
    }
}

impl Default for ContinuousQueryFactory {
    fn default() -> Self {
        Self::new(default_middleware_registry())
    }
}

impl ContinuousQueryFactory {
    /// The factory's own rules that its schema cannot express.
    fn check(&self, request: &drasi_plugin_sdk::wire::DeclareRequest) -> anyhow::Result<()> {
        config::check(&request.request, &self.middleware)
    }

    /// The fingerprints of the schema's change marks, with the query's
    /// declared inputs in its state fingerprint: their producers, labels
    /// and pipelines decide what the results hold, though `inputs` is a
    /// setting DrasiLib derives. Whether an input bootstraps decides only
    /// first initialization and is left out.
    fn fingerprints(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
        version: u32,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::Fingerprints> {
        let mut schema = self.configuration().published();
        let mut configuration = request.request.configuration.clone();
        let execution = query_execution_settings(|name| request.request.configuration.get(name))?;
        if let (Some(field), Some(values)) = (
            schema.fields.get_mut("inputs"),
            configuration.as_object_mut(),
        ) {
            field.derived = None;
            values.insert(
                "inputs".into(),
                serde_json::to_value(execution.fingerprint_settings().inputs)?,
            );
        }
        Ok(drasi_plugin_sdk::config::fingerprints(
            &schema,
            version,
            &configuration,
            &request.unresolved,
        ))
    }
}

impl Factory for ContinuousQueryFactory {
    fn supports_query_instrumentation(&self) -> bool {
        true
    }

    fn configuration(&self) -> Schema {
        config::definition(&self.middleware)
    }
    fn declare(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        self.check(request)?;
        let mut declaration = continuous_model::declare(request)?;
        declaration.fingerprints =
            Some(self.fingerprints(request, self.metadata().fingerprint_version)?);
        Ok(declaration)
    }
    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::continuous_model(QUERY_INDEXED, &self.configuration())
            // A query is a stateful continuous model; it adds its query reads.
            .with_capabilities(Capabilities {
                continuous_query: true,
                output_queries: vec![PortId::output()],
                query_observations: true,
                query_recovery_views: true,
                update_modes: vec![ComponentUpdateMode::InPlace],
                ..continuous_model::capabilities(true)
            })
            .with_record_namespace(
                drasi_plugin_sdk::contracts::definition::RecordNamespace::OutputDataset,
            )
            .with_kind_capabilities(continuous_model::kind_capabilities())
    }
    fn create(
        &self,
        request: &CreateRequest,
        _: ControlSender,
        services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        create_query(
            request,
            self.metadata(),
            services.processing.ok_or_else(|| {
                anyhow::anyhow!("indexed query requires host-owned indexed processing")
            })?,
            self.middleware.clone(),
        )
    }
}

fn create_query(
    request: &CreateRequest,
    metadata: FactoryMetadata,
    processing: HostProcessing,
    middleware: Arc<MiddlewareTypeRegistry>,
) -> anyhow::Result<CreatedComponent> {
    continuous_model::validate_reconstruction(request)?;
    let (definition, execution) = config::parse(request, &middleware)?;
    let definition = Arc::new(definition);
    let input_scopes = if !request.inputs.is_empty()
        && execution
            .inputs
            .iter()
            .any(|input| !input.pipeline.is_empty())
    {
        Some(drasi_query_common::query_input_scopes(
            &request.id,
            &execution.inputs,
            &request.inputs,
        )?)
    } else {
        None
    };
    let instance = request
        .scope
        .as_ref()
        .map_or("plugin-standalone", |scope| scope.instance_id.as_str());
    let projector = definition.projector(instance, &execution)?;
    let options = continuous_model::Options::parse(&request.configuration)?;
    let description = QueryDescription {
        graph_id: definition.graph_id.clone(),
        query: definition.query.clone(),
        language: definition.language,
        execution: execution.clone(),
        output_stream: definition.output_stream.clone(),
        outbox_capacity: definition.outbox_capacity,
        bootstrap: options.bootstrap,
        auto_reset: options.recovery == QueryRecoveryPolicy::AutoReset,
        volatile: options.volatile,
        configuration_hash: definition.configuration_hash(&execution)?,
    };
    let settings = continuous_model::Settings {
        stream: definition.output_stream.clone(),
        capacity: definition.outbox_capacity,
        dataset: projector.dataset().to_owned(),
        identity: serde_json::from_slice(&definition.configuration_bytes(&execution)?)?,
        source_transactions: execution.source_transactions,
    };
    let descriptor = metadata.descriptor(request.id.clone())?;
    let logic = component::QueryLogic {
        definition,
        execution: Arc::new(execution),
        middleware,
        projector,
        indexes: Arc::new(indexed::Indexes::default()),
        input_scopes: std::sync::RwLock::new(input_scopes),
        description,
        metadata,
    };
    Ok(
        Component::ContinuousModel(Box::new(continuous_model::StatefulContinuousModel::new(
            request, descriptor, processing, logic, settings,
        )?))
        .into(),
    )
}

async fn evaluator(
    query: &str,
    language: QueryLanguage,
    execution: &QueryExecutionSettings,
    indexes: Option<Arc<indexed::Indexes>>,
    middleware: Arc<MiddlewareTypeRegistry>,
) -> anyhow::Result<QueryEvaluator> {
    let mut builder = query_builder(query, language, execution, Some(middleware))?;
    if let Some(indexes) = indexes {
        builder = builder
            .with_element_index(indexes.clone())
            .with_archive_index(indexes.clone())
            .with_result_index(indexes.clone())
            .with_future_queue(indexes);
    }
    Ok(builder.try_build_evaluator().await?)
}
