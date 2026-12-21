// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The MySQL source factories' own rules are checked when a definition is
//! applied or previewed: which `startFrom` values each kind accepts.

use std::sync::Arc;

use anyhow::Context;
use drasi_host_sdk::management::HostManagementResources;
use drasi_host_sdk::plugins::PluginLibrary;
use drasi_lib::definition::{DefinitionError, GraphDefinition, GraphDefinitionExt};
use drasi_lib::graph::FactoryRegistry;
use drasi_lib::management::ApplyOptions;
use drasi_lib::DrasiLib;

async fn instance(storage: &std::path::Path) -> anyhow::Result<DrasiLib> {
    let mut registry = FactoryRegistry::standard();
    PluginLibrary::from_definition(drasi_source_mysql::plugin()?)?
        .register_factories(&mut registry)?;
    let resources = HostManagementResources::new(
        &drasi_host_sdk::PluginRegistry::new(),
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?;
    Ok(DrasiLib::builder()
        .with_component_factories(registry)
        .with_management_resources(Arc::new(resources))
        .with_definition_yaml("version: 1\ninstance: {allowExternalComponentIds: true}\n")
        .with_state_store(
            "main",
            Arc::new(drasi_state_store_rocksdb::testing::provider(storage)),
        )
        .build()
        .await?)
}

fn source(kind: &str, start_from: &str) -> anyhow::Result<GraphDefinition> {
    Ok(GraphDefinition::from_yaml(&format!(
        r#"
version: 1
instance: {{allowExternalComponentIds: true}}
sources:
  orders:
    kind: {kind}
    autoStart: false
    config: {{database: app, user: drasi, startFrom: {start_from}}}
"#
    ))?)
}

/// A `transactions` source keeps its progress, which requires `persistence`
/// of its store; with the memory configuration store it keeps its `id`.
fn persistent_source(kind: &str, start_from: &str) -> anyhow::Result<GraphDefinition> {
    Ok(GraphDefinition::from_yaml(&format!(
        r#"
version: 1
instance: {{allowExternalComponentIds: true}}
stateStores:
  main: {{kind: drasi.state-store/application}}
sources:
  orders:
    id: 00000000-0000-4000-8000-0000000000d1
    kind: {kind}
    autoStart: false
    stateStore: main
    config: {{database: app, user: drasi, startFrom: {start_from}}}
"#
    ))?)
}

fn locations(error: &drasi_lib::DrasiError) -> Vec<String> {
    let cause = match error {
        drasi_lib::DrasiError::Refused(cause) => Some(cause),
        other => std::error::Error::source(other)
            .and_then(|source| source.downcast_ref::<DefinitionError>()),
    };
    cause
        .map(|cause| {
            cause
                .issues
                .iter()
                .map(|issue| issue.location.clone())
                .collect()
        })
        .unwrap_or_else(|| panic!("a refusal located in the definition: {error:#}"))
}

#[tokio::test]
async fn changes_refuse_a_snapshot_start_at_apply_and_preview() -> anyhow::Result<()> {
    let variable = "DRASI_MYSQL_DEFINITION_START_FROM";
    std::env::set_var(variable, r#""snapshot""#);
    let storage = tempfile::tempdir()?;
    let core = instance(storage.path()).await?;
    let options = ApplyOptions::default();
    for start_from in [
        "snapshot".to_owned(),
        format!("\"${{env-json:{variable}}}\""),
    ] {
        let definition = source(drasi_source_mysql::MYSQL_CHANGES_KIND, &start_from)?;
        let preview = core
            .preview(definition.clone())
            .options(options.clone())
            .await
            .err()
            .context("the preview is refused")?;
        let apply = core
            .apply(definition.clone())
            .options(options.clone())
            .await
            .err()
            .context("the apply is refused")?;
        for error in [preview, apply] {
            assert_eq!(
                locations(&error),
                ["sources.orders.config.startFrom"],
                "{error:#}"
            );
            assert!(
                format!("{error:#}").contains("paired coordinated bootstrap provider"),
                "{error:#}"
            );
        }
    }
    core.preview(persistent_source(
        drasi_source_mysql::MYSQL_TRANSACTIONS_KIND,
        "snapshot",
    )?)
    .options(options.clone())
    .await?;
    core.shutdown().await.result?;
    Ok(())
}
