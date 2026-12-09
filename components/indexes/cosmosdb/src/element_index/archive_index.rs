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

use std::sync::Arc;

use async_trait::async_trait;
use azure_data_cosmos::Query;
use drasi_core::{
    interface::{ElementArchiveIndex, ElementStream, IndexError},
    models::{Element, ElementReference, ElementTimestamp, TimestampBound, TimestampRange},
};

use crate::document::{doc_type, CosmosDoc, DocBody};
use crate::keys::{hash_element_ref, u64_sort_key};
use crate::session_state::BufferedOp;

use super::CosmosElementIndex;

#[async_trait]
impl ElementArchiveIndex for CosmosElementIndex {
    async fn get_element_as_at(
        &self,
        element_ref: &ElementReference,
        time: ElementTimestamp,
    ) -> Result<Option<Arc<Element>>, IndexError> {
        if !self.archive_enabled {
            return Err(IndexError::ArchiveNotEnabled);
        }

        let elem_key = hash_element_ref(element_ref);
        let ts_key = u64_sort_key(time);

        // Fast path: if the session buffer has no archive mutations for this element,
        // issue a single TOP 1 query.
        let has_buffered_archive = self.session_state.with_active_buffer_ref_required(|buf| {
            let prefix = format!("ar:{elem_key}:");
            buf.any_matching(|id, op| {
                id.starts_with(&prefix)
                    || matches!(op, BufferedOp::Upsert(CosmosDoc { body: DocBody::Archive { element_key, .. }, .. }) if element_key == &elem_key)
            })
        })?;

        if !has_buffered_archive {
            if let Some(docs) = self
                .session_state
                .try_filter_complete_committed(|doc| {
                    matches!(
                        &doc.body,
                        DocBody::Archive {
                            element_key,
                            effective_from,
                            ..
                        } if element_key == &elem_key && *effective_from <= time
                    )
                })
                .await?
            {
                let latest = docs
                    .into_iter()
                    .filter_map(|doc| match doc.body {
                        DocBody::Archive {
                            effective_from,
                            data,
                            ..
                        } => Some((effective_from, data)),
                        _ => None,
                    })
                    .max_by_key(|(ts, _)| *ts);
                return match latest {
                    None => Ok(None),
                    Some((_, data)) => {
                        let stored = Self::decode_element_b64(&data)?;
                        Ok(Some(Arc::new(stored.into())))
                    }
                };
            }

            let query = Query::from(
                "SELECT TOP 1 * FROM c WHERE c.docType = @dt AND c.elementKey = @ek AND c.effectiveFromKey <= @ts ORDER BY c.effectiveFromKey DESC",
            )
            .with_parameter("@dt", doc_type::ARCHIVE)
            .map_err(IndexError::other)?
            .with_parameter("@ek", &elem_key)
            .map_err(IndexError::other)?
            .with_parameter("@ts", &ts_key)
            .map_err(IndexError::other)?;

            let docs: Vec<CosmosDoc> = self.session_state.query_committed(query).await?;
            return match docs.into_iter().next() {
                None => Ok(None),
                Some(CosmosDoc {
                    body: DocBody::Archive { data, .. },
                    ..
                }) => {
                    let stored = Self::decode_element_b64(&data)?;
                    Ok(Some(Arc::new(stored.into())))
                }
                Some(_) => Err(IndexError::CorruptedData),
            };
        }

        // Buffer has deltas for this element's archive — fetch candidates and overlay.
        let query = Query::from(
            "SELECT * FROM c WHERE c.docType = @dt AND c.elementKey = @ek AND c.effectiveFromKey <= @ts",
        )
        .with_parameter("@dt", doc_type::ARCHIVE)
        .map_err(IndexError::other)?
        .with_parameter("@ek", &elem_key)
        .map_err(IndexError::other)?
        .with_parameter("@ts", &ts_key)
        .map_err(IndexError::other)?;

        let ek = elem_key.clone();
        let docs = self
            .session_state
            .query_docs_with_buffer(query, |doc| {
                matches!(
                    &doc.body,
                    DocBody::Archive {
                        element_key,
                        effective_from,
                        ..
                    } if element_key == &ek && *effective_from <= time
                )
            })
            .await?;

        let latest = docs
            .into_iter()
            .filter_map(|doc| match doc.body {
                DocBody::Archive {
                    effective_from,
                    data,
                    ..
                } => Some((effective_from, data)),
                _ => None,
            })
            .max_by_key(|(ts, _)| *ts);

        match latest {
            None => Ok(None),
            Some((_, data)) => {
                let stored = Self::decode_element_b64(&data)?;
                Ok(Some(Arc::new(stored.into())))
            }
        }
    }

    async fn get_element_versions(
        &self,
        element_ref: &ElementReference,
        range: TimestampRange<ElementTimestamp>,
    ) -> Result<ElementStream, IndexError> {
        if !self.archive_enabled {
            return Err(IndexError::ArchiveNotEnabled);
        }

        let elem_key = hash_element_ref(element_ref);
        let from_timestamp = match range.from {
            TimestampBound::Included(from) => from,
            TimestampBound::StartFromPrevious(from) => {
                match self.get_element_as_at(element_ref, from).await? {
                    Some(element) => element.get_effective_from(),
                    None => 0,
                }
            }
        };
        let to_timestamp = range.to;

        let from_key = u64_sort_key(from_timestamp);
        let to_key = u64_sort_key(to_timestamp);

        let query = Query::from(
            "SELECT * FROM c WHERE c.docType = @dt AND c.elementKey = @ek AND c.effectiveFromKey >= @from AND c.effectiveFromKey <= @to ORDER BY c.effectiveFromKey ASC",
        )
        .with_parameter("@dt", doc_type::ARCHIVE)
        .map_err(IndexError::other)?
        .with_parameter("@ek", &elem_key)
        .map_err(IndexError::other)?
        .with_parameter("@from", &from_key)
        .map_err(IndexError::other)?
        .with_parameter("@to", &to_key)
        .map_err(IndexError::other)?;

        let ek = elem_key.clone();
        let docs = self
            .session_state
            .query_docs_with_buffer(query, |doc| {
                matches!(
                    &doc.body,
                    DocBody::Archive {
                        element_key,
                        effective_from,
                        ..
                    } if element_key == &ek
                        && *effective_from >= from_timestamp
                        && *effective_from <= to_timestamp
                )
            })
            .await?;

        let mut versions: Vec<(u64, String)> = docs
            .into_iter()
            .filter_map(|doc| match doc.body {
                DocBody::Archive {
                    effective_from,
                    data,
                    ..
                } => Some((effective_from, data)),
                _ => None,
            })
            .collect();

        versions.sort_by_key(|(ts, _)| *ts);

        let mut elements = Vec::with_capacity(versions.len());
        for (_, data) in versions {
            match Self::decode_element_b64(&data) {
                Ok(stored) => elements.push(Ok(Arc::new(stored.into()))),
                Err(err) => elements.push(Err(err)),
            }
        }

        Ok(Box::pin(futures::stream::iter(elements)))
    }

    async fn clear(&self) -> Result<(), IndexError> {
        self.session_state
            .clear_doc_types(&[doc_type::ARCHIVE])
            .await
    }
}
