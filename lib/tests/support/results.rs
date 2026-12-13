// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Reads a query's results: its current results from its output's snapshot
//! (the starting state a reaction reads), and its changes through an
//! application reaction ([`drasi_lib::test_support::results`]).

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};

use anyhow::{Context, Result};
use drasi_lib::{
    graph::{InputEnvelope, OutputEndpoint, PortId, QueryChangeCodec},
    query_results::QueryResult,
    ComponentName, DrasiLib,
};
use serde_json::Value;
use tokio::{sync::mpsc, time::timeout};

const TIMEOUT: Duration = Duration::from_secs(10);

fn query_name(name: &str) -> Result<ComponentName> {
    Ok(ComponentName::try_new(name)?)
}

/// A query's current results.
pub type Snapshot = drasi_lib::test_support::results::QueryResults;

/// The output of the query with this name.
pub fn output(core: &DrasiLib, name: &str) -> Result<drasi_lib::graph::OutputHandle> {
    let id = core.component_by_name(&query_name(name)?)?.id().clone();
    Ok(core
        .output_catalogue()?
        .resolve(&OutputEndpoint::new(id, PortId::try_new("out")?))?)
}

/// The current results of the query with this name, read from its output
/// once it is ready.
pub async fn snapshot(core: &DrasiLib, name: &str) -> Result<Snapshot> {
    drasi_lib::test_support::results::query_results_by_name(core, name, TIMEOUT).await
}

/// The current result rows of the query with this name by row signature.
pub async fn keyed_snapshot(core: &DrasiLib, name: &str) -> Result<HashMap<u64, Value>> {
    Ok(snapshot(core, name).await?.rows)
}

/// The changes of a query, as an application reaction receives them.
pub struct Subscription {
    reaction: String,
    receiver: mpsc::Receiver<InputEnvelope>,
}

impl Subscription {
    /// Removes the reaction, so that the query no longer has it as a
    /// dependent.
    pub async fn close(self, core: &DrasiLib) -> Result<()> {
        Ok(core
            .remove_reaction_by_name(&query_name(&self.reaction)?)
            .await?)
    }
}

/// Adds an application reaction that receives the changes of the query
/// with this name from now on.
pub async fn subscribe(core: &DrasiLib, name: &str) -> Result<Subscription> {
    subscribe_with_capacity(core, name, 1024).await
}

/// As [`subscribe`], holding back the query's output once `capacity`
/// changes are unreceived.
pub async fn subscribe_with_capacity(
    core: &DrasiLib,
    name: &str,
    capacity: usize,
) -> Result<Subscription> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let reaction = format!("{name}-subscriber-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let receiver = drasi_lib::test_support::results::add_output_with_capacity(
        core,
        &reaction,
        &[name],
        capacity,
    )
    .await?;
    Ok(Subscription { reaction, receiver })
}

/// Receives the next result change of a subscription.
pub async fn next(subscription: &mut Subscription) -> Result<Arc<QueryResult>> {
    let input = timeout(TIMEOUT, subscription.receiver.recv())
        .await?
        .context("the query result stream ended")?;
    Ok(Arc::new(QueryChangeCodec::to_query_result(
        &input.envelope,
    )?))
}

/// Returns the output metrics of the query with this name, which describe its
/// retained outbox (`outbox_size`, `outbox_earliest_seq`, `outbox_latest_seq`).
pub async fn outbox(
    core: &DrasiLib,
    name: &str,
) -> Result<drasi_lib::metrics::ContinuousModelOutputMetricsSnapshot> {
    Ok(core
        .get_continuous_model_output_metrics_by_name(&query_name(name)?)
        .await?)
}
