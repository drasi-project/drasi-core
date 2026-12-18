// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::tests::{configuration, octocat, Running, REPO};
use drasi_github_common::testing::FakeGitHub;
use drasi_plugin_sdk::{lifecycle::StopMode, testing::contexts};
use serde_json::json;
use tokio::{sync::oneshot, time::timeout};

const WAIT: Duration = Duration::from_secs(10);

async fn wait_for_read(fake: &FakeGitHub, path: &str) {
    timeout(WAIT, async {
        while fake.count("GET", path) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn abort_joins_refreshes_before_returning() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPO);
    let dir = tempfile::tempdir().unwrap();
    let mut running = Running::start(&configuration(dir.path(), &fake, 0, json!({}))).await;
    let issue = fake.open_issue(REPO, "held", &octocat());
    let path = format!("repos/{REPO}/issues/{}", issue["number"]);
    let held = fake.hold("GET", &path);
    let payload = fake.payload(REPO, Some("opened"), &octocat(), json!({"issue": issue}));
    assert_eq!(
        running
            .deliver("issues", &uuid::Uuid::new_v4().to_string(), &payload)
            .await,
        202
    );
    wait_for_read(&fake, &path).await;
    let engine = running.source.live.engine().unwrap();
    // Exercise forced cancellation, not the dispatcher's cooperative exit.
    running
        .source
        .activation
        .as_mut()
        .unwrap()
        .workers
        .iter_mut()
        .find(|worker| worker.name == "read dispatcher")
        .unwrap()
        .handle
        .as_ref()
        .unwrap()
        .abort();
    running
        .source
        .stop(&contexts::stop(StopMode::Abort))
        .await
        .unwrap();
    let retained = Arc::strong_count(&engine);
    let head = engine.store.bounds().head;
    held.notify_one();
    timeout(WAIT, async {
        while Arc::strong_count(&engine) > 1 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(retained, 1, "no refresh may outlive Stop");
    assert_eq!(engine.store.bounds().head, head, "no write after Stop");
}

#[tokio::test]
async fn drain_finishes_refreshes_and_retains_them_after_a_deadline() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPO);
    let dir = tempfile::tempdir().unwrap();
    let mut running = Running::start(&configuration(dir.path(), &fake, 0, json!({}))).await;
    let issue = fake.open_issue(REPO, "held", &octocat());
    let path = format!("repos/{REPO}/issues/{}", issue["number"]);
    let held = fake.hold("GET", &path);
    let payload = fake.payload(REPO, Some("opened"), &octocat(), json!({"issue": issue}));
    assert_eq!(
        running
            .deliver("issues", &uuid::Uuid::new_v4().to_string(), &payload)
            .await,
        202
    );
    wait_for_read(&fake, &path).await;
    let engine = running.source.live.engine().unwrap();
    let short = StopContext::new(
        contexts::scope_with_deadline("stop", Some(Duration::from_millis(30))),
        StopMode::Drain,
    );
    let first = running.source.stop(&short).await;
    held.notify_one();
    running
        .source
        .stop(&contexts::stop(StopMode::Drain))
        .await
        .unwrap();
    assert!(first
        .expect_err("Drain must wait for the read")
        .is_retryable());
    assert!(engine
        .store
        .element(
            &drasi_github_common::ids::ObjectKind::Issue.element_id(issue["id"].as_u64().unwrap())
        )
        .unwrap()
        .is_some());
}

#[tokio::test]
async fn stop_waits_for_store_work_even_without_an_activation() {
    let fake = FakeGitHub::start().await;
    let dir = tempfile::tempdir().unwrap();
    let (_, progress) = crate::tests::View::new(crate::tests::SOURCE_ID);
    let mut source =
        crate::tests::new_source(&configuration(dir.path(), &fake, 0, json!({})), progress);
    let work = source.work.clone();
    let (started, ready) = oneshot::channel();
    let (release, blocked) = std::sync::mpsc::channel();
    let task = tokio::spawn(async move {
        work.run(move || {
            started.send(()).unwrap();
            blocked.recv().unwrap();
            Ok(())
        })
        .await
    });
    ready.await.unwrap();
    let short = StopContext::new(
        contexts::scope_with_deadline("stop", Some(Duration::from_millis(20))),
        StopMode::Abort,
    );
    let first = source.stop(&short).await;
    release.send(()).unwrap();
    task.await.unwrap().unwrap();
    source.stop(&contexts::stop(StopMode::Abort)).await.unwrap();
    assert!(first
        .expect_err("unfinished opening work must be joined")
        .is_retryable());
}

#[tokio::test]
async fn a_closed_dispatcher_never_reports_a_successful_refresh() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPO);
    let dir = tempfile::tempdir().unwrap();
    let mut running = Running::start(&configuration(dir.path(), &fake, 0, json!({}))).await;
    let engine = running.source.live.engine().unwrap();
    running
        .source
        .stop(&contexts::stop(StopMode::Abort))
        .await
        .unwrap();
    let refreshed = engine.read_fresh().await;
    let applied = engine.apply(store::Batch::default()).await;
    assert!(refreshed.is_err());
    assert!(
        applied.is_err(),
        "a retired engine must refuse even a late write"
    );
}

#[tokio::test]
async fn an_ipv6_listener_accepts_a_literal_address() {
    let fake = FakeGitHub::start().await;
    let dir = tempfile::tempdir().unwrap();
    let mut running =
        Running::start(&configuration(dir.path(), &fake, 0, json!({"host":"::1"}))).await;
    assert!(running.source.bound_address().unwrap().is_ipv6());
    running.stop().await;
}
