// Copyright 2026 The Drasi Authors.
// SPDX-License-Identifier: Apache-2.0

//! An in-process fake Kubernetes API server for plugin tests (feature
//! `test-support`).
//!
//! It serves discovery for a fixed set of resource types, paged lists with
//! label selectors, and watches that replay the event log after the requested
//! `resourceVersion`, so a component's list-then-watch sees no gap. Tests
//! mutate objects, inject per-operation HTTP failures, push watch `ERROR`
//! events, close or compact watches (forcing a `410 Gone` relist) and inspect
//! the requests received.

// This feature-gated fixture is called only by tests, where invalid fixtures
// and failed local setup should fail the test immediately.
#![allow(clippy::expect_used, clippy::panic)]

use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use drasi_plugin_sdk::contracts::sync::MutexExt;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::{mpsc, watch};

/// A resource type the fake API serves.
struct ResourceType {
    group_version: &'static str,
    plural: &'static str,
    kind: &'static str,
    namespaced: bool,
}

const RESOURCES: [ResourceType; 8] = [
    ResourceType {
        group_version: "v1",
        plural: "pods",
        kind: "Pod",
        namespaced: true,
    },
    ResourceType {
        group_version: "v1",
        plural: "configmaps",
        kind: "ConfigMap",
        namespaced: true,
    },
    ResourceType {
        group_version: "v1",
        plural: "services",
        kind: "Service",
        namespaced: true,
    },
    ResourceType {
        group_version: "v1",
        plural: "nodes",
        kind: "Node",
        namespaced: false,
    },
    ResourceType {
        group_version: "v1",
        plural: "namespaces",
        kind: "Namespace",
        namespaced: false,
    },
    ResourceType {
        group_version: "apps/v1",
        plural: "deployments",
        kind: "Deployment",
        namespaced: true,
    },
    ResourceType {
        group_version: "apps/v1",
        plural: "replicasets",
        kind: "ReplicaSet",
        namespaced: true,
    },
    ResourceType {
        group_version: "example.com/v1",
        plural: "widgets",
        kind: "Widget",
        namespaced: true,
    },
];

fn resource_by_kind(kind: &str) -> &'static ResourceType {
    RESOURCES
        .iter()
        .find(|resource| resource.kind == kind)
        .unwrap_or_else(|| panic!("the fake API does not serve kind {kind}"))
}

/// The operation a fault applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Operation {
    /// Discovery of a group version (`fail` takes the group version, `v1` or
    /// `apps/v1`, instead of a plural).
    Discovery,
    List,
    /// A list request that carries a continue token (a later page).
    Continue,
    Watch,
}

/// One request the fake API received.
#[derive(Debug, Clone)]
pub struct Recorded {
    pub path: String,
    pub query: HashMap<String, String>,
}

impl Recorded {
    pub fn is_watch(&self) -> bool {
        self.query
            .get("watch")
            .is_some_and(|value| value == "true" || value == "1")
    }
}

struct Fault {
    code: u16,
    remaining: Option<usize>,
}

struct Event {
    version: u64,
    plural: &'static str,
    namespace: Option<String>,
    labels: BTreeMap<String, String>,
    line: String,
}

struct Watcher {
    plural: &'static str,
    namespace: Option<String>,
    selector: Option<String>,
    sender: mpsc::UnboundedSender<String>,
}

#[derive(Default)]
struct Inner {
    version: u64,
    compacted: u64,
    objects: BTreeMap<(&'static str, String, String), Value>,
    log: Vec<Event>,
    watchers: Vec<Watcher>,
    faults: BTreeMap<(Operation, String), Fault>,
    requests: Vec<Recorded>,
}

struct Shared {
    inner: Mutex<Inner>,
    watches: watch::Sender<usize>,
    lists: watch::Sender<usize>,
    lists_open: watch::Sender<bool>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock_recover()
    }
}

/// A running fake API server; it stops when dropped.
pub struct MockApi {
    address: SocketAddr,
    shared: Arc<Shared>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for MockApi {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl MockApi {
    pub async fn start() -> Self {
        let shared = Arc::new(Shared {
            inner: Mutex::new(Inner::default()),
            watches: watch::channel(0).0,
            lists: watch::channel(0).0,
            lists_open: watch::channel(true).0,
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind fake Kubernetes API");
        let address = listener.local_addr().expect("fake API address");
        let router = Router::new().fallback(handle).with_state(shared.clone());
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Self {
            address,
            shared,
            task,
        }
    }

    /// The base URL, for building other clients.
    pub fn url(&self) -> String {
        format!("http://{}", self.address)
    }

    /// A client whose default namespace is `namespace`, as a Pod's would be.
    pub fn client(&self, namespace: &str) -> kube::Client {
        let mut config = kube::Config::new(self.url().parse().expect("fake API URL"));
        config.default_namespace = namespace.to_owned();
        kube::Client::try_from(config).expect("fake API client")
    }

    /// Creates or replaces an object (by kind, namespace and name), assigning
    /// the next resourceVersion, and notifies matching watches (`ADDED` or
    /// `MODIFIED`). Returns the stored object.
    pub fn apply(&self, mut object: Value) -> Value {
        let resource = resource_by_kind(object["kind"].as_str().expect("object kind"));
        let mut inner = self.shared.lock();
        inner.version += 1;
        let version = inner.version;
        object["metadata"]["resourceVersion"] = json!(version.to_string());
        let key = object_key(resource, &object);
        let kind = if inner.objects.contains_key(&key) {
            "MODIFIED"
        } else {
            "ADDED"
        };
        inner.objects.insert(key, object.clone());
        publish(&mut inner, resource, kind, &object, version);
        object
    }

    /// Deletes an object, notifying matching watches with `DELETED`.
    pub fn delete(&self, kind: &str, namespace: Option<&str>, name: &str) -> Option<Value> {
        let resource = resource_by_kind(kind);
        let mut inner = self.shared.lock();
        let key = (
            resource.plural,
            namespace.unwrap_or_default().to_owned(),
            name.to_owned(),
        );
        let mut object = inner.objects.remove(&key)?;
        inner.version += 1;
        let version = inner.version;
        object["metadata"]["resourceVersion"] = json!(version.to_string());
        publish(&mut inner, resource, "DELETED", &object, version);
        Some(object)
    }

    /// Changes objects without notifying watches or logging events, as if
    /// the changes happened while nobody watched and history was compacted.
    pub fn mutate_silently(&self, objects: Vec<Value>, deleted: &[(&str, Option<&str>, &str)]) {
        let mut inner = self.shared.lock();
        for mut object in objects {
            let resource = resource_by_kind(object["kind"].as_str().expect("object kind"));
            inner.version += 1;
            object["metadata"]["resourceVersion"] = json!(inner.version.to_string());
            inner.objects.insert(object_key(resource, &object), object);
        }
        for (kind, namespace, name) in deleted {
            let resource = resource_by_kind(kind);
            inner.objects.remove(&(
                resource.plural,
                namespace.unwrap_or_default().to_owned(),
                (*name).to_owned(),
            ));
        }
        inner.version += 1;
        inner.compacted = inner.version;
    }

    /// Advances the resourceVersion and discards the event history, as etcd
    /// compaction does: a watch resuming from any version seen so far
    /// receives `410 Gone` and must relist.
    pub fn compact(&self) {
        let mut inner = self.shared.lock();
        inner.version += 1;
        inner.compacted = inner.version;
    }

    /// Fails the next `times` requests (every request with `None`) of
    /// `operation` on `target` (a plural, or a group version for discovery)
    /// with `code`.
    pub fn fail(&self, operation: Operation, target: &str, code: u16, times: Option<usize>) {
        self.shared.lock().faults.insert(
            (operation, target.to_owned()),
            Fault {
                code,
                remaining: times,
            },
        );
    }

    pub fn clear_faults(&self) {
        self.shared.lock().faults.clear();
    }

    /// Holds every list request until [`Self::release_lists`].
    pub fn hold_lists(&self) {
        self.shared.lists_open.send_replace(false);
    }

    pub fn release_lists(&self) {
        self.shared.lists_open.send_replace(true);
    }

    /// Sends a watch `ERROR` event with `code` on every open watch.
    pub fn send_watch_error(&self, code: u16) {
        let line = format!(
            "{}\n",
            json!({"type": "ERROR", "object": status(code, "injected watch error")})
        );
        let mut inner = self.shared.lock();
        inner
            .watchers
            .retain(|watcher| watcher.sender.send(line.clone()).is_ok());
    }

    /// Ends every open watch stream, as the API server does at its timeout.
    pub fn close_watches(&self) {
        self.shared.lock().watchers.clear();
    }

    /// Successful watch requests so far.
    pub fn watch_count(&self) -> usize {
        *self.shared.watches.borrow()
    }

    /// Waits until at least `count` watches were established.
    pub async fn wait_for_watches(&self, count: usize) {
        let mut watches = self.shared.watches.subscribe();
        tokio::time::timeout(Duration::from_secs(10), watches.wait_for(|n| *n >= count))
            .await
            .unwrap_or_else(|_| panic!("expected {count} Kubernetes watches"))
            .expect("fake API alive");
    }

    /// Waits until at least `count` list requests arrived.
    pub async fn wait_for_lists(&self, count: usize) {
        let mut lists = self.shared.lists.subscribe();
        tokio::time::timeout(Duration::from_secs(10), lists.wait_for(|n| *n >= count))
            .await
            .unwrap_or_else(|_| panic!("expected {count} Kubernetes list requests"))
            .expect("fake API alive");
    }

    /// Open watch streams whose client has not gone away.
    pub fn open_watches(&self) -> usize {
        let mut inner = self.shared.lock();
        inner.watchers.retain(|watcher| !watcher.sender.is_closed());
        inner.watchers.len()
    }

    /// Waits until every watch stream was closed by its client.
    pub async fn wait_for_closed_watches(&self) {
        let senders: Vec<_> = self
            .shared
            .lock()
            .watchers
            .iter()
            .map(|watcher| watcher.sender.clone())
            .collect();
        tokio::time::timeout(Duration::from_secs(10), async {
            for sender in senders {
                sender.closed().await;
            }
        })
        .await
        .expect("every watch stream must be closed");
    }

    pub fn requests(&self) -> Vec<Recorded> {
        self.shared.lock().requests.clone()
    }

    /// Paths of list (non-watch) requests for object collections.
    pub fn list_paths(&self) -> Vec<String> {
        self.requests()
            .into_iter()
            .filter(|request| !request.is_watch() && collection(&request.path).is_some())
            .map(|request| request.path)
            .collect()
    }
}

/// A minimal object of `kind` (served by the fake API).
pub fn object(kind: &str, namespace: Option<&str>, name: &str, uid: &str) -> Value {
    let resource = resource_by_kind(kind);
    let mut metadata = json!({"name": name, "uid": uid, "labels": {}});
    if let Some(namespace) = namespace {
        metadata["namespace"] = json!(namespace);
    }
    json!({
        "apiVersion": resource.group_version,
        "kind": kind,
        "metadata": metadata,
        "spec": {},
        "status": {},
    })
}

/// A running Pod with one container.
pub fn pod(namespace: &str, name: &str, uid: &str) -> Value {
    let mut pod = object("Pod", Some(namespace), name, uid);
    pod["spec"] =
        json!({"nodeName": "node-a", "containers": [{"name": "app", "image": "nginx:1.27"}]});
    pod["status"] = json!({"phase": "Running"});
    pod
}

/// A Kubernetes `Status` failure body.
pub fn status(code: u16, message: &str) -> Value {
    json!({
        "apiVersion": "v1",
        "kind": "Status",
        "status": "Failure",
        "message": message,
        "reason": StatusCode::from_u16(code).ok().and_then(|code| code.canonical_reason()).unwrap_or("Failure"),
        "code": code,
    })
}

fn object_key(resource: &ResourceType, object: &Value) -> (&'static str, String, String) {
    let namespace = if resource.namespaced {
        object["metadata"]["namespace"]
            .as_str()
            .expect("namespaced object needs metadata.namespace")
            .to_owned()
    } else {
        String::new()
    };
    let name = object["metadata"]["name"]
        .as_str()
        .expect("object needs metadata.name")
        .to_owned();
    (resource.plural, namespace, name)
}

fn labels_of(object: &Value) -> BTreeMap<String, String> {
    serde_json::from_value(object["metadata"]["labels"].clone()).unwrap_or_default()
}

/// Equality (`k=v`, `k==v`) and inequality (`k!=v`) requirements only.
fn selects(selector: Option<&str>, labels: &BTreeMap<String, String>) -> bool {
    selector.is_none_or(|selector| {
        selector
            .split(',')
            .filter(|requirement| !requirement.trim().is_empty())
            .all(|requirement| {
                if let Some((key, value)) = requirement.split_once("!=") {
                    labels.get(key.trim()).map(String::as_str) != Some(value.trim())
                } else if let Some((key, value)) = requirement
                    .split_once("==")
                    .or_else(|| requirement.split_once('='))
                {
                    labels.get(key.trim()).map(String::as_str) == Some(value.trim())
                } else {
                    labels.contains_key(requirement.trim())
                }
            })
    })
}

fn publish(inner: &mut Inner, resource: &ResourceType, kind: &str, object: &Value, version: u64) {
    let namespace = resource.namespaced.then(|| {
        object["metadata"]["namespace"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    });
    let event = Event {
        version,
        plural: resource.plural,
        namespace,
        labels: labels_of(object),
        line: format!("{}\n", json!({"type": kind, "object": object})),
    };
    inner.watchers.retain(|watcher| {
        if !matches(
            watcher.plural,
            watcher.namespace.as_deref(),
            watcher.selector.as_deref(),
            &event,
        ) {
            return !watcher.sender.is_closed();
        }
        watcher.sender.send(event.line.clone()).is_ok()
    });
    inner.log.push(event);
}

fn matches(plural: &str, namespace: Option<&str>, selector: Option<&str>, event: &Event) -> bool {
    event.plural == plural
        && namespace.is_none_or(|namespace| event.namespace.as_deref() == Some(namespace))
        && selects(selector, &event.labels)
}

/// `(group version, namespace, plural)` of an object collection path.
fn collection(path: &str) -> Option<(String, Option<String>, String)> {
    let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
    let (group_version, rest) = match segments.as_slice() {
        ["api", version, rest @ ..] => ((*version).to_owned(), rest),
        ["apis", group, version, rest @ ..] => (format!("{group}/{version}"), rest),
        _ => return None,
    };
    match rest {
        [plural] => Some((group_version, None, (*plural).to_owned())),
        ["namespaces", namespace, plural] => Some((
            group_version,
            Some((*namespace).to_owned()),
            (*plural).to_owned(),
        )),
        _ => None,
    }
}

fn discovery_path(path: &str) -> Option<String> {
    let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
    match segments.as_slice() {
        ["api", version] => Some((*version).to_owned()),
        ["apis", group, version] => Some(format!("{group}/{version}")),
        _ => None,
    }
}

fn take_fault(inner: &mut Inner, operation: Operation, target: &str) -> Option<u16> {
    let key = (operation, target.to_owned());
    let fault = inner.faults.get_mut(&key)?;
    let code = fault.code;
    match &mut fault.remaining {
        Some(0) => {
            inner.faults.remove(&key);
            return None;
        }
        Some(remaining) => {
            *remaining -= 1;
            if *remaining == 0 {
                inner.faults.remove(&key);
            }
        }
        None => {}
    }
    Some(code)
}

fn failure(code: u16) -> Response {
    let status = StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, axum::Json(self::status(code, "injected failure"))).into_response()
}

async fn handle(
    State(shared): State<Arc<Shared>>,
    Query(query): Query<HashMap<String, String>>,
    uri: Uri,
) -> Response {
    let path = uri.path().to_owned();
    let recorded = Recorded {
        path: path.clone(),
        query: query.clone(),
    };
    let watch = recorded.is_watch();
    shared.lock().requests.push(recorded);

    if let Some(group_version) = discovery_path(&path) {
        if let Some(code) = take_fault(&mut shared.lock(), Operation::Discovery, &group_version) {
            return failure(code);
        }
        let resources: Vec<Value> = RESOURCES
            .iter()
            .filter(|resource| resource.group_version == group_version)
            .map(|resource| {
                json!({
                    "name": resource.plural,
                    "singularName": resource.kind.to_lowercase(),
                    "namespaced": resource.namespaced,
                    "kind": resource.kind,
                    "verbs": ["get", "list", "watch"],
                })
            })
            .collect();
        if resources.is_empty() {
            return failure(404);
        }
        return axum::Json(json!({
            "kind": "APIResourceList",
            "apiVersion": "v1",
            "groupVersion": group_version,
            "resources": resources,
        }))
        .into_response();
    }

    let Some((group_version, namespace, plural)) = collection(&path) else {
        return failure(404);
    };
    let Some(resource) = RESOURCES
        .iter()
        .find(|resource| resource.group_version == group_version && resource.plural == plural)
    else {
        return failure(404);
    };
    let selector = query.get("labelSelector").cloned();
    if watch {
        watch_response(&shared, resource, namespace, selector, &query)
    } else {
        list_response(&shared, resource, namespace, selector, &query).await
    }
}

fn watch_response(
    shared: &Shared,
    resource: &'static ResourceType,
    namespace: Option<String>,
    selector: Option<String>,
    query: &HashMap<String, String>,
) -> Response {
    let mut inner = shared.lock();
    if let Some(code) = take_fault(&mut inner, Operation::Watch, resource.plural) {
        drop(inner);
        shared.watches.send_modify(|count| *count += 1);
        return failure(code);
    }
    let (sender, receiver) = mpsc::unbounded_channel();
    let from: u64 = query
        .get("resourceVersion")
        .and_then(|version| version.parse().ok())
        .unwrap_or(inner.version);
    if from < inner.compacted {
        let line = format!(
            "{}\n",
            json!({"type": "ERROR", "object": status(410, "too old resource version")})
        );
        let _ = sender.send(line);
    } else {
        for event in inner.log.iter().filter(|event| {
            event.version > from
                && matches(
                    resource.plural,
                    namespace.as_deref(),
                    selector.as_deref(),
                    event,
                )
        }) {
            let _ = sender.send(event.line.clone());
        }
        inner.watchers.push(Watcher {
            plural: resource.plural,
            namespace,
            selector,
            sender,
        });
    }
    drop(inner);
    shared.watches.send_modify(|count| *count += 1);
    let stream = futures::stream::unfold(receiver, |mut receiver| async move {
        receiver
            .recv()
            .await
            .map(|line| (Ok::<_, Infallible>(line), receiver))
    });
    (
        [("content-type", "application/json")],
        Body::from_stream(stream),
    )
        .into_response()
}

async fn list_response(
    shared: &Shared,
    resource: &'static ResourceType,
    namespace: Option<String>,
    selector: Option<String>,
    query: &HashMap<String, String>,
) -> Response {
    shared.lists.send_modify(|count| *count += 1);
    let mut open = shared.lists_open.subscribe();
    let _ = open.wait_for(|open| *open).await;
    let inner = &mut shared.lock();
    if query.contains_key("continue") {
        if let Some(code) = take_fault(inner, Operation::Continue, resource.plural) {
            return failure(code);
        }
    }
    if let Some(code) = take_fault(inner, Operation::List, resource.plural) {
        return failure(code);
    }
    let items: Vec<Value> = inner
        .objects
        .iter()
        .filter(|((plural, object_namespace, _), object)| {
            *plural == resource.plural
                && namespace
                    .as_deref()
                    .is_none_or(|namespace| namespace == object_namespace)
                && selects(selector.as_deref(), &labels_of(object))
        })
        .map(|(_, object)| object.clone())
        .collect();
    let start: usize = query
        .get("continue")
        .and_then(|token| token.parse().ok())
        .unwrap_or(0);
    let limit: usize = query
        .get("limit")
        .and_then(|limit| limit.parse().ok())
        .filter(|limit| *limit > 0)
        .unwrap_or(usize::MAX);
    let end = start.saturating_add(limit).min(items.len());
    let mut metadata = json!({"resourceVersion": inner.version.to_string()});
    if end < items.len() {
        metadata["continue"] = json!(end.to_string());
    }
    axum::Json(json!({
        "apiVersion": resource.group_version,
        "kind": format!("{}List", resource.kind),
        "metadata": metadata,
        "items": items.get(start..end).unwrap_or_default(),
    }))
    .into_response()
}
