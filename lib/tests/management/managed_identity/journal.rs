// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Every entry API that accepts a configuration request produces exactly
//! one journal entry, through the one place that computes the change.

use super::{name, PluginComponentFactory};
use drasi_contracts::configuration_change::{ConfigurationChange, ConfigurationOperation};
use drasi_lib::{graph::*, management::*, DrasiLib, Query};
use futures::future::BoxFuture;
use std::{collections::BTreeMap, sync::Arc, time::Duration};

const CAPACITY: &str = "DRASI_LIB_TEST_JOURNAL_CAPACITY";

const DEFINITION: &str = r#"
version: 1
sources:
  orders: {kind: drasi.source/application}
continuousModels:
  hot:
    kind: drasi.continuous-model/query
    inputs: [{from: orders, pipe: {capacity: "${env:DRASI_LIB_TEST_JOURNAL_CAPACITY}"}}]
    config: {query: "MATCH (o:Order) WHERE o.total > 5 RETURN o.total AS total"}
"#;

fn reaction_factory() -> anyhow::Result<Arc<PluginComponentFactory>> {
    Ok(Arc::new(PluginComponentFactory(FactoryDescriptor {
        implementation: ImplementationIdentity::try_new("journal.reaction/plugin", "1")?,
        role: ComponentRole::Reaction,
        configuration_version: 1,
        configuration: ConfigurationSchema {
            fields: BTreeMap::new(),
            allow_additional: false,
        },
        dependencies: BTreeMap::new(),
    })))
}

fn reaction_entry(factory: &PluginComponentFactory) -> drasi_lib::definition::ComponentEntry {
    drasi_lib::definition::ComponentEntry {
        kind: factory.0.implementation.name.to_string(),
        version: Some(factory.0.implementation.version.to_string()),
        config: serde_json::json!({}).as_object().cloned(),
        auto_start: Some(false),
        ..Default::default()
    }
}

/// The one entry an accepted request added after `before`, checked against
/// the committed state and, when the API returns one, the receipt.
async fn one_entry(
    core: &DrasiLib,
    api: &str,
    before: u64,
    receipt: Option<&AcceptanceReceipt>,
) -> anyhow::Result<ConfigurationChange> {
    let mut changes = core.configuration_changes(before).await?;
    anyhow::ensure!(
        changes.len() == 1,
        "{api}: {} journal entries after revision {before}: {changes:#?}",
        changes.len()
    );
    let change = changes.remove(0);
    let committed = core.configuration()?;
    anyhow::ensure!(
        (change.from_revision, change.revision) == (before, committed.revision)
            && change.revision == before + 1,
        "{api}: the entry is from {} to {}, the committed revision is {}",
        change.from_revision,
        change.revision,
        committed.revision
    );
    if let Some(receipt) = receipt {
        anyhow::ensure!(
            receipt.change.as_ref() == Some(&change)
                && receipt.revision == change.revision
                && receipt.request_id == change.request_id,
            "{api}: the receipt does not carry the journaled change"
        );
    }
    Ok(change)
}

type Step = for<'a> fn(
    &'a DrasiLib,
    &'a Arc<PluginComponentFactory>,
) -> BoxFuture<'a, anyhow::Result<Option<AcceptanceReceipt>>>;

/// Which instance a step runs on: the one seeded from the definition, with
/// the host's resolver, or one without a definition that accepts the IDs a
/// supplied component brings.
#[derive(Clone, Copy, PartialEq, Eq)]
enum On {
    Seeded,
    Adapter,
}

fn steps() -> Vec<(&'static str, On, Step)> {
    vec![
        ("apply_operations", On::Seeded, |core, _| {
            Box::pin(async move {
                let current = core.configuration()?;
                let mut desired = current.desired;
                let hot = core
                    .graph_control()?
                    .component_handle_by_name(&name("hot"))?
                    .id()
                    .clone();
                desired
                    .configuration
                    .components
                    .entry(hot)
                    .or_default()
                    .description = Some("Large orders.".into());
                Ok(Some(
                    crate::support::apply_desired(core, current.revision, "describe", desired)
                        .await?,
                ))
            })
        }),
        ("apply", On::Seeded, |core, factory| {
            Box::pin(async move {
                let revision = core.configuration()?.revision;
                let definition = crate::support::one_entry(
                    drasi_lib::definition::RoleSection::Reactions,
                    "audit",
                    reaction_entry(factory),
                );
                Ok(Some(
                    core.apply(Request::merge(definition))
                        .expected_revision(revision)
                        .request_id("create")
                        .await?
                        .receipt,
                ))
            })
        }),
        ("add_reaction", On::Seeded, |core, factory| {
            Box::pin(async move {
                let revision = core.configuration()?.revision;
                let receipt = core
                    .add_reaction("batch", reaction_entry(factory))
                    .expected_revision(revision)
                    .request_id("batch")
                    .await?
                    .receipt;
                core.save_snapshot("before-removal").await?;
                Ok(Some(receipt))
            })
        }),
        ("remove_component", On::Seeded, |core, _| {
            Box::pin(async move {
                let audit = core
                    .graph_control()?
                    .component_handle_by_name(&name("audit"))?
                    .id()
                    .clone();
                let receipt = core
                    .remove_component("audit")
                    .request_id("remove")
                    .await?
                    .receipt;
                let change = receipt.change.as_ref().expect("a removal is a change");
                assert!(change.directives.is_empty());
                // Its erasure is pending until the removal runs.
                assert!(journal::accepted_directives(change)
                    .iter()
                    .any(|directive| directive.component_id == audit
                        && directive.action == DirectiveAction::Erase));
                Ok(Some(receipt))
            })
        }),
        ("apply_snapshot", On::Seeded, |core, _| {
            Box::pin(async move {
                let revision = core.configuration()?.revision;
                Ok(Some(
                    core.apply_snapshot("before-removal")
                        .expected_revision(revision)
                        .request_id("restore")
                        .await?
                        .receipt,
                ))
            })
        }),
        ("add_component", On::Adapter, |core, _| {
            Box::pin(async move {
                crate::support::add_application_source(core, "orders", true).await?;
                Ok(None)
            })
        }),
        ("add_continuous_model", On::Adapter, |core, _| {
            Box::pin(async move {
                core.add_continuous_model(
                    "extra",
                    Query::cypher("MATCH (o:Order) RETURN o.total AS total")
                        .input("orders")
                        .auto_start(false)
                        .bootstrap(false),
                )
                .await?;
                Ok(None)
            })
        }),
        ("update_component", On::Adapter, |core, _| {
            Box::pin(async move {
                core.update_component("extra", |entry| {
                    entry.setting(
                        "query",
                        "MATCH (o:Order) WHERE o.total > 1 RETURN o.total AS total",
                    )
                })
                .await?;
                Ok(None)
            })
        }),
        ("start-time resolution", On::Seeded, |core, _| {
            Box::pin(async move {
                core.stop().await?;
                std::env::set_var(CAPACITY, "16");
                core.start().await?;
                Ok(None)
            })
        }),
    ]
}

async fn every_entry_api() -> anyhow::Result<()> {
    std::env::set_var(CAPACITY, "8");
    let factory = reaction_factory()?;
    let mut factories = crate::support::query::registry();
    factories.register(factory.clone())?;
    let application = crate::support::definition::Application::default();
    let core = application
        .source(
            DrasiLib::builder()
                .with_component_factories(factories)
                .with_management_resources(Arc::new(crate::support::definition::host_resources()))
                .with_definition_yaml(DEFINITION),
            "orders",
        )
        .build()
        .await?;

    // Seeding is the first change: all additions, from an empty
    // configuration.
    let seed = one_entry(&core, "seeding", 0, None).await?;
    assert!(seed
        .operations
        .iter()
        .all(|operation| matches!(operation, ConfigurationOperation::Added { .. })));
    assert_eq!(
        seed.operations,
        diff(&DesiredInstance::default(), &core.configuration()?.desired)?
    );
    core.start().await?;
    assert!(core.configuration_changes(1).await?.is_empty());
    let adapter = crate::support::query::builder()
        .with_allow_external_component_ids(true)
        .build()
        .await?;
    adapter.start().await?;

    for (api, on, step) in steps() {
        let core = if on == On::Seeded { &core } else { &adapter };
        let before = core.configuration()?.revision;
        let receipt = step(core, &factory).await?;
        one_entry(core, api, before, receipt.as_ref()).await?;
        let status = core.reconcile_desired_state().await?;
        anyhow::ensure!(status.error.is_none(), "{api}: {status:?}");
    }

    for core in [&core, &adapter] {
        let changes = core.configuration_changes(0).await?;
        assert_eq!(
            changes
                .iter()
                .map(|change| change.revision)
                .collect::<Vec<_>>(),
            (1..=changes.len() as u64).collect::<Vec<_>>()
        );
        let replayed = changes
            .iter()
            .try_fold(DesiredInstance::default(), |state, change| {
                apply_change(&state, &change.operations)
            })?;
        assert_eq!(replayed, core.configuration()?.desired);
        core.shutdown().await.result?;
    }
    Ok(())
}

#[tokio::test]
async fn every_entry_api_journals_one_change_per_accepted_request() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(120), every_entry_api())
        .await
        .map_err(|_| anyhow::anyhow!("the entry APIs did not finish in time"))?
}
