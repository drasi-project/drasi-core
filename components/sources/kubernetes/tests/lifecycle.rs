// Copyright 2026 The Drasi Authors.
// SPDX-License-Identifier: Apache-2.0

//! Lifecycle tests of `drasi.source/kubernetes` against the in-process fake
//! Kubernetes API.

use async_trait::async_trait;
use drasi_kubernetes_common::testing::{object, pod, MockApi, Operation};
use drasi_plugin_sdk::continuous_model::apply_operations;
use drasi_plugin_sdk::contracts::{ComponentId, GraphChangeCodec, GraphProducerProgress, PortId};
use drasi_plugin_sdk::types::models::{ElementValue, SourceChange};
use drasi_plugin_sdk::{
    lifecycle::{DisposeReason, FailureKind, StateIntent, StopMode},
    testing::{
        contexts, create_source, Offer, OptionalService, SourceConformance, SourceProbe, TestHost,
    },
    PluginSource,
};
use drasi_source_kubernetes::KubernetesSourceFactory;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

const ID: &str = "8a1d2b0e-5c3f-4f7a-9d2e-1b6c0a9e4f21";

fn id() -> ComponentId {
    ComponentId::try_new(ID).expect("fixture id")
}

fn factory(api: &MockApi) -> KubernetesSourceFactory {
    KubernetesSourceFactory::with_client_provider(Arc::new(api.client("apps")))
}

fn pods_config() -> Value {
    json!({"stream": "pods", "resources": [{"apiVersion": "v1", "kind": "Pod"}]})
}

fn create(api: &MockApi, config: Value) -> Box<dyn PluginSource> {
    create_source(&factory(api), &id(), config).expect("source")
}

async fn started(api: &MockApi, config: Value) -> Box<dyn PluginSource> {
    let mut source = create(api, config);
    source
        .initialize(&contexts::initialize())
        .await
        .expect("initialize");
    source.start(&mut contexts::start()).await.expect("start");
    source
}

async fn next(source: &mut Box<dyn PluginSource>) -> Vec<SourceChange> {
    let envelope = tokio::time::timeout(Duration::from_secs(15), source.next())
        .await
        .expect("an envelope before the deadline")
        .expect("next")
        .expect("an envelope");
    GraphChangeCodec::decode_changes(&envelope.envelope).expect("graph changes")
}

/// `op element-id` for each change.
fn summary(changes: &[SourceChange]) -> Vec<String> {
    changes
        .iter()
        .map(|change| match change {
            SourceChange::Insert { element } => {
                format!("insert {}", element.reference().element_id)
            }
            SourceChange::Replace { element } => {
                format!("replace {}", element.reference().element_id)
            }
            SourceChange::Update { element, .. } => {
                format!("update {}", element.reference().element_id)
            }
            SourceChange::Delete { metadata } => {
                format!("delete {}", metadata.reference.element_id)
            }
            SourceChange::Future { .. } => "future".into(),
        })
        .collect()
}

fn summaries(entries: &[&[&str]]) -> BTreeSet<Vec<String>> {
    entries
        .iter()
        .map(|entry| entry.iter().map(|change| (*change).to_owned()).collect())
        .collect()
}

/// The summaries of the next `count` envelopes, in any order.
async fn collect(source: &mut Box<dyn PluginSource>, count: usize) -> BTreeSet<Vec<String>> {
    let mut seen = BTreeSet::new();
    for _ in 0..count {
        seen.insert(summary(&next(source).await));
    }
    seen
}

async fn quiet(source: &mut Box<dyn PluginSource>, millis: u64) {
    if let Ok(result) = tokio::time::timeout(Duration::from_millis(millis), source.next()).await {
        panic!(
            "expected no output, got {:?}",
            result.map(|envelope| envelope.is_some())
        );
    }
}

fn property(change: &SourceChange, name: &str) -> Value {
    let element = match change {
        SourceChange::Insert { element }
        | SourceChange::Replace { element }
        | SourceChange::Update { element, .. } => element,
        _ => panic!("change without element"),
    };
    Value::from(element.get_property(name))
}

async fn stop(source: &mut Box<dyn PluginSource>, mode: StopMode) {
    source.stop(&contexts::stop(mode)).await.expect("stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inserts_replaces_and_deletes_follow_the_cluster() {
    let api = MockApi::start().await;
    api.apply(pod("apps", "web-0", "p1"));
    let mut source = started(&api, pods_config()).await;

    let baseline = next(&mut source).await;
    assert_eq!(summary(&baseline), ["insert pod:p1"]);
    assert_eq!(property(&baseline[0], "name"), json!("web-0"));
    assert_eq!(property(&baseline[0], "phase"), json!("Running"));
    assert_eq!(
        property(&baseline[0], "containerImages"),
        json!(["nginx:1.27"])
    );
    api.wait_for_watches(2).await;

    api.apply(pod("apps", "web-1", "p2"));
    assert_eq!(summary(&next(&mut source).await), ["insert pod:p2"]);

    let mut changed = pod("apps", "web-0", "p1");
    changed["metadata"]["labels"] = json!({"app": "web"});
    changed["status"]["phase"] = json!("Succeeded");
    api.apply(changed);
    let replaced = next(&mut source).await;
    assert_eq!(summary(&replaced), ["replace pod:p1"]);
    assert_eq!(property(&replaced[0], "labels"), json!({"app": "web"}));
    assert_eq!(property(&replaced[0], "phase"), json!("Succeeded"));

    api.delete("Pod", Some("apps"), "web-1");
    assert_eq!(summary(&next(&mut source).await), ["delete pod:p2"]);

    // Pods in other namespaces are outside the default (own) namespace.
    api.apply(pod("other", "elsewhere", "p9"));
    quiet(&mut source, 300).await;

    stop(&mut source, StopMode::Drain).await;
    api.wait_for_closed_watches().await;
    let dispose = contexts::dispose(DisposeReason::Shutdown, StateIntent::Preserve, 1)
        .expect("dispose context");
    source.dispose(&dispose).await.expect("dispose");
    assert!(
        api.list_paths()
            .iter()
            .all(|path| path == "/api/v1/namespaces/apps/pods"),
        "{:?}",
        api.list_paths()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn current_view_waits_for_existing_objects_and_owner_relations() {
    let api = MockApi::start().await;
    api.apply(object("ReplicaSet", Some("apps"), "web", "rs1"));
    let mut owned = pod("apps", "web-0", "p1");
    owned["metadata"]["ownerReferences"] = json!([
        {"apiVersion":"apps/v1","kind":"ReplicaSet","name":"web","uid":"rs1"}
    ]);
    api.apply(owned);
    let mut source = started(&api, json!({
        "stream":"workloads",
        "resources":[{"apiVersion":"v1","kind":"Pod"},{"apiVersion":"apps/v1","kind":"ReplicaSet"}],
        "includeOwnerRelations":true
    })).await;
    let readers = source.output_readers();
    let reader = readers.ports()[&PortId::output()].snapshot().unwrap();
    let snapshot = tokio::time::timeout(Duration::from_secs(5), reader.snapshot())
        .await
        .expect("initial current view deadline")
        .expect("current view");
    assert_eq!(
        snapshot.records().len(),
        3,
        "all kinds and OWNS must be committed"
    );
    assert_eq!(snapshot.cursor().sequence(), 2);
    assert_eq!(snapshot.dataset(), ID);
    assert!(!snapshot.cursor().producer().persistent());
    stop(&mut source, StopMode::Abort).await;
    assert!(matches!(
        reader.snapshot().await,
        Err(drasi_plugin_sdk::contracts::OutputReadError::NotReady(_))
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn late_current_view_and_concurrent_tail_have_one_atomic_cut() {
    let api = Arc::new(MockApi::start().await);
    api.apply(pod("apps", "web", "p1"));
    let mut source = started(&api, pods_config()).await;
    let readers = source.output_readers();
    let reader = readers.ports()[&PortId::output()].snapshot().unwrap();
    reader.snapshot().await.expect("initial current view");
    api.wait_for_watches(2).await;
    let updates = tokio::spawn({
        let api = api.clone();
        async move {
            for index in 0..40 {
                let mut changed = pod("apps", "web", "p1");
                changed["status"]["phase"] = json!(format!("update-{index}"));
                api.apply(changed);
                tokio::task::yield_now().await;
            }
        }
    });
    tokio::task::yield_now().await;
    let cut = reader.snapshot().await.expect("late current view");
    let mut rows = cut.records().clone();
    let mut head = 0;
    for _ in 0..41 {
        let output = tokio::time::timeout(Duration::from_secs(5), source.next())
            .await
            .expect("tail deadline")
            .expect("next")
            .expect("tail item");
        let progress = GraphProducerProgress::from_envelope(&output.envelope)
            .expect("progress")
            .expect("producer identity");
        assert_eq!(progress.identity(), cut.cursor().producer());
        head = progress.sequence();
        if head > cut.cursor().sequence() {
            apply_operations(&mut rows, output.envelope.changes().operations())
                .expect("apply tail");
        }
    }
    updates.await.expect("concurrent updates");
    let current = reader.snapshot().await.expect("updated current view");
    assert_eq!(current.cursor().sequence(), head);
    assert_eq!(
        rows,
        *current.records(),
        "cut plus suffix must equal the current full image"
    );
    let element = current.records().values().next().expect("pod");
    let element = drasi_plugin_sdk::types::models::Element::try_from(
        GraphChangeCodec::decode_element(element).expect("element image"),
    )
    .expect("element");
    assert_eq!(
        Value::from(element.get_property("phase")),
        json!("update-39")
    );
    stop(&mut source, StopMode::Abort).await;
}

#[tokio::test(flavor = "current_thread")]
async fn stop_wakes_a_snapshot_waiting_for_initial_lists() {
    let api = MockApi::start().await;
    let mut source = started(&api, pods_config()).await;
    source
        .pause(&contexts::pause())
        .await
        .expect("pause before initial list");
    let readers = source.output_readers();
    let reader = readers.ports()[&PortId::output()].snapshot().unwrap();
    let pending = reader.snapshot();
    tokio::pin!(pending);
    assert!(
        tokio::time::timeout(Duration::from_millis(20), pending.as_mut())
            .await
            .is_err(),
        "an uninitialized view must not return empty success"
    );
    stop(&mut source, StopMode::Abort).await;
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(5), pending)
            .await
            .expect("snapshot wake deadline"),
        Err(drasi_plugin_sdk::contracts::OutputReadError::NotReady(_))
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn owner_relations_follow_owner_references() {
    let api = MockApi::start().await;
    api.apply(object("ReplicaSet", Some("apps"), "web-1", "rs1"));
    let mut owned = pod("apps", "web-1-a", "p1");
    owned["metadata"]["ownerReferences"] = json!([
        {"apiVersion": "apps/v1", "kind": "ReplicaSet", "name": "web-1", "uid": "rs1"},
        {"apiVersion": "example.com/v1", "kind": "Widget", "name": "w", "uid": "w1"}
    ]);
    api.apply(owned.clone());
    let mut source = started(
        &api,
        json!({
            "stream": "workloads",
            "includeOwnerRelations": true,
            "resources": [
                {"apiVersion": "v1", "kind": "Pod"},
                {"apiVersion": "apps/v1", "kind": "ReplicaSet"}
            ]
        }),
    )
    .await;
    assert_eq!(
        collect(&mut source, 2).await,
        summaries(&[
            &["insert replicaset:rs1"],
            &["insert pod:p1", "insert owns:rs1:p1"]
        ])
    );
    api.wait_for_watches(4).await;

    owned["metadata"]["ownerReferences"] = json!([]);
    api.apply(owned);
    assert_eq!(
        summary(&next(&mut source).await),
        ["replace pod:p1", "delete owns:rs1:p1"]
    );
    api.delete("Pod", Some("apps"), "web-1-a");
    assert_eq!(summary(&next(&mut source).await), ["delete pod:p1"]);
    stop(&mut source, StopMode::Abort).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_denied_fails_start_terminally() {
    let api = MockApi::start().await;
    api.fail(Operation::List, "pods", 403, None);
    let mut source = create(&api, pods_config());
    source
        .initialize(&contexts::initialize())
        .await
        .expect("initialize");
    let error = source.start(&mut contexts::start()).await.unwrap_err();
    assert_eq!(error.kind(), FailureKind::Authentication, "{error:#}");
    let message = format!("{error:#}");
    assert!(
        message.contains("list v1 Pod in namespace apps"),
        "{message}"
    );
    assert!(message.contains("403"), "{message}");
    assert_eq!(
        api.watch_count(),
        0,
        "no watch may start without list access"
    );
    assert!(
        source.next().await.is_err(),
        "a failed start leaves nothing running"
    );
    stop(&mut source, StopMode::Drain).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn watch_denied_fails_start_terminally() {
    let api = MockApi::start().await;
    api.fail(Operation::Watch, "pods", 403, None);
    let mut source = create(&api, pods_config());
    let error = source.start(&mut contexts::start()).await.unwrap_err();
    assert_eq!(error.kind(), FailureKind::Authentication, "{error:#}");
    let message = format!("{error:#}");
    assert!(
        message.contains("watch v1 Pod in namespace apps"),
        "{message}"
    );
    assert!(message.contains("403"), "{message}");
    assert_eq!(api.list_paths().len(), 1, "only the preflight list ran");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unknown_resources_fail_start_terminally() {
    let api = MockApi::start().await;
    for resources in [
        json!([{"apiVersion": "example.com/v1", "kind": "Gadget"}]),
        json!([{"apiVersion": "missing.example.com/v1", "kind": "Widget"}]),
    ] {
        let mut source = create(&api, json!({"stream": "s", "resources": resources}));
        let error = source.start(&mut contexts::start()).await.unwrap_err();
        assert_eq!(error.kind(), FailureKind::Unsupported, "{error:#}");
        assert!(format!("{error:#}").contains("discover"), "{error:#}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transient_startup_failures_are_retried() {
    let api = MockApi::start().await;
    api.fail(Operation::Discovery, "v1", 503, Some(1));
    api.fail(Operation::List, "pods", 500, Some(2));
    api.fail(Operation::Watch, "pods", 429, Some(1));
    api.apply(pod("apps", "web-0", "p1"));
    let mut source = started(&api, pods_config()).await;
    assert_eq!(summary(&next(&mut source).await), ["insert pod:p1"]);
    assert!(api.list_paths().len() >= 4, "{:?}", api.list_paths());
    stop(&mut source, StopMode::Drain).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn startup_is_bounded_and_retryable() {
    let api = MockApi::start().await;
    api.hold_lists();
    let mut source = create(&api, pods_config());
    let started = tokio::time::Instant::now();
    let scope = contexts::scope_with_deadline("start", Some(Duration::from_secs(1)));
    let mut context = drasi_plugin_sdk::lifecycle::StartContext::new(scope, None)
        .with_output_incarnations(contexts::incarnations());
    let error = source.start(&mut context).await.unwrap_err();
    assert!(error.is_retryable(), "{error:#}");
    assert!(started.elapsed() < Duration::from_secs(5));
    api.release_lists();
    source
        .start(&mut contexts::start())
        .await
        .expect("start after release");
    stop(&mut source, StopMode::Abort).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_start_runs_nothing() {
    let api = MockApi::start().await;
    let mut source = create(&api, pods_config());
    let error = source
        .start(&mut contexts::cancelled_start())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), FailureKind::Cancelled);
    assert!(api.requests().is_empty(), "a cancelled start sends nothing");
    source.start(&mut contexts::start()).await.expect("start");
    stop(&mut source, StopMode::Drain).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fatal_watch_error_after_start_fails_through_next() {
    let api = MockApi::start().await;
    api.apply(pod("apps", "web-0", "p1"));
    let mut source = started(&api, pods_config()).await;
    assert_eq!(summary(&next(&mut source).await), ["insert pod:p1"]);
    api.wait_for_watches(2).await;
    api.send_watch_error(403);
    let error = tokio::time::timeout(Duration::from_secs(10), source.next())
        .await
        .expect("the failure before the deadline")
        .unwrap_err();
    let message = format!("{error:#}");
    assert!(message.contains("403"), "{message}");
    assert!(
        message.contains("watch v1 Pod in namespace apps"),
        "{message}"
    );
    // The failure was reported once, through `next`; Stop succeeds.
    stop(&mut source, StopMode::Drain).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fatal_relist_failure_after_start_fails_through_next() {
    let api = MockApi::start().await;
    let mut source = started(&api, pods_config()).await;
    api.wait_for_watches(2).await;
    // Permission is revoked: the watch expires and the relist is forbidden.
    api.fail(Operation::List, "pods", 403, None);
    api.compact();
    api.close_watches();
    let error = tokio::time::timeout(Duration::from_secs(15), source.next())
        .await
        .expect("the failure before the deadline")
        .unwrap_err();
    assert!(format!("{error:#}").contains("403"), "{error:#}");
    stop(&mut source, StopMode::Abort).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transient_watch_failures_recover_with_backoff() {
    let api = MockApi::start().await;
    let mut source = started(&api, pods_config()).await;
    api.wait_for_watches(2).await;

    // A server error event on the stream is transient; the watch continues.
    api.send_watch_error(500);
    api.apply(pod("apps", "web-0", "p1"));
    assert_eq!(summary(&next(&mut source).await), ["insert pod:p1"]);

    // A failed re-watch is retried with backoff and resumes from the last
    // resourceVersion without a gap.
    api.fail(Operation::Watch, "pods", 503, Some(1));
    api.close_watches();
    api.apply(pod("apps", "web-1", "p2"));
    assert_eq!(summary(&next(&mut source).await), ["insert pod:p2"]);
    let watches: Vec<_> = api
        .requests()
        .into_iter()
        .filter(|request| request.is_watch())
        .collect();
    assert_eq!(
        watches.len(),
        4,
        "preflight, first, failed and resumed watch"
    );
    assert!(watches[3].query.contains_key("resourceVersion"));
    stop(&mut source, StopMode::Drain).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn relist_reconciles_changes_missed_while_unobserved() {
    let api = MockApi::start().await;
    for (name, uid) in [("a", "p1"), ("b", "p2"), ("c", "p3")] {
        api.apply(pod("apps", name, uid));
    }
    let mut source = started(&api, pods_config()).await;
    assert_eq!(collect(&mut source, 3).await.len(), 3);
    api.wait_for_watches(2).await;

    let mut changed = pod("apps", "a", "p1");
    changed["status"]["phase"] = json!("Failed");
    api.mutate_silently(
        vec![changed, pod("apps", "d", "p4")],
        &[("Pod", Some("apps"), "b")],
    );
    api.close_watches();
    assert_eq!(
        collect(&mut source, 3).await,
        summaries(&[&["replace pod:p1"], &["insert pod:p4"], &["delete pod:p2"]])
    );
    quiet(&mut source, 300).await;
    stop(&mut source, StopMode::Drain).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restart_reconciles_against_what_was_emitted() {
    let api = MockApi::start().await;
    api.apply(pod("apps", "a", "p1"));
    api.apply(pod("apps", "b", "p2"));
    let mut source = started(&api, pods_config()).await;
    assert_eq!(collect(&mut source, 2).await.len(), 2);
    stop(&mut source, StopMode::Drain).await;

    api.delete("Pod", Some("apps"), "a");
    let mut changed = pod("apps", "b", "p2");
    changed["status"]["phase"] = json!("Failed");
    api.apply(changed);
    api.apply(pod("apps", "c", "p3"));

    source.start(&mut contexts::start()).await.expect("restart");
    assert_eq!(
        collect(&mut source, 3).await,
        summaries(&[&["delete pod:p1"], &["replace pod:p2"], &["insert pod:p3"]])
    );
    quiet(&mut source, 300).await;
    stop(&mut source, StopMode::Abort).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pause_gates_reading_until_resume() {
    let api = MockApi::start().await;
    let mut source = started(&api, pods_config()).await;
    api.wait_for_watches(2).await;
    source.pause(&contexts::pause()).await.expect("pause");
    api.apply(pod("apps", "web-0", "p1"));
    quiet(&mut source, 500).await;
    source.resume(&contexts::resume()).await.expect("resume");
    assert_eq!(summary(&next(&mut source).await), ["insert pod:p1"]);
    // Stop while paused needs no resume.
    source.pause(&contexts::pause()).await.expect("pause");
    stop(&mut source, StopMode::Drain).await;
    api.wait_for_closed_watches().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn namespaces_and_scope_select_targets() {
    let api = MockApi::start().await;
    api.apply(pod("apps", "a", "p1"));
    api.apply(pod("web", "b", "p2"));
    api.apply(pod("other", "c", "p3"));
    api.apply(object("Node", None, "node-a", "n1"));

    let mut config = pods_config();
    config["namespaces"] = json!(["apps", "web"]);
    config["resources"] = json!([
        {"apiVersion": "v1", "kind": "Pod"},
        {"apiVersion": "v1", "kind": "Node"}
    ]);
    let mut source = started(&api, config).await;
    assert_eq!(
        collect(&mut source, 3).await,
        summaries(&[&["insert pod:p1"], &["insert pod:p2"], &["insert node:n1"]])
    );
    stop(&mut source, StopMode::Drain).await;
    let paths: BTreeSet<String> = api.list_paths().into_iter().collect();
    assert_eq!(
        paths,
        BTreeSet::from([
            "/api/v1/namespaces/apps/pods".to_owned(),
            "/api/v1/namespaces/web/pods".to_owned(),
            "/api/v1/nodes".to_owned(),
        ])
    );

    let all = MockApi::start().await;
    all.apply(pod("apps", "a", "p1"));
    all.apply(pod("other", "c", "p3"));
    let mut config = pods_config();
    config["allNamespaces"] = json!(true);
    let mut source = started(&all, config).await;
    assert_eq!(collect(&mut source, 2).await.len(), 2);
    stop(&mut source, StopMode::Drain).await;
    assert!(all.list_paths().iter().all(|path| path == "/api/v1/pods"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn custom_resources_resolve_through_discovery() {
    let api = MockApi::start().await;
    let mut widget = object("Widget", Some("apps"), "w", "w1");
    widget["spec"] = json!({"size": 3});
    api.apply(widget);
    let mut source = started(
        &api,
        json!({
            "stream": "widgets",
            "resources": [{"apiVersion": "example.com/v1", "kind": "Widget"}],
            "labelSelector": "tier!=cache"
        }),
    )
    .await;
    let inserted = next(&mut source).await;
    assert_eq!(summary(&inserted), ["insert widget:w1"]);
    assert_eq!(property(&inserted[0], "spec"), json!("{\"size\":3}"));
    stop(&mut source, StopMode::Drain).await;
    let lists: Vec<_> = api
        .requests()
        .into_iter()
        .filter(|request| request.path == "/apis/example.com/v1/namespaces/apps/widgets")
        .collect();
    assert!(!lists.is_empty());
    assert!(lists.iter().all(|request| {
        request.query.get("labelSelector").map(String::as_str) == Some("tier!=cache")
    }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn element_values_are_typed_and_stamped() {
    let api = MockApi::start().await;
    let mut deployment = object("Deployment", Some("apps"), "web", "d1");
    deployment["spec"] = json!({"replicas": 3});
    api.apply(deployment);
    let mut source = started(
        &api,
        json!({"stream": "d", "resources": [{"apiVersion": "apps/v1", "kind": "Deployment"}]}),
    )
    .await;
    let changes = next(&mut source).await;
    let SourceChange::Insert { element } = &changes[0] else {
        panic!("insert expected");
    };
    assert_eq!(
        element.get_property("desiredReplicas"),
        &ElementValue::Integer(3)
    );
    assert!(element.metadata().effective_from > 1_700_000_000_000);
    stop(&mut source, StopMode::Abort).await;
}

/// Offers one event by creating a Pod in the fake cluster.
struct Probe {
    api: Arc<MockApi>,
    next: AtomicUsize,
}

#[async_trait]
impl SourceProbe for Probe {
    async fn offer(&self, _configuration: &Value) -> anyhow::Result<Offer> {
        let n = self.next.fetch_add(1, Ordering::SeqCst);
        self.api
            .apply(pod("apps", &format!("probe-{n}"), &format!("probe-{n}")));
        Ok(Offer::Accepted)
    }
}

async fn conformance() -> anyhow::Result<()> {
    let api = Arc::new(MockApi::start().await);
    let factory = factory(&api);
    let suite = SourceConformance::new(&factory, ID)?
        .with_host(TestHost::default().without(OptionalService::ActivationCredentials));
    let probe = Probe {
        api: api.clone(),
        next: AtomicUsize::new(0),
    };
    suite.cancelled_start(pods_config(), &probe).await?;
    suite.lifecycle(pods_config(), &probe).await?;
    suite.erase(pods_config()).await?;
    suite.dispose_matrix(pods_config()).await?;
    suite.configuration_round_trip(&[pods_config()])?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn conformance_current_thread() -> anyhow::Result<()> {
    conformance().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conformance_multi_thread() -> anyhow::Result<()> {
    conformance().await
}
