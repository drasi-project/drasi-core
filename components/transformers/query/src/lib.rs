// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Continuous query transformer (`drasi.query/indexed`, factory
//! [`IndexedQueryFactory`]).
//!
//! Runs a Cypher (default) or GQL continuous query with the Drasi Core
//! evaluator as a stateful transformer: the SDK's stateful-transformer
//! runtime owns storage, bootstrap, recovery and the output, and the query's
//! indexes live in the index provider bound as its `processing` resource.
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
mod indexed;
mod observations;
#[cfg(test)]
mod tests;
mod update;
mod view;

use std::{num::NonZeroUsize, sync::Arc};

use anyhow::Context;
use drasi_core::{middleware::MiddlewareTypeRegistry, query::QueryEvaluator};
use drasi_plugin_sdk::contracts::GraphQueryLanguage as QueryLanguage;
use drasi_plugin_sdk::contracts::RefusesSetting;
use drasi_plugin_sdk::contracts::{
    ComponentSemanticKind, ComponentUpdateMode, GraphChangeCodec, PortId, QueryDescription,
    QueryExecutionSettings, QueryRecoveryPolicy, StreamId,
};
use drasi_plugin_sdk::{
    config::{Field, Schema, ValueType},
    lifecycle::Assessment,
    transformer,
    wire::CreateRequest,
    wire::UpdateRequest,
    Capabilities, Component, ControlSender, CreatedComponent, Factory, FactoryMetadata,
    HostProcessing, PluginDefinition, ServiceBindings,
};
use drasi_query_common::{
    query_builder, query_execution_settings, ContinuousQueryDefinition, QueryExecutionSettingsExt,
};

/// The query factory's kind. Declared queries (`QueryConfig`) and their graph
/// resources, including the result catalog, are created under this kind.
pub const QUERY_INDEXED: &str = "drasi.query/indexed";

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
        vec![Arc::new(IndexedQueryFactory::new(middleware))],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

/// The indexed query's configuration. The `middleware` field declares the
/// registry's kinds, so the graph rejects a definition naming an
/// unregistered kind when it binds the query.
fn query_configuration_schema(middleware: &MiddlewareTypeRegistry) -> Schema {
    use drasi_plugin_sdk::contracts::definition::DerivedSetting;
    use drasi_plugin_sdk::contracts::ChangeClass;
    use ValueType::*;
    Schema::new([
        Field::new("query", String, true, "The continuous query text."),
        Field::new(
            "language",
            String,
            false,
            "Query language: cypher (default) or gql.",
        ),
        Field::new(
            "joins",
            Array,
            false,
            "Synthetic joins between input labels.",
        ),
        Field::new(
            "inputs",
            Array,
            false,
            "The query's declared inputs and their labels.",
        )
        .constraint(drasi_plugin_sdk::contracts::ConfigurationConstraint::query_inputs())
        .derived(DerivedSetting::Inputs),
        Field::new(
            "middleware",
            Array,
            false,
            "Input-local middleware applied before evaluation.",
        )
        .try_constraint(
            drasi_plugin_sdk::contracts::ConfigurationConstraint::middleware_declarations(
                &middleware.kinds(),
            ),
        ),
        Field::new(
            "result",
            Object,
            false,
            "Result dataset settings, such as its label.",
        ),
        // Whether source transactions are kept complete decides the results;
        // their limits only bound admission.
        Field::object(
            "sourceTransactions",
            false,
            "Limits for complete source transactions (maxChanges, maxBytes, maxDurationMs); \
             they require atomic publication on a persistent store.",
            Schema::new([
                Field::new(
                    "maxChanges",
                    Integer,
                    true,
                    "Most changes in one transaction.",
                )
                .change(ChangeClass::Runtime),
                Field::new("maxBytes", Integer, true, "Most bytes in one transaction.")
                    .change(ChangeClass::Runtime),
                Field::new(
                    "maxDurationMs",
                    Integer,
                    true,
                    "Longest a transaction stays open, in milliseconds.",
                )
                .change(ChangeClass::Runtime),
            ]),
        ),
        Field::new(
            "stream",
            String,
            false,
            "Output stream; defaults to <component>/out.",
        )
        .derived(DerivedSetting::Stream),
        Field::new(
            "bootstrap",
            Boolean,
            false,
            "Initialize from the provider bound on the bootstrap input.",
        )
        .derived(DerivedSetting::Bootstrap),
        Field::new(
            "volatile",
            Boolean,
            false,
            "Use the explicitly volatile processing profile (in-memory providers).",
        )
        .derived(DerivedSetting::Volatile),
        Field::new(
            "publication",
            String,
            false,
            "Output publication: atomic (default) or explicit non-atomic.",
        )
        .derived(DerivedSetting::Publication),
        Field::new(
            "recovery",
            String,
            false,
            "Recovery policy: strict (default) or autoReset.",
        )
        .change(ChangeClass::Runtime),
        Field::new(
            "resetConfiguration",
            Boolean,
            false,
            "Request a reset of retained state for a changed configuration.",
        )
        .change(ChangeClass::Runtime),
        Field::new(
            "outboxCapacity",
            Integer,
            false,
            "Retained output capacity; a positive count, 1000 by default.",
        )
        .change(ChangeClass::Live),
    ])
}

/// The retained output capacity of a query whose configuration sets none; the
/// same default as DrasiLib's declared queries.
const DEFAULT_OUTBOX_CAPACITY: NonZeroUsize =
    const { NonZeroUsize::new(1000).expect("nonzero constant") };

/// Creates `drasi.query/indexed` continuous queries.
pub struct IndexedQueryFactory {
    middleware: Arc<MiddlewareTypeRegistry>,
}

impl IndexedQueryFactory {
    /// Creates the factory with `middleware` as its middleware registry.
    pub fn new(middleware: Arc<MiddlewareTypeRegistry>) -> Self {
        Self { middleware }
    }
}

impl Default for IndexedQueryFactory {
    fn default() -> Self {
        Self::new(default_middleware_registry())
    }
}

impl IndexedQueryFactory {
    /// The factory's own rules that its schema cannot express.
    fn check(&self, request: &drasi_plugin_sdk::wire::DeclareRequest) -> anyhow::Result<()> {
        check_query(&request.request, &self.middleware)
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

impl Factory for IndexedQueryFactory {
    fn supports_query_instrumentation(&self) -> bool {
        true
    }

    fn configuration(&self) -> Schema {
        query_configuration_schema(&self.middleware)
    }
    fn declare(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        self.check(request)?;
        let mut declaration = transformer::declare(request)?;
        declaration.fingerprints =
            Some(self.fingerprints(request, self.metadata().fingerprint_version)?);
        Ok(declaration)
    }
    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::transformer(QUERY_INDEXED, &self.configuration())
            // A query is a stateful transformer; it adds its query reads.
            .with_capabilities(Capabilities {
                semantic_kind: Some(ComponentSemanticKind::Query),
                output_queries: vec![PortId::output()],
                query_observations: true,
                query_recovery_views: true,
                update_modes: vec![ComponentUpdateMode::InPlace, ComponentUpdateMode::Recreate],
                ..transformer::capabilities(true)
            })
            .with_record_namespace(
                drasi_plugin_sdk::contracts::definition::RecordNamespace::OutputDataset,
            )
            .with_kind_capabilities(transformer::kind_capabilities())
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
    fn update_planner(&self) -> Option<&dyn drasi_plugin_sdk::UpdatePlanner> {
        Some(self)
    }
}

impl drasi_plugin_sdk::UpdatePlanner for IndexedQueryFactory {
    fn assess(&self, request: &UpdateRequest) -> anyhow::Result<Assessment> {
        update::plan(request, &self.middleware, &self.metadata()).map(Assessment::from)
    }
}

/// The checks construction makes of a query's own configuration, each
/// refused at its setting, and the text parsed as the evaluator parses it.
/// Complete source transactions need atomic publication on a persistent
/// store.
fn check_query(request: &CreateRequest, middleware: &MiddlewareTypeRegistry) -> anyhow::Result<()> {
    let (definition, execution) = query_configuration(request, middleware)?;
    drasi_query_common::check_query_text(&definition.query, definition.language)?;
    let options = transformer::Options::checked(&request.configuration)?;
    drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
        execution.source_transactions.is_none() || !(options.volatile || options.non_atomic),
        "sourceTransactions",
        "complete source transactions require atomic publication on a persistent store",
    )
}

fn query_configuration(
    request: &CreateRequest,
    middleware: &MiddlewareTypeRegistry,
) -> anyhow::Result<(ContinuousQueryDefinition, QueryExecutionSettings)> {
    let query = request.configuration["query"].as_str().ok_or_else(|| {
        drasi_plugin_sdk::contracts::ConfigurationRefusal::at("query", "query must be a string")
    })?;
    let language = match request.configuration.get("language") {
        None => QueryLanguage::Cypher,
        Some(serde_json::Value::String(language)) if language == "cypher" => QueryLanguage::Cypher,
        Some(serde_json::Value::String(language)) if language == "gql" => QueryLanguage::Gql,
        Some(_) => {
            return Err(drasi_plugin_sdk::contracts::ConfigurationRefusal::at(
                "language",
                "query language must be 'cypher' or 'gql'",
            )
            .into())
        }
    };
    let execution = query_execution_settings(|name| request.configuration.get(name))?;
    execution.validate(Some(middleware))?;
    let id = request.id.clone();
    let stream = match request.configuration.get("stream") {
        Some(value) => StreamId::try_new(value.as_str().context("query stream must be a string")?)?,
        None => StreamId::try_new(format!("{id}/out"))?,
    };
    let capacity = request
        .configuration
        .get("outboxCapacity")
        .map(|value| serde_json::from_value::<NonZeroUsize>(value.clone()))
        .transpose()
        .context("invalid query output retention capacity")
        .at_setting("outboxCapacity")?
        .unwrap_or(DEFAULT_OUTBOX_CAPACITY);
    let definition = ContinuousQueryDefinition {
        graph_id: request
            .scope
            .as_ref()
            .map_or("plugin-standalone", |scope| scope.graph_id.as_str())
            .into(),
        id: id.clone(),
        query: query.to_owned(),
        language,
        output_stream: stream.clone(),
        outbox_capacity: capacity,
    };
    Ok((definition, execution))
}

fn create_query(
    request: &CreateRequest,
    metadata: FactoryMetadata,
    processing: HostProcessing,
    middleware: Arc<MiddlewareTypeRegistry>,
) -> anyhow::Result<CreatedComponent> {
    transformer::validate_reconstruction(request)?;
    let (definition, execution) = query_configuration(request, &middleware)?;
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
    let options = transformer::Options::parse(&request.configuration)?;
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
    let settings = transformer::Settings {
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
        Component::Transformer(Box::new(transformer::StatefulTransformer::new(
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

#[cfg(test)]
mod declared_middleware_tests {
    use super::*;
    use serde_json::json;

    fn configuration(kind: &str) -> serde_json::Value {
        json!({"query": "MATCH (n) RETURN n",
               "middleware": [{"name": "m", "kind": kind, "config": {}}]})
    }

    #[test]
    fn the_factory_declares_exactly_the_registered_middleware_kinds() {
        let factory = IndexedQueryFactory::default();
        let schema = factory.metadata().configuration;
        for kind in default_middleware_registry().kinds() {
            assert!(schema.validate(&configuration(kind)).is_ok(), "{kind}");
        }
        assert!(schema.validate(&configuration("unregistered")).is_err());
        assert!(schema
            .validate(&json!({"query": "MATCH (n) RETURN n",
                              "middleware": [{"name": "m", "kind": "map"}]}))
            .is_err());

        let mut registry = MiddlewareTypeRegistry::new();
        registry.register(Arc::new(
            drasi_middleware::relabel::RelabelMiddlewareFactory::new(),
        ));
        let narrowed = IndexedQueryFactory::new(Arc::new(registry))
            .metadata()
            .configuration;
        assert!(narrowed.validate(&configuration("relabel")).is_ok());
        assert!(narrowed.validate(&configuration("map")).is_err());
    }

    #[test]
    fn retention_defaults_to_drasi_libs_declared_query_default() -> anyhow::Result<()> {
        let factory = IndexedQueryFactory::default();
        let id = drasi_plugin_sdk::contracts::ComponentId::try_new(
            "b42ba71c-93dc-40ce-bb84-a191fb06bbf3",
        )?;
        let request = drasi_plugin_sdk::testing::create_request(
            &factory,
            &id,
            json!({"query": "MATCH (n) RETURN n"}),
        );
        let (definition, _) = query_configuration(&request, &default_middleware_registry())?;
        assert_eq!(definition.outbox_capacity.get(), 1000);
        Ok(())
    }
}
