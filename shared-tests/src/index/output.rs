// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Conformance cases for the output stores of an index backend: the outbox
//! ([`OutboxWriter`]) and the live result rows ([`LiveResultsWriter`]).
//!
//! Each case takes an empty store and the query whose output it writes. The
//! isolation cases take two stores and queries; a backend whose store serves
//! every query passes the same store twice.

#![allow(clippy::unwrap_used)]

use std::num::NonZeroUsize;

use drasi_core::interface::{
    LiveResultsWriter, OutboxPageLimits, OutboxWriter, OutputPartition, RowMutation,
};
use drasi_core_types::ComponentId;

/// The query of a backend whose store is not bound to one.
pub fn query() -> ComponentId {
    ComponentId::try_new("00000000-0000-0000-0000-00000000002b").expect("fixture UUID")
}

/// A second query of a backend whose store is not bound to one.
pub fn other_query() -> ComponentId {
    ComponentId::try_new("00000000-0000-0000-0000-00000000002c").expect("fixture UUID")
}

fn partition(query: &ComponentId) -> OutputPartition {
    OutputPartition::Component(query.clone())
}

/// Appended records are read back in sequence order after any position.
pub async fn outbox_append_and_read(writer: &dyn OutboxWriter, query: &ComponentId) {
    let output = partition(query);
    writer.append(&output, 1, b"hello").await.unwrap();
    writer.append(&output, 2, b"world").await.unwrap();
    writer.append(&output, 5, b"skip").await.unwrap();

    let entries = writer.read_from(&output, 0).await.unwrap();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0], (1, b"hello".to_vec()));
    assert_eq!(entries[1], (2, b"world".to_vec()));
    assert_eq!(entries[2], (5, b"skip".to_vec()));

    // Read from middle
    let entries = writer.read_from(&output, 2).await.unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0], (5, b"skip".to_vec()));

    // Read from end
    let entries = writer.read_from(&output, 5).await.unwrap();
    assert!(entries.is_empty());
}

/// The latest sequence is the highest appended, not the last appended.
pub async fn outbox_read_latest_sequence(writer: &dyn OutboxWriter, query: &ComponentId) {
    let output = partition(query);
    assert_eq!(writer.read_latest_sequence(&output).await.unwrap(), None);

    writer.append(&output, 10, b"data").await.unwrap();
    writer.append(&output, 20, b"data").await.unwrap();
    assert_eq!(
        writer.read_latest_sequence(&output).await.unwrap(),
        Some(20)
    );

    writer.append(&output, 15, b"data").await.unwrap();
    // Latest should still be 20 (ordered by key)
    assert_eq!(
        writer.read_latest_sequence(&output).await.unwrap(),
        Some(20)
    );
}

/// Clearing removes every record and the latest sequence.
pub async fn outbox_clear(writer: &dyn OutboxWriter, query: &ComponentId) {
    let output = partition(query);
    writer.append(&output, 1, b"data1").await.unwrap();
    writer.append(&output, 2, b"data2").await.unwrap();
    writer.clear(&output).await.unwrap();

    let entries = writer.read_from(&output, 0).await.unwrap();
    assert!(entries.is_empty());
    assert_eq!(writer.read_latest_sequence(&output).await.unwrap(), None);
}

/// Trimming to a capacity keeps the newest records.
pub async fn outbox_trim_to_capacity(writer: &dyn OutboxWriter, query: &ComponentId) {
    let output = partition(query);
    for i in 1..=10 {
        writer.append(&output, i, b"data").await.unwrap();
    }

    let removed = writer.trim_to_capacity(&output, 3).await.unwrap();
    assert_eq!(removed, 7);

    let entries = writer.read_from(&output, 0).await.unwrap();
    assert_eq!(entries.len(), 3);
    // Should keep the latest 3: 8, 9, 10
    assert_eq!(entries[0].0, 8);
    assert_eq!(entries[1].0, 9);
    assert_eq!(entries[2].0, 10);
}

/// Trimming to a capacity above the record count removes nothing.
pub async fn outbox_trim_no_op(writer: &dyn OutboxWriter, query: &ComponentId) {
    let output = partition(query);
    writer.append(&output, 1, b"data").await.unwrap();
    let removed = writer.trim_to_capacity(&output, 5).await.unwrap();
    assert_eq!(removed, 0);
}

/// Clearing one query's outbox leaves another query's untouched.
pub async fn outbox_isolation_between_queries(
    (first, first_query): (&dyn OutboxWriter, &ComponentId),
    (second, second_query): (&dyn OutboxWriter, &ComponentId),
) {
    let (first_output, second_output) = (partition(first_query), partition(second_query));
    first.append(&first_output, 1, b"q1-data").await.unwrap();
    second.append(&second_output, 1, b"q2-data").await.unwrap();

    first.clear(&first_output).await.unwrap();
    assert!(first.read_from(&first_output, 0).await.unwrap().is_empty());
    assert_eq!(second.read_from(&second_output, 0).await.unwrap().len(), 1);
}

/// Upserted rows are counted and read back.
pub async fn live_results_apply_upserts(writer: &dyn LiveResultsWriter, query: &ComponentId) {
    let mutations = vec![
        RowMutation {
            row_signature: 1,
            data: Some(b"row1"),
        },
        RowMutation {
            row_signature: 2,
            data: Some(b"row2"),
        },
    ];
    writer.apply_mutations(query, &mutations).await.unwrap();

    assert_eq!(writer.row_count(query).await.unwrap(), 2);
    let snapshot = writer.read_snapshot(query).await.unwrap();
    assert_eq!(snapshot.len(), 2);
}

/// A mutation without data deletes the row.
pub async fn live_results_apply_delete(writer: &dyn LiveResultsWriter, query: &ComponentId) {
    writer
        .apply_mutations(
            query,
            &[RowMutation {
                row_signature: 1,
                data: Some(b"row1"),
            }],
        )
        .await
        .unwrap();

    writer
        .apply_mutations(
            query,
            &[RowMutation {
                row_signature: 1,
                data: None,
            }],
        )
        .await
        .unwrap();

    assert_eq!(writer.row_count(query).await.unwrap(), 0);
}

/// An upsert of an existing row replaces its data.
pub async fn live_results_upsert_overwrites(writer: &dyn LiveResultsWriter, query: &ComponentId) {
    writer
        .apply_mutations(
            query,
            &[RowMutation {
                row_signature: 1,
                data: Some(b"v1"),
            }],
        )
        .await
        .unwrap();
    writer
        .apply_mutations(
            query,
            &[RowMutation {
                row_signature: 1,
                data: Some(b"v2"),
            }],
        )
        .await
        .unwrap();

    assert_eq!(writer.row_count(query).await.unwrap(), 1);
    let snapshot = writer.read_snapshot(query).await.unwrap();
    assert_eq!(snapshot[0].1, b"v2");
}

/// Clearing removes every row.
pub async fn live_results_clear(writer: &dyn LiveResultsWriter, query: &ComponentId) {
    writer
        .apply_mutations(
            query,
            &[RowMutation {
                row_signature: 1,
                data: Some(b"data"),
            }],
        )
        .await
        .unwrap();
    writer.clear(query).await.unwrap();
    assert_eq!(writer.row_count(query).await.unwrap(), 0);
    assert!(writer.read_snapshot(query).await.unwrap().is_empty());
}

/// Clearing one query's rows leaves another query's untouched.
pub async fn live_results_isolation_between_queries(
    (first, first_query): (&dyn LiveResultsWriter, &ComponentId),
    (second, second_query): (&dyn LiveResultsWriter, &ComponentId),
) {
    first
        .apply_mutations(
            first_query,
            &[RowMutation {
                row_signature: 1,
                data: Some(b"a"),
            }],
        )
        .await
        .unwrap();
    second
        .apply_mutations(
            second_query,
            &[RowMutation {
                row_signature: 1,
                data: Some(b"b"),
            }],
        )
        .await
        .unwrap();

    first.clear(first_query).await.unwrap();
    assert_eq!(first.row_count(first_query).await.unwrap(), 0);
    assert_eq!(second.row_count(second_query).await.unwrap(), 1);
}

/// Pages hold rows in increasing signature order after the exclusive cursor
/// (`None` includes signature zero), within the outbox page limits: a lone
/// first row may exceed the byte budget.
pub async fn live_results_read_page(writer: &dyn LiveResultsWriter, query: &ComponentId) {
    let row = |signature: u64| (signature, format!("row-{signature}").into_bytes());
    let rows: Vec<_> = [30, 0, 10, 20].into_iter().map(row).collect();
    let mutations: Vec<_> = rows
        .iter()
        .map(|(signature, data)| RowMutation {
            row_signature: *signature,
            data: Some(data.as_slice()),
        })
        .collect();
    writer.apply_mutations(query, &mutations).await.unwrap();

    let limits = |records, bytes| OutboxPageLimits {
        max_records: NonZeroUsize::new(records).unwrap(),
        max_bytes: NonZeroUsize::new(bytes).unwrap(),
    };
    assert_eq!(
        writer
            .read_page(query, None, limits(2, 1024))
            .await
            .unwrap(),
        [row(0), row(10)]
    );
    assert_eq!(
        writer
            .read_page(query, Some(10), limits(2, 1024))
            .await
            .unwrap(),
        [row(20), row(30)]
    );
    assert!(writer
        .read_page(query, Some(30), limits(2, 1024))
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        writer
            .read_page(query, Some(0), limits(4, 1))
            .await
            .unwrap(),
        [row(10)]
    );
}
