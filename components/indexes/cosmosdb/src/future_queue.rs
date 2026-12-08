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

//! Cosmos DB implementation of [`FutureQueue`].
//!
//! Each queued future element is stored as a single document in partition
//! `pk = query_id` with `docType = "future"` and `dueTimeKey` (20-digit
//! zero-padded `u64`) for ordered lookup.

use std::sync::Arc;

use async_trait::async_trait;
use azure_data_cosmos::Query;
use drasi_core::{
    interface::{FutureElementRef, FutureQueue, IndexError, PushType},
    models::{ElementReference, ElementTimestamp},
};
use prost::Message;

use crate::document::{decode_b64, doc_type, encode_b64, CosmosDoc, DocBody};
use crate::keys::{future_doc_id, hash_bytes_128, u64_sort_key};
use crate::session_state::{BufferedOp, CosmosSessionState, DeletePersistence};
use crate::storage_models::{StoredFutureElementRef, StoredFutureElementRefWithContext};

pub struct CosmosFutureQueue {
    query_id: Arc<str>,
    session_state: Arc<CosmosSessionState>,
}

impl CosmosFutureQueue {
    pub fn new(query_id: &str, session_state: Arc<CosmosSessionState>) -> Self {
        Self {
            query_id: Arc::from(query_id),
            session_state,
        }
    }

    async fn find_group_docs(
        &self,
        position_in_query: usize,
        group_signature: u64,
    ) -> Result<Vec<CosmosDoc>, IndexError> {
        let pos_u64 = position_in_query as u64;
        let sig_str = group_signature.to_string();

        let query = Query::from(
            "SELECT * FROM c WHERE c.docType = @dt AND c.positionInQuery = @pos AND c.groupSignature = @sig",
        )
        .with_parameter("@dt", doc_type::FUTURE)
        .map_err(IndexError::other)?
        .with_parameter("@pos", pos_u64)
        .map_err(IndexError::other)?
        .with_parameter("@sig", &sig_str)
        .map_err(IndexError::other)?;

        let sig_owned = sig_str.clone();
        self.session_state
            .query_docs_with_buffer(query, |doc| {
                matches!(
                    &doc.body,
                    DocBody::Future {
                        position_in_query: p,
                        group_signature: s,
                        ..
                    } if *p == pos_u64 && s == &sig_owned
                )
            })
            .await
    }

    fn decode_future(encoded: &str) -> Result<StoredFutureElementRefWithContext, IndexError> {
        let bytes = decode_b64(encoded)?;
        StoredFutureElementRefWithContext::decode(bytes.as_slice()).map_err(IndexError::other)
    }
}

#[async_trait]
impl FutureQueue for CosmosFutureQueue {
    async fn push(
        &self,
        push_type: PushType,
        position_in_query: usize,
        group_signature: u64,
        element_ref: &ElementReference,
        original_time: ElementTimestamp,
        due_time: ElementTimestamp,
    ) -> Result<bool, IndexError> {
        let should_push = match push_type {
            PushType::Always => true,
            PushType::IfNotExists => {
                let existing = self
                    .find_group_docs(position_in_query, group_signature)
                    .await?;
                existing.is_empty()
            }
            PushType::Overwrite => {
                self.remove(position_in_query, group_signature).await?;
                true
            }
        };

        if should_push {
            let future_ref = StoredFutureElementRef {
                element_ref: element_ref.into(),
                original_time,
                due_time,
            };
            let ref_bytes = future_ref.encode_to_vec();
            let ref_hash = hash_bytes_128(&ref_bytes);

            let ctx = StoredFutureElementRefWithContext {
                future_ref,
                position_in_query: position_in_query as u32,
                group_signature,
            };
            let ctx_bytes = ctx.encode_to_vec();

            let doc_id = future_doc_id(position_in_query, group_signature, &ref_hash);
            let doc = CosmosDoc::new(
                doc_id,
                self.query_id.as_ref(),
                DocBody::Future {
                    position_in_query: position_in_query as u64,
                    group_signature: group_signature.to_string(),
                    due_time,
                    due_time_key: u64_sort_key(due_time),
                    data: encode_b64(&ctx_bytes),
                },
            );

            self.session_state.with_active_buffer_required(|buf| {
                buf.upsert(doc);
            })?;
        }

        Ok(should_push)
    }

    async fn remove(
        &self,
        position_in_query: usize,
        group_signature: u64,
    ) -> Result<(), IndexError> {
        let docs = self
            .find_group_docs(position_in_query, group_signature)
            .await?;

        self.session_state.with_active_buffer_required(|buf| {
            for doc in docs {
                buf.delete(doc.id, DeletePersistence::CheckBeforeCommit);
            }
        })?;

        Ok(())
    }

    async fn pop(&self) -> Result<Option<FutureElementRef>, IndexError> {
        let has_buffered_future = self.session_state.with_active_buffer_ref_required(|buf| {
            buf.any_matching(|id, op| {
                id.starts_with("fq:")
                    || matches!(
                        op,
                        BufferedOp::Upsert(CosmosDoc {
                            body: DocBody::Future { .. },
                            ..
                        })
                    )
            })
        })?;

        let candidates = if !has_buffered_future {
            if let Some(docs) = self
                .session_state
                .try_filter_complete_committed(|doc| matches!(doc.body, DocBody::Future { .. }))
                .await?
            {
                docs
            } else {
                let query = Query::from(
                    "SELECT TOP 1 * FROM c WHERE c.docType = @dt ORDER BY c.dueTimeKey ASC",
                )
                .with_parameter("@dt", doc_type::FUTURE)
                .map_err(IndexError::other)?;
                self.session_state
                    .query_committed::<CosmosDoc>(query)
                    .await?
            }
        } else {
            let query = Query::from("SELECT * FROM c WHERE c.docType = @dt")
                .with_parameter("@dt", doc_type::FUTURE)
                .map_err(IndexError::other)?;
            self.session_state
                .query_docs_with_buffer(query, |doc| matches!(doc.body, DocBody::Future { .. }))
                .await?
        };

        let head = candidates
            .into_iter()
            .filter_map(|doc| match doc.body {
                DocBody::Future { due_time, data, .. } => Some((due_time, doc.id, data)),
                _ => None,
            })
            .min_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

        match head {
            None => Ok(None),
            Some((_, doc_id, data)) => {
                let decoded = Self::decode_future(&data)?;
                let persistence = if !has_buffered_future {
                    DeletePersistence::ConfirmedPersisted
                } else {
                    DeletePersistence::CheckBeforeCommit
                };
                self.session_state.with_active_buffer_required(|buf| {
                    buf.delete(doc_id, persistence);
                })?;
                Ok(Some((&decoded).into()))
            }
        }
    }

    /// `peek_due_time` runs outside a session; reads committed state directly.
    async fn peek_due_time(&self) -> Result<Option<ElementTimestamp>, IndexError> {
        if let Some(docs) = self
            .session_state
            .try_filter_complete_committed(|doc| matches!(doc.body, DocBody::Future { .. }))
            .await?
        {
            return Ok(docs
                .into_iter()
                .filter_map(|doc| match doc.body {
                    DocBody::Future { due_time, .. } => Some(due_time),
                    _ => None,
                })
                .min());
        }

        let query =
            Query::from("SELECT TOP 1 * FROM c WHERE c.docType = @dt ORDER BY c.dueTimeKey ASC")
                .with_parameter("@dt", doc_type::FUTURE)
                .map_err(IndexError::other)?;

        let docs: Vec<CosmosDoc> = self.session_state.query_committed(query).await?;
        match docs.into_iter().next() {
            Some(CosmosDoc {
                body: DocBody::Future { due_time, .. },
                ..
            }) => Ok(Some(due_time)),
            Some(_) => Err(IndexError::CorruptedData),
            None => Ok(None),
        }
    }

    async fn clear(&self) -> Result<(), IndexError> {
        self.session_state
            .clear_doc_types(&[doc_type::FUTURE])
            .await
    }
}
