// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Reads a query's results through DrasiLib's public result API
//! ([`DrasiLib::subscribe_query_results_by_name`]).

use std::{collections::HashMap, sync::Arc, time::Duration};

use anyhow::{Context, Result};
use drasi_lib::{
    query_results::{QueryResult, QueryResultSubscription, SnapshotResponse},
    ComponentName, DrasiLib,
};
use serde_json::Value;
use tokio::time::timeout;
use tokio_stream::StreamExt;

const TIMEOUT: Duration = Duration::from_secs(10);

fn query_name(name: &str) -> Result<ComponentName> {
    Ok(ComponentName::try_new(name)?)
}

/// Subscribes to the results of the query with this name.
pub async fn subscribe(core: &DrasiLib, name: &str) -> Result<QueryResultSubscription> {
    Ok(timeout(
        TIMEOUT,
        core.subscribe_query_results_by_name(&query_name(name)?),
    )
    .await??)
}

/// Returns the current result set of the query with this name and its
/// sequence.
pub async fn snapshot(core: &DrasiLib, name: &str) -> Result<SnapshotResponse> {
    Ok(subscribe(core, name).await?.snapshot)
}

/// Returns the current result rows of the query with this name by row
/// signature.
pub async fn keyed_snapshot(core: &DrasiLib, name: &str) -> Result<HashMap<u64, Value>> {
    Ok(snapshot(core, name).await?.stream_keyed().collect().await)
}

/// Receives the next result change of a subscription.
pub async fn next(subscription: &mut QueryResultSubscription) -> Result<Arc<QueryResult>> {
    Ok(timeout(TIMEOUT, subscription.stream.next())
        .await?
        .context("the query result stream ended")??)
}

/// Returns the output metrics of the query with this name, which describe its
/// retained outbox (`outbox_size`, `outbox_earliest_seq`, `outbox_latest_seq`).
pub async fn outbox(
    core: &DrasiLib,
    name: &str,
) -> Result<drasi_lib::metrics::QueryOutputMetricsSnapshot> {
    Ok(core
        .get_query_output_metrics_by_name(&query_name(name)?)
        .await?)
}
