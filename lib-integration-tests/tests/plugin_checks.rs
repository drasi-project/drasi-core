// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A plugin's own rules that its schema cannot express (3.10): checked at
//! apply, preview and seeding for each component a change adds or updates,
//! with the values resolved then, and again when a component is built at a
//! start, with the values resolved for that build. The sequence source
//! (`drasi.source/test-sequence`) refuses more `groups` than `keys`.

use std::time::Duration;

use anyhow::Context;
use drasi_config_store_redb::RedbConfigurationStore;
use drasi_lib::definition::{DefinitionError, GraphDefinition, GraphDefinitionExt};
use drasi_lib::graph::{ComponentLifecycle, ComponentName, RealizationState};
use drasi_lib::management::ApplyOptions;
use drasi_lib::DrasiLib;
use lib_integration_tests::{host_resources, query_registry};

fn rows(groups: &str) -> String {
    format!(
        r#"
version: 1
sources:
  rows:
    kind: drasi.source/test-sequence
    config: {{seed: 1, keys: 2, groups: {groups}, label: Row}}
  other:
    kind: drasi.source/test-sequence
    config: {{seed: 2, keys: 2, groups: 2, label: Row}}
"#
    )
}

fn builder() -> drasi_lib::DrasiLibBuilder {
    DrasiLib::builder()
        .with_component_factories(query_registry())
        .with_management_resources(host_resources())
}

/// The refusal's problems, each at its location with its message.
fn problems(error: &drasi_lib::DrasiError) -> Vec<(String, String)> {
    let cause = match error {
        drasi_lib::DrasiError::Refused(cause) => Some(cause),
        _ => std::error::Error::source(error)
            .and_then(|source| source.downcast_ref::<DefinitionError>()),
    }
    .unwrap_or_else(|| panic!("a refusal located in the definition: {error:#}"));
    cause
        .issues
        .iter()
        .map(|issue| (issue.location.clone(), issue.message.clone()))
        .collect()
}

fn refused_at_groups(error: &drasi_lib::DrasiError, reference: Option<&str>) {
    let problems = problems(error);
    assert_eq!(
        problems
            .iter()
            .map(|(location, _)| location.as_str())
            .collect::<Vec<_>>(),
        ["sources.rows.config.groups"],
        "{problems:?}"
    );
    let message = &problems[0].1;
    assert!(message.contains("cannot exceed keys"), "{message}");
    if let Some(reference) = reference {
        assert!(message.contains(reference), "{message}");
    }
}

#[tokio::test]
async fn a_plugin_rule_refuses_an_apply_and_a_preview_at_its_setting() -> anyhow::Result<()> {
    let core = builder().build().await?;
    let options = ApplyOptions::default();
    let literal = GraphDefinition::from_yaml(&rows("3"))?;
    let preview = core.preview(literal.clone()).options(options.clone()).await;
    refused_at_groups(&preview.err().context("the preview is refused")?, None);
    let apply = core.apply(literal.clone()).options(options.clone()).await;
    refused_at_groups(&apply.err().context("the apply is refused")?, None);

    // A reference is checked with the value it resolves to now.
    let variable = "DRASI_PLUGIN_CHECKS_APPLY_GROUPS";
    let referenced = GraphDefinition::from_yaml(&rows(&format!("\"${{env:{variable}}}\"")))?;
    std::env::set_var(variable, "3");
    let preview = core
        .preview(referenced.clone())
        .options(options.clone())
        .await;
    refused_at_groups(
        &preview.err().context("the preview is refused")?,
        Some(&format!("${{env:{variable}}}")),
    );
    let apply = core
        .apply(referenced.clone())
        .options(options.clone())
        .await;
    refused_at_groups(
        &apply.err().context("the apply is refused")?,
        Some(&format!("${{env:{variable}}}")),
    );
    std::env::set_var(variable, "2");
    core.preview(referenced.clone())
        .options(options.clone())
        .await?;
    core.apply(referenced.clone())
        .options(options.clone())
        .await?;

    // An unchanged component is not asked again; a change to it is.
    let changed = GraphDefinition::from_yaml(&rows("3").replace("seed: 2", "seed: 3"))?;
    let apply = core.apply(changed.clone()).options(options).await;
    refused_at_groups(&apply.err().context("the update is refused")?, None);
    core.shutdown().await.result?;

    // Seeding adds every component.
    let seeding = builder().with_definition_yaml(rows("3")).build().await;
    refused_at_groups(&seeding.err().context("the seed is refused")?, None);
    Ok(())
}

async fn open(path: &std::path::Path, yaml: &str) -> anyhow::Result<DrasiLib> {
    Ok(builder()
        .with_configuration_store(std::sync::Arc::new(RedbConfigurationStore::new(
            path, [7; 32],
        )?))
        .with_definition_yaml(yaml)
        .build()
        .await?)
}

/// A component started from the configuration store is checked with the
/// values resolved for its build: one that fails is reported failed and
/// stays stored, and the rest start.
async fn stored_start() -> anyhow::Result<()> {
    let variable = "DRASI_PLUGIN_CHECKS_START_GROUPS";
    let yaml = rows(&format!("\"${{env:{variable}}}\""));
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("configuration.redb");
    std::env::set_var(variable, "2");
    let core = open(&path, &yaml).await?;
    core.start().await?;
    for name in ["rows", "other"] {
        core.graph_control()?
            .component_handle_by_name(&ComponentName::try_new(name)?)?
            .wait_started()
            .await?;
    }
    let stored = core.configuration()?.desired;
    core.shutdown().await.result?;

    std::env::set_var(variable, "3");
    let core = open(&path, &yaml).await?;
    let _ = core.start().await;
    core.graph_control()?
        .component_handle_by_name(&ComponentName::try_new("other")?)?
        .wait_started()
        .await?;
    let rows = core
        .graph_control()?
        .component_handle_by_name(&ComponentName::try_new("rows")?)?;
    let observed = rows.observed()?;
    assert_ne!(observed.lifecycle, ComponentLifecycle::Running);
    assert_ne!(observed.realization, RealizationState::Created);
    let cause = observed
        .failure
        .context("the component is reported failed")?
        .cause;
    let mut failure = cause.to_string();
    let mut source = std::error::Error::source(cause.as_ref());
    while let Some(error) = source {
        failure.push_str(&format!(": {error}"));
        source = error.source();
    }
    assert!(
        failure.contains("`groups`")
            && failure.contains(&format!("`${{env:{variable}}}`"))
            && failure.contains("cannot exceed keys"),
        "{failure}"
    );
    assert_eq!(core.configuration()?.desired, stored);
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn a_stored_component_whose_values_fail_at_a_start_is_reported_failed() -> anyhow::Result<()>
{
    tokio::time::timeout(Duration::from_secs(60), stored_start())
        .await
        .context("the stored instance did not start in time")?
}
