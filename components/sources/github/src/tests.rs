// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Tests of the GitHub source against a fake GitHub: its declaration and
//! the conformance suite, its listener and deliveries
//! ([`deliveries`]), the connected graph and what keeps it current
//! ([`graph`]), and its pairing with subscribers' bootstrap providers
//! ([`pairing`]).

mod deliveries;
mod graph;
mod pairing;

use crate::*;
use anyhow::Result;
use async_trait::async_trait;
use bytes::Bytes;
use drasi_github_common::testing::{self, FakeGitHub, User};
use drasi_plugin_sdk::contracts::{
    BootstrapState, Capability, ChangeEnvelope, FailureKind, SourceProgressKey,
    SourceProgressProvider, SourceProgressSnapshot, SourceProgressUpdates, SourceProgressView,
    SourceTransactionCodec,
};
use drasi_plugin_sdk::lifecycle::{PauseContext, StartContext, StopMode};
use drasi_plugin_sdk::testing::{
    contexts, create_request, network::free_port, Offer, OptionalService, SourceConformance,
    SourceProbe, TestHost,
};
use drasi_plugin_sdk::types::{
    interface::{SourceCheckpoint, StorageDurability},
    models::SourceChange,
};
use drasi_plugin_sdk::{wire::Scope, PluginComponent, PluginSource};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::watch, time::timeout};
use uuid::Uuid;

pub(super) const GRAPH: &str = "github-tests";
pub(super) const SOURCE_ID: &str = "70e337a1-4f44-5f7b-b47e-7452e3c9c2ed";
pub(super) const FIRST: &str = "7a54c1ad-7f0d-59ba-a837-06ff6f0edf87";
pub(super) const SECOND: &str = "5d09205b-7a42-5d47-945b-8b3a29daf0bc";
pub(super) const SECRET: &str = "It's a Secret to Everybody";
pub(super) const REPO: &str = "acme/widgets";
const WAIT: Duration = Duration::from_secs(10);

/// An HTTP client with the crypto provider the plugin's clients use.
pub(super) fn test_client() -> reqwest::Client {
    drasi_http_common::client::builder()
        .expect("client builder")
        .build()
        .expect("client")
}

pub(super) fn id(value: &str) -> ComponentId {
    ComponentId::try_new(value).expect("fixture id")
}

pub(super) fn octocat() -> User {
    User::new(1, "octocat")
}

/// A progress owner's view, set by the test as the graph would set it.
pub(super) struct View {
    id: ComponentId,
    state: watch::Sender<Arc<SourceProgressSnapshot>>,
}

impl SourceProgressProvider for View {
    fn graph_id(&self) -> &str {
        GRAPH
    }
    fn component_id(&self) -> &ComponentId {
        &self.id
    }
    fn snapshot(&self) -> Result<Arc<SourceProgressSnapshot>> {
        Ok(self.state.borrow().clone())
    }
    fn subscribe(&self) -> Result<Box<dyn SourceProgressUpdates>> {
        Ok(Box::new(self.state.subscribe()))
    }
}

impl View {
    /// A ready view of `owner`, holding nothing yet.
    pub(super) fn new(owner: &str) -> (Arc<Self>, SourceProgressView) {
        let view = Arc::new(Self {
            id: id(owner),
            state: watch::channel(Arc::new(ready())).0,
        });
        (view.clone(), SourceProgressView::new(view))
    }

    /// Changes the view as the graph would.
    pub(super) fn set(&self, change: impl FnOnce(&mut SourceProgressSnapshot)) {
        let mut snapshot = (**self.state.borrow()).clone();
        change(&mut snapshot);
        self.state.send_replace(Arc::new(snapshot));
    }

    /// Every subscriber saved `(epoch, sequence)`.
    pub(super) fn confirm(&self, epoch: Uuid, sequence: u64) {
        self.set(|snapshot| {
            snapshot.bootstrap_complete = true;
            snapshot
                .checkpoints
                .insert(key(), checkpoint(epoch, sequence));
        });
    }
}

pub(super) fn ready() -> SourceProgressSnapshot {
    SourceProgressSnapshot {
        ready: true,
        admitting: true,
        recovered: true,
        persistent: true,
        ..Default::default()
    }
}

pub(super) fn key() -> SourceProgressKey {
    SourceProgressKey::Source(id(SOURCE_ID))
}

pub(super) fn checkpoint(epoch: Uuid, sequence: u64) -> SourceCheckpoint {
    SourceCheckpoint::new(
        sequence,
        Some(crate::store::position(epoch, sequence).expect("position")),
    )
}

/// A subscriber's bootstrap state, kept in memory.
#[derive(Default)]
pub(super) struct State(Mutex<Option<Bytes>>);

#[async_trait]
impl BootstrapState for State {
    fn durability(&self) -> StorageDurability {
        StorageDurability::LOCAL_PROCESS_RESTART
    }
    async fn read(&self) -> Result<Option<Bytes>> {
        Ok(self.0.lock().expect("state").clone())
    }
    async fn write(&self, state: Bytes) -> Result<()> {
        *self.0.lock().expect("state") = Some(state);
        Ok(())
    }
}

/// A source configuration against `fake`, with a journal in `dir`.
pub(super) fn configuration(dir: &Path, fake: &FakeGitHub, port: u16, extra: Value) -> Value {
    let mut configuration = json!({
        "stream": "github/out",
        "path": dir.join("github.redb"),
        "repositories": [REPO],
        "apiUrl": fake.api_url(),
        "webhookSecret": SECRET,
        "token": testing::TOKEN,
        "port": port,
        "readOnStart": false,
        "requestTimeoutMs": 5000,
    });
    if let (Some(configuration), Value::Object(extra)) = (configuration.as_object_mut(), extra) {
        configuration.extend(extra);
    }
    configuration
}

pub(super) fn request(configuration: Value) -> CreateRequest {
    let mut request = create_request(&GitHubSourceFactory, &id(SOURCE_ID), configuration);
    request.scope = Some(Scope {
        instance_id: "instance".into(),
        graph_id: GRAPH.into(),
        generation: 1,
    });
    request
}

pub(super) fn new_source(configuration: &Value, view: SourceProgressView) -> GitHubSource {
    GitHubSource::new(
        describe(id(SOURCE_ID)).expect("descriptor"),
        GitHubSourceConfig::from_value(configuration).expect("configuration"),
        view,
        None,
        drasi_plugin_sdk::ControlSender::default(),
        Arc::default(),
        None,
    )
    .expect("source")
}

/// One change, summarized: `insert`, `replace` or `delete`, the element's
/// ID and labels, and its properties (none for a delete).
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Change {
    pub(super) kind: &'static str,
    pub(super) id: String,
    pub(super) labels: Vec<String>,
    pub(super) properties: BTreeMap<String, Value>,
    /// A written relation's start node.
    pub(super) from: Option<String>,
    /// A written relation's end node.
    pub(super) to: Option<String>,
}

impl Change {
    pub(super) fn of(change: SourceChange) -> Self {
        let (kind, element) = match change {
            SourceChange::Insert { element } => ("insert", element),
            SourceChange::Replace { element } => ("replace", element),
            SourceChange::Delete { metadata } => {
                return Self {
                    kind: "delete",
                    id: metadata.reference.element_id.to_string(),
                    labels: metadata.labels.iter().map(ToString::to_string).collect(),
                    properties: BTreeMap::new(),
                    from: None,
                    to: None,
                }
            }
            other => panic!("unexpected change {other:?}"),
        };
        let (from, to) = match &element {
            drasi_plugin_sdk::types::models::Element::Relation {
                in_node, out_node, ..
            } => (
                Some(in_node.element_id.to_string()),
                Some(out_node.element_id.to_string()),
            ),
            _ => (None, None),
        };
        let metadata = element.metadata();
        Self {
            from,
            to,
            kind,
            id: metadata.reference.element_id.to_string(),
            labels: metadata.labels.iter().map(ToString::to_string).collect(),
            properties: element
                .properties()
                .map_iter(|name, value| (name.to_string(), Value::from(value)))
                .collect(),
        }
    }

    pub(super) fn property(&self, name: &str) -> &Value {
        self.properties.get(name).unwrap_or(&Value::Null)
    }
}

/// The journal sequence of an output envelope.
pub(super) fn sequence(envelope: &ChangeEnvelope) -> u64 {
    let transaction = SourceTransactionCodec::decode(envelope, crate::store::transaction_limits())
        .expect("a source transaction");
    crate::store::position_of(transaction.position())
        .expect("a journal position")
        .1
}

pub(super) fn changes(envelope: &ChangeEnvelope) -> Vec<Change> {
    drasi_plugin_sdk::contracts::GraphChangeCodec::decode_changes(envelope)
        .expect("graph changes")
        .into_iter()
        .map(Change::of)
        .collect()
}

/// A running source and what it has sent.
pub(super) struct Running {
    pub(super) source: GitHubSource,
    pub(super) port: Arc<View>,
    pub(super) url: String,
    pub(super) sent: Vec<(u64, Vec<Change>)>,
    client: reqwest::Client,
}

impl Running {
    /// Creates and starts a source on its own port view.
    pub(super) async fn start(configuration: &Value) -> Self {
        let (port, view) = View::new(SOURCE_ID);
        Self::run(new_source(configuration, view), port).await
    }

    pub(super) async fn run(source: GitHubSource, port: Arc<View>) -> Self {
        Self::run_from(source, port, contexts::start()).await
    }

    /// Initializes and starts `source` with the Host's `start` context.
    pub(super) async fn run_from(
        mut source: GitHubSource,
        port: Arc<View>,
        mut start: StartContext,
    ) -> Self {
        source
            .initialize(&contexts::initialize())
            .await
            .expect("initialize");
        source.start(&mut start).await.expect("start");
        let address = source.bound_address().expect("listening");
        Self {
            url: format!("http://{address}/webhook"),
            source,
            port,
            sent: Vec::new(),
            client: test_client(),
        }
    }

    /// Posts a signed delivery and returns the answer's status.
    pub(super) async fn deliver(&self, event: &str, delivery: &str, payload: &Value) -> u16 {
        let (headers, body) = testing::signed_delivery(SECRET, event, delivery, payload);
        self.post(&headers, body).await.0
    }

    /// Posts a request; returns its status and `Retry-After`.
    pub(super) async fn post(
        &self,
        headers: &[(String, String)],
        body: Vec<u8>,
    ) -> (u16, Option<String>) {
        let mut request = self.client.post(&self.url).body(body);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        let response = request.send().await.expect("delivery");
        let retry = response
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        (response.status().as_u16(), retry)
    }

    /// Receives the source's output until `done` holds for the changes sent
    /// so far, and returns them.
    pub(super) async fn until(&mut self, done: impl Fn(&[Change]) -> bool) -> Vec<Change> {
        let waited = timeout(WAIT, async {
            loop {
                let all: Vec<Change> = self.sent.iter().flat_map(|(_, c)| c.clone()).collect();
                if done(&all) {
                    return all;
                }
                let output = self
                    .source
                    .next()
                    .await
                    .expect("output")
                    .expect("not exhausted");
                self.sent
                    .push((sequence(&output.envelope), changes(&output.envelope)));
            }
        })
        .await;
        match waited {
            Ok(all) => all,
            Err(_) => panic!("timed out; sent {:#?}", self.summary()),
        }
    }

    fn summary(&self) -> Vec<(u64, Vec<String>)> {
        self.sent
            .iter()
            .map(|(sequence, changes)| {
                let changes = changes
                    .iter()
                    .map(|change| format!("{} {} {:?}", change.kind, change.id, change.labels))
                    .collect();
                (*sequence, changes)
            })
            .collect()
    }

    /// The last change of element `id` sent, if any.
    pub(super) fn last(&self, id: &str) -> Option<Change> {
        self.sent
            .iter()
            .flat_map(|(_, changes)| changes)
            .rfind(|change| change.id == id)
            .cloned()
    }

    pub(super) async fn stop(&mut self) {
        self.source
            .stop(&contexts::stop(StopMode::Drain))
            .await
            .expect("stop");
    }
}

/// Checks that every node in `changes` has labels of the domain model's
/// schema, and every relation joins nodes the schema says it joins (where
/// both its nodes are among `changes`).
pub(super) fn conforms_to_schema(changes: &[Change]) {
    use drasi_github_common::schema::{has_node, has_relation, source_schema};
    let schema = source_schema();
    let mut nodes: BTreeMap<&str, &[String]> = BTreeMap::new();
    for change in changes.iter().filter(|change| change.kind != "delete") {
        if change.to.is_none() {
            for label in &change.labels {
                assert!(
                    has_node(&schema, label),
                    "{} is labelled {label}",
                    change.id
                );
            }
            nodes.insert(&change.id, &change.labels);
        }
    }
    for change in changes.iter().filter(|change| change.kind != "delete") {
        let (Some(from), Some(to)) = (&change.from, &change.to) else {
            continue;
        };
        let (Some(starts), Some(ends)) = (nodes.get(from.as_str()), nodes.get(to.as_str())) else {
            continue;
        };
        for label in &change.labels {
            assert!(
                starts.iter().any(|start| ends
                    .iter()
                    .any(|end| has_relation(&schema, label, start, end))),
                "{} ({label}) joins {starts:?} to {ends:?}",
                change.id
            );
        }
    }
}

/// Whether `changes` hold a change of element `id` that `test` accepts.
pub(super) fn has(changes: &[Change], id: &str, test: impl Fn(&Change) -> bool) -> bool {
    changes.iter().any(|change| change.id == id && test(change))
}

pub(super) fn issue_node(issue: &Value) -> String {
    drasi_github_common::ids::ObjectKind::Issue.element_id(issue["id"].as_u64().expect("id"))
}

pub(super) fn pull_node(pull: &Value) -> String {
    drasi_github_common::ids::ObjectKind::PullRequest.element_id(pull["id"].as_u64().expect("id"))
}

#[test]
fn the_factory_declares_a_paired_durable_source() -> Result<()> {
    let metadata = GitHubSourceFactory.metadata();
    assert_eq!(&*metadata.implementation.name, GITHUB_KIND);
    let services = &metadata.capabilities.services;
    assert!(services.source_progress && services.bootstrap_coordination && services.credentials);
    assert!(metadata.capabilities.reread_check && metadata.capabilities.erases_owned_state);
    drasi_plugin_sdk::config::ensure_camel_case(&config::definition().published()).unwrap();
    drasi_plugin_sdk::__host::ExportedPlugin::new(plugin()?)?;
    #[cfg(feature = "dynamic-plugin")]
    drasi_plugin_sdk::testing::exported_metadata(drasi_plugin_metadata)?;
    Ok(())
}

#[tokio::test]
async fn each_configuration_declares_what_it_does() {
    use drasi_plugin_sdk::contracts::Claim;
    use drasi_plugin_sdk::testing::{claim_sets, KindDeclarations};
    let fake = FakeGitHub::start().await;
    let dir = tempfile::tempdir().unwrap();
    let with_token = configuration(dir.path(), &fake, 0, json!({}));
    let mut without_token = with_token.clone();
    without_token.as_object_mut().unwrap().remove("token");
    let kinds = KindDeclarations::new(&GitHubSourceFactory);
    let progress = ("source_progress", true);
    let identity = ("identity", false);
    let provides: std::collections::BTreeSet<Claim> = [
        Claim::component(Capability::Persistence),
        Claim::output(
            Capability::RestartableOutput,
            drasi_plugin_sdk::contracts::PortId::output(),
        ),
    ]
    .into();
    let requires = |identity: bool| {
        let mut claims: std::collections::BTreeSet<Claim> = [
            Claim::slot(Capability::Persistence, "source_progress"),
            Claim::component(Capability::StableComponentIds),
        ]
        .into();
        if identity {
            claims.insert(Claim::component(Capability::Identity));
        }
        claims
    };
    // With a token the source uses no identity provider, bound or not.
    for bound in [&[progress][..], &[progress, identity][..]] {
        let declared = kinds.declare(with_token.clone(), bound);
        assert_eq!(claim_sets(&declared), (provides.clone(), requires(false)));
    }
    // Without one, its tokens come from the identity provider bound to it.
    let declared = kinds.declare(without_token.clone(), &[progress, identity]);
    assert_eq!(claim_sets(&declared), (provides.clone(), requires(true)));
    let coordination = declared.relations.coordination.clone().unwrap();
    assert_eq!(
        coordination.protocol,
        drasi_github_common::coordination_protocol()
    );
    assert!(!coordination.required && coordination.catch_up);
    assert!(declared.relations.rereads);
    assert_eq!(
        declared.relations.element_identity,
        Some(drasi_github_common::element_identity())
    );
    // Neither is refused at `token`, before anything is built.
    let refused = kinds.refusal(without_token.clone(), &[progress]);
    assert_eq!(refused.field.as_deref(), Some("token"), "{refused}");
    // A value out of range is refused at its setting.
    for (setting, value) in [
        ("maxPayloadBytes", json!(26_214_401)),
        ("readConcurrency", json!(65)),
    ] {
        let mut configuration = with_token.clone();
        configuration[setting] = value;
        let refused = kinds.refusal(configuration, &[progress]);
        assert_eq!(refused.field.as_deref(), Some(setting), "{refused}");
    }
    // Secrets arrive as placeholders and enter no fingerprint.
    let secrets = ["/token", "/webhookSecret"];
    let mut other = with_token.clone();
    other["token"] = json!("another token");
    other["webhookSecret"] = json!("another secret");
    assert_eq!(
        kinds.fingerprints(with_token.clone(), &[progress], &secrets),
        kinds.fingerprints(other, &[progress], &secrets)
    );
    // Without a token or a bound identity provider, construction is refused too.
    let (_, view) = View::new(SOURCE_ID);
    let error = GitHubSource::new(
        describe(id(SOURCE_ID)).unwrap(),
        GitHubSourceConfig::from_value(&without_token).unwrap(),
        view,
        None,
        drasi_plugin_sdk::ControlSender::default(),
        Arc::default(),
        None,
    )
    .err()
    .unwrap();
    assert!(format!("{error:#}").contains("token"), "{error:#}");
}

/// Offers a signed `issues` delivery about a new issue.
struct Probe {
    fake: Arc<FakeGitHub>,
}

#[async_trait]
impl SourceProbe for Probe {
    async fn offer(&self, configuration: &Value) -> Result<Offer> {
        let issue = self.fake.open_issue(REPO, "offered", &octocat());
        let payload = self
            .fake
            .payload(REPO, Some("opened"), &octocat(), json!({"issue": issue}));
        let (headers, body) =
            testing::signed_delivery(SECRET, "issues", &Uuid::new_v4().to_string(), &payload);
        let url = format!(
            "http://127.0.0.1:{}{}",
            configuration["port"],
            configuration["webhookPath"].as_str().unwrap_or("/webhook")
        );
        let mut request = test_client().post(url).body(body);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        Ok(match request.send().await {
            Ok(response) if response.status().is_success() => Offer::Accepted,
            _ => Offer::Refused,
        })
    }
}

/// The kit, constructing the source as the Host does, with the Host
/// services it declares bound to the kit's doubles: first without a paired
/// provider, so the factory builds the source; then through the source's
/// coordinator, which receives the progress and credentials bindings; then
/// the paired kit.
async fn conformance() -> Result<()> {
    let fake = Arc::new(FakeGitHub::start().await);
    fake.add_repository(REPO);
    let dir = tempfile::tempdir()?;
    let suite = SourceConformance::new(&GitHubSourceFactory, SOURCE_ID)?
        .with_host(TestHost::default().without(OptionalService::BootstrapCoordination));
    let config = configuration(dir.path(), &fake, free_port(), json!({}));
    let probe = Probe { fake: fake.clone() };
    suite.lifecycle(config.clone(), &probe).await?;
    suite.cancelled_start(config.clone(), &probe).await?;
    suite.erase(config.clone()).await?;
    suite.dispose_matrix(config.clone()).await?;
    let mut missing = config.clone();
    missing["path"] = json!(dir.path().join("missing").join("github.redb"));
    suite.dispose_after_failed_initialize(missing).await?;
    suite.configuration_round_trip(&[
        config.clone(),
        json!({
            "stream": "github/out", "path": dir.path().join("min.redb"),
            "repositories": ["acme/*"], "webhookSecret": SECRET, "token": "t",
        }),
    ])?;
    let changed = |field: &str, value: Value| {
        let mut proposed = config.clone();
        proposed[field] = value;
        proposed
    };
    use drasi_plugin_sdk::contracts::FingerprintChange::{self, Runtime, State};
    suite.change_matrix(
        &config,
        &[
            (
                changed("path", json!(dir.path().join("other.redb"))),
                Some(State),
            ),
            (changed("repositories", json!(["acme/other"])), Some(State)),
            (
                changed("apiUrl", json!("https://ghe.example/api/v3/")),
                Some(State),
            ),
            // Secrets never change a fingerprint; the Host resolves them anew.
            (
                changed("webhookSecret", json!("rotated")),
                Some(FingerprintChange::None),
            ),
            (
                changed("token", json!("another")),
                Some(FingerprintChange::None),
            ),
            (changed("port", json!(1)), Some(Runtime)),
            (changed("eventRetentionMs", json!(5)), Some(Runtime)),
            (changed("readComments", json!(false)), Some(Runtime)),
            (
                changed("deliveryLogs", json!([{"app": true}])),
                Some(Runtime),
            ),
            (changed("repositories", json!([])), None),
        ],
    )?;
    let coordinated =
        SourceConformance::new(&GitHubSourceFactory, SOURCE_ID)?.with_host(TestHost::default());
    // `apply` does not apply: the source has no live updates (no management).
    let config = configuration(dir.path(), &fake, free_port(), json!({}));
    coordinated.lifecycle(config.clone(), &probe).await?;
    coordinated.cancelled_start(config, &probe).await?;
    let paired = dir.path().join("paired");
    std::fs::create_dir(&paired)?;
    pairing::paired_conformance(&fake, &paired).await
}

#[tokio::test]
async fn conformance_current_thread() -> Result<()> {
    conformance().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conformance_multi_thread() -> Result<()> {
    conformance().await
}

/// `declare` and `create` do no I/O: GitHub is not asked, the journal is
/// not created and nothing listens. The source created replays what its
/// journal retains, which survives a process restart.
#[tokio::test]
async fn declaring_and_creating_touch_neither_github_nor_the_journal() -> Result<()> {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPO);
    let dir = tempfile::tempdir()?;
    let port = free_port();
    let request = request(configuration(dir.path(), &fake, port, json!({})));
    drasi_plugin_sdk::testing::declared_fingerprints(&GitHubSourceFactory, &request)?;
    let (_, view) = View::new(SOURCE_ID);
    let mut services = drasi_plugin_sdk::ServiceBindings::none();
    services.source_progress = Some(drasi_plugin_sdk::testing::host_source_progress(view)?);
    let created = GitHubSourceFactory.create(
        &request,
        drasi_plugin_sdk::ControlSender::default(),
        services,
    )?;
    assert_eq!(fake.count("GET", "") + fake.count("POST", ""), 0);
    assert!(!dir.path().join("github.redb").exists());
    assert!(std::net::TcpListener::bind(("127.0.0.1", port)).is_ok());
    let drasi_plugin_sdk::Component::Source(source) = created.component else {
        panic!("the factory creates a source");
    };
    assert_eq!(
        source.replay_retention(),
        Some((StorageDurability::LOCAL_PROCESS_RESTART, id(SOURCE_ID)))
    );
    Ok(())
}

/// An erasing Dispose removes the journal, the only state the source owns,
/// and nothing beside it.
#[tokio::test]
async fn an_erasing_dispose_removes_only_the_journal() {
    use drasi_plugin_sdk::lifecycle::{DisposeReason, StateIntent};
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPO);
    let dir = tempfile::tempdir().unwrap();
    let beside = dir.path().join("beside.redb");
    std::fs::write(&beside, b"not the source's").unwrap();
    let mut running = Running::start(&configuration(dir.path(), &fake, 0, json!({}))).await;
    running.stop().await;
    assert!(dir.path().join("github.redb").exists());
    running
        .source
        .dispose(&contexts::dispose(DisposeReason::Removal, StateIntent::Erase, 1).unwrap())
        .await
        .unwrap();
    assert!(!dir.path().join("github.redb").exists());
    assert_eq!(std::fs::read(&beside).unwrap(), b"not the source's");
}

#[tokio::test]
async fn a_failed_start_is_classified_and_leaves_nothing_running() {
    let fake = FakeGitHub::start().await;
    let dir = tempfile::tempdir().unwrap();
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let (_, view) = View::new(SOURCE_ID);
    let mut source = new_source(&configuration(dir.path(), &fake, port, json!({})), view);
    let error = source.start(&mut contexts::start()).await.err().unwrap();
    assert_ne!(error.kind(), FailureKind::Unsupported);
    assert!(source.bound_address().is_none());
    drop(taken);
    source.start(&mut contexts::start()).await.unwrap();
    assert!(source.bound_address().is_some());
    source.stop(&contexts::stop(StopMode::Abort)).await.unwrap();
}
