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

//! Integration tests for Cosmos DB OutboxWriter and LiveResultsWriter implementations.
//!
//! Run locally with Docker:
//! `cargo test -p drasi-index-cosmosdb --test outbox_live_results_tests -- --ignored --test-threads=1`

#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use azure_data_cosmos::clients::ContainerClient;
use drasi_core::interface::{
    LiveResultsWriter, OutboxWriter, RowMutation, SessionControl, SessionGuard,
};
use drasi_index_cosmosdb::{
    CosmosDbIndexProvider, CosmosLiveResultsWriter, CosmosOutboxWriter, CosmosSessionControl,
    CosmosSessionState,
};
use shared_tests::cosmos_helpers::{setup_cosmos_emulator, CosmosEmulatorGuard};
use tokio::sync::OnceCell;
use uuid::Uuid;

struct SharedCosmos {
    _guard: CosmosEmulatorGuard,
    provider: CosmosDbIndexProvider,
}

static SHARED_COSMOS: OnceCell<SharedCosmos> = OnceCell::const_new();

async fn shared_container() -> ContainerClient {
    let shared = SHARED_COSMOS
        .get_or_init(|| async {
            let guard = setup_cosmos_emulator().await;
            let provider = CosmosDbIndexProvider::with_account_key(
                guard.endpoint(),
                guard.key(),
                "drasi_outbox_tests",
                "indexes",
            )
            .with_emulator_mode(true)
            .with_auto_create_resources(true);
            let _ = provider.container_client().await.unwrap();
            SharedCosmos {
                _guard: guard,
                provider,
            }
        })
        .await;
    shared.provider.container_client().await.unwrap()
}

fn unique_query_id() -> String {
    format!("test-{}", Uuid::new_v4())
}

fn outbox_sequences(entries: &[(u64, Vec<u8>)]) -> Vec<u64> {
    entries.iter().map(|(seq, _)| *seq).collect()
}

// --- OutboxWriter tests ---

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn test_cosmos_outbox_append_and_read() {
    let container = shared_container().await;
    let qid = unique_query_id();
    let writer = CosmosOutboxWriter::new(&qid, container);

    writer.append(&qid, 1, b"hello").await.unwrap();
    writer.append(&qid, 2, b"world").await.unwrap();
    writer.append(&qid, 5, b"skip").await.unwrap();

    let entries = writer.read_from(&qid, 0).await.unwrap();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0], (1, b"hello".to_vec()));
    assert_eq!(entries[1], (2, b"world".to_vec()));
    assert_eq!(entries[2], (5, b"skip".to_vec()));

    let entries = writer.read_from(&qid, 2).await.unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0], (5, b"skip".to_vec()));

    let entries = writer.read_from(&qid, 5).await.unwrap();
    assert!(entries.is_empty());
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn test_cosmos_outbox_read_latest_sequence() {
    let container = shared_container().await;
    let qid = unique_query_id();
    let writer = CosmosOutboxWriter::new(&qid, container);

    assert_eq!(writer.read_latest_sequence(&qid).await.unwrap(), None);

    writer.append(&qid, 10, b"data").await.unwrap();
    writer.append(&qid, 20, b"data").await.unwrap();
    assert_eq!(writer.read_latest_sequence(&qid).await.unwrap(), Some(20));
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn test_cosmos_outbox_clear() {
    let container = shared_container().await;
    let qid = unique_query_id();
    let writer = CosmosOutboxWriter::new(&qid, container);

    writer.append(&qid, 1, b"data1").await.unwrap();
    writer.append(&qid, 2, b"data2").await.unwrap();
    writer.clear(&qid).await.unwrap();

    assert!(writer.read_from(&qid, 0).await.unwrap().is_empty());
    assert_eq!(writer.read_latest_sequence(&qid).await.unwrap(), None);
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn test_cosmos_outbox_trim_to_capacity() {
    let container = shared_container().await;
    let qid = unique_query_id();
    let writer = CosmosOutboxWriter::new(&qid, container);

    for i in 1..=10 {
        writer.append(&qid, i, b"data").await.unwrap();
    }

    let removed = writer.trim_to_capacity(&qid, 3).await.unwrap();
    assert_eq!(removed, 7);

    let entries = writer.read_from(&qid, 0).await.unwrap();
    assert_eq!(outbox_sequences(&entries), vec![8, 9, 10]);
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn test_cosmos_outbox_trim_before() {
    let container = shared_container().await;
    let qid = unique_query_id();
    let writer = CosmosOutboxWriter::new(&qid, container);

    for i in 1..=5 {
        writer.append(&qid, i, b"data").await.unwrap();
    }

    let removed = writer.trim_before(&qid, 4).await.unwrap();
    assert_eq!(removed, 3);
    assert_eq!(
        outbox_sequences(&writer.read_from(&qid, 0).await.unwrap()),
        vec![4, 5]
    );
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn test_cosmos_outbox_trim_before_without_active_session() {
    let container = shared_container().await;
    let qid = unique_query_id();
    let direct = CosmosOutboxWriter::new(&qid, container.clone());
    for i in 1..=5 {
        direct.append(&qid, i, b"data").await.unwrap();
    }

    let session_state = Arc::new(CosmosSessionState::new(&qid, container.clone()));
    let writer = CosmosOutboxWriter::new(&qid, container).with_session_state(session_state);
    let removed = writer.trim_before(&qid, 4).await.unwrap();
    assert_eq!(removed, 3);
    assert_eq!(
        outbox_sequences(&writer.read_from(&qid, 0).await.unwrap()),
        vec![4, 5]
    );
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn test_cosmos_outbox_trim_before_in_session_rolls_back() {
    let container = shared_container().await;
    let qid = unique_query_id();
    let session_state = Arc::new(CosmosSessionState::new(&qid, container.clone()));
    let session_control: Arc<dyn SessionControl> =
        Arc::new(CosmosSessionControl::new(session_state.clone()));
    let writer = CosmosOutboxWriter::new(&qid, container).with_session_state(session_state);

    {
        let guard = SessionGuard::begin(session_control.clone())
            .await
            .expect("begin");
        for seq in 1..=4 {
            writer.append(&qid, seq, b"data").await.unwrap();
        }
        guard.commit().await.expect("commit");
    }

    {
        let guard = SessionGuard::begin(session_control.clone())
            .await
            .expect("begin");
        writer.append(&qid, 5, b"five").await.unwrap();
        writer.trim_before(&qid, 4).await.unwrap();
        drop(guard);
    }
    assert_eq!(
        outbox_sequences(&writer.read_from(&qid, 0).await.unwrap()),
        vec![1, 2, 3, 4]
    );

    {
        let guard = SessionGuard::begin(session_control).await.expect("begin");
        writer.append(&qid, 5, b"five").await.unwrap();
        writer.trim_before(&qid, 4).await.unwrap();
        guard.commit().await.expect("commit");
    }
    assert_eq!(
        outbox_sequences(&writer.read_from(&qid, 0).await.unwrap()),
        vec![4, 5]
    );
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn test_cosmos_outbox_trim_to_capacity_sees_uncommitted_appends() {
    let container = shared_container().await;
    let qid = unique_query_id();
    let session_state = Arc::new(CosmosSessionState::new(&qid, container.clone()));
    let session_control: Arc<dyn SessionControl> =
        Arc::new(CosmosSessionControl::new(session_state.clone()));
    let writer = CosmosOutboxWriter::new(&qid, container).with_session_state(session_state);

    let guard = SessionGuard::begin(session_control).await.expect("begin");
    for seq in 1..=5 {
        writer.append(&qid, seq, b"data").await.unwrap();
    }
    let removed = writer.trim_to_capacity(&qid, 2).await.unwrap();
    assert_eq!(removed, 3);
    guard.commit().await.expect("commit");
    assert_eq!(
        outbox_sequences(&writer.read_from(&qid, 0).await.unwrap()),
        vec![4, 5]
    );
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn test_cosmos_outbox_trim_no_op() {
    let container = shared_container().await;
    let qid = unique_query_id();
    let writer = CosmosOutboxWriter::new(&qid, container);

    writer.append(&qid, 1, b"data").await.unwrap();
    let removed = writer.trim_to_capacity(&qid, 5).await.unwrap();
    assert_eq!(removed, 0);
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn test_cosmos_outbox_isolation_between_queries() {
    let container = shared_container().await;
    let qid1 = unique_query_id();
    let qid2 = unique_query_id();
    let writer1 = CosmosOutboxWriter::new(&qid1, container.clone());
    let writer2 = CosmosOutboxWriter::new(&qid2, container);

    writer1.append(&qid1, 1, b"q1-data").await.unwrap();
    writer2.append(&qid2, 1, b"q2-data").await.unwrap();

    writer1.clear(&qid1).await.unwrap();
    assert!(writer1.read_from(&qid1, 0).await.unwrap().is_empty());
    assert_eq!(writer2.read_from(&qid2, 0).await.unwrap().len(), 1);
}

// --- LiveResultsWriter tests ---

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn test_cosmos_live_results_apply_upserts() {
    let container = shared_container().await;
    let qid = unique_query_id();
    let writer = CosmosLiveResultsWriter::new(&qid, container);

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
    writer.apply_mutations(&qid, &mutations).await.unwrap();

    assert_eq!(writer.row_count(&qid).await.unwrap(), 2);
    assert_eq!(writer.read_snapshot(&qid).await.unwrap().len(), 2);
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn test_cosmos_live_results_apply_delete_and_missing_delete_is_safe() {
    let container = shared_container().await;
    let qid = unique_query_id();
    let writer = CosmosLiveResultsWriter::new(&qid, container);

    writer
        .apply_mutations(
            &qid,
            &[RowMutation {
                row_signature: 1,
                data: Some(b"row1"),
            }],
        )
        .await
        .unwrap();

    // Deleting an existing row AND a non-existent row in the same batch must succeed.
    writer
        .apply_mutations(
            &qid,
            &[
                RowMutation {
                    row_signature: 1,
                    data: None,
                },
                RowMutation {
                    row_signature: 999,
                    data: None,
                },
            ],
        )
        .await
        .unwrap();

    assert_eq!(writer.row_count(&qid).await.unwrap(), 0);
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn test_cosmos_live_results_upsert_overwrites() {
    let container = shared_container().await;
    let qid = unique_query_id();
    let writer = CosmosLiveResultsWriter::new(&qid, container);

    writer
        .apply_mutations(
            &qid,
            &[RowMutation {
                row_signature: 1,
                data: Some(b"v1"),
            }],
        )
        .await
        .unwrap();
    writer
        .apply_mutations(
            &qid,
            &[RowMutation {
                row_signature: 1,
                data: Some(b"v2"),
            }],
        )
        .await
        .unwrap();

    assert_eq!(writer.row_count(&qid).await.unwrap(), 1);
    let snapshot = writer.read_snapshot(&qid).await.unwrap();
    assert_eq!(snapshot[0].1, b"v2");
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn test_cosmos_live_results_clear() {
    let container = shared_container().await;
    let qid = unique_query_id();
    let writer = CosmosLiveResultsWriter::new(&qid, container);

    writer
        .apply_mutations(
            &qid,
            &[RowMutation {
                row_signature: 1,
                data: Some(b"data"),
            }],
        )
        .await
        .unwrap();
    writer.clear(&qid).await.unwrap();
    assert_eq!(writer.row_count(&qid).await.unwrap(), 0);
    assert!(writer.read_snapshot(&qid).await.unwrap().is_empty());
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn test_cosmos_live_results_isolation_between_queries() {
    let container = shared_container().await;
    let qid1 = unique_query_id();
    let qid2 = unique_query_id();
    let writer1 = CosmosLiveResultsWriter::new(&qid1, container.clone());
    let writer2 = CosmosLiveResultsWriter::new(&qid2, container);

    writer1
        .apply_mutations(
            &qid1,
            &[RowMutation {
                row_signature: 1,
                data: Some(b"a"),
            }],
        )
        .await
        .unwrap();
    writer2
        .apply_mutations(
            &qid2,
            &[RowMutation {
                row_signature: 1,
                data: Some(b"b"),
            }],
        )
        .await
        .unwrap();

    writer1.clear(&qid1).await.unwrap();
    assert_eq!(writer1.row_count(&qid1).await.unwrap(), 0);
    assert_eq!(writer2.row_count(&qid2).await.unwrap(), 1);
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn test_cosmos_live_results_atomic_batch() {
    let container = shared_container().await;
    let qid = unique_query_id();
    let writer = CosmosLiveResultsWriter::new(&qid, container);

    writer
        .apply_mutations(
            &qid,
            &[
                RowMutation {
                    row_signature: 1,
                    data: Some(b"initial"),
                },
                RowMutation {
                    row_signature: 2,
                    data: Some(b"to-delete"),
                },
                RowMutation {
                    row_signature: 3,
                    data: Some(b"keep"),
                },
            ],
        )
        .await
        .unwrap();

    writer
        .apply_mutations(
            &qid,
            &[
                RowMutation {
                    row_signature: 1,
                    data: Some(b"updated"),
                },
                RowMutation {
                    row_signature: 2,
                    data: None,
                },
            ],
        )
        .await
        .unwrap();

    assert_eq!(writer.row_count(&qid).await.unwrap(), 2);
    let mut snapshot = writer.read_snapshot(&qid).await.unwrap();
    snapshot.sort_by_key(|(sig, _)| *sig);
    assert_eq!(snapshot[0], (1, b"updated".to_vec()));
    assert_eq!(snapshot[1], (3, b"keep".to_vec()));
}
