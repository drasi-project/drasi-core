// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The query's configuration: its published schema and the parsing and
//! checks `declare` and `create` share.

use std::num::NonZeroUsize;

use anyhow::Context;
use drasi_core::middleware::MiddlewareTypeRegistry;
use drasi_plugin_sdk::contracts::definition::DerivedSetting;
use drasi_plugin_sdk::contracts::{
    ChangeClass, ConfigurationConstraint, ConfigurationRefusal,
    GraphQueryLanguage as QueryLanguage, QueryExecutionSettings, RefusesSetting, StreamId,
};
use drasi_plugin_sdk::{
    config::{Field, Schema, ValueType},
    continuous_model,
    wire::CreateRequest,
};
use drasi_query_common::{
    query_execution_settings, ContinuousQueryDefinition, QueryExecutionSettingsExt,
};

/// The retained output capacity of a query whose configuration sets none; the
/// same default as DrasiLib's declared queries.
pub(crate) const DEFAULT_OUTBOX_CAPACITY: NonZeroUsize =
    const { NonZeroUsize::new(1000).expect("nonzero constant") };

/// The query's configuration. The `middleware` field declares the
/// registry's kinds, so the graph rejects a definition naming an
/// unregistered kind when it binds the query.
pub(crate) fn definition(middleware: &MiddlewareTypeRegistry) -> Schema {
    use ValueType::*;
    Schema::new(
        [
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
            .constraint(ConfigurationConstraint::query_inputs())
            .derived(DerivedSetting::Inputs),
            Field::new(
                "middleware",
                Array,
                false,
                "Input-local middleware applied before evaluation.",
            )
            .try_constraint(ConfigurationConstraint::middleware_declarations(
                &middleware.kinds(),
            )),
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
        ]
        .into_iter()
        .chain(continuous_model::configuration_fields().map(|field| {
            // Retention grows in place, and a query keeps more of it.
            if field.name() == "outboxCapacity" {
                Field::new(
                    "outboxCapacity",
                    Integer,
                    false,
                    "Committed outputs retained for replay and restart delivery (default 1000).",
                )
                .change(ChangeClass::Live)
            } else {
                field
            }
        })),
    )
}

/// The checks construction makes of a query's own configuration, each
/// refused at its setting, and the text parsed as the evaluator parses it.
/// Complete source transactions need atomic publication on a persistent
/// store.
pub(crate) fn check(
    request: &CreateRequest,
    middleware: &MiddlewareTypeRegistry,
) -> anyhow::Result<()> {
    let (definition, execution) = parse(request, middleware)?;
    drasi_query_common::check_query_text(&definition.query, definition.language)?;
    let options = continuous_model::Options::checked(&request.configuration)?;
    ConfigurationRefusal::ensure(
        execution.source_transactions.is_none() || !(options.volatile || options.non_atomic),
        "sourceTransactions",
        "complete source transactions require atomic publication on a persistent store",
    )
}

/// The query's definition and execution settings, each setting refused at
/// its name.
pub(crate) fn parse(
    request: &CreateRequest,
    middleware: &MiddlewareTypeRegistry,
) -> anyhow::Result<(ContinuousQueryDefinition, QueryExecutionSettings)> {
    let query = request.configuration["query"]
        .as_str()
        .ok_or_else(|| ConfigurationRefusal::at("query", "query must be a string"))?;
    let language = match request.configuration.get("language") {
        None => QueryLanguage::Cypher,
        Some(serde_json::Value::String(language)) if language == "cypher" => QueryLanguage::Cypher,
        Some(serde_json::Value::String(language)) if language == "gql" => QueryLanguage::Gql,
        Some(_) => {
            return Err(ConfigurationRefusal::at(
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
        output_stream: stream,
        outbox_capacity: capacity,
    };
    Ok((definition, execution))
}
