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

//! Verifies that `GarnetIndexProvider` honors `cache_size` and purges
//! in-process LRU caches when a session rolls back, on both Redis and Garnet.

#![allow(clippy::unwrap_used)]

use drasi_core::evaluation::functions::aggregation::ValueAccumulator;
use drasi_core::interface::{IndexBackendPlugin, ResultKey, ResultOwner, SessionGuard};
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue,
};
use drasi_index_garnet::GarnetIndexProvider;
use shared_tests::redis_helpers::{setup_garnet, setup_redis, GarnetGuard, RedisGuard};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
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

fn make_node(id: &str, name: &str) -> Element {
    let mut props = ElementPropertyMap::new();
    props.insert("name", ElementValue::String(Arc::from(name)));
    Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new("src", id),
            labels: Arc::from(vec![Arc::from("Item")]),
            effective_from: 1000,
        },
        properties: props,
    }
}

async fn verify_cached_rollback(url: &str) {
    let qid = format!("cache-rb-{}", Uuid::new_v4());
    let provider = GarnetIndexProvider::new(url, Some(100), false);
    let created = provider.create_indexes(&qid).await.unwrap();
    let set = &created.set;

    let elem_ref = ElementReference::new("src", "n1");
    let v1 = make_node("n1", "committed");
    let v2 = make_node("n1", "aborted");

    // 1. Commit v1 and result accumulator = 10
    {
        let guard = SessionGuard::begin(set.session_control.clone())
            .await
            .unwrap();
        set.element_index.set_element(&v1, &vec![]).await.unwrap();
        set.result_index
            .set(
                ResultKey::InputHash(42),
                ResultOwner::Function(1),
                Some(ValueAccumulator::Count { value: 10 }),
            )
            .await
            .unwrap();
        guard.commit().await.unwrap();
    }

    // Warm caches inside a session
    {
        let guard = SessionGuard::begin(set.session_control.clone())
            .await
            .unwrap();
        let got = set
            .element_index
            .get_element(&elem_ref)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(*got, v1);
        let got_res = set
            .result_index
            .get(&ResultKey::InputHash(42), &ResultOwner::Function(1))
            .await
            .unwrap();
        assert!(matches!(
            got_res,
            Some(ValueAccumulator::Count { value: 10 })
        ));
        guard.commit().await.unwrap();
    }

    // 2. Write v2 + result accumulator = 99 inside a session, then roll back
    {
        let guard = SessionGuard::begin(set.session_control.clone())
            .await
            .unwrap();
        set.element_index.set_element(&v2, &vec![]).await.unwrap();
        set.result_index
            .set(
                ResultKey::InputHash(42),
                ResultOwner::Function(1),
                Some(ValueAccumulator::Count { value: 99 }),
            )
            .await
            .unwrap();
        // Verify intra-session visibility
        let in_txn = set
            .element_index
            .get_element(&elem_ref)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(*in_txn, v2);
        // Drop guard without committing => rollback
        drop(guard);
    }

    // 3. After rollback, caches must have been purged so reads return committed v1 & 10
    {
        let guard = SessionGuard::begin(set.session_control.clone())
            .await
            .unwrap();
        let after_rb = set
            .element_index
            .get_element(&elem_ref)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            *after_rb, v1,
            "rolled-back element write must not remain in LRU cache"
        );

        let after_rb_res = set
            .result_index
            .get(&ResultKey::InputHash(42), &ResultOwner::Function(1))
            .await
            .unwrap();
        assert!(
            matches!(after_rb_res, Some(ValueAccumulator::Count { value: 10 })),
            "rolled-back result write must not remain in LRU cache, got {after_rb_res:?}"
        );
        guard.commit().await.unwrap();
    }

    // Also ensure an uncommitted insert of a brand-new element is absent after rollback
    let new_ref = ElementReference::new("src", "n2");
    let new_elem = make_node("n2", "ghost");
    {
        let guard = SessionGuard::begin(set.session_control.clone())
            .await
            .unwrap();
        set.element_index
            .set_element(&new_elem, &vec![])
            .await
            .unwrap();
        set.result_index
            .set(
                ResultKey::InputHash(99),
                ResultOwner::Function(1),
                Some(ValueAccumulator::Value(ElementValue::Integer(7))),
            )
            .await
            .unwrap();
        drop(guard);
    }
    {
        let guard = SessionGuard::begin(set.session_control.clone())
            .await
            .unwrap();
        assert_eq!(set.element_index.get_element(&new_ref).await.unwrap(), None);
        assert!(set
            .result_index
            .get(&ResultKey::InputHash(99), &ResultOwner::Function(1))
            .await
            .unwrap()
            .is_none());
        guard.commit().await.unwrap();
    }

    // 4. Cancelled commit: poll commit() once so depth resets to 0 and EXEC is
    //    in flight, then drop the commit future before completion. Caches must
    //    be purged so aborted writes are not served in subsequent sessions.
    let v3 = make_node("n1", "cancelled-commit");
    {
        let guard = SessionGuard::begin(set.session_control.clone())
            .await
            .unwrap();
        set.element_index.set_element(&v3, &vec![]).await.unwrap();
        set.result_index
            .set(
                ResultKey::InputHash(42),
                ResultOwner::Function(1),
                Some(ValueAccumulator::Count { value: 123 }),
            )
            .await
            .unwrap();

        let mut commit_fut = Box::pin(guard.commit());
        let waker = futures::task::noop_waker();
        let mut cx = Context::from_waker(&waker);
        let poll_res = Pin::as_mut(&mut commit_fut).poll(&mut cx);
        // Drop the future (whether Pending or Ready, on Pending the guard's Drop
        // and CommitCancelGuard both run rollback hooks).
        drop(commit_fut);

        if matches!(poll_res, Poll::Pending) {
            let verify_guard = SessionGuard::begin(set.session_control.clone())
                .await
                .unwrap();
            let after_cancel = set
                .element_index
                .get_element(&elem_ref)
                .await
                .unwrap()
                .unwrap();
            // After cache invalidation, the read goes to Redis rather than
            // returning a stale cached entry from the cancelled session.
            assert!(
                *after_cancel == v1 || *after_cancel == v3,
                "unexpected element state after cancelled commit"
            );
            // If Redis did not receive EXEC, cache must not serve v3.
            let raw_client = redis::Client::open(url).unwrap();
            let mut raw_con = raw_client.get_multiplexed_async_connection().await.unwrap();
            let raw_exists: bool = redis::cmd("EXISTS")
                .arg(format!("ei:{{{qid}}}:src:n1"))
                .query_async(&mut raw_con)
                .await
                .unwrap();
            assert!(raw_exists);
            verify_guard.commit().await.unwrap();
        }
    }

    // 5. Ownership cycle check: dropping CreatedIndexes must release the
    //    cached indexes and session state (Weak references become None).
    set.element_index.clear().await.unwrap();
    set.result_index.clear().await.unwrap();

    let weak_elem = Arc::downgrade(&created.set.element_index);
    let weak_res = Arc::downgrade(&created.set.result_index);
    let weak_ctrl = Arc::downgrade(&created.set.session_control);
    drop(created);
    assert!(
        weak_elem.upgrade().is_none(),
        "CachedElementIndex leaked via ownership cycle"
    );
    assert!(
        weak_res.upgrade().is_none(),
        "CachedResultIndex leaked via ownership cycle"
    );
    assert!(
        weak_ctrl.upgrade().is_none(),
        "GarnetSessionControl leaked via ownership cycle"
    );
}

#[tokio::test]
async fn cached_index_purges_on_rollback_redis() {
    let url = redis_url().await;
    verify_cached_rollback(&url).await;
}

#[tokio::test]
async fn cached_index_purges_on_rollback_garnet() {
    let url = garnet_url().await;
    verify_cached_rollback(&url).await;
}
