// Copyright 2025 The Drasi Authors.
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

//! In-memory implementation of [`OutboxWriter`].
//!
//! Uses a `BTreeMap<u64, Vec<u8>>` per query to store outbox entries in order.
//! Suitable for testing and volatile backends.

use std::collections::{BTreeMap, HashMap};

use async_trait::async_trait;
use tokio::sync::RwLock;

use crate::interface::{IndexError, OutboxPageLimits, OutboxWriter, OutputPartition};

/// In-memory outbox writer for testing and volatile use.
///
/// Entries are stored in a `BTreeMap` keyed by sequence number, giving
/// efficient ordered access for `read_from` and `trim_to_capacity`.
pub struct InMemoryOutboxWriter {
    data: RwLock<HashMap<OutputPartition, BTreeMap<u64, Vec<u8>>>>,
}

impl Default for InMemoryOutboxWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryOutboxWriter {
    pub fn new() -> Self {
        Self {
            data: RwLock::new(HashMap::new()),
        }
    }
}

#[async_trait]
impl OutboxWriter for InMemoryOutboxWriter {
    async fn append(
        &self,
        query_id: &OutputPartition,
        sequence: u64,
        data: &[u8],
    ) -> Result<(), IndexError> {
        query_id.validate()?;
        let mut store = self.data.write().await;
        store
            .entry(query_id.clone())
            .or_default()
            .insert(sequence, data.to_vec());
        Ok(())
    }

    async fn read_from(
        &self,
        query_id: &OutputPartition,
        after_sequence: u64,
    ) -> Result<Vec<(u64, Vec<u8>)>, IndexError> {
        query_id.validate()?;
        let store = self.data.read().await;
        let entries = match store.get(query_id) {
            Some(map) => map
                .range((
                    std::ops::Bound::Excluded(after_sequence),
                    std::ops::Bound::Unbounded,
                ))
                .map(|(seq, data)| (*seq, data.clone()))
                .collect(),
            None => Vec::new(),
        };
        Ok(entries)
    }

    async fn read_latest_sequence(
        &self,
        query_id: &OutputPartition,
    ) -> Result<Option<u64>, IndexError> {
        query_id.validate()?;
        let store = self.data.read().await;
        Ok(store
            .get(query_id)
            .and_then(|map| map.keys().next_back().copied()))
    }

    async fn read_page(
        &self,
        query_id: &OutputPartition,
        after_sequence: u64,
        limits: OutboxPageLimits,
    ) -> Result<Vec<(u64, Vec<u8>)>, IndexError> {
        query_id.validate()?;
        let store = self.data.read().await;
        let mut entries = Vec::new();
        let mut bytes = 0;
        if let Some(map) = store.get(query_id) {
            for (sequence, data) in map.range((
                std::ops::Bound::Excluded(after_sequence),
                std::ops::Bound::Unbounded,
            )) {
                if !limits.admits(entries.len(), bytes, data.len()) {
                    break;
                }
                bytes += data.len();
                entries.push((*sequence, data.clone()));
            }
        }
        Ok(entries)
    }

    async fn clear(&self, query_id: &OutputPartition) -> Result<(), IndexError> {
        query_id.validate()?;
        let mut store = self.data.write().await;
        store.remove(query_id);
        Ok(())
    }

    async fn trim_before(
        &self,
        query_id: &OutputPartition,
        retain_from: u64,
    ) -> Result<usize, IndexError> {
        query_id.validate()?;
        let mut store = self.data.write().await;
        let map = match store.get_mut(query_id) {
            Some(map) => map,
            None => return Ok(0),
        };
        let keys_to_remove: Vec<u64> = map.range(..retain_from).map(|(key, _)| *key).collect();
        let removed = keys_to_remove.len();
        for key in keys_to_remove {
            map.remove(&key);
        }
        Ok(removed)
    }

    async fn trim_to_capacity(
        &self,
        query_id: &OutputPartition,
        capacity: usize,
    ) -> Result<usize, IndexError> {
        query_id.validate()?;
        let mut store = self.data.write().await;
        let map = match store.get_mut(query_id) {
            Some(map) => map,
            None => return Ok(0),
        };
        let len = map.len();
        if len <= capacity {
            return Ok(0);
        }
        let to_remove = len - capacity;
        let keys_to_remove: Vec<u64> = map.keys().take(to_remove).copied().collect();
        for key in &keys_to_remove {
            map.remove(key);
        }
        Ok(to_remove)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn outbox_pages_bound_count_and_bytes_without_losing_oversized_or_empty_records() {
        let writer = InMemoryOutboxWriter::new();
        let limits = OutboxPageLimits {
            max_records: std::num::NonZeroUsize::new(2).unwrap(),
            max_bytes: std::num::NonZeroUsize::new(4).unwrap(),
        };
        for (position, bytes) in [
            (1, &b""[..]),
            (2, b"ab"),
            (3, b"cd"),
            (4, b"oversized"),
            (5, b"x"),
            (6, b""),
            (u64::MAX, b"z"),
        ] {
            writer
                .append(
                    &drasi_core_types::OutputPartition::Component(
                        drasi_core_types::ComponentId::try_new(
                            "00000000-0000-0000-0000-000000000081",
                        )
                        .expect("fixture UUID"),
                    ),
                    position,
                    bytes,
                )
                .await
                .unwrap();
        }
        for (after, expected) in [
            (0, vec![1, 2]),
            (2, vec![3]),
            (3, vec![4]),
            (4, vec![5, 6]),
            (6, vec![u64::MAX]),
            (u64::MAX, vec![]),
        ] {
            let page = writer
                .read_page(
                    &drasi_core_types::OutputPartition::Component(
                        drasi_core_types::ComponentId::try_new(
                            "00000000-0000-0000-0000-000000000081",
                        )
                        .expect("fixture UUID"),
                    ),
                    after,
                    limits,
                )
                .await
                .unwrap();
            limits.validate_page(&page).unwrap();
            assert_eq!(
                page.iter()
                    .map(|(position, _)| *position)
                    .collect::<Vec<_>>(),
                expected
            );
        }
        assert!(writer
            .read_page(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000002e2")
                        .expect("fixture UUID")
                ),
                0,
                limits
            )
            .await
            .unwrap()
            .is_empty());
        assert!(limits
            .validate_page(&[(1, vec![0; 5]), (2, vec![])])
            .is_err());
        assert!(limits
            .validate_page(&[(1, vec![0; 3]), (2, vec![0; 2])])
            .is_err());
        assert!(matches!(
            DefaultPagingOutbox(writer)
                .read_page(
                    &drasi_core_types::OutputPartition::Component(
                        drasi_core_types::ComponentId::try_new(
                            "00000000-0000-0000-0000-000000000081"
                        )
                        .expect("fixture UUID")
                    ),
                    0,
                    limits
                )
                .await,
            Err(IndexError::NotSupported)
        ));
    }

    #[tokio::test]
    async fn test_append_and_read() {
        let writer = InMemoryOutboxWriter::new();
        writer
            .append(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                1,
                b"hello",
            )
            .await
            .unwrap();
        writer
            .append(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                2,
                b"world",
            )
            .await
            .unwrap();
        writer
            .append(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                5,
                b"skip",
            )
            .await
            .unwrap();

        let entries = writer
            .read_from(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                0,
            )
            .await
            .unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0], (1, b"hello".to_vec()));
        assert_eq!(entries[1], (2, b"world".to_vec()));
        assert_eq!(entries[2], (5, b"skip".to_vec()));

        let entries = writer
            .read_from(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                2,
            )
            .await
            .unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0], (5, b"skip".to_vec()));
    }

    #[tokio::test]
    async fn test_read_latest_sequence() {
        let writer = InMemoryOutboxWriter::new();
        assert_eq!(
            writer
                .read_latest_sequence(&drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID")
                ))
                .await
                .unwrap(),
            None
        );

        writer
            .append(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                10,
                b"data",
            )
            .await
            .unwrap();
        writer
            .append(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                20,
                b"data",
            )
            .await
            .unwrap();
        assert_eq!(
            writer
                .read_latest_sequence(&drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID")
                ))
                .await
                .unwrap(),
            Some(20)
        );
    }

    #[tokio::test]
    async fn test_clear() {
        let writer = InMemoryOutboxWriter::new();
        writer
            .append(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                1,
                b"data",
            )
            .await
            .unwrap();
        writer
            .clear(&drasi_core_types::OutputPartition::Component(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                    .expect("fixture UUID"),
            ))
            .await
            .unwrap();
        let entries = writer
            .read_from(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                0,
            )
            .await
            .unwrap();
        assert!(entries.is_empty());
    }

    #[tokio::test]
    async fn test_trim_to_capacity() {
        let writer = InMemoryOutboxWriter::new();
        for i in 1..=10 {
            writer
                .append(
                    &drasi_core_types::OutputPartition::Component(
                        drasi_core_types::ComponentId::try_new(
                            "00000000-0000-0000-0000-00000000002b",
                        )
                        .expect("fixture UUID"),
                    ),
                    i,
                    b"data",
                )
                .await
                .unwrap();
        }
        let removed = writer
            .trim_to_capacity(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                3,
            )
            .await
            .unwrap();
        assert_eq!(removed, 7);

        let entries = writer
            .read_from(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                0,
            )
            .await
            .unwrap();
        assert_eq!(entries.len(), 3);
        // Should keep the latest 3: 8, 9, 10
        assert_eq!(entries[0].0, 8);
        assert_eq!(entries[1].0, 9);
        assert_eq!(entries[2].0, 10);
    }

    #[tokio::test]
    async fn test_trim_no_op_when_under_capacity() {
        let writer = InMemoryOutboxWriter::new();
        writer
            .append(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                1,
                b"data",
            )
            .await
            .unwrap();
        let removed = writer
            .trim_to_capacity(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                5,
            )
            .await
            .unwrap();
        assert_eq!(removed, 0);
    }

    #[tokio::test]
    async fn test_trim_before() {
        let writer = InMemoryOutboxWriter::new();
        for i in 1..=5 {
            writer
                .append(
                    &drasi_core_types::OutputPartition::Component(
                        drasi_core_types::ComponentId::try_new(
                            "00000000-0000-0000-0000-00000000002b",
                        )
                        .expect("fixture UUID"),
                    ),
                    i,
                    b"data",
                )
                .await
                .unwrap();
        }
        let removed = writer
            .trim_before(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                4,
            )
            .await
            .unwrap();
        assert_eq!(removed, 3);

        let entries = writer
            .read_from(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                0,
            )
            .await
            .unwrap();
        assert_eq!(
            entries.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(),
            vec![4, 5]
        );
    }

    #[tokio::test]
    async fn test_trim_before_no_op() {
        let writer = InMemoryOutboxWriter::new();
        writer
            .append(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                5,
                b"data",
            )
            .await
            .unwrap();
        let removed = writer
            .trim_before(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                5,
            )
            .await
            .unwrap();
        assert_eq!(removed, 0);
        assert_eq!(
            writer
                .read_from(
                    &drasi_core_types::OutputPartition::Component(
                        drasi_core_types::ComponentId::try_new(
                            "00000000-0000-0000-0000-00000000002b"
                        )
                        .expect("fixture UUID")
                    ),
                    0
                )
                .await
                .unwrap()
                .len(),
            1
        );
    }

    struct DefaultPagingOutbox(InMemoryOutboxWriter);

    #[async_trait]
    impl OutboxWriter for DefaultPagingOutbox {
        async fn append(
            &self,
            query_id: &drasi_core_types::OutputPartition,
            sequence: u64,
            data: &[u8],
        ) -> Result<(), IndexError> {
            self.0.append(query_id, sequence, data).await
        }

        async fn read_from(
            &self,
            query_id: &drasi_core_types::OutputPartition,
            after_sequence: u64,
        ) -> Result<Vec<(u64, Vec<u8>)>, IndexError> {
            self.0.read_from(query_id, after_sequence).await
        }

        async fn read_latest_sequence(
            &self,
            query_id: &drasi_core_types::OutputPartition,
        ) -> Result<Option<u64>, IndexError> {
            self.0.read_latest_sequence(query_id).await
        }

        async fn clear(
            &self,
            query_id: &drasi_core_types::OutputPartition,
        ) -> Result<(), IndexError> {
            self.0.clear(query_id).await
        }

        async fn trim_to_capacity(
            &self,
            query_id: &drasi_core_types::OutputPartition,
            capacity: usize,
        ) -> Result<usize, IndexError> {
            self.0.trim_to_capacity(query_id, capacity).await
        }
    }

    #[tokio::test]
    async fn test_append_and_trim_keeps_tail() {
        let writer = InMemoryOutboxWriter::new();
        writer
            .append(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                1,
                b"a",
            )
            .await
            .unwrap();
        writer
            .append(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                2,
                b"b",
            )
            .await
            .unwrap();
        let removed = writer
            .append_and_trim(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                3,
                b"c",
                2,
            )
            .await
            .unwrap();
        assert_eq!(removed, 1);
        let entries = writer
            .read_from(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                0,
            )
            .await
            .unwrap();
        assert_eq!(
            entries.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(),
            vec![2, 3]
        );
    }

    #[tokio::test]
    async fn default_trim_before_on_gapped_outbox_keeps_sequence_window() {
        let writer = DefaultPagingOutbox(InMemoryOutboxWriter::new());
        writer
            .append(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                1,
                b"a",
            )
            .await
            .unwrap();
        writer
            .append(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                2,
                b"b",
            )
            .await
            .unwrap();
        writer
            .append(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                3,
                b"c",
            )
            .await
            .unwrap();
        writer
            .append(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                5,
                b"e",
            )
            .await
            .unwrap();
        writer
            .trim_before(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                4,
            )
            .await
            .unwrap();
        let seqs: Vec<u64> = writer
            .read_from(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                0,
            )
            .await
            .unwrap()
            .into_iter()
            .map(|(seq, _)| seq)
            .collect();
        assert_eq!(
            seqs,
            vec![5],
            "default trim_before must keep sequences >= retain_from, not the newest N by count"
        );
    }

    #[tokio::test]
    async fn test_default_trim_before_uses_trim_to_capacity() {
        let writer = DefaultPagingOutbox(InMemoryOutboxWriter::new());
        for i in 1..=10 {
            writer
                .append(
                    &drasi_core_types::OutputPartition::Component(
                        drasi_core_types::ComponentId::try_new(
                            "00000000-0000-0000-0000-00000000002b",
                        )
                        .expect("fixture UUID"),
                    ),
                    i,
                    b"data",
                )
                .await
                .unwrap();
        }
        let removed = writer
            .trim_before(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                8,
            )
            .await
            .unwrap();
        assert_eq!(removed, 7);
        let entries = writer
            .read_from(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                0,
            )
            .await
            .unwrap();
        assert_eq!(
            entries.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(),
            vec![8, 9, 10]
        );
    }

    #[tokio::test]
    async fn test_isolation_between_queries() {
        let writer = InMemoryOutboxWriter::new();
        writer
            .append(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID"),
                ),
                1,
                b"a",
            )
            .await
            .unwrap();
        writer
            .append(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002c")
                        .expect("fixture UUID"),
                ),
                1,
                b"b",
            )
            .await
            .unwrap();

        writer
            .clear(&drasi_core_types::OutputPartition::Component(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                    .expect("fixture UUID"),
            ))
            .await
            .unwrap();
        assert!(writer
            .read_from(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                        .expect("fixture UUID")
                ),
                0
            )
            .await
            .unwrap()
            .is_empty());
        assert_eq!(
            writer
                .read_from(
                    &drasi_core_types::OutputPartition::Component(
                        drasi_core_types::ComponentId::try_new(
                            "00000000-0000-0000-0000-00000000002c"
                        )
                        .expect("fixture UUID")
                    ),
                    0
                )
                .await
                .unwrap()
                .len(),
            1
        );
    }
}
