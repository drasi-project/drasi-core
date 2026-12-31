// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Every entry API that accepts a configuration request produces exactly
//! one journal entry, through the one place that computes the change.

use super::{name, FileStore, OwnedFile, Provider};
use crate::support::HostAccess as _;
use crate::support::{query::builder, REACTION, SOURCE};
use drasi_contracts::configuration_change::{
    ChangeMode, ChangeRecord, ConfigurationChange, ConfigurationOperation, PutBackReason,
};
use drasi_lib::{management::*, DrasiLib, Entry, Query};
use futures::future::BoxFuture;
use std::{sync::Arc, time::Duration};

const CAPACITY: &str = "DRASI_LIB_TEST_JOURNAL_CAPACITY";

const DEFINITION: &str = r#"
version: 1
parameters:
  CAPACITY: {env: DRASI_LIB_TEST_JOURNAL_CAPACITY}
sources:
  orders: {kind: test.source/scripted, config: {keptSetting: "${param:CAPACITY}"}}
continuousModels:
  hot:
    kind: drasi.continuous-model/query
    bootstrap: none
    inputs: [orders]
    config: {query: "MATCH (o:Order) WHERE o.total > 5 RETURN o.total AS total"}
"#;

fn reaction_entry() -> drasi_lib::definition::ComponentEntry {
    drasi_lib::definition::ComponentEntry {
        kind: REACTION.into(),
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

type Step = for<'a> fn(&'a DrasiLib) -> BoxFuture<'a, anyhow::Result<Option<AcceptanceReceipt>>>;

/// Which instance a step runs on: the one seeded from the definition, or one
/// that is built without a definition.
#[derive(Clone, Copy, PartialEq, Eq)]
enum On {
    Seeded,
    Empty,
}

fn steps() -> Vec<(&'static str, On, Step)> {
    vec![
        ("apply_operations", On::Seeded, |core| {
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
        ("apply", On::Seeded, |core| {
            Box::pin(async move {
                let revision = core.configuration()?.revision;
                let definition = crate::support::one_entry(
                    drasi_lib::definition::RoleSection::Reactions,
                    "audit",
                    reaction_entry(),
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
        ("add_reaction", On::Seeded, |core| {
            Box::pin(async move {
                let revision = core.configuration()?.revision;
                let receipt = core
                    .add_reaction("batch", reaction_entry())
                    .expected_revision(revision)
                    .request_id("batch")
                    .await?
                    .receipt;
                core.save_snapshot("before-removal").await?;
                Ok(Some(receipt))
            })
        }),
        ("remove_component", On::Seeded, |core| {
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
        ("apply_snapshot", On::Seeded, |core| {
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
        ("add_source", On::Empty, |core| {
            Box::pin(async move {
                core.add_source("orders", Entry::kind(SOURCE)).await?;
                Ok(None)
            })
        }),
        ("add_continuous_model", On::Empty, |core| {
            Box::pin(async move {
                core.add_continuous_model(
                    "extra",
                    Query::cypher("MATCH (o:Order) RETURN o.total AS total")
                        .input("orders")
                        .auto_start(false)
                        .bootstrap(drasi_lib::Bootstrap::None),
                )
                .await?;
                Ok(None)
            })
        }),
        ("update_component", On::Empty, |core| {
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
        ("start-time resolution", On::Seeded, |core| {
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
    let core = builder().with_definition_yaml(DEFINITION).build().await?;

    // Seeding is the first change: all additions, from an empty
    // configuration. The declared parameter is in the settings of the
    // instance and the graph, which are never added.
    let seed = one_entry(&core, "seeding", 0, None).await?;
    assert!(seed.operations.iter().all(|operation| match operation {
        ConfigurationOperation::Added { .. } => true,
        ConfigurationOperation::Updated { after, .. } => {
            matches!(after, ChangeRecord::Instance(_) | ChangeRecord::Graph(_))
        }
        ConfigurationOperation::Deleted { .. } => false,
    }));
    assert_eq!(
        seed.operations,
        diff(&DesiredInstance::default(), &core.configuration()?.desired)?
    );
    core.start().await?;
    assert!(core.configuration_changes(1).await?.is_empty());
    let empty = builder().build().await?;
    empty.start().await?;

    for (api, on, step) in steps() {
        let core = if on == On::Seeded { &core } else { &empty };
        let before = core.configuration()?.revision;
        let receipt = step(core).await?;
        one_entry(core, api, before, receipt.as_ref()).await?;
        let status = core.reconcile().await?;
        anyhow::ensure!(status.error.is_none(), "{api}: {status:?}");
    }

    for core in [&core, &empty] {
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

/// The mark of an open change is in the file with its entry, so the next
/// process finds it, and it can put the change back or end it.
#[tokio::test]
async fn a_reopened_store_still_has_the_open_change() -> anyhow::Result<()> {
    let core = builder()
        .with_source("orders", Entry::kind(SOURCE))
        .build()
        .await?;
    let (before, mut after) = {
        let configuration = core.configuration()?.desired;
        (configuration.clone(), configuration)
    };
    core.shutdown().await.result?;
    after.topology.components[0].lifecycle.auto_start ^= true;

    let file = OwnedFile::new()?;
    // Each open is that of a new process: only the file goes on.
    let open = || Provider(Arc::new(FileStore::new(file.0.clone())));
    let whole = |current: &CommittedConfiguration, desired: &DesiredInstance, request: &str| {
        let change = configuration_change(current, desired, request, &[], Vec::new())?;
        anyhow::Ok(change.map(|change| ConfigurationChange {
            mode: ChangeMode::AllOrNothing,
            ..change
        }))
    };
    let session = open().open("instance").await?;
    let seed = || InitialConfiguration::new("seed", before.clone(), None);
    session
        .initialize_if_absent("seed", Box::new(seed))
        .await?
        .expect("a new file");
    let change = whole(&session.load().await?, &after, "whole")?;
    session
        .commit(1, "whole", &after, None, change.as_ref())
        .await?;
    session.close().await?;

    let session = open().open("instance").await?;
    let found = session.load().await?;
    assert_eq!((found.revision, &found.desired), (2, &after));
    let expected = OpenChange {
        revision: 2,
        previous: before.clone(),
    };
    assert_eq!(found.open_change(), Some(&expected));
    let entries = session.configuration_changes(1).await?;
    let back = journal::reversal(&entries[0], "back", PutBackReason::NewInstance, false)?;
    session
        .commit(2, "back", &before, None, Some(&back))
        .await?;
    session.close().await?;

    let session = open().open("instance").await?;
    let found = session.load().await?;
    assert_eq!((found.revision, &found.desired), (3, &before));
    assert_eq!(found.open_change(), None);
    assert_eq!(session.configuration_changes(2).await?, [back]);
    let change = whole(&found, &after, "again")?;
    session
        .commit(3, "again", &after, None, change.as_ref())
        .await?;
    session.end_change(4).await?;
    session.close().await?;

    let session = open().open("instance").await?;
    let found = session.load().await?;
    assert_eq!((found.revision, found.open_change()), (4, None));
    session.close().await?;
    Ok(())
}
