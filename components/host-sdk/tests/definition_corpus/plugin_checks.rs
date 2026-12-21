// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Plugins' own rules that their schemas cannot express, which a component
//! met only when it was built, refuse a preview and an apply at the setting
//! the plugin names (3.10).

use std::sync::Arc;

use drasi_host_sdk::management::HostManagementResources;
use drasi_lib::definition::{DefinitionError, GraphDefinition, GraphDefinitionExt};
use drasi_lib::management::ApplyOptions;
use drasi_lib::DrasiLib;

use crate::host::host;

/// Each case: the definition's components, where it is refused and a
/// fragment of the plugin's message.
const CASES: [(&str, &str, &str); 7] = [
    (
        "sources: {db: {kind: drasi.source/postgres-changes, config: {database: shop, user: drasi, publication: orders_pub, coordinatedSnapshot: true}}}",
        "sources.db.config.persistent",
        "requires persistent query storage",
    ),
    (
        "sources: {db: {kind: drasi.source/postgres-transactions, config: {database: shop, user: drasi, publication: orders_pub, coordinatedSnapshot: true, startLsn: 0/16B6C50}}}",
        "sources.db.config.startLsn",
        "remove startLsn",
    ),
    (
        "sources: {db: {kind: drasi.source/mssql-changes, config: {database: shop, user: drasi, tables: [dbo.Items], barrierTable: dbo.Items}}}",
        "sources.db.config.barrierTable",
        "barrierTable cannot also be a selected table",
    ),
    (
        "sources: {db: {kind: drasi.source/sqlite-changes, config: {tables: [items]}}}",
        "sources.db.config.initSql",
        "needs initSql or sqlApi",
    ),
    (
        "sources: {hook: {kind: drasi.source/http, config: {host: 127.0.0.1, port: 9000, webhooks: {routes: [{path: /health, mappings: []}]}}}}",
        "sources.hook.config.webhooks.routes[0].mappings",
        "mappings cannot be empty",
    ),
    (
        "sources: {feed: {kind: drasi.source/grpc, config: {host: not-an-address, port: 9000}}}",
        "sources.feed.config.host",
        "host must be a literal IP address",
    ),
    (
        "sources: {feed: {kind: drasi.source/grpc, config: {host: 127.0.0.1, port: 9000}}}\nreactions: {events: {kind: drasi.reaction/sse, inputs: [feed], config: {host: 127.0.0.1, port: 8081, ssePath: /snapshot}}}",
        "reactions.events.config.ssePath",
        "ssePath must be an absolute HTTP path",
    ),
];

#[tokio::test]
async fn plugin_rules_refuse_a_preview_and_an_apply() -> anyhow::Result<()> {
    let host = host();
    let resources = HostManagementResources::new(
        &host.plugins,
        drasi_continuous_model_query::default_middleware_registry(),
    )?;
    // Like a Drasi Server with a `configurationStore`: a persistent
    // configuration store gives the components their stable IDs (5.5).
    let directory = crate::host::temporary_directory();
    let core = DrasiLib::builder()
        .with_component_factories(host.factories.clone())
        .with_management_resources(Arc::new(resources))
        .with_configuration_store(Arc::new(
            drasi_config_store_redb::RedbConfigurationStore::new(
                directory.path().join("configuration.redb"),
                [7; 32],
            )?,
        ))
        .build()
        .await?;
    let options = ApplyOptions::default();
    for (components, location, fragment) in CASES {
        let definition = GraphDefinition::from_yaml(&format!("version: 1\n{components}\n"))?;
        let preview = core
            .preview(definition.clone())
            .options(options.clone())
            .await
            .err();
        let apply = core
            .apply(definition.clone())
            .options(options.clone())
            .await
            .err();
        for error in [preview, apply] {
            let error =
                error.ok_or_else(|| anyhow::anyhow!("{components}: the change is accepted"))?;
            let issues = match &error {
                drasi_lib::DrasiError::Refused(cause) => Some(cause),
                other => std::error::Error::source(other)
                    .and_then(|source| source.downcast_ref::<DefinitionError>()),
            }
            .map(|cause| cause.issues.clone())
            .ok_or_else(|| anyhow::anyhow!("{components}: {error:#}"))?;
            assert_eq!(
                issues
                    .iter()
                    .map(|issue| issue.location.as_str())
                    .collect::<Vec<_>>(),
                [location],
                "{components}: {issues:?}"
            );
            assert!(
                issues[0].message.contains(fragment),
                "{components}: {issues:?}"
            );
        }
    }
    core.shutdown().await.result?;
    Ok(())
}
