// Copyright 2024 The Drasi Authors.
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
use drasi_core::{
    interface::{ElementArchiveIndex, ElementStream, IndexError},
    models::{Element, ElementReference, ElementTimestamp, TimestampBound, TimestampRange},
};
use prost::{bytes::Bytes, Message};
use rocksdb::{AsColumnFamilyRef, Cache, Direction, Options, SliceTransform};
use tokio::task;

use crate::{
    element_index::RocksDbElementIndex,
    index_session::ComponentRows,
    storage_models::{StoredElement, StoredElementContainer},
};

use super::{Context, ReferenceHash};

pub(super) const ARCHIVE_CF: &str = "archive";

#[async_trait]
impl ElementArchiveIndex for RocksDbElementIndex {
    async fn get_element_as_at(
        &self,
        element_ref: &ElementReference,
        time: ElementTimestamp,
    ) -> Result<Option<Arc<Element>>, IndexError> {
        if !self.context.options.archive_enabled() {
            return Err(IndexError::ArchiveNotEnabled);
        }
        let context = self.context.clone();
        let element_key = super::hash_element_ref(element_ref);

        let task = task::spawn_blocking(move || {
            let archive_cf = match context.db.cf_handle(ARCHIVE_CF) {
                Some(cf) => cf,
                None => return Err(IndexError::ArchiveNotEnabled),
            };
            context.session_state.read(|txn| {
                let version = version_as_at(txn, &archive_cf, &element_key, time)?;
                Ok(version.map(|(_, data)| data))
            })
        });

        match task.await {
            Ok(Ok(Some(data))) => {
                let stored_element: StoredElement =
                    match StoredElementContainer::decode(data.as_ref()) {
                        Ok(container) => match container.element {
                            Some(element) => element,
                            None => return Err(IndexError::CorruptedData),
                        },
                        Err(e) => return Err(IndexError::other(e)),
                    };
                Element::try_from(stored_element)
                    .map(|element| Some(Arc::new(element)))
                    .map_err(IndexError::other)
            }
            Ok(Ok(None)) => Ok(None),
            Ok(Err(e)) => Err(e),
            Err(e) => Err(IndexError::other(e)),
        }
    }

    async fn get_element_versions(
        &self,
        element_ref: &ElementReference,
        range: TimestampRange<ElementTimestamp>,
    ) -> Result<ElementStream, IndexError> {
        if !self.context.options.archive_enabled() {
            return Err(IndexError::ArchiveNotEnabled);
        }
        let context = self.context.clone();
        let element_key = super::hash_element_ref(element_ref);

        let from = range.from;
        let from_timestamp = match from {
            TimestampBound::Included(from) => from,
            TimestampBound::StartFromPrevious(from) => {
                let context = context.clone();
                let task = task::spawn_blocking(move || {
                    let archive_cf = match context.db.cf_handle(ARCHIVE_CF) {
                        Some(cf) => cf,
                        None => return Err(IndexError::ArchiveNotEnabled),
                    };
                    context.session_state.read(|txn| {
                        let version = version_as_at(txn, &archive_cf, &element_key, from)?;
                        Ok(version.map_or(0, |(time, _)| time))
                    })
                });

                match task.await {
                    Ok(Ok(data)) => data,
                    Ok(Err(e)) => return Err(e),
                    Err(e) => return Err(IndexError::other(e)),
                }
            }
        };
        let to = range.to;
        let mut start_key = element_key.to_vec();

        let task = task::spawn_blocking(move || {
            start_key.extend_from_slice(&from_timestamp.to_be_bytes());
            let archive_cf = match context.db.cf_handle(ARCHIVE_CF) {
                Some(cf) => cf,
                None => return Err(IndexError::ArchiveNotEnabled),
            };
            context.session_state.read(|txn| {
                let mut results: Vec<Result<Arc<Element>, IndexError>> = Vec::new();
                for item in txn.iterator_cf(&archive_cf, &start_key, Direction::Forward) {
                    match item {
                        Ok((key, data)) => {
                            if !key.starts_with(&element_key) {
                                break;
                            }
                            let ts = match key.get(16..).and_then(<[u8]>::first_chunk::<8>) {
                                Some(v) => u64::from_be_bytes(*v),
                                None => {
                                    results.push(Err(IndexError::CorruptedData));
                                    break;
                                }
                            };

                            if ts > to {
                                break;
                            }

                            let stored_element: StoredElement =
                                match StoredElementContainer::decode(data.as_ref()) {
                                    Ok(container) => match container.element {
                                        Some(element) => element,
                                        None => {
                                            results.push(Err(IndexError::CorruptedData));
                                            break;
                                        }
                                    },
                                    Err(e) => {
                                        results.push(Err(IndexError::other(e)));
                                        break;
                                    }
                                };
                            results.push(
                                Element::try_from(stored_element)
                                    .map(Arc::new)
                                    .map_err(IndexError::other),
                            );
                        }
                        Err(e) => results.push(Err(IndexError::other(e))),
                    }
                }
                Ok(results)
            })
        });

        let results = match task.await {
            Ok(result) => result?,
            Err(e) => return Err(IndexError::other(e)),
        };

        Ok(Box::pin(futures::stream::iter(results)))
    }

    async fn clear(&self) -> Result<(), IndexError> {
        let context = self.context.clone();
        let require_session = context.session_state.clears_in_a_session()?;
        let task = task::spawn_blocking(move || {
            if context.db.cf_handle(ARCHIVE_CF).is_none() {
                return Ok(());
            }
            context.session_state.clear(&[ARCHIVE_CF], require_session)
        });

        task.await.map_err(IndexError::other)?
    }
}

/// The version of an element that was current at `time`: its own time, and what is
/// stored.
fn version_as_at(
    txn: &ComponentRows<'_>,
    archive_cf: &impl AsColumnFamilyRef,
    element_key: &ReferenceHash,
    time: ElementTimestamp,
) -> Result<Option<(ElementTimestamp, Box<[u8]>)>, IndexError> {
    let mut key = element_key.to_vec();
    key.extend_from_slice(&time.to_be_bytes());
    let mut before = txn.iterator_cf(archive_cf, &key, Direction::Reverse);
    let Some(item) = before.next() else {
        return Ok(None);
    };
    let (key, data) = item.map_err(IndexError::other)?;
    // The key before the first version of an element belongs to another element.
    let Some(time) = key.strip_prefix(element_key) else {
        return Ok(None);
    };
    let time = time.try_into().map_err(|_| IndexError::CorruptedData)?;
    Ok(Some((u64::from_be_bytes(time), data)))
}

pub(super) fn insert_archive(
    context: Arc<Context>,
    txn: &ComponentRows<'_>,
    element_key: ReferenceHash,
    element: &Bytes,
    effective_from: u64,
) -> Result<(), IndexError> {
    let archive_cf = crate::column_family(&context.db, ARCHIVE_CF)?;
    let mut key = element_key.to_vec();
    key.extend_from_slice(&effective_from.to_be_bytes());
    match txn.put_cf(&archive_cf, key, element) {
        Ok(_) => Ok(()),
        Err(err) => Err(IndexError::other(err)),
    }
}

pub(crate) fn get_archive_cf_options(block_cache: &Cache, component: usize) -> Options {
    let mut opts = crate::cf_options::base_cf_options(block_cache);
    opts.set_prefix_extractor(SliceTransform::create_fixed_prefix(component + 16));
    opts
}
