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

//! Conformance suite for `GarnetWalProvider` against both Redis and Microsoft Garnet.

#![allow(clippy::unwrap_used)]

use drasi_core::interface::FutureElementRef;
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use drasi_lib::{CapacityPolicy, WalError, WalProvider, WriteAheadLogConfig};
use drasi_wal_garnet::GarnetWalProvider;
use shared_tests::redis_helpers::{setup_garnet, setup_redis, GarnetGuard, RedisGuard};
use std::sync::Arc;
use tokio::sync::OnceCell;
use uuid::Uuid;

static SHARED_REDIS: OnceCell<RedisGuard> = OnceCell::const_new();
static SHARED_GARNET: OnceCell<GarnetGuard> = OnceCell::const_new();

async fn redis_url() -> String {
    SHARED_REDIS
        .get_or_init(|| async { setup_redis().await })
        .await
        .url()
        .to_string()
}

async fn garnet_url() -> String {
    SHARED_GARNET
        .get_or_init(|| async { setup_garnet().await })
        .await
        .url()
        .to_string()
}

fn unique_prefix() -> String {
    format!("wal-t-{}", Uuid::new_v4())
}

fn small_config(max_events: u64, policy: CapacityPolicy) -> WriteAheadLogConfig {
    WriteAheadLogConfig {
        max_events,
        capacity_policy: policy,
    }
}

fn make_insert(id: &str) -> SourceChange {
    SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("test_source", id),
                labels: Arc::from(vec![Arc::from("TestNode")]),
                effective_from: 1000,
            },
            properties: {
                let mut props = ElementPropertyMap::new();
                props.insert(
                    "name",
                    ElementValue::String(Arc::from(format!("node_{id}"))),
                );
                props.insert("value", ElementValue::Integer(42));
                props
            },
        },
    }
}

fn make_update(id: &str) -> SourceChange {
    SourceChange::Update {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("test_source", id),
                labels: Arc::from(vec![Arc::from("TestNode")]),
                effective_from: 2000,
            },
            properties: {
                let mut props = ElementPropertyMap::new();
                props.insert(
                    "name",
                    ElementValue::String(Arc::from(format!("updated_{id}"))),
                );
                props
            },
        },
    }
}

fn make_delete(id: &str) -> SourceChange {
    SourceChange::Delete {
        metadata: ElementMetadata {
            reference: ElementReference::new("test_source", id),
            labels: Arc::from(vec![Arc::from("TestNode")]),
            effective_from: 3000,
        },
    }
}

fn make_future(id: &str) -> SourceChange {
    SourceChange::Future {
        future_ref: FutureElementRef {
            element_ref: ElementReference::new("test_source", id),
            original_time: 0,
            due_time: 100,
            group_signature: 0,
        },
    }
}

async fn run_wal_conformance(url: &str) {
    let prefix = unique_prefix();
    let provider: Arc<dyn WalProvider> = Arc::new(
        GarnetWalProvider::connect(url)
            .await
            .unwrap()
            .with_key_prefix(&prefix),
    );

    // Unregistered source errors
    assert!(matches!(
        provider.append("unknown", &make_insert("n1")).await,
        Err(WalError::SourceNotRegistered(_))
    ));
    assert!(matches!(
        provider.read_from("unknown", 1).await,
        Err(WalError::SourceNotRegistered(_))
    ));
    assert!(matches!(
        provider.prune_up_to("unknown", 5).await,
        Err(WalError::SourceNotRegistered(_))
    ));
    assert!(matches!(
        provider.head_sequence("unknown").await,
        Err(WalError::SourceNotRegistered(_))
    ));
    assert!(matches!(
        provider.oldest_sequence("unknown").await,
        Err(WalError::SourceNotRegistered(_))
    ));
    assert!(matches!(
        provider.event_count("unknown").await,
        Err(WalError::SourceNotRegistered(_))
    ));

    // Invalid config & source IDs
    assert!(matches!(
        provider
            .register("s1", small_config(15, CapacityPolicy::RejectIncoming))
            .await,
        Err(WalError::InvalidConfig(_))
    ));
    for bad in [
        "",
        "..",
        ".",
        ".hidden",
        "../escape",
        "a/b",
        "has:colon",
        "a{b}",
    ] {
        assert!(matches!(
            provider.register(bad, WriteAheadLogConfig::default()).await,
            Err(WalError::InvalidSourceId(_, _))
        ));
        assert!(matches!(
            provider.delete_wal(bad).await,
            Err(WalError::InvalidSourceId(_, _))
        ));
    }

    // Registration idempotency and conflict
    provider
        .register("src-main", WriteAheadLogConfig::default())
        .await
        .unwrap();
    provider
        .register("src-main", WriteAheadLogConfig::default())
        .await
        .unwrap();
    assert!(matches!(
        provider
            .register("src-main", small_config(64, CapacityPolicy::RejectIncoming))
            .await,
        Err(WalError::SourceAlreadyRegistered(_))
    ));

    // Empty WAL behavior
    assert_eq!(provider.head_sequence("src-main").await.unwrap(), 0);
    assert_eq!(provider.oldest_sequence("src-main").await.unwrap(), None);
    assert_eq!(provider.event_count("src-main").await.unwrap(), 0);
    assert!(provider.read_from("src-main", 1).await.unwrap().is_empty());

    // Future variant rejection without advancing counter
    assert!(matches!(
        provider.append("src-main", &make_future("f1")).await,
        Err(WalError::InvalidEvent(_))
    ));
    assert_eq!(provider.head_sequence("src-main").await.unwrap(), 0);
    assert_eq!(provider.event_count("src-main").await.unwrap(), 0);

    // Basic append, read, all non-future variants + complex DTO roundtrip
    let complex_relation = SourceChange::Insert {
        element: Element::Relation {
            metadata: ElementMetadata {
                reference: ElementReference::new("src", "rel-1"),
                labels: Arc::from(vec![Arc::from("KNOWS"), Arc::from("FRIEND")]),
                effective_from: 999_999,
            },
            in_node: ElementReference::new("src", "p1"),
            out_node: ElementReference::new("src", "p2"),
            properties: {
                let mut props = ElementPropertyMap::new();
                props.insert("since", ElementValue::Integer(2020));
                props.insert(
                    "weight",
                    ElementValue::Float(ordered_float::OrderedFloat(0.95)),
                );
                props.insert("active", ElementValue::Bool(true));
                props.insert(
                    "local_dt",
                    ElementValue::LocalDateTime("2024-06-15T10:30:45".parse().unwrap()),
                );
                props.insert(
                    "zoned_dt",
                    ElementValue::ZonedDateTime("2024-06-15T10:30:45+01:00".parse().unwrap()),
                );
                props.insert(
                    "tags",
                    ElementValue::List(vec![ElementValue::String(Arc::from("close"))]),
                );
                props.insert("empty", ElementValue::Null);
                props
            },
        },
    };

    let s1 = provider
        .append("src-main", &make_insert("n1"))
        .await
        .unwrap();
    let s2 = provider
        .append("src-main", &make_update("n1"))
        .await
        .unwrap();
    let s3 = provider
        .append("src-main", &make_delete("n1"))
        .await
        .unwrap();
    let s4 = provider
        .append("src-main", &complex_relation)
        .await
        .unwrap();
    assert_eq!((s1, s2, s3, s4), (1, 2, 3, 4));
    assert_eq!(provider.head_sequence("src-main").await.unwrap(), 4);
    assert_eq!(provider.oldest_sequence("src-main").await.unwrap(), Some(1));
    assert_eq!(provider.event_count("src-main").await.unwrap(), 4);

    let all = provider.read_from("src-main", 1).await.unwrap();
    assert_eq!(all.len(), 4);
    assert_eq!(all[0], (1, make_insert("n1")));
    assert_eq!(all[1], (2, make_update("n1")));
    assert_eq!(all[2], (3, make_delete("n1")));
    assert_eq!(all[3], (4, complex_relation));

    // Read beyond head is empty, not an error
    assert!(provider.read_from("src-main", 5).await.unwrap().is_empty());

    // Prune + PositionUnavailable
    assert_eq!(provider.prune_up_to("src-main", 2).await.unwrap(), 2);
    assert_eq!(provider.prune_up_to("src-main", 2).await.unwrap(), 0);
    assert_eq!(provider.oldest_sequence("src-main").await.unwrap(), Some(3));
    assert_eq!(provider.event_count("src-main").await.unwrap(), 2);
    match provider.read_from("src-main", 1).await {
        Err(WalError::PositionUnavailable {
            source_id,
            requested,
            oldest_available,
        }) => {
            assert_eq!(source_id, "src-main");
            assert_eq!(requested, 1);
            assert_eq!(oldest_available, Some(3));
        }
        other => panic!("expected PositionUnavailable, got {other:?}"),
    }

    // Restart persistence & counter continuation
    {
        let reopened: Arc<dyn WalProvider> = Arc::new(
            GarnetWalProvider::new(url)
                .unwrap()
                .with_key_prefix(&prefix),
        );
        reopened
            .register("src-main", WriteAheadLogConfig::default())
            .await
            .unwrap();
        assert_eq!(reopened.head_sequence("src-main").await.unwrap(), 4);
        assert_eq!(reopened.event_count("src-main").await.unwrap(), 2);
        let s5 = reopened
            .append("src-main", &make_insert("n5"))
            .await
            .unwrap();
        assert_eq!(s5, 5);
        assert_eq!(reopened.prune_up_to("src-main", u64::MAX).await.unwrap(), 3);
        assert_eq!(reopened.event_count("src-main").await.unwrap(), 0);
        assert_eq!(reopened.oldest_sequence("src-main").await.unwrap(), None);
        assert_eq!(reopened.head_sequence("src-main").await.unwrap(), 5);
    }

    // RejectIncoming capacity policy (must NOT consume sequence on rejection)
    provider
        .register(
            "src-reject",
            small_config(16, CapacityPolicy::RejectIncoming),
        )
        .await
        .unwrap();
    for i in 0..16 {
        provider
            .append("src-reject", &make_insert(&format!("r{i}")))
            .await
            .unwrap();
    }
    assert!(matches!(
        provider.append("src-reject", &make_insert("overflow")).await,
        Err(WalError::CapacityExhausted(ref s)) if s == "src-reject"
    ));
    assert_eq!(provider.head_sequence("src-reject").await.unwrap(), 16);
    provider.prune_up_to("src-reject", 1).await.unwrap();
    assert_eq!(
        provider
            .append("src-reject", &make_insert("after-prune"))
            .await
            .unwrap(),
        17
    );

    // OverwriteOldest capacity policy + shrinking max_events across restart
    {
        let p1 = GarnetWalProvider::new(url)
            .unwrap()
            .with_key_prefix(&prefix);
        p1.register(
            "src-overwrite",
            small_config(32, CapacityPolicy::OverwriteOldest),
        )
        .await
        .unwrap();
        for i in 0..32 {
            p1.append("src-overwrite", &make_insert(&format!("o{i}")))
                .await
                .unwrap();
        }
        assert_eq!(p1.event_count("src-overwrite").await.unwrap(), 32);
    }
    {
        let p2 = GarnetWalProvider::new(url)
            .unwrap()
            .with_key_prefix(&prefix);
        p2.register(
            "src-overwrite",
            small_config(16, CapacityPolicy::OverwriteOldest),
        )
        .await
        .unwrap();
        let seq = p2
            .append("src-overwrite", &make_insert("after-shrink"))
            .await
            .unwrap();
        assert_eq!(seq, 33);
        assert_eq!(p2.event_count("src-overwrite").await.unwrap(), 16);
        assert_eq!(p2.oldest_sequence("src-overwrite").await.unwrap(), Some(18));
        let retained = p2.read_from("src-overwrite", 18).await.unwrap();
        assert_eq!(retained.len(), 16);
        assert_eq!(retained.first().unwrap().0, 18);
        assert_eq!(retained.last().unwrap().0, 33);
        p2.delete_wal("src-overwrite").await.unwrap();
    }

    // Concurrent appends + multi-source isolation
    provider
        .register(
            "src-conc",
            small_config(1000, CapacityPolicy::RejectIncoming),
        )
        .await
        .unwrap();
    let mut handles = Vec::new();
    for i in 0..8 {
        let p = provider.clone();
        handles.push(tokio::spawn(async move {
            let mut seqs = Vec::new();
            for j in 0..10 {
                let seq = p
                    .append("src-conc", &make_insert(&format!("c-{i}-{j}")))
                    .await
                    .unwrap();
                seqs.push(seq);
            }
            seqs
        }));
    }
    let mut all_seqs = Vec::new();
    for h in handles {
        all_seqs.extend(h.await.unwrap());
    }
    all_seqs.sort();
    all_seqs.dedup();
    assert_eq!(all_seqs.len(), 80);
    assert_eq!(provider.event_count("src-conc").await.unwrap(), 80);

    // delete_wal (registered and unregistered)
    provider.delete_wal("never-registered").await.unwrap();
    provider.delete_wal("src-main").await.unwrap();
    provider.delete_wal("src-reject").await.unwrap();
    provider.delete_wal("src-conc").await.unwrap();
    assert!(matches!(
        provider
            .append("src-main", &make_insert("after-delete"))
            .await,
        Err(WalError::SourceNotRegistered(_))
    ));

    // Cross-provider concurrent sequence allocation (WATCH/MULTI/EXEC):
    // Both providers register before either appends, then race on the same source_id.
    let p_a: Arc<dyn WalProvider> = Arc::new(
        GarnetWalProvider::connect(url)
            .await
            .unwrap()
            .with_key_prefix(&prefix),
    );
    let p_b: Arc<dyn WalProvider> = Arc::new(
        GarnetWalProvider::connect(url)
            .await
            .unwrap()
            .with_key_prefix(&prefix),
    );
    p_a.register(
        "src-race",
        small_config(200, CapacityPolicy::RejectIncoming),
    )
    .await
    .unwrap();
    p_b.register(
        "src-race",
        small_config(200, CapacityPolicy::RejectIncoming),
    )
    .await
    .unwrap();

    let h_a = {
        let p = p_a.clone();
        tokio::spawn(async move {
            let mut seqs = Vec::new();
            for i in 0..25 {
                let seq = p
                    .append("src-race", &make_insert(&format!("a-{i}")))
                    .await
                    .unwrap();
                seqs.push(seq);
            }
            seqs
        })
    };
    let h_b = {
        let p = p_b.clone();
        tokio::spawn(async move {
            let mut seqs = Vec::new();
            for i in 0..25 {
                let seq = p
                    .append("src-race", &make_insert(&format!("b-{i}")))
                    .await
                    .unwrap();
                seqs.push(seq);
            }
            seqs
        })
    };
    let mut raced_seqs = h_a.await.unwrap();
    raced_seqs.extend(h_b.await.unwrap());
    raced_seqs.sort();
    raced_seqs.dedup();
    assert_eq!(
        raced_seqs.len(),
        50,
        "racing providers must never allocate duplicate sequences"
    );
    let persisted = p_a.read_from("src-race", 1).await.unwrap();
    assert_eq!(
        persisted.len(),
        50,
        "all 50 events from racing providers must be preserved without overwrites"
    );
    p_a.delete_wal("src-race").await.unwrap();
}

#[tokio::test]
async fn wal_conformance_redis() {
    let url = redis_url().await;
    run_wal_conformance(&url).await;
}

#[tokio::test]
async fn wal_conformance_garnet() {
    let url = garnet_url().await;
    run_wal_conformance(&url).await;
}
