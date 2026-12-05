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

//! Cosmos DB implementation of [`ResultIndex`], [`AccumulatorIndex`],
//! [`LazySortedSetStore`], and [`ResultSequenceCounter`].

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use async_trait::async_trait;
use azure_data_cosmos::Query;
use drasi_core::{
    evaluation::functions::aggregation::ValueAccumulator,
    interface::{
        AccumulatorIndex, IndexError, LazySortedSetStore, ResultIndex, ResultKey, ResultOwner,
        ResultSequence, ResultSequenceCounter,
    },
};
use hashers::jenkins::spooky_hash::SpookyHasher;
use ordered_float::OrderedFloat;
use prost::Message;

use crate::document::{decode_b64, doc_type, encode_b64, CosmosDoc, DocBody};
use crate::keys::{
    accumulator_doc_id, f64_from_sort_key, f64_sort_key, lss_doc_id, result_seq_doc_id,
};
use crate::session_state::{BufferedOp, CosmosSessionState, DeletePersistence};
use crate::storage_models::{StoredValueAccumulator, StoredValueAccumulatorContainer};

pub struct CosmosResultIndex {
    query_id: Arc<str>,
    session_state: Arc<CosmosSessionState>,
}

impl CosmosResultIndex {
    pub fn new(query_id: &str, session_state: Arc<CosmosSessionState>) -> Self {
        Self {
            query_id: Arc::from(query_id),
            session_state,
        }
    }

    fn decode_accumulator(encoded: &str) -> Result<ValueAccumulator, IndexError> {
        let bytes = decode_b64(encoded)?;
        let container =
            StoredValueAccumulatorContainer::decode(bytes.as_slice()).map_err(IndexError::other)?;
        match container.value {
            Some(acc) => Ok(acc.into()),
            None => Err(IndexError::CorruptedData),
        }
    }

    fn encode_accumulator(value: ValueAccumulator) -> String {
        let stored: StoredValueAccumulator = value.into();
        let container = StoredValueAccumulatorContainer {
            value: Some(stored),
        };
        encode_b64(&container.encode_to_vec())
    }
}

#[async_trait]
impl AccumulatorIndex for CosmosResultIndex {
    #[tracing::instrument(name = "cosmos_ari::get", skip_all, err)]
    async fn get(
        &self,
        key: &ResultKey,
        owner: &ResultOwner,
    ) -> Result<Option<ValueAccumulator>, IndexError> {
        let set_id = get_hash_key(owner, key);
        let doc_id = accumulator_doc_id(set_id);

        match self.session_state.read_with_buffer(&doc_id).await? {
            None => Ok(None),
            Some(CosmosDoc {
                body: DocBody::Accumulator { data },
                ..
            }) => Ok(Some(Self::decode_accumulator(&data)?)),
            Some(_) => Err(IndexError::CorruptedData),
        }
    }

    #[tracing::instrument(name = "cosmos_ari::set", skip_all, err)]
    async fn set(
        &self,
        key: ResultKey,
        owner: ResultOwner,
        value: Option<ValueAccumulator>,
    ) -> Result<(), IndexError> {
        let set_id = get_hash_key(&owner, &key);
        let doc_id = accumulator_doc_id(set_id);

        self.session_state
            .with_active_buffer_required(|buf| match value {
                None => {
                    buf.delete(doc_id, DeletePersistence::CheckBeforeCommit);
                }
                Some(v) => {
                    let doc = CosmosDoc::new(
                        doc_id,
                        self.query_id.as_ref(),
                        DocBody::Accumulator {
                            data: Self::encode_accumulator(v),
                        },
                    );
                    buf.upsert(doc);
                }
            })
    }

    async fn clear(&self) -> Result<(), IndexError> {
        self.session_state
            .clear_doc_types(&[doc_type::ACCUMULATOR, doc_type::LSS])
            .await
    }
}

#[async_trait]
impl LazySortedSetStore for CosmosResultIndex {
    #[tracing::instrument(name = "cosmos_lss::get_next", skip_all, err)]
    async fn get_next(
        &self,
        set_id: u64,
        value: Option<OrderedFloat<f64>>,
    ) -> Result<Option<(OrderedFloat<f64>, isize)>, IndexError> {
        let set_id_str = set_id.to_string();
        let after_key = value.map(f64_sort_key);

        let lss_prefix = format!("lss:{set_id}:");
        let has_buffered_lss = self.session_state.with_active_buffer_ref_required(|buf| {
            buf.any_matching(|id, op| {
                id.starts_with(&lss_prefix)
                    || matches!(
                        op,
                        BufferedOp::Upsert(CosmosDoc {
                            body: DocBody::Lss { set_id: s, .. },
                            ..
                        }) if s == &set_id_str
                    )
            })
        })?;

        // Fast path: no buffered LSS mutations for this set_id — issue a single TOP 1 query.
        if !has_buffered_lss {
            let query = match &after_key {
                Some(after) => Query::from(
                    "SELECT TOP 1 * FROM c WHERE c.docType = @dt AND c.setId = @sid AND c.sortKey > @after ORDER BY c.sortKey ASC",
                )
                .with_parameter("@dt", doc_type::LSS)
                .map_err(IndexError::other)?
                .with_parameter("@sid", &set_id_str)
                .map_err(IndexError::other)?
                .with_parameter("@after", after)
                .map_err(IndexError::other)?,
                None => Query::from(
                    "SELECT TOP 1 * FROM c WHERE c.docType = @dt AND c.setId = @sid ORDER BY c.sortKey ASC",
                )
                .with_parameter("@dt", doc_type::LSS)
                .map_err(IndexError::other)?
                .with_parameter("@sid", &set_id_str)
                .map_err(IndexError::other)?,
            };

            let docs: Vec<CosmosDoc> = self.session_state.query_committed(query).await?;
            return match docs.into_iter().next() {
                None => Ok(None),
                Some(CosmosDoc {
                    body:
                        DocBody::Lss {
                            sort_key, count, ..
                        },
                    ..
                }) => {
                    let decoded = f64_from_sort_key(&sort_key).ok_or(IndexError::CorruptedData)?;
                    Ok(Some((decoded, count as isize)))
                }
                Some(_) => Err(IndexError::CorruptedData),
            };
        }

        let query = match &after_key {
            Some(after) => Query::from(
                "SELECT * FROM c WHERE c.docType = @dt AND c.setId = @sid AND c.sortKey > @after ORDER BY c.sortKey ASC",
            )
            .with_parameter("@dt", doc_type::LSS)
            .map_err(IndexError::other)?
            .with_parameter("@sid", &set_id_str)
            .map_err(IndexError::other)?
            .with_parameter("@after", after)
            .map_err(IndexError::other)?,
            None => Query::from(
                "SELECT * FROM c WHERE c.docType = @dt AND c.setId = @sid ORDER BY c.sortKey ASC",
            )
            .with_parameter("@dt", doc_type::LSS)
            .map_err(IndexError::other)?
            .with_parameter("@sid", &set_id_str)
            .map_err(IndexError::other)?,
        };

        let sid = set_id_str.clone();
        let after_clone = after_key.clone();
        let docs = self
            .session_state
            .query_docs_with_buffer(query, |doc| match &doc.body {
                DocBody::Lss {
                    set_id: s,
                    sort_key,
                    ..
                } if s == &sid => match &after_clone {
                    Some(after) => sort_key > after,
                    None => true,
                },
                _ => false,
            })
            .await?;

        let next = docs
            .into_iter()
            .filter_map(|doc| match doc.body {
                DocBody::Lss {
                    sort_key, count, ..
                } => Some((sort_key, count)),
                _ => None,
            })
            .min_by(|a, b| a.0.cmp(&b.0));

        match next {
            None => Ok(None),
            Some((sort_key, count)) => {
                let decoded = f64_from_sort_key(&sort_key).ok_or(IndexError::CorruptedData)?;
                Ok(Some((decoded, count as isize)))
            }
        }
    }

    #[tracing::instrument(name = "cosmos_lss::get_value_count", skip_all, err)]
    async fn get_value_count(
        &self,
        set_id: u64,
        value: OrderedFloat<f64>,
    ) -> Result<isize, IndexError> {
        let sort_key = f64_sort_key(value);
        let doc_id = lss_doc_id(set_id, &sort_key);

        match self.session_state.read_with_buffer(&doc_id).await? {
            None => Ok(0),
            Some(CosmosDoc {
                body: DocBody::Lss { count, .. },
                ..
            }) => Ok(count as isize),
            Some(_) => Err(IndexError::CorruptedData),
        }
    }

    #[tracing::instrument(name = "cosmos_lss::increment_value_count", skip_all, err)]
    async fn increment_value_count(
        &self,
        set_id: u64,
        value: OrderedFloat<f64>,
        delta: isize,
    ) -> Result<(), IndexError> {
        let sort_key = f64_sort_key(value);
        let doc_id = lss_doc_id(set_id, &sort_key);

        let current_count = match self.session_state.read_with_buffer(&doc_id).await? {
            None => 0i64,
            Some(CosmosDoc {
                body: DocBody::Lss { count, .. },
                ..
            }) => count,
            Some(_) => return Err(IndexError::CorruptedData),
        };

        let new_count = current_count + (delta as i64);

        self.session_state.with_active_buffer_required(|buf| {
            if new_count == 0 {
                buf.delete(doc_id, DeletePersistence::CheckBeforeCommit);
            } else {
                let doc = CosmosDoc::new(
                    doc_id,
                    self.query_id.as_ref(),
                    DocBody::Lss {
                        set_id: set_id.to_string(),
                        sort_key,
                        count: new_count,
                    },
                );
                buf.upsert(doc);
            }
        })
    }
}

impl ResultIndex for CosmosResultIndex {}

#[async_trait]
impl ResultSequenceCounter for CosmosResultIndex {
    async fn apply_sequence(
        &self,
        sequence: u64,
        source_change_id: &str,
    ) -> Result<(), IndexError> {
        let doc = CosmosDoc::new(
            result_seq_doc_id(),
            self.query_id.as_ref(),
            DocBody::ResultSeq {
                sequence: sequence.to_string(),
                source_change_id: source_change_id.to_string(),
            },
        );
        self.session_state.with_active_buffer_required(|buf| {
            buf.upsert(doc);
        })
    }

    async fn get_sequence(&self) -> Result<ResultSequence, IndexError> {
        match self
            .session_state
            .read_with_buffer(result_seq_doc_id())
            .await?
        {
            None => Ok(ResultSequence::default()),
            Some(CosmosDoc {
                body:
                    DocBody::ResultSeq {
                        sequence,
                        source_change_id,
                    },
                ..
            }) => {
                let seq = sequence.parse::<u64>().map_err(IndexError::other)?;
                Ok(ResultSequence {
                    sequence: seq,
                    source_change_id: Arc::from(source_change_id),
                })
            }
            Some(_) => Err(IndexError::CorruptedData),
        }
    }
}

fn get_hash_key(owner: &ResultOwner, key: &ResultKey) -> u64 {
    let mut hasher = SpookyHasher::default();
    owner.hash(&mut hasher);
    key.hash(&mut hasher);
    hasher.finish()
}
