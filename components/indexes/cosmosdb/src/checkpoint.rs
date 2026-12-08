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

//! Cosmos DB implementation of [`CheckpointStore`].
//!
//! All per-query checkpoints and metadata (`checkpoints`, `config_hash`,
//! `checkpoint_result_seq`, `output_gen`, plus `result_seq`/`source_change_id`
//! shared with [`CosmosResultIndex`]) are consolidated into a single document
//! (`id = "meta:query"`, `docType = "query_meta"`) in the query partition.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use drasi_core::interface::{CheckpointStore, IndexError, SourceCheckpoint};

use crate::document::{decode_b64, encode_b64, CosmosDoc, DocBody, StoredCheckpointEntry};
use crate::keys::query_meta_doc_id;
use crate::session_state::CosmosSessionState;

#[derive(Default)]
pub(crate) struct QueryMetaFields {
    pub checkpoints: BTreeMap<String, StoredCheckpointEntry>,
    pub config_hash: Option<String>,
    pub checkpoint_result_seq: Option<String>,
    pub output_gen: Option<String>,
    pub result_seq: Option<String>,
    pub source_change_id: Option<String>,
}

impl QueryMetaFields {
    pub(crate) fn from_doc(doc: Option<CosmosDoc>) -> Result<Self, IndexError> {
        match doc {
            None => Ok(Self::default()),
            Some(CosmosDoc {
                body:
                    DocBody::QueryMeta {
                        checkpoints,
                        config_hash,
                        checkpoint_result_seq,
                        output_gen,
                        result_seq,
                        source_change_id,
                    },
                ..
            }) => Ok(Self {
                checkpoints,
                config_hash,
                checkpoint_result_seq,
                output_gen,
                result_seq,
                source_change_id,
            }),
            Some(_) => Err(IndexError::CorruptedData),
        }
    }

    pub(crate) fn into_doc(self, pk: &str) -> CosmosDoc {
        CosmosDoc::new(
            query_meta_doc_id(),
            pk,
            DocBody::QueryMeta {
                checkpoints: self.checkpoints,
                config_hash: self.config_hash,
                checkpoint_result_seq: self.checkpoint_result_seq,
                output_gen: self.output_gen,
                result_seq: self.result_seq,
                source_change_id: self.source_change_id,
            },
        )
    }
}

pub struct CosmosCheckpointStore {
    query_id: Arc<str>,
    session_state: Arc<CosmosSessionState>,
}

impl CosmosCheckpointStore {
    pub fn new(query_id: &str, session_state: Arc<CosmosSessionState>) -> Self {
        Self {
            query_id: Arc::from(query_id),
            session_state,
        }
    }

    async fn read_meta(&self) -> Result<QueryMetaFields, IndexError> {
        let doc = self
            .session_state
            .read_maybe_buffered(query_meta_doc_id())
            .await?;
        QueryMetaFields::from_doc(doc)
    }

    async fn mutate_meta_committed(
        &self,
        f: impl Fn(&mut QueryMetaFields),
    ) -> Result<(), IndexError> {
        // Read strictly committed state so uncommitted session writes in WriteBuffer
        // are NEVER leaked to Cosmos DB (preserving rollback semantics).
        let committed_doc = self
            .session_state
            .read_committed(query_meta_doc_id())
            .await?;
        let mut meta = QueryMetaFields::from_doc(committed_doc)?;
        f(&mut meta);
        let doc = meta.into_doc(self.query_id.as_ref());
        self.session_state.upsert_committed(&doc).await?;

        // If an active session already buffered `meta:query`, apply the same standalone
        // field mutation there too so committing the session cannot clobber this write.
        let pk = self.query_id.as_ref();
        self.session_state
            .mutate_buffered_upsert_if_present(query_meta_doc_id(), |buf_doc| {
                let mut buffered = QueryMetaFields::from_doc(Some(buf_doc.clone()))?;
                f(&mut buffered);
                *buf_doc = buffered.into_doc(pk);
                Ok(())
            })?;
        Ok(())
    }

    async fn mutate_meta_staged(
        &self,
        f: impl FnOnce(&mut QueryMetaFields),
    ) -> Result<(), IndexError> {
        let doc = self
            .session_state
            .read_with_buffer(query_meta_doc_id())
            .await?;
        let mut meta = QueryMetaFields::from_doc(doc)?;
        f(&mut meta);
        let updated = meta.into_doc(self.query_id.as_ref());
        self.session_state.with_active_buffer_required(|buf| {
            buf.upsert(updated);
        })
    }

    fn decode_entry(entry: &StoredCheckpointEntry) -> Result<SourceCheckpoint, IndexError> {
        let seq = entry.sequence.parse::<u64>().map_err(IndexError::other)?;
        let pos = match &entry.source_position {
            Some(b64) => Some(Bytes::from(decode_b64(b64)?)),
            None => None,
        };
        Ok(SourceCheckpoint::new(seq, pos))
    }

    fn parse_opt_u64(val: &Option<String>) -> Result<Option<u64>, IndexError> {
        match val {
            Some(s) => Ok(Some(s.parse::<u64>().map_err(IndexError::other)?)),
            None => Ok(None),
        }
    }
}

#[async_trait]
impl CheckpointStore for CosmosCheckpointStore {
    fn is_persistent(&self) -> bool {
        true
    }

    async fn stage_checkpoint(
        &self,
        source_id: &str,
        sequence: u64,
        source_position: Option<&Bytes>,
    ) -> Result<(), IndexError> {
        let entry = StoredCheckpointEntry {
            sequence: sequence.to_string(),
            source_position: source_position.map(|b| encode_b64(b.as_ref())),
        };
        let src = source_id.to_string();
        self.mutate_meta_staged(|meta| {
            meta.checkpoints.insert(src, entry);
        })
        .await
    }

    async fn read_checkpoint(
        &self,
        source_id: &str,
    ) -> Result<Option<SourceCheckpoint>, IndexError> {
        let meta = self.read_meta().await?;
        match meta.checkpoints.get(source_id) {
            Some(entry) => Ok(Some(Self::decode_entry(entry)?)),
            None => Ok(None),
        }
    }

    async fn read_all_checkpoints(&self) -> Result<HashMap<String, SourceCheckpoint>, IndexError> {
        let meta = self.read_meta().await?;
        let mut map = HashMap::with_capacity(meta.checkpoints.len());
        for (source_id, entry) in &meta.checkpoints {
            map.insert(source_id.clone(), Self::decode_entry(entry)?);
        }
        Ok(map)
    }

    async fn clear_checkpoints(&self) -> Result<(), IndexError> {
        self.mutate_meta_committed(|meta| {
            meta.checkpoints.clear();
            meta.config_hash = None;
        })
        .await
    }

    async fn write_config_hash(&self, hash: u64) -> Result<(), IndexError> {
        self.mutate_meta_committed(|meta| {
            meta.config_hash = Some(hash.to_string());
        })
        .await
    }

    async fn read_config_hash(&self) -> Result<Option<u64>, IndexError> {
        let meta = self.read_meta().await?;
        Self::parse_opt_u64(&meta.config_hash)
    }

    async fn stage_result_sequence(
        &self,
        _query_id: &str,
        sequence: u64,
    ) -> Result<(), IndexError> {
        self.mutate_meta_staged(|meta| {
            meta.checkpoint_result_seq = Some(sequence.to_string());
        })
        .await
    }

    async fn write_result_sequence(
        &self,
        _query_id: &str,
        sequence: u64,
    ) -> Result<(), IndexError> {
        self.mutate_meta_committed(|meta| {
            meta.checkpoint_result_seq = Some(sequence.to_string());
        })
        .await
    }

    async fn read_result_sequence(&self, _query_id: &str) -> Result<Option<u64>, IndexError> {
        let meta = self.read_meta().await?;
        Self::parse_opt_u64(&meta.checkpoint_result_seq)
    }

    async fn write_output_generation(
        &self,
        _query_id: &str,
        generation: u64,
    ) -> Result<(), IndexError> {
        self.mutate_meta_committed(|meta| {
            meta.output_gen = Some(generation.to_string());
        })
        .await
    }

    async fn read_output_generation(&self, _query_id: &str) -> Result<Option<u64>, IndexError> {
        let meta = self.read_meta().await?;
        Self::parse_opt_u64(&meta.output_gen)
    }
}
