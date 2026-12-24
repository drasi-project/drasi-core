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

//! Cosmos DB implementation of [`LiveResultsWriter`].
//!
//! Each live result row is stored as a document in partition `pk = query_id`:
//! - `id = "lr:{row_signature}"`, `docType = "live_result"`, `rowSignature = "{u64}"`, `data = base64`

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use azure_data_cosmos::clients::ContainerClient;
use azure_data_cosmos::Query;
use drasi_core::interface::{IndexError, LiveResultsWriter, RowMutation};

use crate::document::{decode_b64, doc_type, encode_b64, CosmosDoc, DocBody};
use crate::keys::live_result_doc_id;
use crate::session_state::{CommitOp, CosmosSessionState, DeletePersistence};

/// Cosmos DB-backed live results writer.
pub struct CosmosLiveResultsWriter {
    query_id: String,
    session_state: Arc<CosmosSessionState>,
    require_session_on_mutate: bool,
}

impl CosmosLiveResultsWriter {
    /// Create a standalone live results writer that commits directly to Cosmos DB.
    pub fn new(query_id: &str, container: ContainerClient) -> Self {
        Self {
            query_id: query_id.to_string(),
            session_state: Arc::new(CosmosSessionState::new(query_id, container)),
            require_session_on_mutate: false,
        }
    }

    /// Attach shared session state so `apply_mutations` stages into the active
    /// session transaction instead of writing directly to Cosmos DB.
    pub fn with_session_state(mut self, session_state: Arc<CosmosSessionState>) -> Self {
        self.session_state = session_state;
        self.require_session_on_mutate = true;
        self
    }
}

#[async_trait]
impl LiveResultsWriter for CosmosLiveResultsWriter {
    async fn apply_mutations(
        &self,
        _query_id: &str,
        mutations: &[RowMutation<'_>],
    ) -> Result<(), IndexError> {
        if mutations.is_empty() {
            return Ok(());
        }

        if self.require_session_on_mutate {
            self.session_state.with_active_buffer_required(|buf| {
                for m in mutations {
                    let doc_id = live_result_doc_id(m.row_signature);
                    match m.data {
                        Some(data) => {
                            let doc = CosmosDoc::new(
                                doc_id,
                                &self.query_id,
                                DocBody::LiveResult {
                                    row_signature: m.row_signature.to_string(),
                                    data: encode_b64(data),
                                },
                            );
                            buf.upsert(doc);
                        }
                        None => {
                            buf.delete(doc_id, DeletePersistence::CheckBeforeCommit);
                        }
                    }
                }
            })?;
            return Ok(());
        }

        // Collapse multiple mutations to the same row_signature so a batch never
        // contains duplicate operations targeting the same item ID.
        let mut collapsed: HashMap<u64, Option<&[u8]>> = HashMap::with_capacity(mutations.len());
        for m in mutations {
            collapsed.insert(m.row_signature, m.data);
        }

        let mut ops = Vec::with_capacity(collapsed.len());
        let mut cache_updates: Vec<(String, Option<CosmosDoc>)> =
            Vec::with_capacity(collapsed.len());
        for (sig, data) in collapsed {
            let doc_id = live_result_doc_id(sig);
            match data {
                Some(bytes) => {
                    let doc = CosmosDoc::new(
                        doc_id.clone(),
                        &self.query_id,
                        DocBody::LiveResult {
                            row_signature: sig.to_string(),
                            data: encode_b64(bytes),
                        },
                    );
                    ops.push(CommitOp::upsert(doc.clone())?);
                    cache_updates.push((doc_id, Some(doc)));
                }
                None => {
                    // Only include delete_item if the row exists in Cosmos DB,
                    // preventing 404 from aborting the TransactionalBatch.
                    if self.session_state.exists_committed(&doc_id).await? {
                        ops.push(CommitOp::delete(doc_id.clone()));
                        cache_updates.push((doc_id, None));
                    }
                }
            }
        }

        self.session_state.execute_commit_ops(ops).await?;
        self.session_state
            .apply_committed_cache_updates(cache_updates, None)?;
        Ok(())
    }

    async fn read_snapshot(&self, _query_id: &str) -> Result<Vec<(u64, Vec<u8>)>, IndexError> {
        let docs: Vec<CosmosDoc> = match self
            .session_state
            .try_filter_complete_committed(|doc| matches!(doc.body, DocBody::LiveResult { .. }))
            .await?
        {
            Some(docs) => docs,
            None => {
                let query = Query::from("SELECT * FROM c WHERE c.docType = @dt")
                    .with_parameter("@dt", doc_type::LIVE_RESULT)
                    .map_err(IndexError::other)?;
                self.session_state.query_committed(query).await?
            }
        };
        let mut entries = Vec::with_capacity(docs.len());
        for doc in docs {
            if let DocBody::LiveResult {
                row_signature,
                data,
            } = doc.body
            {
                let sig = row_signature.parse::<u64>().map_err(|e| {
                    IndexError::other(std::io::Error::other(format!(
                        "Invalid row_signature in live results: {e}"
                    )))
                })?;
                let bytes = decode_b64(&data)?;
                entries.push((sig, bytes));
            }
        }
        Ok(entries)
    }

    async fn clear(&self, _query_id: &str) -> Result<(), IndexError> {
        self.session_state
            .clear_doc_types(&[doc_type::LIVE_RESULT])
            .await
    }

    async fn row_count(&self, _query_id: &str) -> Result<usize, IndexError> {
        if let Some(docs) = self
            .session_state
            .try_filter_complete_committed(|doc| matches!(doc.body, DocBody::LiveResult { .. }))
            .await?
        {
            return Ok(docs.len());
        }

        let query = Query::from("SELECT VALUE COUNT(1) FROM c WHERE c.docType = @dt")
            .with_parameter("@dt", doc_type::LIVE_RESULT)
            .map_err(IndexError::other)?;

        let counts: Vec<u64> = self.session_state.query_committed(query).await?;
        Ok(counts.first().copied().unwrap_or(0) as usize)
    }
}
