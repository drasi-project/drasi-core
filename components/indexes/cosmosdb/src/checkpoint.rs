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
//! All checkpoint documents share partition `pk = query_id`:
//! - `cp:src:{hash128(source_id)}` (`docType = "checkpoint"`) — per-source sequence & opaque position
//! - `cp:config_hash`              (`docType = "checkpoint_meta"`) — query config hash
//! - `cp:result_seq`               (`docType = "checkpoint_meta"`) — last persisted result sequence
//! - `cp:output_gen`               (`docType = "checkpoint_meta"`) — query output generation

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use azure_data_cosmos::Query;
use bytes::Bytes;
use drasi_core::interface::{CheckpointStore, IndexError, SourceCheckpoint};

use crate::document::{decode_b64, doc_type, encode_b64, CosmosDoc, DocBody};
use crate::keys::{
    checkpoint_config_hash_doc_id, checkpoint_doc_id, checkpoint_output_gen_doc_id,
    checkpoint_result_seq_doc_id,
};
use crate::session_state::CosmosSessionState;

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

    async fn read_meta_u64(&self, doc_id: &str) -> Result<Option<u64>, IndexError> {
        let Some(doc) = self.session_state.read_maybe_buffered(doc_id).await? else {
            return Ok(None);
        };
        match doc.body {
            DocBody::CheckpointMeta { value } => {
                let parsed = value.parse::<u64>().map_err(IndexError::other)?;
                Ok(Some(parsed))
            }
            _ => Err(IndexError::CorruptedData),
        }
    }

    async fn write_meta_u64(&self, doc_id: &str, value: u64) -> Result<(), IndexError> {
        let doc = CosmosDoc::new(
            doc_id,
            self.query_id.as_ref(),
            DocBody::CheckpointMeta {
                value: value.to_string(),
            },
        );
        self.session_state.upsert_committed(&doc).await
    }

    fn decode_checkpoint(doc: CosmosDoc) -> Result<(String, SourceCheckpoint), IndexError> {
        match doc.body {
            DocBody::Checkpoint {
                source_id,
                sequence,
                source_position,
            } => {
                let seq = sequence.parse::<u64>().map_err(IndexError::other)?;
                let pos = match source_position {
                    Some(b64) => Some(Bytes::from(decode_b64(&b64)?)),
                    None => None,
                };
                Ok((source_id, SourceCheckpoint::new(seq, pos)))
            }
            _ => Err(IndexError::CorruptedData),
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
        let doc = CosmosDoc::new(
            checkpoint_doc_id(source_id),
            self.query_id.as_ref(),
            DocBody::Checkpoint {
                source_id: source_id.to_string(),
                sequence: sequence.to_string(),
                source_position: source_position.map(|b| encode_b64(b.as_ref())),
            },
        );

        self.session_state.with_active_buffer_required(|buf| {
            buf.upsert(doc);
        })?;
        Ok(())
    }

    async fn read_checkpoint(
        &self,
        source_id: &str,
    ) -> Result<Option<SourceCheckpoint>, IndexError> {
        let doc_id = checkpoint_doc_id(source_id);
        match self.session_state.read_maybe_buffered(&doc_id).await? {
            Some(doc) => {
                let (_, cp) = Self::decode_checkpoint(doc)?;
                Ok(Some(cp))
            }
            None => Ok(None),
        }
    }

    async fn read_all_checkpoints(&self) -> Result<HashMap<String, SourceCheckpoint>, IndexError> {
        let query = Query::from("SELECT * FROM c WHERE c.docType = @dt")
            .with_parameter("@dt", doc_type::CHECKPOINT)
            .map_err(IndexError::other)?;

        let docs = self
            .session_state
            .query_docs_maybe_buffered(query, |doc| matches!(doc.body, DocBody::Checkpoint { .. }))
            .await?;

        let mut map = HashMap::with_capacity(docs.len());
        for doc in docs {
            let (source_id, cp) = Self::decode_checkpoint(doc)?;
            map.insert(source_id, cp);
        }
        Ok(map)
    }

    async fn clear_checkpoints(&self) -> Result<(), IndexError> {
        self.session_state
            .clear_doc_types(&[doc_type::CHECKPOINT])
            .await?;
        self.session_state
            .delete_committed_ignore_missing(checkpoint_config_hash_doc_id())
            .await?;
        Ok(())
    }

    async fn write_config_hash(&self, hash: u64) -> Result<(), IndexError> {
        self.write_meta_u64(checkpoint_config_hash_doc_id(), hash)
            .await
    }

    async fn read_config_hash(&self) -> Result<Option<u64>, IndexError> {
        self.read_meta_u64(checkpoint_config_hash_doc_id()).await
    }

    async fn stage_result_sequence(
        &self,
        _query_id: &str,
        sequence: u64,
    ) -> Result<(), IndexError> {
        let doc = CosmosDoc::new(
            checkpoint_result_seq_doc_id(),
            self.query_id.as_ref(),
            DocBody::CheckpointMeta {
                value: sequence.to_string(),
            },
        );
        self.session_state.with_active_buffer_required(|buf| {
            buf.upsert(doc);
        })?;
        Ok(())
    }

    async fn write_result_sequence(
        &self,
        _query_id: &str,
        sequence: u64,
    ) -> Result<(), IndexError> {
        self.write_meta_u64(checkpoint_result_seq_doc_id(), sequence)
            .await
    }

    async fn read_result_sequence(&self, _query_id: &str) -> Result<Option<u64>, IndexError> {
        self.read_meta_u64(checkpoint_result_seq_doc_id()).await
    }

    async fn write_output_generation(
        &self,
        _query_id: &str,
        generation: u64,
    ) -> Result<(), IndexError> {
        self.write_meta_u64(checkpoint_output_gen_doc_id(), generation)
            .await
    }

    async fn read_output_generation(&self, _query_id: &str) -> Result<Option<u64>, IndexError> {
        self.read_meta_u64(checkpoint_output_gen_doc_id()).await
    }
}
