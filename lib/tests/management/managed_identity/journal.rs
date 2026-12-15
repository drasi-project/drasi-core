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

fn reaction(
    factory: &PluginComponentFactory,
    component: &str,
    id: ComponentId,
) -> anyhow::Result<DesiredComponent> {
    let specification = factory.specification_from_config(id, serde_json::json!({}).into())?;
    Ok(DesiredComponent {
        name: name(component),
        descriptor: specification.descriptor.clone(),
        role: specification.role,
        completion: specification.completion,
        streams: BTreeMap::new(),
        lifecycle: LifecyclePolicy { auto_start: false },
        input_merge: InputMergePolicy::default(),
        construction: ComponentConstruction::Factory(specification),
    })
}

fn query(text: &str) -> drasi_lib::config::QueryConfig {
    Query::cypher(name("extra"))
        .query(text)
        .with_input_by_name(name("orders"))
        .auto_start(false)
        .enable_bootstrap(false)
        .build()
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
    let committed = core.desired_configuration()?;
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
/// the host's resolver, or one without a definition for the query adapter,
/// whose process-local resources the host's resolver does not resolve.
#[derive(Clone, Copy, PartialEq, Eq)]
enum On {
    Seeded,
    Adapter,
}

fn steps() -> Vec<(&'static str, On, Step)> {
    vec![
        ("apply_desired_state", On::Seeded, |core, _| {
            Box::pin(async move {
                let current = core.desired_configuration()?;
                let mut desired = current.desired;
                let hot = core.component_by_name(&name("hot"))?.id().clone();
                desired
                    .configuration
                    .components
                    .entry(hot)
                    .or_default()
                    .description = Some("Large orders.".into());
                Ok(Some(
                    core.apply_desired_state(current.revision, "describe", desired)
                        .await?,
                ))
            })
        }),
        ("create_managed_component", On::Seeded, |core, factory| {
            Box::pin(async move {
                let revision = core.desired_configuration()?.revision;
                let definition = ComponentDefinition {
                    section: drasi_lib::definition::RoleSection::Reactions,
                    name: name("audit"),
                    entry: drasi_lib::definition::ComponentEntry {
                        kind: factory.0.implementation.name.to_string(),
                        version: Some(factory.0.implementation.version.to_string()),
                        config: serde_json::json!({}).as_object().cloned(),
                        auto_start: Some(false),
                        ..Default::default()
                    },
                };
                Ok(Some(
                    core.create_managed_component(revision, "create", definition)
                        .await?,
                ))
            })
        }),
        ("create_managed_components", On::Seeded, |core, factory| {
            Box::pin(async move {
                let revision = core.desired_configuration()?.revision;
                let factory = factory.clone();
                let receipt = core
                    .create_managed_components(revision, "batch", move |ids| {
                        let mut topology = DesiredInstance::default().topology;
                        topology.components.push(
                            reaction(&factory, "batch", ids.allocate()?).map_err(|error| {
                                GraphError::Topology {
                                    reason: "invalid specification".into(),
                                    source: Some(error),
                                }
                            })?,
                        );
                        Ok(topology)
                    })
                    .await?;
                core.snapshot_desired_configuration("before-removal")
                    .await?;
                Ok(Some(receipt))
            })
        }),
        ("remove_component", On::Seeded, |core, _| {
            Box::pin(async move {
                let audit = core.component_by_name(&name("audit"))?.id().clone();
                let receipt = core
                    .remove_component(
                        &audit,
                        ComponentRemoval {
                            request_id: Some("remove".into()),
                            expected_revision: None,
                        },
                    )
                    .await?;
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
        ("restore_configuration_snapshot", On::Seeded, |core, _| {
            Box::pin(async move {
                let revision = core.desired_configuration()?.revision;
                Ok(Some(
                    core.restore_configuration_snapshot("before-removal", revision, "restore")
                        .await?,
                ))
            })
        }),
        ("add_component", On::Adapter, |core, _| {
            Box::pin(async move {
                crate::support::add_application_source(core, "orders", true).await?;
                Ok(None)
            })
        }),
        ("add_query", On::Adapter, |core, _| {
            Box::pin(async move {
                core.add_continuous_model(query("MATCH (o:Order) RETURN o.total AS total"))
                    .await?;
                Ok(None)
            })
        }),
        ("update_query_by_name", On::Adapter, |core, _| {
            Box::pin(async move {
                core.update_continuous_model_by_name(
                    &name("extra"),
                    query("MATCH (o:Order) WHERE o.total > 1 RETURN o.total AS total"),
                )
                .await?;
                Ok(None)
            })
        }),
        ("update_query_by_id", On::Adapter, |core, _| {
            Box::pin(async move {
                let extra = core.component_by_name(&name("extra"))?.id().clone();
                core.update_continuous_model_by_id(
                    &extra,
                    query("MATCH (o:Order) WHERE o.total > 2 RETURN o.total AS total"),
                )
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
                .with_query_factory(crate::support::query::query_factory())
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
        diff(
            &DesiredInstance::default(),
            &core.desired_configuration()?.desired
        )?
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
        let before = core.desired_configuration()?.revision;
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
        assert_eq!(replayed, core.desired_configuration()?.desired);
        core.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn every_entry_api_journals_one_change_per_accepted_request() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(120), every_entry_api())
        .await
        .map_err(|_| anyhow::anyhow!("the entry APIs did not finish in time"))?
}
