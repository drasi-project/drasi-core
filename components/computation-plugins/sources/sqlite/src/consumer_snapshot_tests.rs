// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The shared-transactions coordinator: its scope checks, and cleanup of a
//! coordinated snapshot blocked by an external SQLite lock.

use super::*;
use crate::engine_tests::{Group, Owner, SOURCE_ID};
use bytes::Bytes;
use drasi_computation_contracts::{
    workers::WorkerCleanupError, BootstrapState, ComponentId, ConsumerProgressView,
    SourceProgressSnapshot, SourceProgressView,
};
use drasi_computation_plugin_sdk::{
    testing::create_request, wire::Scope, NativeSourceBootstrapCoordinator,
    SourceBootstrapLiveProgress,
};
use drasi_core_types::interface::StorageDurability;
use serde_json::json;
use std::{collections::BTreeMap, path::Path, sync::Mutex, time::Duration};

const GRAPH: &str = "sqlite-shared-cleanup";
const FIRST: &str = "7a54c1ad-7f0d-59ba-a837-06ff6f0edf87";
const SECOND: &str = "5d09205b-7a42-5d47-945b-8b3a29daf0bc";

/// Query-owned bootstrap state kept in memory.
#[derive(Default)]
struct State(Mutex<Option<Bytes>>);

#[async_trait::async_trait]
impl BootstrapState for State {
    fn durability(&self) -> StorageDurability {
        StorageDurability::LOCAL_PROCESS_RESTART
    }
    async fn read(&self) -> Result<Option<Bytes>> {
        Ok(self.0.lock().expect("state").clone())
    }
    async fn write(&self, state: Bytes) -> Result<()> {
        *self.0.lock().expect("state") = Some(state);
        Ok(())
    }
}

fn id(value: &str) -> ComponentId {
    ComponentId::try_new(value).expect("fixture id")
}

fn recovered() -> SourceProgressSnapshot {
    SourceProgressSnapshot {
        ready: true,
        admitting: true,
        recovered: true,
        persistent: true,
        ..Default::default()
    }
}

/// A shared-transactions request with a coordinated snapshot, in `graph`.
fn request(path: &Path, shutdown_timeout_ms: u64) -> CreateRequest {
    let mut request = create_request(
        &SqliteFactory(Mode::Shared),
        &id(SOURCE_ID),
        json!({
            "stream": "changes",
            "path": path,
            "coordinatedSnapshot": true,
            "maxJournalTransactions": 4,
            "maxTransactionChanges": 8,
            "pageSize": 8,
            "maxTransactionBytes": 65536,
            "maxTransactionDurationMs": 1000,
            "maxSqlBytes": 65536,
            "commandCapacity": 4,
            "outputCapacity": 1,
            "shutdownTimeoutMs": shutdown_timeout_ms,
        }),
    );
    request.scope = Some(Scope {
        instance_id: "instance".into(),
        graph_id: GRAPH.into(),
        generation: 1,
    });
    request
}

struct Members {
    consumers: ConsumerProgressView,
    members: BTreeMap<ComponentId, SourceProgressView>,
}

fn members(graph: &str, queries: &[&str]) -> Members {
    let members: BTreeMap<_, _> = queries
        .iter()
        .map(|query| (id(query), Owner::view(graph, id(query), recovered())))
        .collect();
    Members {
        consumers: Group::view(graph, id(SOURCE_ID), members.values().cloned().collect()),
        members,
    }
}

fn coordinator(
    request: &CreateRequest,
    group: &Members,
) -> Result<Arc<dyn NativeSourceBootstrapCoordinator>> {
    SqliteFactory(Mode::Shared).create_bootstrap_coordinator(
        request,
        SourceBootstrapProgress::Shared {
            consumers: group.consumers.clone(),
            members: group.members.clone(),
        },
    )
}

#[tokio::test(flavor = "current_thread")]
async fn shared_coordinator_refuses_foreign_queries_and_graph_scope() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("source.db");
    let request = request(&path, 5000);
    assert!(
        coordinator(&request, &members("wrong", &[FIRST])).is_err(),
        "a consumer set of another graph must be refused"
    );
    let group = members(GRAPH, &[FIRST]);
    let coordinator = coordinator(&request, &group)?;
    assert!(!path.exists(), "construction must not touch SQLite");
    let outsider = Owner::view(GRAPH, id(SECOND), recovered());
    assert!(
        coordinator.open(&id(SECOND), outsider, None).is_err(),
        "a query outside the consumer set must be refused"
    );
    let provider = coordinator.open(&id(FIRST), group.members[&id(FIRST)].clone(), None)?;
    provider.validate_query_scope("instance", GRAPH, &id(FIRST))?;
    assert!(provider
        .validate_query_scope("instance", "wrong", &id(FIRST))
        .is_err());
    assert!(provider
        .validate_query_scope("instance", GRAPH, &id(SECOND))
        .is_err());
    assert!(!path.exists(), "binding must not touch SQLite");
    Ok(())
}

fn cleanup_pending(error: &anyhow::Error) -> bool {
    let message = format!("{error:#}");
    message.contains("requires cleanup") || message.contains("not joined")
}

fn timed_out(error: &anyhow::Error) -> bool {
    matches!(
        error.downcast_ref::<WorkerCleanupError>(),
        Some(WorkerCleanupError::TimedOut { .. })
    )
}

async fn cancelled_worker_retains_the_source_owner() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("source.db");
    let lock = rusqlite::Connection::open(&path)?;
    lock.execute_batch(
        "CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT); INSERT INTO items VALUES(1,'initial'); BEGIN EXCLUSIVE;"
    )?;
    let cleanup_timeout = Duration::from_millis(10);
    let request = request(&path, cleanup_timeout.as_millis() as u64);
    let group = members(GRAPH, &[FIRST, SECOND]);
    let coordinator = coordinator(&request, &group)?;
    let replacement = || {
        coordinator.create_source(
            &request,
            ControlSender::default(),
            SourceBootstrapLiveProgress::Shared(group.consumers.clone()),
        )
    };
    let source = replacement()?;
    let provider = coordinator.open(&id(FIRST), group.members[&id(FIRST)].clone(), None)?;
    let state = State::default();
    provider.prepare(Some(&state)).await?;
    {
        let mut snapshot = provider.snapshot(Some(&state));
        // The source is refused for its unjoined snapshot worker, not only for
        // the live source that still owns the coordinator.
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                tokio::select! {
                    biased;
                    result = &mut snapshot => anyhow::bail!(
                        "locked snapshot completed unexpectedly: {:?}",
                        result.map(|_| ())
                    ),
                    _ = tokio::time::sleep(Duration::from_millis(5)) => {}
                }
                match replacement() {
                    Ok(_) => anyhow::bail!("a second source acquired the coordinator"),
                    Err(error) if cleanup_pending(&error) => return Ok(()),
                    Err(_) => {}
                }
            }
        })
        .await??;
        assert!(
            tokio::time::timeout(Duration::from_millis(50), &mut snapshot)
                .await
                .is_err(),
            "the snapshot worker must stay blocked by the external lock"
        );
    }
    drop(source);
    assert!(replacement().is_err());
    assert!(
        tokio::time::timeout(Duration::from_millis(1), provider.stop())
            .await
            .is_err()
    );
    assert!(
        replacement().is_err(),
        "cancelled cleanup must retain the worker"
    );
    let before = tokio::time::Instant::now();
    let error = provider.stop().await.expect_err("blocked SQLite worker");
    assert!(timed_out(&error), "{error:#}");
    assert!(before.elapsed() >= cleanup_timeout);
    let error = match replacement() {
        Ok(_) => anyhow::bail!("timed-out cleanup must retain the actual worker"),
        Err(error) => error,
    };
    assert!(cleanup_pending(&error), "{error:#}");
    lock.execute_batch("ROLLBACK")?;
    drop(lock);
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match provider.stop().await {
                Ok(()) => return Ok(()),
                Err(error) if timed_out(&error) => {}
                Err(error) => return Err(error),
            }
        }
    })
    .await??;
    drop(replacement()?);
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn group_snapshot_cancelled_cleanup_retains_source_owner_current_thread() -> Result<()> {
    cancelled_worker_retains_the_source_owner().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn group_snapshot_cancelled_cleanup_retains_source_owner_multi_thread() -> Result<()> {
    cancelled_worker_retains_the_source_owner().await
}
