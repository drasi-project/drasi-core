// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use drasi_kubernetes_common::testing::{object, pod, MockApi, Operation};
use drasi_plugin_sdk::contracts::{
    failure_kind, BootstrapLabels, ComponentId, ConfigurationRefusal, FailureKind,
    FingerprintChange, StreamId,
};
use drasi_plugin_sdk::testing::{BootstrapConformance, SnapshotExpectation};
use drasi_plugin_sdk::types::models::SourceChange;
use drasi_plugin_sdk::{
    __host::ExportedPlugin, wire::Scope, QuiescentBootstrapProvider, ServedSource,
};
use futures::{StreamExt, TryStreamExt};
use serde_json::{json, Value};
use std::{collections::BTreeSet, time::Duration};

const SOURCE: &str = "5f0e9c43-2b7a-4d61-8e35-0c4a1f2b9d77";
const SUBSCRIBER: &str = "c6de0d72-9721-581a-9dad-f91259a2ad07";

fn configuration() -> Value {
    json!({"resources": [{"apiVersion": "v1", "kind": "Pod"}]})
}

fn workloads() -> Value {
    json!({
        "resources": [
            {"apiVersion": "v1", "kind": "Pod"},
            {"apiVersion": "apps/v1", "kind": "ReplicaSet"}
        ],
        "includeOwnerRelations": true
    })
}

fn labels(nodes: &[&str], relations: &[&str]) -> Result<Option<BootstrapLabels>> {
    Ok(Some(BootstrapLabels::new(
        nodes.iter().copied(),
        relations.iter().copied(),
    )?))
}

fn served() -> Result<ServedSource> {
    Ok(ServedSource {
        source: ComponentId::try_new(SOURCE)?,
        stream: StreamId::try_new("workloads/out")?,
    })
}

fn request(configuration: Value) -> Result<CreateRequest> {
    Ok(CreateRequest {
        id: ComponentId::try_new(SUBSCRIBER)?,
        implementation: KubernetesSnapshotFactory::default()
            .metadata()
            .implementation,
        configuration_version: 1,
        configuration,
        scope: Some(Scope {
            instance_id: "instance".into(),
            graph_id: "graph".into(),
            generation: 1,
        }),
        inputs: Vec::new(),
        activation_credentials_bound: false,
        update_directive: None,
    })
}

fn provider(api: &MockApi, configuration: Value) -> Result<KubernetesSnapshot> {
    let mut client = kube::Config::new(api.url().parse()?);
    client.default_namespace = "apps".into();
    client.default_retry = false;
    KubernetesSnapshot::with_client_provider(
        KubernetesBootstrapConfig::from_value(&configuration)?,
        served()?,
        None,
        Arc::new(kube::Client::try_from(client)?),
    )
}

async fn collect(provider: &KubernetesSnapshot) -> Result<Vec<SourceChange>> {
    let snapshot = provider.snapshot().await?;
    assert!(snapshot.watermarks.is_empty());
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        snapshot.changes.try_collect::<Vec<_>>(),
    )
    .await?;
    provider.stop().await?;
    let mut changes = Vec::new();
    for (index, envelope) in result?.iter().enumerate() {
        assert_eq!(envelope.system().stream().as_str(), "workloads/out");
        assert_eq!(envelope.system().sequence(), (index + 1) as u64);
        changes.extend(GraphChangeCodec::decode_changes(envelope)?);
    }
    Ok(changes)
}

fn ids(changes: &[SourceChange]) -> BTreeSet<String> {
    changes
        .iter()
        .map(|change| {
            let SourceChange::Insert { element } = change else {
                panic!("snapshot inserts only");
            };
            assert_eq!(element.reference().namespace.as_ref(), SOURCE);
            element.reference().element_id.to_string()
        })
        .collect()
}

async fn seeded() -> MockApi {
    let api = MockApi::start().await;
    api.apply(object("ReplicaSet", Some("apps"), "web", "rs1"));
    let mut owned = pod("apps", "web-1", "p1");
    owned["metadata"]["ownerReferences"] =
        json!([{"apiVersion": "apps/v1", "kind": "ReplicaSet", "name": "web", "uid": "rs1"}]);
    api.apply(owned);
    api.apply(pod("other", "other", "p9"));
    api
}

#[test]
fn metadata_defaults_identity_and_pure_construction() -> Result<()> {
    ExportedPlugin::new(plugin()?)?;
    let factory = KubernetesSnapshotFactory::default();
    let metadata = factory.metadata();
    assert_eq!(
        metadata.implementation.name.as_ref(),
        KUBERNETES_SNAPSHOT_KIND
    );
    assert!(!metadata.source_progress);
    assert!(metadata.independent_state);
    assert!(metadata.pairing.is_none());
    let mut configuration = configuration();
    configuration["connection"] =
        json!({"mode": "kubeconfig", "kubeconfigPath": "/must-not-read-this-file"});
    let parsed = KubernetesBootstrapConfig::from_value(&configuration)?;
    let description = factory.describe(&configuration)?;
    assert_eq!(factory.describe(&configuration)?, description);
    assert_eq!(
        description.identity,
        Some(parsed.selection.element_identity_for(&parsed.connection))
    );
    assert_eq!(description.completion, BootstrapCompletionKind::Quiescent);
    metadata.validate_description(&description)?;
    factory.create(
        &request(configuration)?,
        &BootstrapSession::new(Some(served()?), None),
        None,
    )?;
    let minimal = KubernetesBootstrapConfig::from_value(&self::configuration())?;
    let exposed = minimal.to_value()?;
    definition().validate()?;
    drasi_plugin_sdk::config::ensure_camel_case(&metadata.configuration)?;
    let details = definition().details();
    for (key, field) in details.fields {
        if let Some(default) = field.default {
            assert_eq!(exposed[&key], default, "default for {key}");
        }
    }
    assert!(
        metadata.configuration.fields["connection"]
            .properties
            .as_ref()
            .expect("connection members")
            .fields["kubeconfigContent"]
            .secret
    );
    Ok(())
}

#[test]
fn describe_and_create_refuse_setting_errors_alike() -> Result<()> {
    let factory = KubernetesSnapshotFactory::default();
    for (setting, value) in [
        ("pageSize", json!(0)),
        ("pageSize", json!(10_001)),
        ("maxPages", json!(0)),
        ("maxApiCalls", json!(0)),
        ("maxResponseBytes", json!(0)),
        ("maxElementBytes", json!(0)),
        ("maxDurationMs", json!(86_400_001)),
        ("requestTimeoutMs", json!(0)),
        ("outputCapacity", json!(100_001)),
        ("shutdownTimeoutMs", json!(0)),
        ("pageSize", json!("not-an-integer")),
        ("source", json!(SOURCE)),
        ("stream", json!("not-configurable")),
        ("labels", json!(["Pod"])),
        ("page_size", json!(1)),
        ("kubeconfigPath", json!("/not-a-top-level-setting")),
    ] {
        let mut configuration = configuration();
        configuration[setting] = value;
        let error = factory
            .describe(&configuration)
            .expect_err("invalid setting");
        assert_eq!(
            ConfigurationRefusal::of(&error).and_then(|refusal| refusal.field.as_deref()),
            Some(setting),
            "{error:#}"
        );
        assert!(factory
            .create(
                &request(configuration)?,
                &BootstrapSession::new(Some(served()?), None),
                None
            )
            .is_err());
    }
    for nested in [
        json!({"resources": [{"apiVersion": "v1", "kind": "Pod", "plural": "pods"}]}),
        json!({"resources": [{"apiVersion": "v1", "kind": "Pod"}], "connection": {"unknown": true}}),
    ] {
        assert!(factory.describe(&nested).is_err());
    }
    Ok(())
}

#[test]
fn configuration_round_trip_preserves_optional_connection_and_nested_defaults() -> Result<()> {
    let definition = definition();
    let details = definition.details();
    let schema = definition.published();
    for connection in [
        None,
        Some(json!({})),
        Some(json!({"mode": "default"})),
        Some(json!({"mode": "inCluster"})),
        Some(json!({"server": "https://cluster.example"})),
        Some(json!({"mode": "kubeconfig", "context": "testing"})),
    ] {
        let mut configuration = configuration();
        if let Some(connection) = &connection {
            configuration["connection"] = connection.clone();
        }
        let parsed = KubernetesBootstrapConfig::from_value(&configuration)?;
        let exposed = parsed.to_value()?;
        assert_eq!(configuration.get("connection"), exposed.get("connection"));
        assert!(details.equivalent_with_defaults(&schema, &configuration, &exposed)?);
        assert_eq!(
            KubernetesBootstrapConfig::from_value(&exposed)?.to_value()?,
            exposed
        );
    }
    Ok(())
}

#[test]
fn identity_binds_the_shared_connection_without_secret_values() -> Result<()> {
    let factory = KubernetesSnapshotFactory::default();
    let original = factory.describe(&configuration())?.identity;
    let mut explicit_default = configuration();
    explicit_default["connection"] = json!({"mode": "default"});
    assert_eq!(factory.describe(&explicit_default)?.identity, original);
    let mut different_cluster = configuration();
    different_cluster["connection"] = json!({"server": "https://other.example"});
    assert_ne!(factory.describe(&different_cluster)?.identity, original);
    let mut secret_connection = configuration();
    secret_connection["connection"] =
        json!({"mode": "kubeconfig", "kubeconfigContent": "DO-NOT-INCLUDE"});
    let first = factory.describe(&secret_connection)?.identity;
    secret_connection["connection"]["kubeconfigContent"] = json!("ANOTHER-SECRET");
    assert_eq!(factory.describe(&secret_connection)?.identity, first);
    assert!(!format!("{first:?}").contains("DO-NOT-INCLUDE"));
    Ok(())
}

#[test]
fn selection_is_state_and_snapshot_limits_are_runtime() {
    use FingerprintChange::{Runtime, State};
    drasi_plugin_sdk::testing::assert_bootstrap_changes(
        &KubernetesSnapshotFactory::default(),
        &configuration(),
        &[
            (
                "/resources",
                json!([{"apiVersion": "v1", "kind": "Service"}]),
                State,
            ),
            ("/namespaces", json!(["other"]), State),
            ("/allNamespaces", json!(true), State),
            ("/labelSelector", json!("app=web"), State),
            ("/fieldSelector", json!("metadata.name=web"), State),
            ("/includeOwnerRelations", json!(true), State),
            ("/excludeAnnotations", json!([]), State),
            (
                "/connection",
                json!({"server": "https://cluster.example"}),
                State,
            ),
            ("/pageSize", json!(2), Runtime),
            ("/maxPages", json!(2), Runtime),
            ("/maxApiCalls", json!(2), Runtime),
            ("/maxResponseBytes", json!(2048), Runtime),
            ("/maxElementBytes", json!(2048), Runtime),
            ("/maxDurationMs", json!(2), Runtime),
            ("/requestTimeoutMs", json!(2), Runtime),
            ("/outputCapacity", json!(2), Runtime),
            ("/shutdownTimeoutMs", json!(2), Runtime),
        ],
    );
}

async fn conformance() -> Result<()> {
    let api = seeded().await;
    let factory = KubernetesSnapshotFactory::with_client_provider(Arc::new(api.client("apps")));
    let suite = BootstrapConformance::new(&factory)?;
    suite.declaration(&[configuration(), workloads()])?;
    let mut invalid = configuration();
    invalid["pageSize"] = json!(0);
    suite.refusals(&[(invalid, Some("pageSize"))])?;
    suite.relation_keys(&configuration())?;
    suite.session_requirements(&configuration())?;
    suite
        .snapshot(
            workloads(),
            &[
                SnapshotExpectation {
                    labels: None,
                    records: 3,
                },
                SnapshotExpectation {
                    labels: labels(&["Pod"], &[])?,
                    records: 1,
                },
                SnapshotExpectation {
                    labels: labels(&[], &["OWNS"])?,
                    records: 1,
                },
                SnapshotExpectation {
                    labels: labels(&["ReplicaSet"], &["OWNS"])?,
                    records: 2,
                },
                SnapshotExpectation {
                    labels: labels(&[], &[])?,
                    records: 0,
                },
                SnapshotExpectation {
                    labels: labels(&["Absent"], &["OTHER"])?,
                    records: 0,
                },
            ],
        )
        .await?;
    suite.dropped_stream(workloads(), 3).await
}

#[tokio::test(flavor = "current_thread")]
async fn conformance_current_thread() -> Result<()> {
    conformance().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conformance_multi_thread() -> Result<()> {
    conformance().await
}

#[tokio::test]
async fn pages_selectors_namespace_scopes_and_custom_resources() -> Result<()> {
    let api = MockApi::start().await;
    for index in 0..5 {
        let mut value = pod("apps", &format!("p{index}"), &format!("p{index}"));
        value["metadata"]["labels"] = json!({"app": "web"});
        api.apply(value);
    }
    api.apply(pod("other", "elsewhere", "other"));
    api.apply(object("Node", None, "node-a", "node-uid"));
    api.apply(object("Widget", Some("apps"), "custom", "widget-uid"));
    let mut configuration = configuration();
    configuration["pageSize"] = json!(2);
    configuration["labelSelector"] = json!("app=web");
    configuration["fieldSelector"] = json!("metadata.namespace=apps");
    let changes = collect(&provider(&api, configuration)?).await?;
    assert_eq!(ids(&changes).len(), 5);
    let requests: Vec<_> = api
        .requests()
        .into_iter()
        .filter(|request| request.path == "/api/v1/namespaces/apps/pods")
        .collect();
    assert_eq!(requests.len(), 3);
    assert!(requests.iter().all(|request| {
        request.query.get("limit").map(String::as_str) == Some("2")
            && request.query.get("labelSelector").map(String::as_str) == Some("app=web")
            && request.query.get("fieldSelector").map(String::as_str)
                == Some("metadata.namespace=apps")
    }));
    assert!(requests[2].query.contains_key("continue"));
    for (scope, expected) in [
        (json!({"namespaces": ["other"]}), 1),
        (json!({"allNamespaces": true}), 6),
    ] {
        let mut configuration = self::configuration();
        configuration
            .as_object_mut()
            .expect("object")
            .extend(scope.as_object().expect("scope").clone());
        assert_eq!(
            collect(&provider(&api, configuration)?).await?.len(),
            expected
        );
    }
    let configuration = json!({
        "resources": [
            {"apiVersion": "v1", "kind": "Node"},
            {"apiVersion": "example.com/v1", "kind": "Widget"}
        ]
    });
    assert_eq!(
        ids(&collect(&provider(&api, configuration)?).await?),
        BTreeSet::from(["node:node-uid".into(), "widget:widget-uid".into()])
    );
    assert_eq!(api.watch_count(), 0);
    Ok(())
}

#[tokio::test]
async fn labels_prevent_even_discovery_of_unread_kinds() -> Result<()> {
    let api = seeded().await;
    api.fail(Operation::Discovery, "apps/v1", 403, None);
    let snapshot = KubernetesSnapshot::with_client_provider(
        KubernetesBootstrapConfig::from_value(&workloads())?,
        served()?,
        labels(&["Pod"], &[])?,
        Arc::new(api.client("apps")),
    )?;
    assert_eq!(
        ids(&collect(&snapshot).await?),
        BTreeSet::from(["pod:p1".into()])
    );
    assert!(!api
        .requests()
        .iter()
        .any(|request| request.path == "/apis/apps/v1"));
    Ok(())
}

#[tokio::test]
async fn partial_lists_and_size_or_budget_failures_never_complete() -> Result<()> {
    for (setting, value, expected) in [
        ("maxPages", json!(1), "maxPages"),
        ("maxApiCalls", json!(1), "maxApiCalls"),
        ("maxResponseBytes", json!(32), "maxResponseBytes"),
        ("maxElementBytes", json!(32), "maxElementBytes"),
    ] {
        let api = seeded().await;
        api.apply(pod("apps", "second", "p2"));
        let mut configuration = configuration();
        configuration["pageSize"] = json!(1);
        configuration[setting] = value;
        let snapshot = provider(&api, configuration)?;
        let error = collect(&snapshot).await.expect_err("bounded read fails");
        assert!(format!("{error:#}").contains(expected), "{error:#}");
        snapshot.stop().await?;
    }
    for operation in [Operation::Discovery, Operation::List, Operation::Continue] {
        let api = seeded().await;
        api.apply(pod("apps", "second", "p2"));
        api.fail(
            operation,
            if operation == Operation::Discovery {
                "v1"
            } else {
                "pods"
            },
            410,
            None,
        );
        let mut configuration = configuration();
        configuration["pageSize"] = json!(1);
        let error = collect(&provider(&api, configuration)?)
            .await
            .expect_err("API failure");
        assert!(format!("{error:#}").contains("410"), "{error:#}");
    }
    let api = MockApi::start().await;
    let mut large = pod("apps", "large", "large-uid");
    large["metadata"]["annotations"] = json!({"large": "x".repeat(4096)});
    api.apply(large);
    let mut bounded = configuration();
    bounded["maxResponseBytes"] = json!(2048);
    let error = collect(&provider(&api, bounded)?)
        .await
        .expect_err("oversized list body");
    let message = format!("{error:#}");
    assert!(
        message.contains("list v1 Pod in namespace apps"),
        "{message}"
    );
    assert!(message.contains("maxResponseBytes"), "{message}");

    let api = MockApi::start().await;
    let mut invalid = pod("apps", "bad", "uid");
    invalid["metadata"]
        .as_object_mut()
        .expect("metadata")
        .remove("uid");
    api.apply(invalid);
    let error = collect(&provider(&api, configuration())?)
        .await
        .expect_err("invalid object");
    assert!(format!("{error:#}").contains("metadata.uid"));
    Ok(())
}

#[tokio::test]
async fn api_failure_taxonomy_survives_the_snapshot_stream() -> Result<()> {
    for (code, expected) in [
        (401, FailureKind::Authentication),
        (403, FailureKind::Authentication),
        (400, FailureKind::Configuration),
        (422, FailureKind::Configuration),
        (404, FailureKind::Unsupported),
        (410, FailureKind::Transient),
        (429, FailureKind::Transient),
        (500, FailureKind::Transient),
    ] {
        let api = seeded().await;
        api.fail(Operation::List, "pods", code, None);
        let error = collect(&provider(&api, configuration())?)
            .await
            .expect_err("API failure");
        assert_eq!(failure_kind(&error), Some(expected), "{error:#}");
        assert!(
            format!("{error:#}").contains(&code.to_string()),
            "HTTP {code}: {error:#}"
        );
    }
    Ok(())
}
#[tokio::test]
async fn whole_snapshot_and_call_deadlines_fail_and_stop_remains_idempotent() -> Result<()> {
    for (setting, expected) in [
        ("maxDurationMs", "maxDurationMs"),
        ("requestTimeoutMs", "requestTimeoutMs"),
    ] {
        let api = seeded().await;
        api.hold_lists();
        let mut configuration = configuration();
        configuration[setting] = json!(20);
        let snapshot = provider(&api, configuration)?;
        let error = collect(&snapshot).await.expect_err("held list times out");
        assert!(format!("{error:#}").contains(expected), "{error:#}");
        snapshot.stop().await?;
        api.release_lists();
    }
    Ok(())
}

#[tokio::test]
async fn stop_cancels_pending_reads_and_stale_streams_never_affect_a_later_run() -> Result<()> {
    let api = seeded().await;
    let snapshot = provider(&api, configuration())?;
    api.hold_lists();
    let mut stale = snapshot.snapshot().await?.changes;
    api.wait_for_lists(1).await;
    assert!(snapshot.snapshot().await.is_err());
    snapshot.stop().await?;
    api.release_lists();
    let mut current = snapshot.snapshot().await?.changes;
    assert!(stale.next().await.expect("stopped stream errors").is_err());
    drop(stale);
    assert!(current.next().await.transpose()?.is_some());
    assert!(current.next().await.is_none());
    snapshot.stop().await?;
    snapshot.stop().await?;
    Ok(())
}

#[tokio::test]
async fn total_deadline_includes_backpressure() -> Result<()> {
    let api = seeded().await;
    api.apply(pod("apps", "second", "p2"));
    api.apply(pod("apps", "third", "p3"));
    let mut configuration = configuration();
    configuration["outputCapacity"] = json!(1);
    configuration["maxDurationMs"] = json!(30);
    let snapshot = provider(&api, configuration)?;
    let stream = snapshot.snapshot().await?.changes;
    api.wait_for_lists(1).await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    let error = stream
        .try_collect::<Vec<_>>()
        .await
        .expect_err("backpressure deadline");
    assert!(format!("{error:#}").contains("maxDurationMs"));
    snapshot.stop().await?;
    Ok(())
}
