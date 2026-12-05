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

//! Session atomicity, rollback, nested depth, chunked >100-op overflow, and
//! `IndexBackendPlugin` lifecycle tests against the Dockerized Cosmos DB emulator.

#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use drasi_core::{
    evaluation::functions::aggregation::ValueAccumulator,
    interface::{
        IndexBackendPlugin, PushType, ResultKey, ResultOwner, RowMutation, SessionControl,
    },
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference},
};
use drasi_index_cosmosdb::CosmosDbIndexProvider;
use futures::StreamExt;
use ordered_float::OrderedFloat;
use shared_tests::cosmos_helpers::{setup_cosmos_emulator, CosmosEmulatorGuard};
use tokio::sync::OnceCell;
use uuid::Uuid;

struct SharedCosmos {
    guard: CosmosEmulatorGuard,
    provider: CosmosDbIndexProvider,
}

static SHARED_COSMOS: OnceCell<SharedCosmos> = OnceCell::const_new();

async fn shared_cosmos() -> &'static SharedCosmos {
    SHARED_COSMOS
        .get_or_init(|| async {
            let guard = setup_cosmos_emulator().await;
            let provider = CosmosDbIndexProvider::with_account_key(
                guard.endpoint(),
                guard.key(),
                "drasi_atomicity_tests",
                "indexes",
            )
            .with_emulator_mode(true)
            .with_auto_create_resources(true)
            .with_enable_archive(true);
            let _ = provider.container_client().await.unwrap();
            SharedCosmos { guard, provider }
        })
        .await
}

fn node(source: &str, id: &str, ts: u64) -> Element {
    Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new(source, id),
            labels: Arc::new([Arc::from("TestLabel")]),
            effective_from: ts,
        },
        properties: ElementPropertyMap::new(),
    }
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn session_rollback_discards_all_index_writes() {
    let qid = format!("test-{}", Uuid::new_v4());
    let created = shared_cosmos()
        .await
        .provider
        .create_indexes(&qid)
        .await
        .unwrap();
    let sc = created.set.session_control;
    let ei = created.set.element_index;
    let ri = created.set.result_index;
    let fq = created.set.future_queue;
    let cp = created.checkpoint_store.unwrap();
    let ob = created.outbox_writer.unwrap();
    let lr = created.live_results_writer.unwrap();

    let elem_ref = ElementReference::new("src1", "n1");
    let rkey = ResultKey::InputHash(1);
    let rowner = ResultOwner::Function(0);

    sc.begin().await.unwrap();
    ei.set_element(&node("src1", "n1", 1000), &vec![])
        .await
        .unwrap();
    ri.set(
        rkey.clone(),
        rowner.clone(),
        Some(ValueAccumulator::Count { value: 42 }),
    )
    .await
    .unwrap();
    fq.push(PushType::Always, 1, 1, &elem_ref, 10, 20)
        .await
        .unwrap();
    cp.stage_checkpoint("src1", 7, None).await.unwrap();
    cp.stage_result_sequence(&qid, 3).await.unwrap();
    ob.append(&qid, 3, b"payload").await.unwrap();
    lr.apply_mutations(
        &qid,
        &[RowMutation {
            row_signature: 9,
            data: Some(b"row"),
        }],
    )
    .await
    .unwrap();
    sc.rollback().unwrap();

    sc.begin().await.unwrap();
    assert!(ei.get_element(&elem_ref).await.unwrap().is_none());
    assert!(ri.get(&rkey, &rowner).await.unwrap().is_none());
    assert!(cp.read_checkpoint("src1").await.unwrap().is_none());
    assert_eq!(cp.read_result_sequence(&qid).await.unwrap(), None);
    sc.rollback().unwrap();

    assert!(fq.peek_due_time().await.unwrap().is_none());
    assert!(ob.read_from(&qid, 0).await.unwrap().is_empty());
    assert_eq!(lr.row_count(&qid).await.unwrap(), 0);
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn session_nested_commit_persists_all_indexes_atomically() {
    let qid = format!("test-{}", Uuid::new_v4());
    let created = shared_cosmos()
        .await
        .provider
        .create_indexes(&qid)
        .await
        .unwrap();
    let sc = created.set.session_control;
    let ei = created.set.element_index;
    let ri = created.set.result_index;
    let fq = created.set.future_queue;
    let cp = created.checkpoint_store.unwrap();
    let ob = created.outbox_writer.unwrap();
    let lr = created.live_results_writer.unwrap();

    let elem_ref = ElementReference::new("src1", "n1");
    let rkey = ResultKey::InputHash(1);
    let rowner = ResultOwner::Function(0);

    // Outer begin (drasi-lib) + inner begin (drasi-core)
    sc.begin().await.unwrap();
    sc.begin().await.unwrap();

    ei.set_element(&node("src1", "n1", 1000), &vec![0])
        .await
        .unwrap();
    ri.set(
        rkey.clone(),
        rowner.clone(),
        Some(ValueAccumulator::Count { value: 42 }),
    )
    .await
    .unwrap();
    ri.increment_value_count(1, OrderedFloat(5.0), 2)
        .await
        .unwrap();
    fq.push(PushType::Always, 1, 1, &elem_ref, 10, 20)
        .await
        .unwrap();

    // Inner commit is a nested no-op; nothing is flushed to Cosmos DB yet.
    sc.commit().await.unwrap();
    assert!(fq.peek_due_time().await.unwrap().is_none());

    cp.stage_checkpoint("src1", 7, None).await.unwrap();
    cp.stage_result_sequence(&qid, 3).await.unwrap();
    ob.append(&qid, 3, b"payload").await.unwrap();
    lr.apply_mutations(
        &qid,
        &[RowMutation {
            row_signature: 9,
            data: Some(b"row"),
        }],
    )
    .await
    .unwrap();

    // Outermost commit flushes everything in a single TransactionalBatch.
    sc.commit().await.unwrap();

    sc.begin().await.unwrap();
    assert!(ei.get_element(&elem_ref).await.unwrap().is_some());
    assert!(matches!(
        ri.get(&rkey, &rowner).await.unwrap(),
        Some(ValueAccumulator::Count { value: 42 })
    ));
    assert_eq!(ri.get_value_count(1, OrderedFloat(5.0)).await.unwrap(), 2);
    assert_eq!(
        cp.read_checkpoint("src1").await.unwrap().unwrap().sequence,
        7
    );
    assert_eq!(cp.read_result_sequence(&qid).await.unwrap(), Some(3));
    sc.rollback().unwrap();

    assert_eq!(fq.peek_due_time().await.unwrap(), Some(20));
    assert_eq!(
        ob.read_from(&qid, 0).await.unwrap(),
        vec![(3, b"payload".to_vec())]
    );
    assert_eq!(lr.row_count(&qid).await.unwrap(), 1);
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn session_delete_then_reinsert_and_relationship_edges() {
    let qid = format!("test-{}", Uuid::new_v4());
    let created = shared_cosmos()
        .await
        .provider
        .create_indexes(&qid)
        .await
        .unwrap();
    let sc = created.set.session_control;
    let ei = created.set.element_index;

    let a_ref = ElementReference::new("src", "a");
    let b_ref = ElementReference::new("src", "b");
    let rel_ref = ElementReference::new("src", "rel1");

    let rel = Element::Relation {
        metadata: ElementMetadata {
            reference: rel_ref.clone(),
            labels: Arc::new([Arc::from("KNOWS")]),
            effective_from: 1000,
        },
        in_node: a_ref.clone(),
        out_node: b_ref.clone(),
        properties: ElementPropertyMap::new(),
    };

    sc.begin().await.unwrap();
    ei.set_element(&node("src", "a", 1000), &vec![0])
        .await
        .unwrap();
    ei.set_element(&node("src", "b", 1000), &vec![0])
        .await
        .unwrap();
    ei.set_element(&rel, &vec![0]).await.unwrap();
    sc.commit().await.unwrap();

    // Delete and reinsert in the same session, and check edge visibility.
    sc.begin().await.unwrap();
    ei.delete_element(&a_ref).await.unwrap();
    ei.set_element(&node("src", "a", 2000), &vec![0])
        .await
        .unwrap();
    let in_edges: Vec<_> = ei
        .get_slot_elements_by_inbound(0, &a_ref)
        .await
        .unwrap()
        .collect()
        .await;
    // Deleting node a removed its inbound edge doc for slot 0.
    assert!(in_edges.is_empty());
    sc.commit().await.unwrap();

    sc.begin().await.unwrap();
    let elem = ei.get_element(&a_ref).await.unwrap().unwrap();
    assert_eq!(elem.get_effective_from(), 2000);
    sc.rollback().unwrap();
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn session_overflow_over_100_ops_chunks_cleanly() {
    let qid = format!("test-{}", Uuid::new_v4());
    let created = shared_cosmos()
        .await
        .provider
        .create_indexes(&qid)
        .await
        .unwrap();
    let sc = created.set.session_control;
    let ei = created.set.element_index;

    // 120 elements with archive enabled = 240 Cosmos DB documents (> 100-op TransactionalBatch limit).
    sc.begin().await.unwrap();
    for i in 0..120 {
        ei.set_element(&node("src", &format!("bulk-{i}"), 1000 + i), &vec![])
            .await
            .unwrap();
    }
    sc.commit().await.unwrap();

    sc.begin().await.unwrap();
    for i in [0u64, 50, 99, 100, 119] {
        let elem = ei
            .get_element(&ElementReference::new("src", &format!("bulk-{i}")))
            .await
            .unwrap();
        assert!(elem.is_some(), "missing bulk-{i} after chunked commit");
        assert_eq!(elem.unwrap().get_effective_from(), 1000 + i);
    }
    sc.rollback().unwrap();
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn auto_create_resources_is_idempotent_and_connection_string_works() {
    let shared = shared_cosmos().await;
    let cs = shared.guard.connection_string();

    // Calling auto_create_resources on an already-existing db/container must succeed.
    let provider2 =
        CosmosDbIndexProvider::with_connection_string(cs, "drasi_atomicity_tests", "indexes")
            .with_emulator_mode(true)
            .with_auto_create_resources(true);

    let qid = format!("test-{}", Uuid::new_v4());
    let created = provider2.create_indexes(&qid).await.unwrap();
    created.set.session_control.begin().await.unwrap();
    created
        .set
        .element_index
        .set_element(&node("src", "conn-str-node", 1000), &vec![])
        .await
        .unwrap();
    created.set.session_control.commit().await.unwrap();

    created.set.session_control.begin().await.unwrap();
    assert!(created
        .set
        .element_index
        .get_element(&ElementReference::new("src", "conn-str-node"))
        .await
        .unwrap()
        .is_some());
    created.set.session_control.rollback().unwrap();
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn commit_without_begin_errors() {
    let qid = format!("test-{}", Uuid::new_v4());
    let created = shared_cosmos()
        .await
        .provider
        .create_indexes(&qid)
        .await
        .unwrap();
    assert!(created.set.session_control.commit().await.is_err());
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn relation_endpoint_update_replaces_old_adjacency_edges() {
    let qid = format!("test-{}", Uuid::new_v4());
    let created = shared_cosmos()
        .await
        .provider
        .create_indexes(&qid)
        .await
        .unwrap();
    let sc = created.set.session_control;
    let ei = created.set.element_index;

    let a = ElementReference::new("src", "a");
    let b = ElementReference::new("src", "b");
    let c = ElementReference::new("src", "c");
    let rel_ref = ElementReference::new("src", "rel-repoint");

    let rel_ab = Element::Relation {
        metadata: ElementMetadata {
            reference: rel_ref.clone(),
            labels: Arc::new([Arc::from("LINKS")]),
            effective_from: 1000,
        },
        in_node: a.clone(),
        out_node: b.clone(),
        properties: ElementPropertyMap::new(),
    };

    sc.begin().await.unwrap();
    ei.set_element(&node("src", "a", 1000), &vec![0])
        .await
        .unwrap();
    ei.set_element(&node("src", "b", 1000), &vec![0])
        .await
        .unwrap();
    ei.set_element(&node("src", "c", 1000), &vec![0])
        .await
        .unwrap();
    ei.set_element(&rel_ab, &vec![0]).await.unwrap();
    sc.commit().await.unwrap();

    // Update the relation with identical slot_affinity ([0]) but new endpoints (a -> c).
    let rel_ac = Element::Relation {
        metadata: ElementMetadata {
            reference: rel_ref,
            labels: Arc::new([Arc::from("LINKS")]),
            effective_from: 2000,
        },
        in_node: a.clone(),
        out_node: c.clone(),
        properties: ElementPropertyMap::new(),
    };

    sc.begin().await.unwrap();
    ei.set_element(&rel_ac, &vec![0]).await.unwrap();
    sc.commit().await.unwrap();

    sc.begin().await.unwrap();
    let old_out: Vec<_> = ei
        .get_slot_elements_by_outbound(0, &b)
        .await
        .unwrap()
        .collect()
        .await;
    assert!(
        old_out.is_empty(),
        "stale outbound edge on old target node b must be removed"
    );

    let new_out: Vec<_> = ei
        .get_slot_elements_by_outbound(0, &c)
        .await
        .unwrap()
        .collect()
        .await;
    assert_eq!(new_out.len(), 1, "new outbound edge on node c must exist");
    sc.rollback().unwrap();
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn checkpoint_result_sequence_is_visible_in_session_and_preserved_by_result_clear() {
    let qid = format!("test-{}", Uuid::new_v4());
    let created = shared_cosmos()
        .await
        .provider
        .create_indexes(&qid)
        .await
        .unwrap();
    let sc = created.set.session_control;
    let ri = created.set.result_index;
    let cp = created.checkpoint_store.unwrap();

    // stage_result_sequence must be visible to read_result_sequence within the same session.
    sc.begin().await.unwrap();
    cp.stage_result_sequence(&qid, 42).await.unwrap();
    assert_eq!(cp.read_result_sequence(&qid).await.unwrap(), Some(42));
    sc.rollback().unwrap();
    assert_eq!(cp.read_result_sequence(&qid).await.unwrap(), None);

    // ResultSequenceCounter must survive AccumulatorIndex::clear().
    sc.begin().await.unwrap();
    ri.apply_sequence(7, "change-7").await.unwrap();
    ri.increment_value_count(10, OrderedFloat(1.5), 1)
        .await
        .unwrap();
    ri.increment_value_count(10, OrderedFloat(3.5), 2)
        .await
        .unwrap();
    sc.commit().await.unwrap();

    // Exercise committed-only TOP 1 fast path on LazySortedSetStore::get_next.
    sc.begin().await.unwrap();
    assert_eq!(
        ri.get_next(10, None).await.unwrap(),
        Some((OrderedFloat(1.5), 1))
    );
    assert_eq!(
        ri.get_next(10, Some(OrderedFloat(1.5))).await.unwrap(),
        Some((OrderedFloat(3.5), 2))
    );
    assert_eq!(
        ri.get_next(10, Some(OrderedFloat(3.5))).await.unwrap(),
        None
    );
    // Exercise buffered path when decrementing an entry to zero in-session.
    ri.increment_value_count(10, OrderedFloat(1.5), -1)
        .await
        .unwrap();
    assert_eq!(
        ri.get_next(10, None).await.unwrap(),
        Some((OrderedFloat(3.5), 2))
    );
    sc.rollback().unwrap();

    // AccumulatorIndex::clear() clears accumulators/LSS but preserves result sequence.
    ri.clear().await.unwrap();
    sc.begin().await.unwrap();
    assert_eq!(ri.get_next(10, None).await.unwrap(), None);
    let seq = ri.get_sequence().await.unwrap();
    assert_eq!(seq.sequence, 7);
    assert_eq!(seq.source_change_id.as_ref(), "change-7");
    sc.rollback().unwrap();
}
