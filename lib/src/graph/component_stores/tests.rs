// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::sync::mpsc;

use drasi_contracts::ComponentId;
use futures::{poll, FutureExt};

use super::*;

/// Does `test` with a store on disk that has one open session and one thread for its work.
/// The thread is busy until the test says so.
fn with_a_busy_store<F>(test: impl FnOnce(Arc<ComponentStore>, mpsc::Sender<()>) -> F)
where
    F: std::future::Future<Output = ()>,
{
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(async {
        let folder = tempfile::tempdir().unwrap();
        let store = Arc::new(ComponentStore {
            is_used: true,
            has_archive: false,
            indexes: RwLock::default(),
            was_cut: AtomicBool::default(),
            opened: tokio::sync::Mutex::default(),
        });
        let owner = StorageOwner {
            scope: "graph".into(),
            owner: ComponentId::generate(),
        };
        let disk: Arc<dyn StateStore> = crate::test_fixtures::rocks_provider(folder.path());
        store.open(Some(disk), owner).await.unwrap();
        store.begin().await.unwrap();
        let (goes_on, waits) = mpsc::channel::<()>();
        tokio::task::spawn_blocking(move || waits.recv());
        test(store, goes_on).await;
    });
}

/// A step asks the store for an element, is cut before the store has answered, and its
/// session is rolled back.
async fn a_step_is_cut(store: &ComponentStore) {
    let element = ElementReference::new("orders", "1");
    let mut asked = store.get_element(&element);
    assert!(poll!(&mut asked).is_pending());
    // The work of the store has its place behind the busy thread.
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    drop(asked);
    store.rollback().unwrap();
}

/// A12, P6: a shutdown cuts the load of a query. What its last step had asked of the store
/// is no error of the component, and its store closes.
#[test]
fn a12_p6_a_store_closes_after_a_step_that_was_cut() {
    with_a_busy_store(|store, goes_on| async move {
        a_step_is_cut(&store).await;
        goes_on.send(()).unwrap();
        store.close(false).await.unwrap();
    });
}

/// C6: the work of the store for a step that was cut never runs in the session of a later
/// step.
#[test]
fn c6_no_session_begins_before_the_store_has_ended_the_work_of_a_cut_step() {
    with_a_busy_store(|store, goes_on| async move {
        a_step_is_cut(&store).await;
        let mut begins = store.begin().boxed();
        for _ in 0..8 {
            assert!(poll!(&mut begins).is_pending());
            tokio::task::yield_now().await;
        }
        // Only the work of the cut step waits for the thread, and no `begin` behind it.
        assert!(store.was_cut.load(Ordering::Acquire));
        goes_on.send(()).unwrap();
        begins.await.unwrap();
        store.commit().await.unwrap();
        store.close(false).await.unwrap();
    });
}

/// M1, L1: a component has a store of its own in a memory graph only.
#[test]
fn m1_a_component_of_a_logged_graph_has_no_store_of_its_own() {
    let mut ports = Ports::default();
    for need in [Need::IndexStore, Need::Archive, Need::StateStore] {
        ports.needs(need);
    }
    for is_logged in [false, true] {
        let (plan, store) = plan(
            ComponentId::generate(),
            "big-orders".to_owned(),
            Role::ContinuousModel,
            ports.clone(),
            &FlowSettings::default(),
            is_logged,
        );
        assert_eq!(store.is_none(), is_logged);
        assert_eq!(plan.index.is_none(), is_logged);
        // For a time it is in memory in a memory graph.
        assert!(plan.state.is_none());
    }
}
