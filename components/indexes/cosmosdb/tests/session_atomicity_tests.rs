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

    // Delete and reinsert node a in the same session: relation rel1 is still
    // stored, so its inbound adjacency edge must remain visible (matching
    // InMemoryElementIndex::clear_slot_affinity).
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
    assert_eq!(
        in_edges.len(),
        1,
        "stored relation rel1 must remain connected after node delete+reinsert"
    );
    sc.commit().await.unwrap();

    sc.begin().await.unwrap();
    let elem = ei.get_element(&a_ref).await.unwrap().unwrap();
    assert_eq!(elem.get_effective_from(), 2000);
    // Deleting the relation itself removes the adjacency edge.
    ei.delete_element(&rel_ref).await.unwrap();
    let in_edges_after: Vec<_> = ei
        .get_slot_elements_by_inbound(0, &a_ref)
        .await
        .unwrap()
        .collect()
        .await;
    assert!(in_edges_after.is_empty());
    sc.commit().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn session_overflow_over_100_ops_rejects_atomically_by_default() {
    let qid = format!("test-{}", Uuid::new_v4());
    let created = shared_cosmos()
        .await
        .provider
        .create_indexes(&qid)
        .await
        .unwrap();
    let sc = created.set.session_control;
    let ei = created.set.element_index;
    let cp = created.checkpoint_store.unwrap();

    // 60 elements with archive enabled = 120 docs + 1 checkpoint = 121 ops (> 100-op limit).
    sc.begin().await.unwrap();
    for i in 0..60 {
        ei.set_element(&node("src", &format!("atomic-{i}"), 1000 + i), &vec![])
            .await
            .unwrap();
    }
    cp.stage_checkpoint("src", 60, None).await.unwrap();

    let err = sc.commit().await;
    assert!(
        err.is_err(),
        "default strict mode must reject commits exceeding 100 ops"
    );

    // Zero writes must have been persisted — neither elements nor checkpoint.
    sc.begin().await.unwrap();
    assert!(
        ei.get_element(&ElementReference::new("src", "atomic-0"))
            .await
            .unwrap()
            .is_none(),
        "no element should persist when oversized atomic commit is rejected"
    );
    assert!(
        cp.read_checkpoint("src").await.unwrap().is_none(),
        "checkpoint must not advance when oversized atomic commit is rejected"
    );
    sc.rollback().unwrap();
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn session_overflow_over_100_ops_chunks_when_opted_in() {
    let shared = shared_cosmos().await;
    let chunked_provider = CosmosDbIndexProvider::with_account_key(
        shared.guard.endpoint(),
        shared.guard.key(),
        "drasi_atomicity_tests",
        "indexes",
    )
    .with_emulator_mode(true)
    .with_enable_archive(true)
    .with_allow_chunked_commits(true);

    let qid = format!("test-{}", Uuid::new_v4());
    let created = chunked_provider.create_indexes(&qid).await.unwrap();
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

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn source_join_updates_when_labels_are_added_or_removed() {
    use drasi_core::models::{ElementValue, QueryJoin, QueryJoinKey};
    use drasi_core::path_solver::match_path::MatchPath;
    use drasi_query_ast::ast::{Annotation, MatchClause, NodeMatch, QueryPart, RelationMatch};

    let qid = format!("test-{}", Uuid::new_v4());
    let created = shared_cosmos()
        .await
        .provider
        .create_indexes(&qid)
        .await
        .unwrap();
    let sc = created.set.session_control;
    let ei = created.set.element_index;

    let join = Arc::new(QueryJoin {
        id: "MATCHES".to_string(),
        keys: vec![
            QueryJoinKey {
                label: "Order".to_string(),
                property: "code".to_string(),
            },
            QueryJoinKey {
                label: "Vehicle".to_string(),
                property: "code".to_string(),
            },
        ],
    });
    let query_part = QueryPart {
        match_clauses: vec![MatchClause {
            start: NodeMatch::with_annotation(Annotation::new(Arc::from("o")), Arc::from("Order")),
            path: vec![(
                RelationMatch::right(
                    Annotation::empty(),
                    vec![Arc::from("MATCHES")],
                    vec![],
                    None,
                ),
                NodeMatch::with_annotation(Annotation::new(Arc::from("v")), Arc::from("Vehicle")),
            )],
            optional: false,
        }],
        ..Default::default()
    };
    let match_path = MatchPath::from_query(&query_part).unwrap();
    // Slot 1 is the MATCHES relation in `(o:Order)-[:MATCHES]->(v:Vehicle)`.
    let join_slot = 1;
    ei.set_joins(&match_path, &vec![join]).await;

    let order_ref = ElementReference::new("src_a", "o1");
    let vehicle_ref = ElementReference::new("src_b", "v1");

    let mut code_props = ElementPropertyMap::new();
    code_props.insert("code", ElementValue::String(Arc::from("ABC")));

    // Insert Order with code="ABC" and Vehicle WITHOUT the "Vehicle" label yet.
    let order = Element::Node {
        metadata: ElementMetadata {
            reference: order_ref.clone(),
            labels: Arc::new([Arc::from("Order")]),
            effective_from: 1000,
        },
        properties: code_props.clone(),
    };
    let unlabeled_vehicle = Element::Node {
        metadata: ElementMetadata {
            reference: vehicle_ref.clone(),
            labels: Arc::new([Arc::from("Pending")]),
            effective_from: 1000,
        },
        properties: code_props.clone(),
    };

    sc.begin().await.unwrap();
    ei.set_element(&order, &vec![0]).await.unwrap();
    ei.set_element(&unlabeled_vehicle, &vec![]).await.unwrap();
    sc.commit().await.unwrap();

    // No join relation yet because vehicle lacks the "Vehicle" label.
    sc.begin().await.unwrap();
    let edges: Vec<_> = ei
        .get_slot_elements_by_inbound(join_slot, &order_ref)
        .await
        .unwrap()
        .collect()
        .await;
    assert!(edges.is_empty());
    sc.rollback().unwrap();

    // Vehicle GAINS the "Vehicle" label without changing its "code" property.
    let labeled_vehicle = Element::Node {
        metadata: ElementMetadata {
            reference: vehicle_ref.clone(),
            labels: Arc::new([Arc::from("Vehicle")]),
            effective_from: 2000,
        },
        properties: code_props.clone(),
    };
    sc.begin().await.unwrap();
    ei.set_element(&labeled_vehicle, &vec![2]).await.unwrap();
    sc.commit().await.unwrap();

    sc.begin().await.unwrap();
    let edges: Vec<_> = ei
        .get_slot_elements_by_inbound(join_slot, &order_ref)
        .await
        .unwrap()
        .collect()
        .await;
    assert_eq!(
        edges.len(),
        1,
        "gaining join label must create virtual join"
    );
    sc.rollback().unwrap();

    // Vehicle LOSES the "Vehicle" label without changing its "code" property.
    let relabeled_vehicle = Element::Node {
        metadata: ElementMetadata {
            reference: vehicle_ref,
            labels: Arc::new([Arc::from("Archived")]),
            effective_from: 3000,
        },
        properties: code_props,
    };
    sc.begin().await.unwrap();
    ei.set_element(&relabeled_vehicle, &vec![]).await.unwrap();
    sc.commit().await.unwrap();

    sc.begin().await.unwrap();
    let edges: Vec<_> = ei
        .get_slot_elements_by_inbound(join_slot, &order_ref)
        .await
        .unwrap()
        .collect()
        .await;
    assert!(
        edges.is_empty(),
        "losing join label must remove virtual join and partial membership"
    );
    sc.rollback().unwrap();
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn committed_doc_cache_is_not_poisoned_by_rollback_or_rejected_commit() {
    let qid = format!("test-{}", Uuid::new_v4());
    // Default provider enables the 4096-entry rollback-safe committed-doc LRU cache.
    let provider = &shared_cosmos().await.provider;
    assert_eq!(provider.cache_size(), Some(4096));

    let created = provider.create_indexes(&qid).await.unwrap();
    let sc = created.set.session_control;
    let ei = created.set.element_index;
    let cp = created.checkpoint_store.unwrap();

    let elem_ref = ElementReference::new("src", "cached-n1");

    // 1. Prime negative cache hit (404), then write & rollback -> must remain None.
    sc.begin().await.unwrap();
    assert!(ei.get_element(&elem_ref).await.unwrap().is_none());
    ei.set_element(&node("src", "cached-n1", 1000), &vec![])
        .await
        .unwrap();
    cp.stage_checkpoint("src", 1, None).await.unwrap();
    sc.rollback().unwrap();

    sc.begin().await.unwrap();
    assert!(ei.get_element(&elem_ref).await.unwrap().is_none());
    assert!(cp.read_checkpoint("src").await.unwrap().is_none());
    sc.rollback().unwrap();

    // 2. Commit v1 -> cache updates to v1.
    sc.begin().await.unwrap();
    ei.set_element(&node("src", "cached-n1", 1000), &vec![])
        .await
        .unwrap();
    cp.stage_checkpoint("src", 1, None).await.unwrap();
    sc.commit().await.unwrap();

    // 3. Overwrite with v2 & rollback -> cache must still serve v1, not v2.
    sc.begin().await.unwrap();
    ei.set_element(&node("src", "cached-n1", 2000), &vec![])
        .await
        .unwrap();
    cp.stage_checkpoint("src", 2, None).await.unwrap();
    sc.rollback().unwrap();

    sc.begin().await.unwrap();
    assert_eq!(
        ei.get_element(&elem_ref)
            .await
            .unwrap()
            .unwrap()
            .get_effective_from(),
        1000
    );
    assert_eq!(
        cp.read_checkpoint("src").await.unwrap().unwrap().sequence,
        1
    );
    sc.rollback().unwrap();

    // 4. Oversized commit (>100 ops) rejected -> cache must still serve v1 (not v3).
    sc.begin().await.unwrap();
    ei.set_element(&node("src", "cached-n1", 3000), &vec![])
        .await
        .unwrap();
    for i in 0..60u64 {
        ei.set_element(&node("src", &format!("extra-{i}"), 3000 + i), &vec![])
            .await
            .unwrap();
    }
    assert!(sc.commit().await.is_err());

    sc.begin().await.unwrap();
    assert_eq!(
        ei.get_element(&elem_ref)
            .await
            .unwrap()
            .unwrap()
            .get_effective_from(),
        1000
    );
    sc.rollback().unwrap();
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn lss_bucket_overflow_and_consolidated_meta_clear_checkpoints() {
    let shared = shared_cosmos().await;
    let qid = format!("test-{}", Uuid::new_v4());
    let created = shared.provider.create_indexes(&qid).await.unwrap();
    let sc = created.set.session_control;
    let ri = created.set.result_index;
    let cp = created.checkpoint_store.unwrap();

    // 1. Insert 520 distinct values into one LSS set (> 512 inline bucket limit) across batches.
    for chunk in 0..13u64 {
        sc.begin().await.unwrap();
        for j in 0..40u64 {
            let v = (chunk * 40 + j) as f64;
            ri.increment_value_count(77, OrderedFloat(v), 1)
                .await
                .unwrap();
        }
        sc.commit().await.unwrap();
    }

    // Verify sorted traversal across inline + overflow boundary (0 -> 511 -> 512 -> 519 -> None).
    sc.begin().await.unwrap();
    assert_eq!(
        ri.get_next(77, None).await.unwrap(),
        Some((OrderedFloat(0.0), 1))
    );
    assert_eq!(
        ri.get_next(77, Some(OrderedFloat(511.0))).await.unwrap(),
        Some((OrderedFloat(512.0), 1))
    );
    assert_eq!(
        ri.get_next(77, Some(OrderedFloat(518.0))).await.unwrap(),
        Some((OrderedFloat(519.0), 1))
    );
    assert_eq!(
        ri.get_next(77, Some(OrderedFloat(519.0))).await.unwrap(),
        None
    );
    assert_eq!(
        ri.get_value_count(77, OrderedFloat(515.0)).await.unwrap(),
        1
    );
    sc.rollback().unwrap();

    // 2. clear_checkpoints() clears checkpoints + config_hash while preserving result_seq & output_gen.
    cp.write_config_hash(999).await.unwrap();
    cp.write_output_generation(&qid, 5).await.unwrap();
    sc.begin().await.unwrap();
    cp.stage_checkpoint("s1", 10, None).await.unwrap();
    cp.stage_result_sequence(&qid, 20).await.unwrap();
    ri.apply_sequence(30, "chg-30").await.unwrap();
    sc.commit().await.unwrap();

    cp.clear_checkpoints().await.unwrap();
    assert_eq!(cp.read_checkpoint("s1").await.unwrap(), None);
    assert_eq!(cp.read_config_hash().await.unwrap(), None);
    assert_eq!(cp.read_result_sequence(&qid).await.unwrap(), Some(20));
    assert_eq!(cp.read_output_generation(&qid).await.unwrap(), Some(5));
    sc.begin().await.unwrap();
    let rseq = ri.get_sequence().await.unwrap();
    assert_eq!(rseq.sequence, 30);
    assert_eq!(rseq.source_change_id.as_ref(), "chg-30");
    sc.rollback().unwrap();
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn standalone_query_meta_writes_do_not_leak_uncommitted_session_or_get_clobbered() {
    let shared = shared_cosmos().await;
    let qid = format!("test-{}", Uuid::new_v4());
    let created = shared.provider.create_indexes(&qid).await.unwrap();
    let sc = created.set.session_control;
    let ri = created.set.result_index;
    let cp = created.checkpoint_store.unwrap();

    // 1. Stage checkpoint + result sequence in an active session, perform standalone
    //    write_config_hash & write_output_generation, then ROLLBACK:
    //    staged fields MUST NOT persist, standalone fields MUST persist.
    sc.begin().await.unwrap();
    cp.stage_checkpoint("src-rollback", 99, None).await.unwrap();
    cp.stage_result_sequence(&qid, 77).await.unwrap();
    ri.apply_sequence(77, "uncommitted").await.unwrap();

    cp.write_config_hash(12345).await.unwrap();
    cp.write_output_generation(&qid, 3).await.unwrap();
    sc.rollback().unwrap();

    assert_eq!(cp.read_checkpoint("src-rollback").await.unwrap(), None);
    assert_eq!(cp.read_result_sequence(&qid).await.unwrap(), None);
    assert_eq!(cp.read_config_hash().await.unwrap(), Some(12345));
    assert_eq!(cp.read_output_generation(&qid).await.unwrap(), Some(3));
    sc.begin().await.unwrap();
    assert_eq!(ri.get_sequence().await.unwrap().sequence, 0);
    sc.rollback().unwrap();

    // 2. Stage checkpoint in an active session, update standalone config_hash & output_gen,
    //    then COMMIT: BOTH standalone fields AND staged fields MUST be preserved.
    sc.begin().await.unwrap();
    cp.stage_checkpoint("src-commit", 42, None).await.unwrap();
    ri.apply_sequence(42, "committed-42").await.unwrap();
    cp.write_config_hash(67890).await.unwrap();
    cp.write_output_generation(&qid, 9).await.unwrap();
    sc.commit().await.unwrap();

    assert_eq!(
        cp.read_checkpoint("src-commit")
            .await
            .unwrap()
            .unwrap()
            .sequence,
        42
    );
    assert_eq!(cp.read_config_hash().await.unwrap(), Some(67890));
    assert_eq!(cp.read_output_generation(&qid).await.unwrap(), Some(9));
    sc.begin().await.unwrap();
    let rseq = ri.get_sequence().await.unwrap();
    assert_eq!(rseq.sequence, 42);
    assert_eq!(rseq.source_change_id.as_ref(), "committed-42");
    sc.rollback().unwrap();
}
