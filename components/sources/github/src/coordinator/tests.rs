// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::tests::{configuration, id, request, View, FIRST, SOURCE_ID};
use drasi_github_common::testing::FakeGitHub;
use drasi_plugin_sdk::lifecycle::LifecycleError;
use serde_json::json;

#[tokio::test]
async fn coordinator_retains_failed_cleanup_for_a_retry() {
    let fake = FakeGitHub::start().await;
    let dir = tempfile::tempdir().unwrap();
    let request = request(configuration(dir.path(), &fake, 0, json!({})));
    let (_, owner) = View::new(SOURCE_ID);
    let mut coordinator = Coordinator::new(
        &request,
        crate::parse(&request).unwrap(),
        SourceBootstrapProgress::Single(owner),
    )
    .unwrap();
    coordinator.reader_stop_wait = Duration::from_millis(20);
    let (_, progress) = View::new(FIRST);
    let provider = coordinator.open(&id(FIRST), progress, None).unwrap();
    let session = coordinator.sessions.lock_recover()[0].clone();
    let reader = session.upgrade().unwrap().reader.clone();
    let (started, ready) = oneshot::channel();
    let (release, blocked) = std::sync::mpsc::channel();
    reader
        .spawn_blocking(move |_| {
            started.send(()).unwrap();
            blocked.recv().unwrap();
            Ok(false)
        })
        .await
        .unwrap();
    ready.await.unwrap();
    let first = coordinator.stop().await;
    drop(provider);
    let retained = session.strong_count() > 0;
    release.send(()).unwrap();
    let retried = coordinator.stop().await;
    reader.stop().await.unwrap();

    let error = first.expect_err("unfinished cleanup must fail Stop");
    assert!(error
        .downcast_ref::<LifecycleError>()
        .unwrap()
        .is_retryable());
    assert!(retained, "the coordinator must own failed cleanup");
    retried.unwrap();
    assert!(!reader.is_owned().await);
    assert_eq!(session.strong_count(), 0);
}

#[tokio::test]
async fn retirement_cancels_a_fresh_read_before_a_snapshot_can_start() {
    use crate::tests::{Running, State, REPO};
    use drasi_plugin_sdk::{lifecycle::StopMode, testing::contexts, PluginComponent};
    use tokio::time::timeout;

    let fake = FakeGitHub::start().await;
    fake.add_repository(REPO);
    let dir = tempfile::tempdir().unwrap();
    let request = request(configuration(dir.path(), &fake, 0, json!({})));
    let (port, owner) = View::new(SOURCE_ID);
    let coordinator = Coordinator::new(
        &request,
        crate::parse(&request).unwrap(),
        SourceBootstrapProgress::Single(owner.clone()),
    )
    .unwrap();
    let source = coordinator
        .source(
            &request,
            ControlSender::default(),
            SourceBootstrapLiveProgress::Single(owner),
            ServiceBindings::none(),
        )
        .unwrap();
    let mut running = Running::run(source, port).await;
    let (_, progress) = View::new(FIRST);
    let provider = coordinator.open(&id(FIRST), progress, None).unwrap();
    let state = Arc::new(State::default());
    provider.prepare(Some(state.as_ref())).await.unwrap();
    let path = format!("repos/{REPO}");
    let held = fake.hold("GET", &path);
    let snapshot = {
        let provider = provider.clone();
        tokio::spawn(async move { provider.snapshot(Some(state.as_ref())).await })
    };
    timeout(Duration::from_secs(5), async {
        while fake.count("GET", &path) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let stopped = timeout(Duration::from_secs(1), coordinator.stop()).await;
    held.notify_one();
    let cancelled = snapshot.await.unwrap().is_err();
    provider.stop().await.unwrap();
    coordinator.stop().await.unwrap();
    running
        .source
        .stop(&contexts::stop(StopMode::Abort))
        .await
        .unwrap();
    stopped.unwrap().unwrap();
    assert!(cancelled, "no snapshot reader may start after retirement");
}
