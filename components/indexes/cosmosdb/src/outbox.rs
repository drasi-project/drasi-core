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
use serde::Deserialize;

use crate::document::{decode_b64, doc_type, encode_b64, CosmosDoc, DocBody};
use crate::keys::{outbox_doc_id, u64_sort_key};
use crate::session_state::{CommitOp, CosmosSessionState, DeletePersistence};

#[derive(Debug, Deserialize)]
struct OutboxSeqProjection {
    id: String,
    sequence: String,
}

#[derive(Debug, Deserialize)]
struct OutboxLatestProjection {
    sequence: String,
}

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

    fn parse_sequence(sequence: &str) -> Result<u64, IndexError> {
        sequence.parse::<u64>().map_err(|e| {
            IndexError::other(std::io::Error::other(format!(
                "Invalid sequence in outbox: {e}"
            )))
        })
    }

    async fn overlay_projected_sequences(
        &self,
        committed: Vec<OutboxSeqProjection>,
        include_seq: impl Fn(u64) -> bool,
    ) -> Result<Vec<u64>, IndexError> {
        let mut committed_pairs = Vec::with_capacity(committed.len());
        for row in committed {
            let seq = Self::parse_sequence(&row.sequence)?;
            committed_pairs.push((row.id, seq));
        }

        let merged: Vec<u64> = {
            let guard = self.session_state.lock()?;
            match guard.as_ref() {
                Some(buf) => buf.overlay_projected(committed_pairs, |doc| match &doc.body {
                    DocBody::Outbox { sequence, .. } => {
                        let seq = sequence.parse::<u64>().ok()?;
                        include_seq(seq).then_some(seq)
                    }
                    _ => None,
                }),
                None => committed_pairs.into_iter().map(|(_, seq)| seq).collect(),
            }
        };

        let seqs: BTreeSet<u64> = merged.into_iter().collect();
        Ok(seqs.into_iter().collect())
    }

    /// Query only committed outbox entries strictly below `retain_from` using a
    /// lightweight ID/sequence projection (never downloading retained payloads),
    /// then merge with any matching buffered mutations.
    ///
    /// When the committed cache already guarantees no committed entry exists below
    /// `retain_from`, skips the Cosmos DB query completely and inspects only the
    /// active session buffer.
    async fn expired_sequences_before(&self, retain_from: u64) -> Result<Vec<u64>, IndexError> {
        if let Some(docs) = self
            .session_state
            .try_filter_complete_committed(|doc| match &doc.body {
                DocBody::Outbox { sequence, .. } => {
                    sequence.parse::<u64>().is_ok_and(|s| s < retain_from)
                }
                _ => false,
            })
            .await?
        {
            let projected = docs
                .into_iter()
                .filter_map(|doc| match doc.body {
                    DocBody::Outbox { sequence, .. } => Some(OutboxSeqProjection {
                        id: doc.id,
                        sequence,
                    }),
                    _ => None,
                })
                .collect();
            return self
                .overlay_projected_sequences(projected, |seq| seq < retain_from)
                .await;
        }

        let skip_committed_query = self
            .session_state
            .outbox_floor()?
            .is_some_and(|floor| retain_from <= floor);

        let committed: Vec<OutboxSeqProjection> = if skip_committed_query {
            Vec::new()
        } else {
            let retain_key = u64_sort_key(retain_from);
            let query = Query::from(
                "SELECT c.id, c.sequence FROM c WHERE c.docType = @dt AND c.seqKey < @retain",
            )
            .with_parameter("@dt", doc_type::OUTBOX)
            .map_err(IndexError::other)?
            .with_parameter("@retain", &retain_key)
            .map_err(IndexError::other)?;
            self.session_state.query_committed(query).await?
        };

        self.overlay_projected_sequences(committed, |seq| seq < retain_from)
            .await
    }

    /// Query all committed outbox sequences using a lightweight ID/sequence projection
    /// (for count-based `trim_to_capacity`), then merge with buffered mutations.
    async fn all_effective_sequences(&self) -> Result<Vec<u64>, IndexError> {
        if let Some(docs) = self
            .session_state
            .try_filter_complete_committed(|doc| matches!(doc.body, DocBody::Outbox { .. }))
            .await?
        {
            let projected = docs
                .into_iter()
                .filter_map(|doc| match doc.body {
                    DocBody::Outbox { sequence, .. } => Some(OutboxSeqProjection {
                        id: doc.id,
                        sequence,
                    }),
                    _ => None,
                })
                .collect();
            return self.overlay_projected_sequences(projected, |_| true).await;
        }

        let query = Query::from("SELECT c.id, c.sequence FROM c WHERE c.docType = @dt")
            .with_parameter("@dt", doc_type::OUTBOX)
            .map_err(IndexError::other)?;

        let committed: Vec<OutboxSeqProjection> = self.session_state.query_committed(query).await?;
        self.overlay_projected_sequences(committed, |_| true).await
    }

    async fn remove_sequences(
        &self,
        sequences: &[u64],
        advance_floor: Option<u64>,
    ) -> Result<(), IndexError> {
        if self
            .session_state
            .with_active_buffer(|buf| {
                for &seq in sequences {
                    buf.delete(outbox_doc_id(seq), DeletePersistence::CheckBeforeCommit);
                }
                if let Some(floor) = advance_floor {
                    buf.record_outbox_floor(floor);
                }
            })?
            .is_some()
        {
            return Ok(());
        }

        if !sequences.is_empty() {
            let ops: Vec<CommitOp> = sequences
                .iter()
                .map(|&seq| CommitOp::delete(outbox_doc_id(seq)))
                .collect();
            if let Err(err) = self
                .session_state
                .execute_commit_ops_lenient_deletes(ops)
                .await
            {
                let _ = self.session_state.clear_cache();
                return Err(err);
            }
        }

        let cache_updates: Vec<(String, Option<CosmosDoc>)> = sequences
            .iter()
            .map(|&seq| (outbox_doc_id(seq), None))
            .collect();
        self.session_state
            .apply_committed_cache_updates(cache_updates, advance_floor)?;
        Ok(())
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
        let docs: Vec<CosmosDoc> = match self
            .session_state
            .try_filter_complete_committed(|doc| match &doc.body {
                DocBody::Outbox { sequence, .. } => {
                    sequence.parse::<u64>().is_ok_and(|s| s > after_sequence)
                }
                _ => false,
            })
            .await?
        {
            Some(docs) => docs,
            None => {
                let after_key = u64_sort_key(after_sequence);
                let query = Query::from(
                    "SELECT * FROM c WHERE c.docType = @dt AND c.seqKey > @after ORDER BY c.seqKey ASC",
                )
                .with_parameter("@dt", doc_type::OUTBOX)
                .map_err(IndexError::other)?
                .with_parameter("@after", &after_key)
                .map_err(IndexError::other)?;
                self.session_state.query_committed(query).await?
            }
        };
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
        if let Some(docs) = self
            .session_state
            .try_filter_complete_committed(|doc| matches!(doc.body, DocBody::Outbox { .. }))
            .await?
        {
            let mut max_seq: Option<u64> = None;
            for doc in docs {
                if let DocBody::Outbox { sequence, .. } = doc.body {
                    let seq = Self::parse_sequence(&sequence)?;
                    max_seq = Some(max_seq.map_or(seq, |m| m.max(seq)));
                }
            }
            return Ok(max_seq);
        }

        let query = Query::from(
            "SELECT TOP 1 c.sequence FROM c WHERE c.docType = @dt ORDER BY c.seqKey DESC",
        )
        .with_parameter("@dt", doc_type::OUTBOX)
        .map_err(IndexError::other)?;

        let rows: Vec<OutboxLatestProjection> = self.session_state.query_committed(query).await?;
        match rows.into_iter().next() {
            Some(row) => Ok(Some(Self::parse_sequence(&row.sequence)?)),
            None => Ok(None),
        }
    }

    async fn clear(&self, _query_id: &str) -> Result<(), IndexError> {
        self.session_state
            .clear_doc_types(&[doc_type::OUTBOX])
            .await
    }

    async fn trim_before(&self, _query_id: &str, retain_from: u64) -> Result<usize, IndexError> {
        let sequences_to_remove = self.expired_sequences_before(retain_from).await?;
        let removed = sequences_to_remove.len();
        self.remove_sequences(&sequences_to_remove, Some(retain_from))
            .await?;
        Ok(removed)
    }

    async fn trim_to_capacity(
        &self,
        _query_id: &str,
        capacity: usize,
    ) -> Result<usize, IndexError> {
        let effective = self.all_effective_sequences().await?;
        if effective.len() <= capacity {
            return Ok(0);
        }
        let to_remove = effective.len() - capacity;
        let sequences_to_remove: Vec<u64> = effective.into_iter().take(to_remove).collect();
        self.remove_sequences(&sequences_to_remove, None).await?;
        Ok(to_remove)
    }
}
