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

//! Cosmos DB-backed [`StateStoreProvider`] implementation.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use azure_core::credentials::TokenCredential;
use azure_data_cosmos::clients::ContainerClient;
use azure_data_cosmos::models::{IndexingMode, IndexingPolicy};
use azure_data_cosmos::{PartitionKey, Query};
use drasi_cosmosdb_common::{
    decode_b64, delete_item_ignore_missing, encode_b64, execute_batch_ops,
    execute_batch_ops_lenient_deletes, exists_item, hash_str_128, query_partition, read_item_opt,
    BatchOp, CosmosConnectionConfig, CosmosContainerHandle, IdOnly,
};
use drasi_lib::{StateStoreError, StateStoreProvider, StateStoreResult};
use serde::{Deserialize, Serialize};

const DOC_TYPE_KV: &str = "kv";
const GET_MANY_CHUNK_SIZE: usize = 250;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StateEntryDoc {
    id: String,
    pk: String,
    #[serde(rename = "docType")]
    doc_type: String,
    key: String,
    value: String,
}

fn kv_doc_id(key: &str) -> String {
    format!("kv:{}", hash_str_128(key))
}

/// Recommended Cosmos DB indexing policy for state store containers:
/// excludes the opaque base64 `/value/?` path to minimize write RUs.
pub fn default_indexing_policy() -> IndexingPolicy {
    let mut policy = IndexingPolicy::default()
        .with_indexing_mode(IndexingMode::Consistent)
        .with_included_path("/*")
        .with_excluded_path("/value/?")
        .with_excluded_path("/\"_etag\"/?");
    policy.automatic = true;
    policy
}

/// Azure Cosmos DB-backed [`StateStoreProvider`].
///
/// Each `store_id` maps to a logical partition (`/pk = {prefix}{store_id}`).
/// By default, use a dedicated container (e.g., `"state"`) with no prefix;
/// set [`with_partition_key_prefix`](Self::with_partition_key_prefix) (e.g., `"state:"`)
/// if sharing one Cosmos DB container across indexes, state store, and WAL.
pub struct CosmosDbStateStoreProvider {
    handle: CosmosContainerHandle,
}

impl fmt::Debug for CosmosDbStateStoreProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CosmosDbStateStoreProvider")
            .field("handle", &self.handle)
            .finish()
    }
}

impl CosmosDbStateStoreProvider {
    pub fn with_account_key(
        endpoint: impl Into<String>,
        key: impl Into<String>,
        database: impl Into<String>,
        container: impl Into<String>,
    ) -> Self {
        Self::from_config(CosmosConnectionConfig::with_account_key(
            endpoint, key, database, container,
        ))
    }

    pub fn with_connection_string(
        connection_string: impl Into<String>,
        database: impl Into<String>,
        container: impl Into<String>,
    ) -> Self {
        Self::from_config(CosmosConnectionConfig::with_connection_string(
            connection_string,
            database,
            container,
        ))
    }

    pub fn with_credential(
        endpoint: impl Into<String>,
        credential: Arc<dyn TokenCredential>,
        database: impl Into<String>,
        container: impl Into<String>,
    ) -> Self {
        Self::from_config(CosmosConnectionConfig::with_credential(
            endpoint, credential, database, container,
        ))
    }

    pub fn from_config(config: CosmosConnectionConfig) -> Self {
        Self {
            handle: CosmosContainerHandle::new(config, default_indexing_policy()),
        }
    }

    /// Optional prefix prepended to every logical partition key (`{prefix}{store_id}`).
    pub fn with_partition_key_prefix(mut self, prefix: impl Into<String>) -> Self {
        let prefix = prefix.into();
        self.handle.config_mut().partition_key_prefix = if prefix.is_empty() {
            None
        } else {
            Some(prefix)
        };
        self
    }

    pub fn with_auto_create_resources(mut self, enabled: bool) -> Self {
        self.handle.config_mut().auto_create_resources = enabled;
        self
    }

    pub fn with_binary_encoding(mut self, enabled: bool) -> Self {
        self.handle.config_mut().binary_encoding = enabled;
        self
    }

    pub fn with_emulator_mode(mut self, enabled: bool) -> Self {
        self.handle.config_mut().emulator_mode = enabled;
        if enabled {
            self.handle.config_mut().binary_encoding = false;
        }
        self
    }

    pub fn with_region(mut self, region: impl Into<String>) -> Self {
        self.handle.config_mut().region = Some(region.into());
        self
    }

    pub fn database(&self) -> &str {
        &self.handle.config().database
    }

    pub fn container(&self) -> &str {
        &self.handle.config().container
    }

    pub fn partition_key_prefix(&self) -> Option<&str> {
        self.handle.config().partition_key_prefix.as_deref()
    }

    /// Return (and lazily initialize) the shared [`ContainerClient`].
    pub async fn container_client(&self) -> StateStoreResult<ContainerClient> {
        self.handle
            .container_client()
            .await
            .map_err(StateStoreError::StorageError)
    }

    fn pk_parts(&self, store_id: &str) -> (String, PartitionKey) {
        let pk_str = self.handle.config().format_partition_key(store_id);
        let pk = PartitionKey::from(pk_str.clone());
        (pk_str, pk)
    }
}

#[async_trait]
impl StateStoreProvider for CosmosDbStateStoreProvider {
    async fn get(&self, store_id: &str, key: &str) -> StateStoreResult<Option<Vec<u8>>> {
        let container = self.container_client().await?;
        let (_, pk) = self.pk_parts(store_id);
        let id = kv_doc_id(key);

        match read_item_opt::<StateEntryDoc>(&container, &pk, &id)
            .await
            .map_err(StateStoreError::StorageError)?
        {
            Some(doc) => {
                let bytes = decode_b64(&doc.value)
                    .map_err(|e| StateStoreError::SerializationError(e.to_string()))?;
                Ok(Some(bytes))
            }
            None => Ok(None),
        }
    }

    async fn set(&self, store_id: &str, key: &str, value: Vec<u8>) -> StateStoreResult<()> {
        let container = self.container_client().await?;
        let (pk_str, pk) = self.pk_parts(store_id);
        let doc = StateEntryDoc {
            id: kv_doc_id(key),
            pk: pk_str,
            doc_type: DOC_TYPE_KV.to_string(),
            key: key.to_string(),
            value: encode_b64(&value),
        };

        container
            .upsert_item(pk, &doc.id, &doc, None)
            .await
            .map_err(|e| StateStoreError::StorageError(e.to_string()))?;
        Ok(())
    }

    async fn delete(&self, store_id: &str, key: &str) -> StateStoreResult<bool> {
        let container = self.container_client().await?;
        let (_, pk) = self.pk_parts(store_id);
        delete_item_ignore_missing(&container, &pk, &kv_doc_id(key))
            .await
            .map_err(StateStoreError::StorageError)
    }

    async fn contains_key(&self, store_id: &str, key: &str) -> StateStoreResult<bool> {
        let container = self.container_client().await?;
        let (_, pk) = self.pk_parts(store_id);
        exists_item(&container, &pk, &kv_doc_id(key))
            .await
            .map_err(StateStoreError::StorageError)
    }

    async fn get_many(
        &self,
        store_id: &str,
        keys: &[&str],
    ) -> StateStoreResult<HashMap<String, Vec<u8>>> {
        if keys.is_empty() {
            return Ok(HashMap::new());
        }

        let container = self.container_client().await?;
        let (_, pk) = self.pk_parts(store_id);

        let mut seen = HashSet::with_capacity(keys.len());
        let ids: Vec<String> = keys
            .iter()
            .filter(|k| seen.insert(**k))
            .map(|k| kv_doc_id(k))
            .collect();

        let mut result = HashMap::with_capacity(ids.len());
        for chunk in ids.chunks(GET_MANY_CHUNK_SIZE) {
            let query =
                Query::from("SELECT * FROM c WHERE c.docType = @dt AND ARRAY_CONTAINS(@ids, c.id)")
                    .with_parameter("@dt", DOC_TYPE_KV)
                    .map_err(|e| StateStoreError::StorageError(e.to_string()))?
                    .with_parameter("@ids", chunk)
                    .map_err(|e| StateStoreError::StorageError(e.to_string()))?;

            let docs: Vec<StateEntryDoc> = query_partition(&container, &pk, query)
                .await
                .map_err(StateStoreError::StorageError)?;

            for doc in docs {
                let bytes = decode_b64(&doc.value)
                    .map_err(|e| StateStoreError::SerializationError(e.to_string()))?;
                result.insert(doc.key, bytes);
            }
        }

        Ok(result)
    }

    async fn set_many(&self, store_id: &str, entries: &[(&str, &[u8])]) -> StateStoreResult<()> {
        if entries.is_empty() {
            return Ok(());
        }

        let container = self.container_client().await?;
        let (pk_str, pk) = self.pk_parts(store_id);

        // Collapse duplicate keys (last write wins) so a TransactionalBatch never
        // contains two operations targeting the same document ID.
        let mut collapsed: HashMap<&str, &[u8]> = HashMap::with_capacity(entries.len());
        for &(k, v) in entries {
            collapsed.insert(k, v);
        }

        let mut ops = Vec::with_capacity(collapsed.len());
        for (key, value) in collapsed {
            let doc = StateEntryDoc {
                id: kv_doc_id(key),
                pk: pk_str.clone(),
                doc_type: DOC_TYPE_KV.to_string(),
                key: key.to_string(),
                value: encode_b64(value),
            };
            ops.push(BatchOp::upsert(&doc).map_err(StateStoreError::SerializationError)?);
        }

        execute_batch_ops(&container, &pk, ops, &pk_str)
            .await
            .map_err(StateStoreError::StorageError)
    }

    async fn delete_many(&self, store_id: &str, keys: &[&str]) -> StateStoreResult<usize> {
        if keys.is_empty() {
            return Ok(0);
        }

        let container = self.container_client().await?;
        let (pk_str, pk) = self.pk_parts(store_id);

        let mut seen = HashSet::with_capacity(keys.len());
        let ops: Vec<BatchOp> = keys
            .iter()
            .filter(|k| seen.insert(**k))
            .map(|k| BatchOp::delete(kv_doc_id(k)))
            .collect();

        execute_batch_ops_lenient_deletes(&container, &pk, ops, &pk_str)
            .await
            .map_err(StateStoreError::StorageError)
    }

    async fn clear_store(&self, store_id: &str) -> StateStoreResult<usize> {
        let container = self.container_client().await?;
        let (pk_str, pk) = self.pk_parts(store_id);

        let query = Query::from("SELECT c.id FROM c WHERE c.docType = @dt")
            .with_parameter("@dt", DOC_TYPE_KV)
            .map_err(|e| StateStoreError::StorageError(e.to_string()))?;

        let ids: Vec<IdOnly> = query_partition(&container, &pk, query)
            .await
            .map_err(StateStoreError::StorageError)?;
        if ids.is_empty() {
            return Ok(0);
        }

        let ops: Vec<BatchOp> = ids.into_iter().map(|row| BatchOp::delete(row.id)).collect();
        execute_batch_ops_lenient_deletes(&container, &pk, ops, &pk_str)
            .await
            .map_err(StateStoreError::StorageError)
    }

    async fn list_keys(&self, store_id: &str) -> StateStoreResult<Vec<String>> {
        let container = self.container_client().await?;
        let (_, pk) = self.pk_parts(store_id);

        let query = Query::from("SELECT VALUE c.key FROM c WHERE c.docType = @dt")
            .with_parameter("@dt", DOC_TYPE_KV)
            .map_err(|e| StateStoreError::StorageError(e.to_string()))?;

        query_partition(&container, &pk, query)
            .await
            .map_err(StateStoreError::StorageError)
    }

    async fn store_exists(&self, store_id: &str) -> StateStoreResult<bool> {
        let container = self.container_client().await?;
        let (_, pk) = self.pk_parts(store_id);

        let query = Query::from("SELECT TOP 1 VALUE 1 FROM c WHERE c.docType = @dt")
            .with_parameter("@dt", DOC_TYPE_KV)
            .map_err(|e| StateStoreError::StorageError(e.to_string()))?;

        let rows: Vec<i64> = query_partition(&container, &pk, query)
            .await
            .map_err(StateStoreError::StorageError)?;
        Ok(!rows.is_empty())
    }

    async fn key_count(&self, store_id: &str) -> StateStoreResult<usize> {
        let container = self.container_client().await?;
        let (_, pk) = self.pk_parts(store_id);

        let query = Query::from("SELECT VALUE COUNT(1) FROM c WHERE c.docType = @dt")
            .with_parameter("@dt", DOC_TYPE_KV)
            .map_err(|e| StateStoreError::StorageError(e.to_string()))?;

        let counts: Vec<u64> = query_partition(&container, &pk, query)
            .await
            .map_err(StateStoreError::StorageError)?;
        Ok(counts.first().copied().unwrap_or(0) as usize)
    }

    async fn sync(&self) -> StateStoreResult<()> {
        Ok(())
    }

    fn is_durable(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_builders_and_indexing_policy() {
        let p = CosmosDbStateStoreProvider::with_account_key(
            "https://acct.documents.azure.com:443/",
            "key==",
            "drasi",
            "state",
        )
        .with_partition_key_prefix("state:")
        .with_auto_create_resources(true)
        .with_region("East US");

        assert_eq!(p.database(), "drasi");
        assert_eq!(p.container(), "state");
        assert_eq!(p.partition_key_prefix(), Some("state:"));
        assert!(p.is_durable());

        let policy = default_indexing_policy();
        assert!(policy.automatic);
        assert!(policy.excluded_paths.iter().any(|p| p.path == "/value/?"));
    }

    #[test]
    fn kv_doc_id_handles_special_chars_and_long_keys() {
        let key = format!("a/b\\c?d#e/{}", "x".repeat(500));
        let id = kv_doc_id(&key);
        assert!(id.starts_with("kv:"));
        assert!(id.len() < 64);
        assert!(!id.contains('/'));
        assert!(!id.contains('\\'));
        assert!(!id.contains('?'));
        assert!(!id.contains('#'));
    }
}
