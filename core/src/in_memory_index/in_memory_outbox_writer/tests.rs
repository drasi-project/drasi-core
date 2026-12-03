// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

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
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000081")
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
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000081")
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
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000081")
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
async fn test_trim_before() {
    let writer = InMemoryOutboxWriter::new();
    for i in 1..=5 {
        writer
            .append(
                &drasi_core_types::OutputPartition::Component(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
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
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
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

    async fn clear(&self, query_id: &drasi_core_types::OutputPartition) -> Result<(), IndexError> {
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
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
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
