// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Shared single-partition point-op, query, and chunked `TransactionalBatch` helpers.

use azure_core::http::StatusCode;
use azure_data_cosmos::clients::ContainerClient;
use azure_data_cosmos::{CosmosError, FeedScope, PartitionKey, Query, TransactionalBatch};
use futures::{stream, StreamExt, TryStreamExt};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

/// Cosmos DB hard limit on operations per `TransactionalBatch`.
pub const MAX_BATCH_OPS: usize = 100;

/// Conservative byte budget per `TransactionalBatch` (leaving headroom under
/// Cosmos DB's 2 MiB batch request payload ceiling for envelope overhead).
pub const MAX_BATCH_BYTES: usize = 1_800_000;

const PARALLEL_BATCH_CONCURRENCY: usize = 8;
const PARALLEL_FALLBACK_DELETE_CONCURRENCY: usize = 16;

/// Minimal projection for `SELECT c.id FROM c ...` queries.
#[derive(Debug, Clone, Deserialize)]
pub struct IdOnly {
    pub id: String,
}

/// A resolved mutation ready for single-partition `TransactionalBatch` execution.
#[derive(Debug, Clone)]
pub enum BatchOp {
    Upsert {
        id: Option<String>,
        body: Box<RawValue>,
        approx_bytes: usize,
    },
    Delete {
        id: String,
    },
}

impl BatchOp {
    /// Serialize `doc` once into raw JSON, avoiding intermediate `serde_json::Value` DOM trees.
    pub fn upsert<T: Serialize>(doc: &T) -> Result<Self, String> {
        let body = serde_json::value::to_raw_value(doc).map_err(|e| e.to_string())?;
        let approx_bytes = body.get().len().saturating_add(128);
        Ok(Self::Upsert {
            id: None,
            body,
            approx_bytes,
        })
    }

    /// Serialize `doc` with its known item `id`, enabling a direct point-upsert fast path
    /// when a batch contains a single operation.
    pub fn upsert_with_id<T: Serialize>(id: impl Into<String>, doc: &T) -> Result<Self, String> {
        let body = serde_json::value::to_raw_value(doc).map_err(|e| e.to_string())?;
        let approx_bytes = body.get().len().saturating_add(128);
        Ok(Self::Upsert {
            id: Some(id.into()),
            body,
            approx_bytes,
        })
    }

    pub fn delete(id: impl Into<String>) -> Self {
        Self::Delete { id: id.into() }
    }

    pub fn estimated_bytes(&self) -> usize {
        match self {
            BatchOp::Upsert { approx_bytes, .. } => *approx_bytes,
            BatchOp::Delete { id } => id.len().saturating_add(128),
        }
    }
}

pub fn is_not_found(err: &CosmosError) -> bool {
    err.status().status_code() == StatusCode::NotFound
}

pub fn is_conflict(err: &CosmosError) -> bool {
    err.status().status_code() == StatusCode::Conflict
}

/// Point-read a document from a partition, returning `Ok(None)` on 404.
pub async fn read_item_opt<T: DeserializeOwned>(
    container: &ContainerClient,
    pk: &PartitionKey,
    id: &str,
) -> Result<Option<T>, String> {
    match container.read_item(pk.clone(), id, None).await {
        Ok(resp) => {
            let model: T = resp.into_model().map_err(|e| e.to_string())?;
            Ok(Some(model))
        }
        Err(err) if is_not_found(&err) => Ok(None),
        Err(err) => Err(err.to_string()),
    }
}

/// Check whether an item ID exists in a partition.
pub async fn exists_item(
    container: &ContainerClient,
    pk: &PartitionKey,
    id: &str,
) -> Result<bool, String> {
    match container.read_item(pk.clone(), id, None).await {
        Ok(_) => Ok(true),
        Err(err) if is_not_found(&err) => Ok(false),
        Err(err) => Err(err.to_string()),
    }
}

/// Delete a single item, returning `Ok(true)` if deleted and `Ok(false)` on 404.
pub async fn delete_item_ignore_missing(
    container: &ContainerClient,
    pk: &PartitionKey,
    id: &str,
) -> Result<bool, String> {
    match container.delete_item(pk.clone(), id, None).await {
        Ok(_) => Ok(true),
        Err(err) if is_not_found(&err) => Ok(false),
        Err(err) => Err(err.to_string()),
    }
}

/// Run a single-partition SQL query and collect all items across pages.
pub async fn query_partition<T: DeserializeOwned + Send + 'static>(
    container: &ContainerClient,
    pk: &PartitionKey,
    query: Query,
) -> Result<Vec<T>, String> {
    let mut stream = container
        .query_items::<T>(query, FeedScope::partition(pk.clone()), None)
        .await
        .map_err(|e| e.to_string())?;

    let mut results = Vec::new();
    while let Some(item) = stream.try_next().await.map_err(|e| e.to_string())? {
        results.push(item);
    }
    Ok(results)
}

/// Partition a list of `BatchOp`s into chunks satisfying both `max_ops` and `max_bytes`.
pub fn chunk_batch_ops(ops: Vec<BatchOp>, max_ops: usize, max_bytes: usize) -> Vec<Vec<BatchOp>> {
    let max_ops = max_ops.max(1);
    let mut chunks: Vec<Vec<BatchOp>> = Vec::new();
    let mut current: Vec<BatchOp> = Vec::new();
    let mut current_bytes: usize = 0;

    for op in ops {
        let op_bytes = op.estimated_bytes();
        let would_exceed_ops = current.len() >= max_ops;
        let would_exceed_bytes =
            !current.is_empty() && current_bytes.saturating_add(op_bytes) > max_bytes;

        if would_exceed_ops || would_exceed_bytes {
            chunks.push(std::mem::take(&mut current));
            current_bytes = 0;
        }

        current_bytes = current_bytes.saturating_add(op_bytes);
        current.push(op);
    }

    if !current.is_empty() {
        chunks.push(current);
    }

    chunks
}

/// Check whether `ops` can be executed atomically in a single Cosmos DB `TransactionalBatch`.
pub fn fits_single_batch(ops: &[BatchOp]) -> bool {
    if ops.len() > MAX_BATCH_OPS {
        return false;
    }
    let total_bytes: usize = ops
        .iter()
        .fold(0usize, |acc, op| acc.saturating_add(op.estimated_bytes()));
    total_bytes <= MAX_BATCH_BYTES
}

/// Execute resolved mutations atomically in a single Cosmos DB `TransactionalBatch`.
///
/// Rejects oversized commits (> 100 ops or > ~1.8 MB) **before** sending any
/// writes to Cosmos DB so a commit never leaves partial persistence.
pub async fn execute_atomic_batch_ops(
    container: &ContainerClient,
    pk: &PartitionKey,
    ops: Vec<BatchOp>,
    log_context: &str,
) -> Result<(), String> {
    if ops.is_empty() {
        return Ok(());
    }

    if !fits_single_batch(&ops) {
        let total_bytes: usize = ops
            .iter()
            .fold(0usize, |acc, op| acc.saturating_add(op.estimated_bytes()));
        return Err(format!(
            "Cosmos DB atomic commit for '{log_context}' exceeds single TransactionalBatch limit \
             ({} ops / ~{} bytes; limit is {MAX_BATCH_OPS} ops / {MAX_BATCH_BYTES} bytes). \
             No writes were persisted; enable allow_chunked_commits to opt into non-atomic chunking.",
            ops.len(),
            total_bytes
        ));
    }

    execute_single_batch(container, pk, ops).await
}

/// Execute resolved mutations using single-partition `TransactionalBatch`es,
/// chunking sequentially with a warning log when exceeding Cosmos DB limits.
pub async fn execute_batch_ops(
    container: &ContainerClient,
    pk: &PartitionKey,
    ops: Vec<BatchOp>,
    log_context: &str,
) -> Result<(), String> {
    if ops.is_empty() {
        return Ok(());
    }

    let chunks = chunk_batch_ops(ops, MAX_BATCH_OPS, MAX_BATCH_BYTES);
    if chunks.len() > 1 {
        tracing::warn!(
            context = %log_context,
            chunk_count = chunks.len(),
            "Cosmos DB batch exceeded single TransactionalBatch limit (100 ops / ~1.8 MB); executing in sequential chunks"
        );
    }

    for chunk in chunks {
        execute_single_batch(container, pk, chunk).await?;
    }
    Ok(())
}

/// Execute disjoint non-atomic bulk mutations (e.g. `StateStoreProvider::set_many`)
/// concurrently across chunks for higher throughput.
pub async fn execute_parallel_batch_ops(
    container: &ContainerClient,
    pk: &PartitionKey,
    ops: Vec<BatchOp>,
    log_context: &str,
) -> Result<(), String> {
    if ops.is_empty() {
        return Ok(());
    }

    let chunks = chunk_batch_ops(ops, MAX_BATCH_OPS, MAX_BATCH_BYTES);
    if chunks.len() == 1 {
        return execute_single_batch(container, pk, chunks.into_iter().next().unwrap_or_default())
            .await;
    }

    tracing::debug!(
        context = %log_context,
        chunk_count = chunks.len(),
        "Executing disjoint Cosmos DB bulk batches in parallel"
    );

    stream::iter(chunks)
        .map(|chunk| execute_single_batch(container, pk, chunk))
        .buffer_unordered(PARALLEL_BATCH_CONCURRENCY)
        .try_collect::<Vec<()>>()
        .await?;
    Ok(())
}

/// Execute delete batches where concurrent/missing 404 items are tolerated.
/// Returns the number of items actually deleted (exact even on fallback).
pub async fn execute_batch_ops_lenient_deletes(
    container: &ContainerClient,
    pk: &PartitionKey,
    ops: Vec<BatchOp>,
    log_context: &str,
) -> Result<usize, String> {
    execute_parallel_batch_ops_lenient_deletes(container, pk, ops, log_context).await
}

/// Execute disjoint delete batches concurrently where missing 404 items are tolerated.
/// Fallback individual deletes also run concurrently to avoid serial 404 stalls.
pub async fn execute_parallel_batch_ops_lenient_deletes(
    container: &ContainerClient,
    pk: &PartitionKey,
    ops: Vec<BatchOp>,
    log_context: &str,
) -> Result<usize, String> {
    if ops.is_empty() {
        return Ok(0);
    }

    let chunks = chunk_batch_ops(ops, MAX_BATCH_OPS, MAX_BATCH_BYTES);
    let counts: Vec<usize> = stream::iter(chunks)
        .map(|chunk| async move {
            let chunk_len = chunk.len();
            if let Err(err) = execute_single_batch(container, pk, chunk.clone()).await {
                log::debug!("Cosmos lenient delete fallback ({log_context}): {err}");
                let ids: Vec<String> = chunk
                    .into_iter()
                    .filter_map(|op| match op {
                        BatchOp::Delete { id } => Some(id),
                        BatchOp::Upsert { .. } => None,
                    })
                    .collect();
                let results: Vec<bool> = stream::iter(ids)
                    .map(|id| async move { delete_item_ignore_missing(container, pk, &id).await })
                    .buffer_unordered(PARALLEL_FALLBACK_DELETE_CONCURRENCY)
                    .try_collect()
                    .await?;
                Ok::<usize, String>(results.into_iter().filter(|&d| d).count())
            } else {
                Ok::<usize, String>(chunk_len)
            }
        })
        .buffer_unordered(PARALLEL_BATCH_CONCURRENCY)
        .try_collect()
        .await?;

    Ok(counts.into_iter().sum())
}

async fn execute_single_batch(
    container: &ContainerClient,
    pk: &PartitionKey,
    mut ops: Vec<BatchOp>,
) -> Result<(), String> {
    if ops.is_empty() {
        return Ok(());
    }

    // Fast path: a single point upsert or delete skips the TransactionalBatch envelope
    // while preserving identical single-document atomicity.
    if ops.len() == 1 {
        match ops.pop() {
            Some(BatchOp::Upsert {
                id: Some(item_id),
                body,
                ..
            }) => {
                container
                    .upsert_item(pk.clone(), &item_id, &body, None)
                    .await
                    .map_err(|e| e.to_string())?;
                return Ok(());
            }
            Some(BatchOp::Delete { id }) => {
                container
                    .delete_item(pk.clone(), &id, None)
                    .await
                    .map_err(|e| e.to_string())?;
                return Ok(());
            }
            Some(other) => {
                ops.push(other);
            }
            None => return Ok(()),
        }
    }

    let mut batch = TransactionalBatch::new(pk.clone());
    for op in ops {
        batch = match op {
            BatchOp::Upsert { body, .. } => {
                batch.upsert_item(&body, None).map_err(|e| e.to_string())?
            }
            BatchOp::Delete { id } => batch.delete_item(id, None),
        };
    }

    let response = container
        .execute_transactional_batch(batch, None)
        .await
        .map_err(|e| e.to_string())?;

    // Cosmos DB returns 200 OK only when every sub-operation in the batch committed.
    // 207 Multi-Status is in the 2xx range (`is_success() == true`), yet signals that
    // the entire TransactionalBatch was rolled back due to a sub-operation failure.
    if response.status() == StatusCode::Ok {
        return Ok(());
    }

    let status = response.status();
    let details = match response.into_model() {
        Ok(model) => {
            if let Some((idx, culprit)) = model
                .results()
                .iter()
                .enumerate()
                .find(|(_, r)| !r.is_success() && r.status_code() != 424)
            {
                format!(
                    "batch failed (status={status:?}) at op[{idx}]: status_code={}, substatus={:?}",
                    culprit.status_code(),
                    culprit.substatus_code()
                )
            } else {
                format!("batch failed with status={status:?}")
            }
        }
        Err(_) => format!("batch failed with status={status:?}"),
    };

    Err(details)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn chunk_batch_ops_respects_count_and_byte_limits() {
        let ops: Vec<BatchOp> = (0..250)
            .map(|i| BatchOp::delete(format!("doc-{i}")))
            .collect();
        let chunks = chunk_batch_ops(ops, 100, MAX_BATCH_BYTES);
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].len(), 100);
        assert_eq!(chunks[1].len(), 100);
        assert_eq!(chunks[2].len(), 50);

        let large_val = "a".repeat(500);
        let ops: Vec<BatchOp> = (0..5)
            .map(|i| BatchOp::upsert(&json!({"id": format!("d{i}"), "v": large_val})).expect("ok"))
            .collect();
        let chunks = chunk_batch_ops(ops, 100, 1_200);
        assert!(chunks.len() >= 3);
        assert_eq!(chunks.iter().map(Vec::len).sum::<usize>(), 5);
    }
}
