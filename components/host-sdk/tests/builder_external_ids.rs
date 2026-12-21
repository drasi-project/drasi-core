// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! An instance that accepts external component IDs through its builder, with
//! a durable configuration store and no seed definition, accepts them in
//! every definition applied to it, and across a reopen. The first definition
//! applied seeds the instance: it fixes `allowExternalComponentIds`, which a
//! later definition cannot change.

use std::sync::Arc;

use drasi_config_store_redb::RedbConfigurationStore;
use drasi_host_sdk::{management::HostManagementResources, plugins::PluginLibrary, PluginRegistry};
use drasi_lib::definition::{GraphDefinition, GraphDefinitionExt};
use drasi_lib::graph::ComponentName;
use drasi_lib::management::{ApplyMode, ApplyOptions};
use drasi_lib::DrasiLib;

const SOURCE_ID: &str = "4b7e6f0c-3c4b-4f5e-9a51-0d2f6b8c1e01";

fn builder(directory: &std::path::Path) -> anyhow::Result<drasi_lib::DrasiLibBuilder> {
    let mut plugins = PluginRegistry::new();
    plugins.register_plugin(PluginLibrary::from_definition(
        drasi_test_components::plugin()?,
    )?)?;
    let resources = HostManagementResources::new(
        &plugins,
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?;
    Ok(DrasiLib::builder()
        .with_id("builder-external-ids")
        .with_allow_external_component_ids(true)
        .with_component_factories(plugins.factory_registry()?)
        .with_management_resources(Arc::new(resources))
        .with_configuration_store(Arc::new(RedbConfigurationStore::new(
            directory.join("configuration.redb"),
            [4; 32],
        )?)))
}

fn definition(instance: &str) -> anyhow::Result<GraphDefinition> {
    Ok(GraphDefinition::from_yaml(&format!(
        r#"
version: 1
{instance}
sources:
  rows:
    id: {SOURCE_ID}
    kind: drasi.source/test-sequence
    autoStart: false
    config: {{seed: 3, keys: 2, groups: 1, label: Row}}
"#
    ))?)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_builder_opt_in_accepts_external_ids_without_a_seed_definition() -> anyhow::Result<()> {
    for instance in ["", "instance: {allowExternalComponentIds: true}"] {
        let directory = tempfile::tempdir()?;
        let core = builder(directory.path())?.build().await?;
        assert!(core.settings().allow_external_component_ids);
        core.apply(definition(instance)?)
            .options(ApplyOptions {
                mode: ApplyMode::Replace,
                ..Default::default()
            })
            .await
            .map_err(|error| anyhow::anyhow!("{instance:?}: {error:#}"))?;
        core.reconcile_desired_state().await?;
        assert_eq!(
            core.graph_control()?
                .component_handle_by_name(&ComponentName::try_new("rows")?)?
                .id()
                .as_str(),
            SOURCE_ID
        );
        core.shutdown().await.result?;
        // The reopened instance keeps the policy and the external ID.
        let core = builder(directory.path())?.build().await?;
        core.apply(definition(instance)?)
            .options(ApplyOptions {
                mode: ApplyMode::Replace,
                ..Default::default()
            })
            .await
            .map_err(|error| anyhow::anyhow!("reopened, {instance:?}: {error:#}"))?;
        core.reconcile_desired_state().await?;
        assert_eq!(
            core.graph_control()?
                .component_handle_by_name(&ComponentName::try_new("rows")?)?
                .id()
                .as_str(),
            SOURCE_ID
        );
        // The first definition fixed the policy: a different one is refused.
        let changed = if instance.is_empty() {
            "instance: {allowExternalComponentIds: true}"
        } else {
            "instance: {allowExternalComponentIds: false}"
        };
        let error = core
            .apply(definition(changed)?)
            .options(ApplyOptions {
                mode: ApplyMode::Replace,
                ..Default::default()
            })
            .await
            .expect_err("the seeded policy cannot change");
        assert!(
            format!("{error:#}").contains("instance.allowExternalComponentIds"),
            "{error:#}"
        );
        core.shutdown().await.result?;
    }
    Ok(())
}
