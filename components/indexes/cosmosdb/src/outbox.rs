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

//! Cosmos DB implementation of [`OutboxWriter`].
//!
//! Each outbox entry is stored as a document in partition `pk = query_id`:
//! - `id = "ob:{sequence:020}"`, `docType = "outbox"`, `seqKey = "{sequence:020}"`, `data = base64`

use std::collections::BTreeSet;
use std::sync::Arc;

use async_trait::async_trait;
use azure_data_cosmos::clients::ContainerClient;
use azure_data_cosmos::Query;
use drasi_core::interface::{IndexError, OutboxWriter};

use crate::document::{decode_b64, doc_type, encode_b64, CosmosDoc, DocBody};
use crate::keys::{outbox_doc_id, u64_sort_key};
use crate::session_state::{CommitOp, CosmosSessionState, DeletePersistence};

/// Cosmos DB-backed outbox writer.
pub struct CosmosOutboxWriter {
    query_id: String,
    session_state: Arc<CosmosSessionState>,
    require_session_on_append: bool,
}

impl CosmosOutboxWriter {
    /// Create a standalone outbox writer that commits directly to Cosmos DB.
    pub fn new(query_id: &str, container: ContainerClient) -> Self {
        Self {
            query_id: query_id.to_string(),
            session_state: Arc::new(CosmosSessionState::new(query_id, container)),
            require_session_on_append: false,
        }
    }

    /// Attach shared session state so `append` stages into the active session
    /// transaction instead of committing directly to Cosmos DB.
    pub fn with_session_state(mut self, session_state: Arc<CosmosSessionState>) -> Self {
        self.session_state = session_state;
        self.require_session_on_append = true;
        self
    }

    async fn effective_sequences(&self) -> Result<Vec<u64>, IndexError> {
        let query = Query::from("SELECT * FROM c WHERE c.docType = @dt")
            .with_parameter("@dt", doc_type::OUTBOX)
            .map_err(IndexError::other)?;

        let docs = self
            .session_state
            .query_docs_maybe_buffered(query, |doc| matches!(doc.body, DocBody::Outbox { .. }))
            .await?;

        let mut seqs = BTreeSet::new();
        for doc in docs {
            if let DocBody::Outbox { sequence, .. } = doc.body {
                let seq = sequence.parse::<u64>().map_err(|e| {
                    IndexError::other(std::io::Error::other(format!(
                        "Invalid sequence in outbox: {e}"
                    )))
                })?;
                seqs.insert(seq);
            }
        }
        Ok(seqs.into_iter().collect())
    }

    async fn remove_sequences(&self, sequences: &[u64]) -> Result<(), IndexError> {
        if sequences.is_empty() {
            return Ok(());
        }

        if self
            .session_state
            .with_active_buffer(|buf| {
                for &seq in sequences {
                    buf.delete(outbox_doc_id(seq), DeletePersistence::CheckBeforeCommit);
                }
            })?
            .is_some()
        {
            return Ok(());
        }

        let ops: Vec<CommitOp> = sequences
            .iter()
            .map(|&seq| CommitOp::delete(outbox_doc_id(seq)))
            .collect();
        self.session_state
            .execute_commit_ops_lenient_deletes(ops)
            .await
    }
}

#[async_trait]
impl OutboxWriter for CosmosOutboxWriter {
    async fn append(&self, _query_id: &str, sequence: u64, data: &[u8]) -> Result<(), IndexError> {
        let doc = CosmosDoc::new(
            outbox_doc_id(sequence),
            &self.query_id,
            DocBody::Outbox {
                sequence: sequence.to_string(),
                seq_key: u64_sort_key(sequence),
                data: encode_b64(data),
            },
        );

        if self.require_session_on_append {
            self.session_state.with_active_buffer_required(|buf| {
                buf.upsert(doc);
            })?;
            return Ok(());
        }

        self.session_state.upsert_committed(&doc).await
    }

    async fn read_from(
        &self,
        _query_id: &str,
        after_sequence: u64,
    ) -> Result<Vec<(u64, Vec<u8>)>, IndexError> {
        let after_key = u64_sort_key(after_sequence);
        let query = Query::from(
            "SELECT * FROM c WHERE c.docType = @dt AND c.seqKey > @after ORDER BY c.seqKey ASC",
        )
        .with_parameter("@dt", doc_type::OUTBOX)
        .map_err(IndexError::other)?
        .with_parameter("@after", &after_key)
        .map_err(IndexError::other)?;

        let docs: Vec<CosmosDoc> = self.session_state.query_committed(query).await?;
        let mut entries = Vec::with_capacity(docs.len());
        for doc in docs {
            if let DocBody::Outbox { sequence, data, .. } = doc.body {
                let seq = sequence.parse::<u64>().map_err(|e| {
                    IndexError::other(std::io::Error::other(format!(
                        "Invalid sequence in outbox: {e}"
                    )))
                })?;
                let bytes = decode_b64(&data)?;
                entries.push((seq, bytes));
            }
        }
        entries.sort_by_key(|(seq, _)| *seq);
        Ok(entries)
    }

    async fn read_latest_sequence(&self, _query_id: &str) -> Result<Option<u64>, IndexError> {
        let query =
            Query::from("SELECT TOP 1 * FROM c WHERE c.docType = @dt ORDER BY c.seqKey DESC")
                .with_parameter("@dt", doc_type::OUTBOX)
                .map_err(IndexError::other)?;

        let docs: Vec<CosmosDoc> = self.session_state.query_committed(query).await?;
        match docs.into_iter().next() {
            Some(CosmosDoc {
                body: DocBody::Outbox { sequence, .. },
                ..
            }) => {
                let seq = sequence.parse::<u64>().map_err(|e| {
                    IndexError::other(std::io::Error::other(format!(
                        "Invalid sequence in outbox: {e}"
                    )))
                })?;
                Ok(Some(seq))
            }
            Some(_) => Err(IndexError::CorruptedData),
            None => Ok(None),
        }
    }

    async fn clear(&self, _query_id: &str) -> Result<(), IndexError> {
        self.session_state
            .clear_doc_types(&[doc_type::OUTBOX])
            .await
    }

    async fn trim_before(&self, _query_id: &str, retain_from: u64) -> Result<usize, IndexError> {
        let sequences_to_remove: Vec<u64> = self
            .effective_sequences()
            .await?
            .into_iter()
            .filter(|seq| *seq < retain_from)
            .collect();
        let removed = sequences_to_remove.len();
        self.remove_sequences(&sequences_to_remove).await?;
        Ok(removed)
    }

    async fn trim_to_capacity(
        &self,
        _query_id: &str,
        capacity: usize,
    ) -> Result<usize, IndexError> {
        let effective = self.effective_sequences().await?;
        if effective.len() <= capacity {
            return Ok(0);
        }
        let to_remove = effective.len() - capacity;
        let sequences_to_remove: Vec<u64> = effective.into_iter().take(to_remove).collect();
        self.remove_sequences(&sequences_to_remove).await?;
        Ok(to_remove)
    }
}
