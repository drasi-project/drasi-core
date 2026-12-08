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
//!
//! Accumulators sharing the same `ResultKey` (e.g., `COUNT`, `SUM`, `MIN`, `AVG`
//! for the same GROUP BY key) are consolidated into a single `AccumulatorGroup`
//! document (`accg:{hash128}`), sorted sets pack up to 512 distinct values into a
//! single `LssBucket` document (`lssb:{set_id}`) with automatic overflow to
//! `lss:{set_id}:{sort_key}`, and `ResultSequenceCounter` shares `meta:query`
//! with [`CosmosCheckpointStore`].

use std::collections::BTreeMap;
use std::hash::Hash;
use std::ops::Bound;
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

use crate::checkpoint::QueryMetaFields;
use crate::document::{decode_b64, doc_type, encode_b64, CosmosDoc, DocBody};
use crate::keys::{
    accumulator_group_doc_id, f64_from_sort_key, f64_sort_key, lss_bucket_doc_id, lss_doc_id,
    query_meta_doc_id,
};
use crate::session_state::{BufferedOp, CosmosSessionState, DeletePersistence};
use crate::storage_models::{StoredValueAccumulator, StoredValueAccumulatorContainer};

const LSS_INLINE_LIMIT: usize = 512;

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

    async fn read_overflow_next(
        &self,
        set_id: u64,
        after_key: &Option<String>,
    ) -> Result<Option<(String, i64)>, IndexError> {
        let set_id_str = set_id.to_string();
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

        if !has_buffered_lss {
            if let Some(docs) = self
                .session_state
                .try_filter_complete_committed(|doc| match &doc.body {
                    DocBody::Lss {
                        set_id: s,
                        sort_key,
                        ..
                    } if s == &set_id_str => match after_key {
                        Some(after) => sort_key > after,
                        None => true,
                    },
                    _ => false,
                })
                .await?
            {
                return Ok(docs
                    .into_iter()
                    .filter_map(|doc| match doc.body {
                        DocBody::Lss {
                            sort_key, count, ..
                        } => Some((sort_key, count)),
                        _ => None,
                    })
                    .min_by(|a, b| a.0.cmp(&b.0)));
            }

            let query = match after_key {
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
                }) => Ok(Some((sort_key, count))),
                Some(_) => Err(IndexError::CorruptedData),
            };
        }

        let query = match after_key {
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

        Ok(docs
            .into_iter()
            .filter_map(|doc| match doc.body {
                DocBody::Lss {
                    sort_key, count, ..
                } => Some((sort_key, count)),
                _ => None,
            })
            .min_by(|a, b| a.0.cmp(&b.0)))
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
        let doc_id = accumulator_group_doc_id(&hash_result_key(key));
        let tag = owner_tag(owner);

        match self.session_state.read_with_buffer(&doc_id).await? {
            None => Ok(None),
            Some(CosmosDoc {
                body: DocBody::AccumulatorGroup { entries },
                ..
            }) => match entries.get(&tag) {
                Some(encoded) => Ok(Some(Self::decode_accumulator(encoded)?)),
                None => Ok(None),
            },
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
        let doc_id = accumulator_group_doc_id(&hash_result_key(&key));
        let tag = owner_tag(&owner);

        let mut entries = match self.session_state.read_with_buffer(&doc_id).await? {
            None => BTreeMap::new(),
            Some(CosmosDoc {
                body: DocBody::AccumulatorGroup { entries },
                ..
            }) => entries,
            Some(_) => return Err(IndexError::CorruptedData),
        };

        match value {
            None => {
                if entries.remove(&tag).is_none() {
                    return Ok(());
                }
            }
            Some(v) => {
                entries.insert(tag, Self::encode_accumulator(v));
            }
        }

        self.session_state.with_active_buffer_required(|buf| {
            if entries.is_empty() {
                buf.delete(doc_id, DeletePersistence::CheckBeforeCommit);
            } else {
                let doc = CosmosDoc::new(
                    doc_id,
                    self.query_id.as_ref(),
                    DocBody::AccumulatorGroup { entries },
                );
                buf.upsert(doc);
            }
        })
    }

    async fn clear(&self) -> Result<(), IndexError> {
        self.session_state
            .clear_doc_types(&[
                doc_type::ACCUMULATOR_GROUP,
                doc_type::ACCUMULATOR,
                doc_type::LSS_BUCKET,
                doc_type::LSS,
            ])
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
        let bucket_id = lss_bucket_doc_id(set_id);
        let after_key = value.map(f64_sort_key);

        let (inline_candidate, has_overflow) =
            match self.session_state.read_with_buffer(&bucket_id).await? {
                None => return Ok(None),
                Some(CosmosDoc {
                    body:
                        DocBody::LssBucket {
                            counts,
                            has_overflow,
                            ..
                        },
                    ..
                }) => {
                    let cand = match &after_key {
                        Some(after) => counts
                            .range::<str, _>((Bound::Excluded(after.as_str()), Bound::Unbounded))
                            .next()
                            .map(|(k, &c)| (k.clone(), c)),
                        None => counts.iter().next().map(|(k, &c)| (k.clone(), c)),
                    };
                    (cand, has_overflow)
                }
                Some(_) => return Err(IndexError::CorruptedData),
            };

        let best = if !has_overflow {
            inline_candidate
        } else {
            let overflow_candidate = self.read_overflow_next(set_id, &after_key).await?;
            match (inline_candidate, overflow_candidate) {
                (Some(a), Some(b)) => {
                    if a.0 <= b.0 {
                        Some(a)
                    } else {
                        Some(b)
                    }
                }
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            }
        };

        match best {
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
        let bucket_id = lss_bucket_doc_id(set_id);

        let has_overflow = match self.session_state.read_with_buffer(&bucket_id).await? {
            None => return Ok(0),
            Some(CosmosDoc {
                body:
                    DocBody::LssBucket {
                        counts,
                        has_overflow,
                        ..
                    },
                ..
            }) => {
                if let Some(&c) = counts.get(&sort_key) {
                    return Ok(c as isize);
                }
                has_overflow
            }
            Some(_) => return Err(IndexError::CorruptedData),
        };

        if !has_overflow {
            return Ok(0);
        }

        let overflow_id = lss_doc_id(set_id, &sort_key);
        match self.session_state.read_with_buffer(&overflow_id).await? {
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
        let bucket_id = lss_bucket_doc_id(set_id);

        let (mut counts, mut has_overflow) =
            match self.session_state.read_with_buffer(&bucket_id).await? {
                None => (BTreeMap::new(), false),
                Some(CosmosDoc {
                    body:
                        DocBody::LssBucket {
                            counts,
                            has_overflow,
                            ..
                        },
                    ..
                }) => (counts, has_overflow),
                Some(_) => return Err(IndexError::CorruptedData),
            };

        if counts.contains_key(&sort_key) || (!has_overflow && counts.len() < LSS_INLINE_LIMIT) {
            let current = counts.get(&sort_key).copied().unwrap_or(0);
            let new_count = current + (delta as i64);
            if new_count == 0 {
                counts.remove(&sort_key);
            } else {
                counts.insert(sort_key, new_count);
            }

            return self.session_state.with_active_buffer_required(|buf| {
                if counts.is_empty() && !has_overflow {
                    buf.delete(bucket_id, DeletePersistence::CheckBeforeCommit);
                } else {
                    buf.upsert(CosmosDoc::new(
                        bucket_id,
                        self.query_id.as_ref(),
                        DocBody::LssBucket {
                            set_id: set_id.to_string(),
                            counts,
                            has_overflow,
                        },
                    ));
                }
            });
        }

        // Overflow path: > LSS_INLINE_LIMIT distinct keys in one set_id.
        let flip_overflow = !has_overflow;
        if flip_overflow {
            has_overflow = true;
        }

        let overflow_id = lss_doc_id(set_id, &sort_key);
        let current_count = match self.session_state.read_with_buffer(&overflow_id).await? {
            None => 0i64,
            Some(CosmosDoc {
                body: DocBody::Lss { count, .. },
                ..
            }) => count,
            Some(_) => return Err(IndexError::CorruptedData),
        };
        let new_count = current_count + (delta as i64);

        self.session_state.with_active_buffer_required(|buf| {
            if flip_overflow {
                buf.upsert(CosmosDoc::new(
                    bucket_id,
                    self.query_id.as_ref(),
                    DocBody::LssBucket {
                        set_id: set_id.to_string(),
                        counts,
                        has_overflow: true,
                    },
                ));
            }
            if new_count == 0 {
                buf.delete(overflow_id, DeletePersistence::CheckBeforeCommit);
            } else {
                buf.upsert(CosmosDoc::new(
                    overflow_id,
                    self.query_id.as_ref(),
                    DocBody::Lss {
                        set_id: set_id.to_string(),
                        sort_key,
                        count: new_count,
                    },
                ));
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
        let doc = self
            .session_state
            .read_with_buffer(query_meta_doc_id())
            .await?;
        let mut meta = QueryMetaFields::from_doc(doc)?;
        meta.result_seq = Some(sequence.to_string());
        meta.source_change_id = Some(source_change_id.to_string());
        let updated = meta.into_doc(self.query_id.as_ref());
        self.session_state.with_active_buffer_required(|buf| {
            buf.upsert(updated);
        })
    }

    async fn get_sequence(&self) -> Result<ResultSequence, IndexError> {
        let doc = self
            .session_state
            .read_with_buffer(query_meta_doc_id())
            .await?;
        let meta = QueryMetaFields::from_doc(doc)?;
        match (meta.result_seq, meta.source_change_id) {
            (Some(seq_str), Some(change_id)) => {
                let seq = seq_str.parse::<u64>().map_err(IndexError::other)?;
                Ok(ResultSequence {
                    sequence: seq,
                    source_change_id: Arc::from(change_id),
                })
            }
            _ => Ok(ResultSequence::default()),
        }
    }
}

fn hash_result_key(key: &ResultKey) -> String {
    let mut hasher = SpookyHasher::default();
    key.hash(&mut hasher);
    let (h0, h1) = hasher.finish128();
    format!("{h0:016x}{h1:016x}")
}

fn owner_tag(owner: &ResultOwner) -> String {
    match owner {
        ResultOwner::Function(idx) => format!("f:{idx}"),
        ResultOwner::PartCurrent(idx) => format!("pc:{idx}"),
        ResultOwner::PartDefault(idx) => format!("pd:{idx}"),
    }
}
