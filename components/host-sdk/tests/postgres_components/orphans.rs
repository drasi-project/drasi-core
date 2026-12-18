// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Orphan pruning of managed replication slots (P6): a live source lists the
//! slots of its graph that belong to no live source, and erases one
//! source's slots, never another graph's or a live source's.

use super::*;
use drasi_plugin_sdk::{
    contracts::{ComponentId, OwnedStateEntry, OwnedStateQuery},
    wire::{CreateRequest, Scope},
    Factory,
};
use drasi_source_postgres::{SlotIdentity, SlotScope};

async fn create_slot(database: &Database, slot: &str) -> Result<()> {
    database
        .client()
        .execute(
            "SELECT pg_create_logical_replication_slot($1, 'pgoutput')",
            &[&slot],
        )
        .await?;
    Ok(())
}

async fn slot_names(database: &Database) -> Result<Vec<String>> {
    Ok(database
        .client()
        .query(
            "SELECT slot_name::text FROM pg_replication_slots ORDER BY slot_name",
            &[],
        )
        .await?
        .iter()
        .map(|row| row.get(0))
        .collect())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn a_live_source_lists_and_erases_only_its_graphs_orphaned_slots() -> Result<()> {
    let database = Database::new().await?;
    let scope = SlotScope::new("pruned", "graph");
    let [live, removed, unknown] = [(); 3].map(|_| ComponentId::generate());
    let identity = |id: &ComponentId| SlotIdentity::derive(&scope, id);
    let other_graph = SlotIdentity::derive(&SlotScope::new("other", "graph"), &removed);
    let snapshot = format!("{}_{}", identity(&removed).prefix, "b".repeat(32));
    for slot in [
        identity(&live).live,
        identity(&removed).live,
        snapshot.clone(),
        identity(&unknown).live,
        other_graph.live.clone(),
    ] {
        create_slot(&database, &slot).await?;
    }
    let factory = drasi_source_postgres::PostgresTransactionsFactory;
    let mut configuration = serde_json::to_value(&database.config)?;
    configuration["stream"] = "source/out".into();
    let component = CreateRequest {
        id: live.clone(),
        implementation: factory.metadata().implementation,
        configuration_version: factory.metadata().configuration_version,
        configuration,
        scope: Some(Scope {
            instance_id: "pruned".into(),
            graph_id: "graph".into(),
            generation: 0,
        }),
        inputs: Vec::new(),
        activation_credentials_bound: false,
        update_directive: None,
    };
    let inventory = factory.owned_state_inventory().context("inventory")?;
    let query = OwnedStateQuery {
        live: vec![live.clone()],
        candidates: vec![removed.clone()],
    };
    let mut entries = inventory.list(&component, &query).await?;
    entries.sort();
    let mut expected = vec![
        OwnedStateEntry {
            key: identity(&removed).prefix,
            owner: Some(removed.clone()),
        },
        OwnedStateEntry {
            key: identity(&unknown).prefix,
            owner: None,
        },
    ];
    expected.sort();
    assert_eq!(entries, expected);
    for entry in &entries {
        inventory.erase(&component, entry).await?;
        inventory.erase(&component, entry).await?;
    }
    let mut left = slot_names(&database).await?;
    left.retain(|slot| slot != "live_slot");
    let mut kept = vec![identity(&live).live, other_graph.live];
    kept.sort();
    assert_eq!(
        left, kept,
        "the live source's and another graph's slots stay"
    );
    assert!(inventory.list(&component, &query).await?.is_empty());
    database.shutdown().await
}
