// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Orphan pruning through the plugin ABI: DrasiLib's view of a plugin
//! factory forwards the kind's owned-state inventory, statically linked and
//! loaded dynamically.

use super::*;
use drasi_plugin_sdk::contracts::{OwnedStateEntry, OwnedStateQuery};

const REMOVED: &str = "00000000-0000-0000-0000-00000000007a";

fn journal(path: &Path) -> Result<()> {
    let binding = serde_json::to_string(&(
        "coordinated-v1",
        serde_json::to_string(&(1u32, REMOVED, "out", "graph", "query", Vec::<String>::new()))?,
    ))?;
    let connection = rusqlite::Connection::open(path)?;
    connection.execute_batch(
        "CREATE TABLE items(id INTEGER PRIMARY KEY);
         CREATE TABLE __drasi_journal_state_v1(singleton INTEGER PRIMARY KEY, binding TEXT NOT NULL);
         CREATE TABLE __drasi_journal_outbox_v1(sequence INTEGER PRIMARY KEY);
         CREATE TABLE __drasi_journal_bootstrap_v1(singleton INTEGER PRIMARY KEY);",
    )?;
    connection.execute(
        "INSERT INTO __drasi_journal_state_v1 VALUES(1,?1)",
        [binding],
    )?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_kind_lists_and_erases_external_state_through_the_abi() -> Result<()> {
    for dynamic in [false, true] {
        let plugins = plugins(dynamic)?;
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("journal.db");
        journal(&path)?;
        let factory = |kind: &str| {
            plugins
                .source
                .factories()
                .iter()
                .find(|factory| factory.metadata().implementation.name.as_ref() == kind)
                .cloned()
                .context("SQLite factory")
        };
        let volatile = factory(drasi_source_sqlite::SQLITE_CHANGES_KIND)?;
        assert!(
            ComponentFactory::owned_state(volatile.as_ref()).is_none(),
            "a volatile kind owns nothing"
        );
        let journaled = factory(drasi_source_sqlite::SQLITE_REPLAY_TRANSACTIONS_KIND)?;
        let inventory =
            ComponentFactory::owned_state(journaled.as_ref()).context("journal inventory")?;
        let live = ComponentId::generate();
        let reach = OwnedStateReach {
            instance_id: "instance".into(),
            graph_id: "graph".into(),
            component_id: live.clone(),
            configuration: json!({"stream": "changes", "path": path, "coordinatedSnapshot": true}),
        };
        let removed = ComponentId::try_new(REMOVED)?;
        let query = OwnedStateQuery {
            live: vec![live],
            candidates: vec![removed.clone()],
        };
        let entries = inventory.list(&reach, &query).await?;
        assert_eq!(
            entries,
            [OwnedStateEntry::owned(REMOVED, removed)],
            "dynamic: {dynamic}"
        );
        inventory.erase(&reach, &entries[0]).await?;
        assert!(inventory.list(&reach, &query).await?.is_empty());
        let tables: Vec<String> = rusqlite::Connection::open(&path)?
            .prepare("SELECT name FROM sqlite_schema WHERE type='table' ORDER BY name")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        assert_eq!(tables, ["items"]);
        let invalid = OwnedStateReach {
            configuration: json!({"stream": "changes", "path": 7}),
            ..reach
        };
        assert!(
            inventory.list(&invalid, &query).await.is_err(),
            "the plugin checks the live component's configuration"
        );
    }
    Ok(())
}
