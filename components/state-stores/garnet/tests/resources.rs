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

use drasi_core::{
    graph::{IndexBundle, StateStore, StorageOwner, StoreInventory},
    interface::{IndexBackendPlugin, IndexError, SessionGuard, StorageScope},
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference},
    ComponentId,
};
use drasi_state_store_garnet::{provider::GarnetGraphStateStore, GarnetStateStore};
use shared_tests::redis_helpers::setup_redis;

fn query_id() -> ComponentId {
    ComponentId::try_new("70a753ff-f396-5582-91b3-1c2f5948550c").expect("query fixture UUID")
}

fn node() -> ElementReference {
    ElementReference::new("source", "node")
}

async fn begin(resources: &IndexBundle) -> SessionGuard {
    SessionGuard::begin(resources.indexes().session_control.clone())
        .await
        .expect("begin a session")
}

/// Writes the node in the open session. Its time tells one write from another.
async fn write_node(resources: &IndexBundle, time: u64) {
    let element = Element::Node {
        metadata: ElementMetadata {
            reference: node(),
            labels: Arc::from([Arc::from("Node")]),
            effective_from: time,
        },
        properties: ElementPropertyMap::default(),
    };
    let elements = &resources.indexes().element_index;
    let written = elements.set_element(&element, &vec![0]).await;
    written.expect("write the node");
}

async fn commit_node(resources: &IndexBundle, time: u64) {
    let session = begin(resources).await;
    write_node(resources, time).await;
    session.commit().await.expect("commit the node");
}

/// The time of the node that is committed.
async fn committed_node(resources: &IndexBundle) -> Option<u64> {
    let _session = begin(resources).await;
    let elements = &resources.indexes().element_index;
    let found = elements.get_element(&node()).await.expect("read the node");
    found.map(|node| node.effective_from())
}

#[tokio::test]
#[ignore = "requires Docker through the existing Redis fixture"]
async fn graph_indexes_commit_and_roll_back_with_their_session() {
    let redis = setup_redis().await;
    let provider = GarnetGraphStateStore::new(redis.url(), false);
    let query_id = query_id();
    {
        let resources = provider
            .create_indexes("computation-test", &query_id)
            .await
            .expect("construct graph-scoped resources");
        assert!(resources.is_atomic());
        {
            let _session = begin(&resources).await;
            write_node(&resources, 7).await;
        }
        assert_eq!(committed_node(&resources).await, None, "rolled back");
        commit_node(&resources, 8).await;
        {
            let _session = begin(&resources).await;
            write_node(&resources, 9).await;
        }
        assert_eq!(committed_node(&resources).await, Some(8), "rolled back");
    }
    let reopened = provider
        .create_indexes("computation-test", &query_id)
        .await
        .expect("reopen graph resources");
    assert_eq!(committed_node(&reopened).await, Some(8));
    let of_no_graph = GarnetStateStore::new(redis.url(), None, false)
        .create_indexes(&query_id)
        .await
        .expect("normal core-provider resources");
    let _session = SessionGuard::begin(of_no_graph.set.session_control.clone())
        .await
        .expect("begin a session");
    assert!(of_no_graph
        .set
        .element_index
        .get_element(&node())
        .await
        .expect("read the other partition")
        .is_none());
    redis.cleanup().await;
}

fn listed(inventory: StoreInventory) -> (Vec<StorageOwner>, Vec<String>) {
    match inventory {
        StoreInventory::Listed {
            mut owners,
            unmapped,
        } => {
            owners.sort();
            (owners, unmapped)
        }
        StoreInventory::Unlisted => panic!("Garnet lists its owners"),
    }
}

async fn keys_tagged(connection: &mut redis::aio::MultiplexedConnection, tag: &str) -> usize {
    let keys: Vec<String> = redis::cmd("KEYS")
        .arg(format!("*:{{{tag}}}*"))
        .query_async(connection)
        .await
        .expect("list keys");
    keys.len()
}

#[tokio::test]
#[ignore = "requires Docker through the existing Redis fixture"]
async fn inventory_lists_owners_and_erase_removes_exactly_one() {
    let redis = setup_redis().await;
    let provider = GarnetGraphStateStore::new(redis.url(), true);
    let mut connection = redis::Client::open(redis.url())
        .expect("client")
        .get_multiplexed_async_connection()
        .await
        .expect("connection");
    assert_eq!(
        listed(provider.inventory().await.expect("empty inventory")),
        (Vec::new(), Vec::new()),
        "an empty database holds nothing"
    );
    let other = ComponentId::try_new("00000000-0000-0000-0000-0000000000a2").expect("owner");
    let erased = StorageOwner {
        scope: "first".into(),
        owner: query_id(),
    };
    let same_owner_other_graph = StorageOwner {
        scope: "second".into(),
        owner: query_id(),
    };
    let other_owner = StorageOwner {
        scope: "first".into(),
        owner: other,
    };
    for (time, entry) in [&erased, &same_owner_other_graph, &other_owner]
        .into_iter()
        .enumerate()
    {
        let resources = provider
            .create_indexes(&entry.scope, &entry.owner)
            .await
            .expect("graph resources");
        commit_node(&resources, time as u64 + 1).await;
    }
    // A key of another application, a partition this crate's encoding did
    // not produce, and another namespace's partition.
    let elsewhere = StorageScope::new("elsewhere").component_key(&query_id());
    for key in [
        "other:{application}".to_owned(),
        "ei:{stray}:0:node".to_owned(),
        format!("ei:{{{elsewhere}}}:0:node"),
    ] {
        redis::cmd("SET")
            .arg(&key)
            .arg("value")
            .query_async::<()>(&mut connection)
            .await
            .expect("foreign key");
    }
    let (owners, unmapped) = listed(provider.inventory().await.expect("inventory"));
    let mut expected = vec![
        erased.clone(),
        same_owner_other_graph.clone(),
        other_owner.clone(),
    ];
    expected.sort();
    assert_eq!(owners, expected);
    assert_eq!(unmapped, ["stray"]);

    let tag = StorageScope::new("computation")
        .nested(&StorageScope::new(erased.scope.clone()))
        .component_key(&erased.owner);
    assert!(keys_tagged(&mut connection, &tag).await > 0);
    let open = provider
        .create_indexes(&erased.scope, &erased.owner)
        .await
        .expect("open owner");
    assert!(
        provider.erase_owner(&erased).await.is_err(),
        "a partition open in this process is not erased"
    );
    drop(open);
    provider.erase_owner(&erased).await.expect("erase");
    provider.erase_owner(&erased).await.expect("erase again");
    assert_eq!(keys_tagged(&mut connection, &tag).await, 0);
    let (owners, unmapped) = listed(provider.inventory().await.expect("inventory"));
    let mut expected = vec![same_owner_other_graph.clone(), other_owner];
    expected.sort();
    assert_eq!(owners, expected, "only the erased owner is gone");
    assert_eq!(unmapped, ["stray"]);
    let foreign: Option<String> = redis::cmd("GET")
        .arg("other:{application}")
        .query_async(&mut connection)
        .await
        .expect("foreign key");
    assert_eq!(foreign.as_deref(), Some("value"));

    let kept = provider
        .create_indexes(&same_owner_other_graph.scope, &query_id())
        .await
        .expect("kept owner");
    assert_eq!(committed_node(&kept).await, Some(2));
    let reopened = provider
        .create_indexes(&erased.scope, &erased.owner)
        .await
        .expect("reopened owner");
    assert_eq!(committed_node(&reopened).await, None);
    redis.cleanup().await;
}

#[tokio::test]
#[ignore = "requires Docker through the existing Redis fixture"]
async fn a_cancelled_bundle_refuses_new_work_and_shuts_down() {
    let redis = setup_redis().await;
    let provider = GarnetGraphStateStore::new(redis.url(), false);
    let resources = provider
        .create_indexes("cleanup", &query_id())
        .await
        .expect("graph resources");
    commit_node(&resources, 1).await;
    let cleanup = resources.cleanup().expect("cleanup owner").clone();
    cleanup.quiesce().await.expect("nothing outstanding");
    cleanup.cancel();
    assert!(
        resources.indexes().session_control.begin().await.is_err(),
        "a cancelled bundle accepts no new operation"
    );
    cleanup.shutdown().await.expect("shutdown");
    drop(resources);
    let reopened = provider
        .create_indexes("cleanup", &query_id())
        .await
        .expect("reopened");
    assert_eq!(committed_node(&reopened).await, Some(1));
    redis.cleanup().await;
}

/// A database whose keys record another storage format is refused, as a
/// permanent failure, before any of its keys is read as this format.
#[tokio::test]
#[ignore = "requires Docker through the existing Redis fixture"]
async fn a_database_of_another_storage_format_is_refused() {
    let redis = setup_redis().await;
    let mut admin = redis::Client::open(redis.url())
        .expect("client")
        .get_multiplexed_async_connection()
        .await
        .expect("admin connection");
    redis::cmd("SET")
        .arg("drasi:storage-identity-format")
        .arg(999)
        .query_async::<()>(&mut admin)
        .await
        .expect("record another format");
    let provider = GarnetGraphStateStore::new(redis.url(), false);
    let error = provider
        .create_indexes("format", &query_id())
        .await
        .err()
        .expect("another format is refused");
    assert!(
        matches!(error, IndexError::Other(_)),
        "another format is permanent: {error}"
    );
    redis.cleanup().await;
}
