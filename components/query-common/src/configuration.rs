// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use drasi_contracts::{
    validate_identifier, validate_query_joins, ComponentId, GraphQueryLanguage, InputBinding,
    InputEnvelope, PortId, QueryExecutionSettings, QueryInputConfig, RefusesSetting, StreamId,
};
use drasi_core::{
    evaluation::functions::FunctionRegistry, middleware::MiddlewareTypeRegistry,
    models::SourceMiddlewareConfig, query::QueryBuilder,
};
use drasi_functions_cypher::CypherFunctionSet;
use drasi_functions_gql::GqlFunctionSet;
use drasi_query_ast::api::QueryParser;
use drasi_query_cypher::CypherParser;
use drasi_query_gql::GqlParser;

pub fn validate_middleware_configs<'a>(
    configs: &'a [SourceMiddlewareConfig],
    registry: Option<&MiddlewareTypeRegistry>,
) -> anyhow::Result<BTreeSet<&'a str>> {
    let mut names = BTreeSet::new();
    for config in configs {
        validate_identifier("middleware", &config.name)?;
        validate_identifier("middleware kind", &config.kind)?;
        anyhow::ensure!(
            names.insert(config.name.as_ref()),
            "duplicate middleware name"
        );
        if registry.is_some_and(|registry| registry.get(&config.kind).is_none()) {
            anyhow::bail!("middleware kind {} is not registered", config.kind);
        }
    }
    Ok(names)
}

/// The query configuration fields that hold its execution settings: the
/// camelCase form of [`QueryExecutionSettings`], at the top level of the
/// query's configuration.
pub const QUERY_EXECUTION_FIELDS: [&str; 5] = [
    "joins",
    "middleware",
    "inputs",
    "result",
    "sourceTransactions",
];

/// `sourceTransactions`: the camelCase form of
/// [`drasi_contracts::SourceTransactionLimits`].
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SourceTransactionFields {
    max_changes: std::num::NonZeroUsize,
    max_bytes: std::num::NonZeroUsize,
    max_duration_ms: std::num::NonZeroU64,
}

/// Reads a query configuration's execution settings
/// ([`QUERY_EXECUTION_FIELDS`]); `field` returns a configuration field. A
/// field of the wrong form is refused at that field
/// ([`drasi_contracts::ConfigurationRefusal`]).
pub fn query_execution_settings<'a>(
    field: impl Fn(&str) -> Option<&'a serde_json::Value>,
) -> anyhow::Result<QueryExecutionSettings> {
    fn read<'a, T: serde::de::DeserializeOwned + Default>(
        field: &impl Fn(&str) -> Option<&'a serde_json::Value>,
        name: &str,
    ) -> anyhow::Result<T> {
        field(name)
            .map(|value| serde_json::from_value(value.clone()))
            .transpose()
            .map_err(|error| anyhow::anyhow!("invalid {name}: {error}"))
            .at_setting(name)
            .map(Option::unwrap_or_default)
    }
    Ok(QueryExecutionSettings {
        joins: read(&field, "joins")?,
        middleware: read(&field, "middleware")?,
        inputs: read(&field, "inputs")?,
        result: read(&field, "result")?,
        source_transactions: field("sourceTransactions")
            .map(|value| serde_json::from_value::<SourceTransactionFields>(value.clone()))
            .transpose()
            .map_err(|error| anyhow::anyhow!("invalid sourceTransactions: {error}"))
            .at_setting("sourceTransactions")?
            .map(|limits| drasi_contracts::SourceTransactionLimits {
                max_changes: limits.max_changes,
                max_bytes: limits.max_bytes,
                max_duration_ms: limits.max_duration_ms,
            }),
    })
}

/// Checks a query's text as its evaluator would parse it, refusing it at
/// `query`. Pure: nothing is built.
///
/// # Errors
///
/// Returns a [`drasi_contracts::ConfigurationRefusal`] at `query` for text
/// that does not parse in `language`.
pub fn check_query_text(query: &str, language: GraphQueryLanguage) -> anyhow::Result<()> {
    parser(language)
        .0
        .parse(query)
        .map(drop)
        .map_err(|error| anyhow::anyhow!("the query does not parse: {error}"))
        .at_setting("query")
}

/// Writes `execution` as query configuration fields
/// ([`QUERY_EXECUTION_FIELDS`]), omitting empty and unset ones.
pub fn query_execution_fields(
    execution: &QueryExecutionSettings,
) -> anyhow::Result<serde_json::Map<String, serde_json::Value>> {
    let mut fields = serde_json::Map::new();
    if !execution.joins.is_empty() {
        fields.insert("joins".into(), serde_json::to_value(&execution.joins)?);
    }
    if !execution.middleware.is_empty() {
        fields.insert(
            "middleware".into(),
            serde_json::to_value(&execution.middleware)?,
        );
    }
    if !execution.inputs.is_empty() {
        fields.insert("inputs".into(), serde_json::to_value(&execution.inputs)?);
    }
    if !execution.result.is_default() {
        fields.insert("result".into(), serde_json::to_value(&execution.result)?);
    }
    if let Some(limits) = execution.source_transactions {
        fields.insert(
            "sourceTransactions".into(),
            serde_json::to_value(SourceTransactionFields {
                max_changes: limits.max_changes,
                max_bytes: limits.max_bytes,
                max_duration_ms: limits.max_duration_ms,
            })?,
        );
    }
    Ok(fields)
}

pub trait QueryExecutionSettingsExt {
    fn validate(&self, registry: Option<&MiddlewareTypeRegistry>) -> anyhow::Result<()>;
    fn configure(
        &self,
        builder: QueryBuilder,
        registry: Option<Arc<MiddlewareTypeRegistry>>,
    ) -> anyhow::Result<QueryBuilder>;
}

impl QueryExecutionSettingsExt for QueryExecutionSettings {
    /// Each rule is refused at the field it checks: `joins`, `middleware`,
    /// `result` and `inputs` (an input's pipeline names declared middleware).
    fn validate(&self, registry: Option<&MiddlewareTypeRegistry>) -> anyhow::Result<()> {
        validate_query_joins(&self.joins).at_setting("joins")?;
        let middleware =
            validate_middleware_configs(&self.middleware, registry).at_setting("middleware")?;
        self.result.validate().at_setting("result")?;
        let mut inputs = BTreeSet::new();
        for input in &self.inputs {
            input.validate().at_setting("inputs")?;
            if !inputs.insert(&input.component) {
                return Err(drasi_contracts::ConfigurationRefusal::at(
                    "inputs",
                    format!("duplicate query input '{}'", input.component),
                )
                .into());
            }
            for name in &input.pipeline {
                drasi_contracts::ConfigurationRefusal::ensure(
                    middleware.contains(name.as_str()),
                    "inputs",
                    format!("input pipeline references undeclared middleware {name}"),
                )?;
            }
        }
        Ok(())
    }

    fn configure(
        &self,
        mut builder: QueryBuilder,
        registry: Option<Arc<MiddlewareTypeRegistry>>,
    ) -> anyhow::Result<QueryBuilder> {
        self.validate(registry.as_deref())?;
        if !self.middleware.is_empty() {
            builder = builder.with_middleware_registry(registry.ok_or_else(|| {
                anyhow::anyhow!("query middleware requires a registered middleware resource")
            })?);
        }
        for config in &self.middleware {
            builder = builder.with_source_middleware(Arc::new(config.clone()));
        }
        for input in &self.inputs {
            builder = builder.with_component_pipeline(input.component.clone(), &input.pipeline);
            // Bootstrap records without a host-selected origin (for example from
            // a bootstrap-provider component) are selected by record namespace,
            // which for a source's records is the source's component identity.
            if !input.pipeline.is_empty() {
                builder =
                    builder.with_namespace_pipeline(input.component.as_str(), &input.pipeline);
            }
        }
        Ok(builder.with_joins(self.joins.iter().cloned().map(Into::into).collect()))
    }
}

pub fn parser(language: GraphQueryLanguage) -> (Arc<dyn QueryParser>, Arc<FunctionRegistry>) {
    match language {
        GraphQueryLanguage::Cypher => {
            let functions = Arc::new(FunctionRegistry::new()).with_cypher_function_set();
            (Arc::new(CypherParser::new(functions.clone())), functions)
        }
        GraphQueryLanguage::Gql => {
            let functions = Arc::new(FunctionRegistry::new()).with_gql_function_set();
            (Arc::new(GqlParser::new(functions.clone())), functions)
        }
    }
}

pub fn query_builder(
    query: &str,
    language: GraphQueryLanguage,
    execution: &QueryExecutionSettings,
    registry: Option<Arc<MiddlewareTypeRegistry>>,
) -> anyhow::Result<QueryBuilder> {
    let (parser, functions) = parser(language);
    execution.configure(
        QueryBuilder::new(query, parser).with_function_registry(functions),
        registry,
    )
}

pub type QueryInputScopes = BTreeMap<(PortId, StreamId), ComponentId>;

pub fn query_input_scopes(
    query: &ComponentId,
    inputs: &[QueryInputConfig],
    bindings: &[InputBinding],
) -> anyhow::Result<QueryInputScopes> {
    let mut aliases = BTreeMap::new();
    for input in inputs {
        aliases.insert(
            drasi_contracts::query_source_component_id(query, &input.component)?,
            input.component.clone(),
        );
    }
    let mut scopes = BTreeMap::new();
    for binding in bindings {
        let scope = aliases
            .get(&binding.output.component)
            .cloned()
            .unwrap_or_else(|| binding.output.component.clone());
        let key = (binding.input_port.clone(), binding.stream.clone());
        if let Some(previous) = scopes.insert(key, scope.clone()) {
            anyhow::ensure!(
                previous == scope,
                "query input port '{}' stream '{}' has ambiguous producer scopes",
                binding.input_port,
                binding.stream,
            );
        }
    }
    Ok(scopes)
}

pub fn query_input_scope(
    scopes: Option<&QueryInputScopes>,
    input: &InputEnvelope,
) -> anyhow::Result<Option<ComponentId>> {
    scopes
        .map(|scopes| {
            scopes
                .get(&(input.port.clone(), input.envelope.system().stream().clone()))
                .cloned()
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "query input port '{}' stream '{}' has no declared middleware scope",
                        input.port,
                        input.envelope.system().stream(),
                    )
                })
        })
        .transpose()
}
