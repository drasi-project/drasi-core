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

//! Bootstrap providers, sources and queries exchanging bootstrap sessions
//! over graph edges.

#![cfg(test)]

use crate::support as fixture_support;
use crate::support::query as query_support;
use fixture_support::FixtureGraphBuilderExt as _;
use query_support::plugin_query;

use std::{
    num::NonZeroUsize,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use async_trait::async_trait;
use drasi_core::{
    graph::InMemoryStateStore,
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
};
use drasi_lib::graph::*;
use tokio::sync::mpsc;

/// Wait until `condition` (which may await) holds.
macro_rules! eventually {
    ($what:expr, $condition:expr) => {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !($condition) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {}", $what))
    };
}

fn id(value: &str) -> ComponentId {
    fixture_support::component_id(match value {
        "source" => 1,
        "provider" => 2,
        "left" => 3,
        "right" => 4,
        "left-reaction" => 5,
        "right-reaction" => 6,
        "local" => 7,
        "upstream" => 8,
        "upstream-reaction" => 9,
        "durable" => 12,
        "second-source" => 13,
        "second-provider" => 14,
        other => panic!("missing explicit fixture component ID for {other}"),
    })
}
fn port(value: &str) -> PortId {
    PortId::try_new(value).expect("port")
}
fn stream(value: &str) -> StreamId {
    StreamId::try_new(value).expect("stream")
}
fn endpoint(node: &str, name: &str) -> Endpoint {
    Endpoint::new(id(node), port(name))
}
fn pipe() -> Box<dyn PipeProvider> {
    Box::new(BoundedPipeConfig { capacity: 4 })
}

fn person(key: &str, name: &str, time: u64) -> SourceChange {
    SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("people", key),
                labels: Arc::from([Arc::from("Person")]),
                effective_from: time,
            },
            properties: ElementPropertyMap::from(serde_json::json!({ "name": name })),
        },
    }
}

fn graph_change_port(name: &str, direction: PortDirection, bootstrap: bool) -> PortDescriptor {
    let schema = GraphChangeCodec::schema().descriptor().clone();
    if bootstrap {
        PortDescriptor::bootstrap(port(name), direction, schema, PipeRequirements::default())
    } else {
        PortDescriptor::new(port(name), direction, schema, PipeRequirements::default())
    }
}

/// An in-process source that relays bootstrap sessions from its bootstrap
/// input and hands over at the live sequence it has emitted so far.
struct RelaySource {
    descriptor: ComponentDescriptor,
    out: StreamId,
    relay: Arc<RecordingRelay>,
    live: mpsc::UnboundedReceiver<SourceChange>,
    emitted: Arc<AtomicU64>,
    hold: bool,
}

struct RecordingRelay {
    relay: Arc<BootstrapRelay>,
    requests: Mutex<Vec<BootstrapRequest>>,
}

#[async_trait]
impl ControlHandler for RecordingRelay {
    async fn on_message(
        &self,
        message: PeerMessage,
        control: ComponentControl,
    ) -> anyhow::Result<()> {
        if let ControlNotification::BootstrapRequest(request) = &message.notification {
            self.requests.lock().unwrap().push(request.clone());
        }
        self.relay.on_message(message, control).await
    }
}

struct SourceHandle {
    live: mpsc::UnboundedSender<SourceChange>,
    relay: Arc<RecordingRelay>,
    handovers: Arc<Mutex<Vec<(ComponentId, BootstrapSessionId, u64)>>>,
}

impl SourceHandle {
    fn requests(&self) -> Vec<BootstrapRequest> {
        self.relay.requests.lock().unwrap().clone()
    }
    fn handovers(&self) -> Vec<(ComponentId, BootstrapSessionId, u64)> {
        self.handovers.lock().unwrap().clone()
    }
}

fn relay_source() -> (RelaySource, SourceHandle) {
    named_relay_source("source")
}

fn named_relay_source(name: &str) -> (RelaySource, SourceHandle) {
    let out = format!("{name}/out");
    let (live, receiver) = mpsc::unbounded_channel();
    let emitted = Arc::new(AtomicU64::new(0));
    let handovers = Arc::new(Mutex::new(Vec::new()));
    let relay = BootstrapRelay::new({
        let emitted = emitted.clone();
        let handovers = handovers.clone();
        Arc::new(move |request| {
            let sequence = emitted.load(Ordering::SeqCst);
            handovers
                .lock()
                .unwrap()
                .push((request.subscriber.clone(), request.session, sequence));
            Ok(vec![BootstrapWatermark {
                stream: stream(&out),
                source_id: None,
                sequence,
                position: None,
                producer: None,
            }])
        })
    });
    let relay = Arc::new(RecordingRelay {
        relay,
        requests: Mutex::new(Vec::new()),
    });
    let source = RelaySource {
        descriptor: ComponentDescriptor::try_new(
            id(name),
            vec![
                graph_change_port("out", PortDirection::Output, false),
                graph_change_port("bootstrap", PortDirection::Input, true),
                graph_change_port("snapshot", PortDirection::Output, true),
            ],
        )
        .unwrap(),
        out: stream(&format!("{name}/out")),
        relay: relay.clone(),
        live: receiver,
        emitted,
        hold: false,
    };
    (
        source,
        SourceHandle {
            live,
            relay,
            handovers,
        },
    )
}

#[async_trait]
impl Component for RelaySource {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn bind_bootstrap(&mut self, ports: BootstrapPorts) {
        self.relay.relay.bind(ports);
        if self.hold {
            // A first start with no saved live position.
            self.relay.relay.hold_live();
        }
    }
    fn control_handler(&self) -> Option<Arc<dyn ControlHandler>> {
        Some(self.relay.clone())
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl Source for RelaySource {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        self.relay.relay.live_released().await;
        let Some(change) = self.live.recv().await else {
            return Ok(None);
        };
        let sequence = self.emitted.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(Some(OutputEnvelope {
            execution_context: Default::default(),
            port: port("out"),
            envelope: GraphChangeCodec::encode_change(change, self.out.clone(), sequence, None)?,
        }))
    }
}

/// Serves a fixed set of records, or fails with a reason.
struct Seed {
    stream: String,
    records: Vec<SourceChange>,
    failure: Option<&'static str>,
    pause: Option<Arc<ScanPause>>,
}

#[derive(Default)]
struct ScanPause {
    captured: tokio::sync::Notify,
    release: tokio::sync::Notify,
    stopped: tokio::sync::Notify,
}

#[async_trait]
impl SubscriberBootstrapProvider for Seed {
    async fn stop(&self) -> anyhow::Result<()> {
        if let Some(pause) = &self.pause {
            pause.stopped.notify_one();
        }
        Ok(())
    }

    async fn snapshot(&self) -> anyhow::Result<BootstrapSnapshot> {
        if let Some(reason) = self.failure {
            anyhow::bail!("{reason}");
        }
        let changes = self
            .records
            .iter()
            .enumerate()
            .map(|(index, change)| {
                GraphChangeCodec::encode_change(
                    change.clone(),
                    stream(&self.stream),
                    index as u64 + 1,
                    None,
                )
                .map_err(anyhow::Error::from)
            })
            .collect::<Vec<_>>();
        if let Some(pause) = &self.pause {
            pause.captured.notify_one();
            pause.release.notified().await;
        }
        Ok(BootstrapSnapshot {
            changes: Box::pin(futures::stream::iter(changes)),
            watermarks: Vec::new(),
        })
    }
}

struct ProviderHandle {
    sessions: Arc<Mutex<Vec<BootstrapRequest>>>,
    pause: Arc<Mutex<Option<(ComponentId, Arc<ScanPause>)>>>,
}

fn provider(
    name: &str,
    records: Vec<SourceChange>,
    failure: Option<&'static str>,
) -> (BootstrapProviderComponent, ProviderHandle) {
    let sessions = Arc::new(Mutex::new(Vec::new()));
    let pause = Arc::new(Mutex::new(None::<(ComponentId, Arc<ScanPause>)>));
    let stream_name = if name == "provider" {
        "seed".to_string()
    } else {
        format!("{name}/seed")
    };
    let factory: BootstrapProviderFactory = {
        let sessions = sessions.clone();
        let pause = pause.clone();
        Arc::new(move |request: &BootstrapRequest| {
            sessions.lock().unwrap().push(request.clone());
            let pause = pause
                .lock()
                .unwrap()
                .take_if(|(id, _)| id == request.origin())
                .map(|(_, pause)| pause);
            Ok(Arc::new(Seed {
                stream: stream_name.clone(),
                records: records.clone(),
                failure,
                pause,
            }) as Arc<dyn SubscriberBootstrapProvider>)
        })
    };
    (
        BootstrapProviderComponent::new(id(name), factory).unwrap(),
        ProviderHandle { sessions, pause },
    )
}

struct TestReaction {
    descriptor: ComponentDescriptor,
}

#[async_trait]
impl Component for TestReaction {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl Reaction for TestReaction {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, _input: InputEnvelope) -> anyhow::Result<()> {
        Ok(())
    }
}

fn reaction(name: &str) -> TestReaction {
    TestReaction {
        descriptor: ComponentDescriptor::try_new(
            id(name),
            vec![PortDescriptor::new(
                port("in"),
                PortDirection::Input,
                QueryChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
        )
        .unwrap(),
    }
}

/// A query plugin instance to declare in a graph.
struct PluginQuery {
    definition: ContinuousQueryDefinition,
    bootstrap: Option<Arc<dyn SubscriberBootstrapProvider>>,
    recovery: Option<&'static str>,
}

/// A declared query, whose current results are read from its output.
struct Results {
    id: ComponentId,
}

async fn query(name: &str, text: &str) -> (PluginQuery, Results) {
    let results = Results { id: id(name) };
    let query = PluginQuery {
        definition: ContinuousQueryDefinition {
            graph_id: "bootstrap-graph".into(),
            id: id(name),
            query: text.into(),
            language: GraphQueryLanguage::Cypher,
            output_stream: stream(&format!("{name}/out")),
            outbox_capacity: NonZeroUsize::new(8).unwrap(),
        },
        bootstrap: None,
        recovery: None,
    };
    (query, results)
}

impl PluginQuery {
    /// Rebuild a lost or unfinished starting state from a new one.
    fn auto_reset(mut self) -> Self {
        self.recovery = Some("autoReset");
        self
    }

    /// Bootstrap from `provider`, a local seed, instead of the graph's edges.
    fn with_bootstrap(mut self, provider: Arc<dyn SubscriberBootstrapProvider>) -> Self {
        self.bootstrap = Some(provider);
        self
    }

    /// The query's specification and its resources: in-memory indexes and
    /// any local seed.
    fn parts(
        self,
    ) -> (
        ComponentSpecification,
        Vec<(ResourceSpecification, ResourceHandle)>,
    ) {
        let mut specification = query_support::query_specification_with_recovery(
            &self.definition,
            QueryPublicationMode::Atomic,
            self.recovery,
        )
        .unwrap();
        let mut resources = vec![(
            "indexes",
            ResourcePurpose::StateStore,
            QueryStateStoreResource::handle(
                ResourcePurpose::StateStore,
                Arc::new(InMemoryStateStore),
            ),
        )];
        if let Some(provider) = self.bootstrap {
            resources.push((
                "bootstrap",
                ResourcePurpose::Bootstrap,
                ResourceHandle::new(
                    ResourcePurpose::Bootstrap,
                    Arc::new(QueryBootstrapResource(provider)),
                ),
            ));
        }
        let resources = resources
            .into_iter()
            .map(|(dependency, role, handle)| {
                let resource =
                    ResourceId::try_new(format!("{dependency}/{}", self.definition.id)).unwrap();
                specification
                    .dependencies
                    .insert(Arc::from(dependency), vec![resource.clone()]);
                (
                    ResourceSpecification {
                        id: resource,
                        purpose: role,
                        ownership: ResourceOwnership::Borrowed,
                        binding: Arc::from(format!("{dependency}:{}", self.definition.id)),
                    },
                    handle,
                )
            })
            .collect();
        (specification, resources)
    }

    /// The query as a live addition to a running graph.
    fn addition(self, name: &str) -> ComponentAddition {
        let (specification, resources) = self.parts();
        resources.into_iter().fold(
            ComponentAddition::from_specification(
                ComponentName::try_new(name).unwrap(),
                specification,
                query_support::query_factory(),
            ),
            |addition, (resource, handle)| addition.with_resource(resource, handle),
        )
    }
}

trait WithPluginQuery: Sized {
    /// Declare `query` and its resources. The caller binds its output stream.
    fn plugin_query(self, query: PluginQuery) -> Self;
}

impl WithPluginQuery for GraphBuilder {
    fn plugin_query(self, query: PluginQuery) -> Self {
        let (specification, resources) = query.parts();
        resources
            .into_iter()
            .fold(self, |builder, (resource, handle)| {
                let id = resource.id.clone();
                builder
                    .declare_resource(resource)
                    .unwrap()
                    .provide_resource(id, handle)
                    .unwrap()
            })
            .fixture_component(specification, query_support::query_factory())
    }
}

async fn rows(control: &GraphControl, results: &Results) -> Vec<serde_json::Value> {
    let mut rows = plugin_query::rows(control, &results.id).await.unwrap();
    rows.sort_by_key(|row| row.to_string());
    rows
}

fn names(values: &[&str]) -> Vec<serde_json::Value> {
    let mut rows: Vec<_> = values
        .iter()
        .map(|name| serde_json::json!({ "name": name }))
        .collect();
    rows.sort_by_key(|row| row.to_string());
    rows
}

const PEOPLE: &str = "MATCH (n:Person) RETURN n.name AS name";

/// Only the external source needs a provider attachment. Each query has one
/// ordinary data input; no caller supplies a second edge or drives the scan.
async fn upstream_state_through_three_queries(transfer: StateTransfer) {
    let (source, source_handle) = relay_source();
    let (seed, seeded) = provider("provider", vec![person("a", "Alice", 1)], None);
    let (people, people_rows) = query("upstream", PEOPLE).await;
    let (count, count_rows) = query("left", "MATCH (n) RETURN count(n) AS total").await;
    let (display, display_rows) = query("right", "MATCH (n) RETURN n.total AS total").await;
    let builder = Graph::builder("bootstrap-graph")
        .plugin_query(display)
        .plugin_query(count)
        .plugin_query(people)
        .fixture_source(Box::new(source))
        .bootstrap_provider(fixture_support::component_name(), Box::new(seed))
        .bind_stream(endpoint("source", "out"), stream("source/out"))
        .bind_stream(endpoint("upstream", "out"), stream("upstream/out"))
        .bind_stream(endpoint("left", "out"), stream("left/out"))
        .bind_stream(endpoint("right", "out"), stream("right/out"))
        .connect(
            EdgeDefinition::new(
                endpoint("provider", "snapshot"),
                endpoint("source", "bootstrap"),
            ),
            pipe(),
        )
        .connect(
            EdgeDefinition::new(endpoint("source", "out"), endpoint("upstream", "in")),
            pipe(),
        )
        .connect(
            EdgeDefinition::new(endpoint("upstream", "out"), endpoint("left", "in")),
            pipe(),
        )
        .connect(
            EdgeDefinition::new(endpoint("left", "out"), endpoint("right", "in")),
            pipe(),
        );
    let mut graph = [("source", "upstream"), ("upstream", "left"), ("left", "right")]
        .into_iter()
        .fold(builder, |builder, (from, to)| {
            builder.relationship_policy(
                EdgeDefinition::new(endpoint(from, "out"), endpoint(to, "in")),
                RelationshipPolicy {
                    state_transfer: transfer,
                    ..Default::default()
                },
            )
        })
        .build()
        .expect("data connections and source provider");
    let run = graph.start().unwrap();
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        wait_started(&control, &["upstream", "left", "right"]).await;
        assert_eq!(rows(&control, &people_rows).await, names(&["Alice"]));
        assert_eq!(
            rows(&control, &count_rows).await,
            [serde_json::json!({"total": 1})]
        );
        assert_eq!(
            rows(&control, &display_rows).await,
            [serde_json::json!({"total": 1})]
        );
        assert_eq!(seeded.sessions.lock().unwrap().len(), 1);
        source_handle.live.send(person("b", "Bob", 2)).unwrap();
        eventually!("three-query live suffix", {
            rows(&control, &people_rows).await == names(&["Alice", "Bob"])
                && rows(&control, &display_rows).await == [serde_json::json!({"total": 2})]
        });
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
}

#[tokio::test(flavor = "current_thread")]
async fn connected_queries_bootstrap_without_a_second_edge_current_thread() {
    upstream_state_through_three_queries(StateTransfer::Stream).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connected_queries_bootstrap_without_a_second_edge_multi_thread() {
    upstream_state_through_three_queries(StateTransfer::Stream).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connected_queries_bootstrap_through_provider_and_materialized_file_lanes() {
    upstream_state_through_three_queries(StateTransfer::TemporaryFile {
        max_file_bytes: std::num::NonZeroU64::new(1 << 20).unwrap(),
    })
    .await;
}

/// Adds a query consuming the source's data and an output reaction.
fn with_query(builder: GraphBuilder, name: &str, query: PluginQuery) -> GraphBuilder {
    with_query_inputs(builder, name, query, &["source"])
}

fn with_query_inputs(
    builder: GraphBuilder,
    name: &str,
    query: PluginQuery,
    sources: &[&str],
) -> GraphBuilder {
    let reaction_name = format!("{name}-reaction");
    let mut builder = builder
        .plugin_query(query)
        .fixture_reaction(Box::new(reaction(&reaction_name)))
        .bind_stream(endpoint(name, "out"), stream(&format!("{name}/out")))
        .connect(
            EdgeDefinition::new(endpoint(name, "out"), endpoint(&reaction_name, "in")),
            pipe(),
        );
    for source in sources {
        builder = builder.connect(
            EdgeDefinition::new(endpoint(source, "out"), endpoint(name, "in")),
            pipe(),
        );
    }
    builder
}

async fn wait_started(control: &GraphControl, names: &[&str]) {
    for name in names {
        tokio::time::timeout(
            Duration::from_secs(10),
            control
                .component_handle_by_id(&id(name))
                .unwrap()
                .wait_started(),
        )
        .await
        .unwrap_or_else(|_| panic!("{name} did not start: {:#?}", control.observed()))
        .unwrap();
    }
}

#[tokio::test(flavor = "current_thread")]
async fn two_subscribers_bootstrap_through_one_source_relay_with_their_own_sessions() {
    let (source, handle) = relay_source();
    let (seed, seeded) = provider("provider", vec![person("a", "Alice", 1)], None);
    let (left, left_results) = query("left", PEOPLE).await;
    let (right, right_results) = query("right", PEOPLE).await;
    let mut builder = Graph::builder("bootstrap-graph")
        .fixture_source(Box::new(source))
        .bootstrap_provider(fixture_support::component_name(), Box::new(seed))
        .bind_stream(endpoint("source", "out"), stream("source/out"))
        .connect(
            EdgeDefinition::new(
                endpoint("provider", "snapshot"),
                endpoint("source", "bootstrap"),
            ),
            pipe(),
        );
    for (name, query) in [("left", left), ("right", right)] {
        builder = with_query(builder, name, query);
    }
    let mut graph = builder.build().unwrap();
    let run = graph.start().unwrap();
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        wait_started(&control, &["left", "right"]).await;
        assert_eq!(rows(&control, &left_results).await, names(&["Alice"]));
        assert_eq!(rows(&control, &right_results).await, names(&["Alice"]));

        let requests = handle.requests();
        assert_eq!(requests.len(), 2);
        assert_ne!(requests[0].session, requests[1].session);
        let mut subscribers: Vec<_> = requests.iter().map(|r| r.subscriber.clone()).collect();
        subscribers.sort();
        assert_eq!(subscribers, vec![id("left"), id("right")]);
        // Each downstream session maps to its own upstream provider session.
        let upstream = seeded.sessions.lock().unwrap().clone();
        assert_eq!(upstream.len(), 2);
        assert!(upstream.iter().all(|r| r.subscriber == id("source")));
        assert_ne!(upstream[0].session, upstream[1].session);
        // The provider sees the subscriber each relayed session serves.
        let mut origins: Vec<_> = upstream.iter().map(|r| r.origin().clone()).collect();
        origins.sort();
        assert_eq!(origins, vec![id("left"), id("right")]);
        // Each query asks for the labels it reads, and the source relays
        // them to its provider unchanged.
        let people = BootstrapLabels::new(["Person"], Vec::<String>::new()).unwrap();
        assert!(requests
            .iter()
            .chain(&upstream)
            .all(|request| request.labels.as_ref() == Some(&people)));
        let handovers = handle.handovers();
        assert_eq!(handovers.len(), 2);
        for request in &requests {
            assert!(handovers
                .iter()
                .any(|(subscriber, session, _)| subscriber == &request.subscriber
                    && session == &request.session));
        }

        handle.live.send(person("b", "Bob", 2)).unwrap();
        eventually!("live change", {
            rows(&control, &left_results).await == names(&["Alice", "Bob"])
                && rows(&control, &right_results).await == names(&["Alice", "Bob"])
        });
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
}

/// Two queries bootstrap from the same two relaying sources, each of which
/// serves one session at a time. A query must not hold one source's session
/// while waiting for the other's, or the queries deadlock. The hang depends on
/// the order in which requests reach the sources, so several rounds run on a
/// multi-threaded runtime.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn queries_sharing_two_relaying_sources_bootstrap_without_deadlock() {
    for _ in 0..10 {
        bootstrap_from_two_shared_relaying_sources().await;
    }
}

async fn bootstrap_from_two_shared_relaying_sources() {
    let people = |prefix: &str| {
        (0..32)
            .map(|index| {
                let name = format!("{prefix}{index}");
                person(&name, &name, 1)
            })
            .collect::<Vec<_>>()
    };
    let (first_source, _first) = named_relay_source("source");
    let (second_source, _second) = named_relay_source("second-source");
    let (first_seed, _) = provider("provider", people("p"), None);
    let (second_seed, _) = provider("second-provider", people("s"), None);
    let (left, left_results) = query("left", PEOPLE).await;
    let (right, right_results) = query("right", PEOPLE).await;
    let mut builder = Graph::builder("bootstrap-graph")
        .fixture_source(Box::new(first_source))
        .fixture_source(Box::new(second_source))
        .bootstrap_provider(fixture_support::component_name(), Box::new(first_seed))
        .bootstrap_provider(fixture_support::component_name(), Box::new(second_seed))
        .bind_stream(endpoint("source", "out"), stream("source/out"))
        .bind_stream(
            endpoint("second-source", "out"),
            stream("second-source/out"),
        );
    for (provider, source) in [("provider", "source"), ("second-provider", "second-source")] {
        builder = builder.connect(
            EdgeDefinition::new(
                endpoint(provider, "snapshot"),
                endpoint(source, "bootstrap"),
            ),
            pipe(),
        );
    }
    // The queries list their inputs in opposite orders.
    for (name, query, sources) in [
        ("left", left, ["source", "second-source"]),
        ("right", right, ["second-source", "source"]),
    ] {
        builder = with_query_inputs(builder, name, query, &sources);
    }
    let mut graph = builder.build().unwrap();
    let run = graph.start().unwrap();
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        wait_started(&control, &["left", "right"]).await;
        assert_eq!(rows(&control, &left_results).await.len(), 64);
        assert_eq!(rows(&control, &right_results).await.len(), 64);
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
}

#[tokio::test(flavor = "current_thread")]
async fn a_local_provider_is_exclusive_and_inputs_are_never_asked() {
    let (source, handle) = relay_source();
    let (seed, seeded) = provider("local", vec![person("c", "Carol", 1)], None);
    let (left, left_results) = query("left", PEOPLE).await;
    let builder = Graph::builder("bootstrap-graph")
        .fixture_source(Box::new(source))
        .bootstrap_provider(fixture_support::component_name(), Box::new(seed))
        .bind_stream(endpoint("source", "out"), stream("source/out"));
    let mut graph = with_query(builder, "left", left)
        .connect(
            EdgeDefinition::new(endpoint("local", "snapshot"), endpoint("left", "bootstrap")),
            pipe(),
        )
        .build()
        .unwrap();
    let run = graph.start().unwrap();
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        wait_started(&control, &["left"]).await;
        assert_eq!(rows(&control, &left_results).await, names(&["Carol"]));
        assert!(handle.requests().is_empty());
        let sessions = seeded.sessions.lock().unwrap().clone();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].subscriber, id("left"));
        handle.live.send(person("d", "Dan", 2)).unwrap();
        eventually!("live change", {
            rows(&control, &left_results).await == names(&["Carol", "Dan"])
        });
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_direct_seed_wins_even_when_the_connected_output_has_current_state() -> anyhow::Result<()>
{
    let (source, handle) = relay_source();
    let (upstream_seed, upstream_reads) = provider("provider", vec![person("a", "Alice", 1)], None);
    let (left, results) = query("left", PEOPLE).await;
    let left = left.with_bootstrap(Arc::new(Seed {
        stream: "local/seed".into(),
        records: vec![person("c", "Carol", 1)],
        failure: None,
        pause: None,
    }));
    let builder = Graph::builder("bootstrap-graph")
        .fixture_source(Box::new(source))
        .bootstrap_provider(fixture_support::component_name(), Box::new(upstream_seed))
        .bind_stream(endpoint("source", "out"), stream("source/out"))
        .connect(
            EdgeDefinition::new(
                endpoint("provider", "snapshot"),
                endpoint("source", "bootstrap"),
            ),
            pipe(),
        );
    let mut graph = with_query(builder, "left", left).build()?;
    let run = graph.start()?;
    let control = run.control();
    let (outcome, ()) = tokio::join!(run, async {
        wait_started(&control, &["left"]).await;
        assert_eq!(rows(&control, &results).await, names(&["Carol"]));
        assert!(handle.requests().is_empty());
        assert!(upstream_reads.sessions.lock().unwrap().is_empty());
        handle.live.send(person("d", "Dan", 2)).unwrap();
        eventually!("seeded component follows the same live input", {
            rows(&control, &results).await == names(&["Carol", "Dan"])
        });
        control.cancel();
    });
    assert!(matches!(outcome, Err(GraphError::Cancelled)), "{outcome:?}");
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn source_relay_and_upstream_query_snapshot_merge() {
    let (source, handle) = relay_source();
    let (seed, _seeded) = provider("provider", vec![person("a", "Alice", 1)], None);
    let (upstream, upstream_results) = query("upstream", PEOPLE).await;
    // The downstream query sees both the source's people and the upstream
    // query's result nodes.
    let (left, left_results) = query("left", "MATCH (n) RETURN count(n) AS total").await;
    let builder = Graph::builder("bootstrap-graph")
        .fixture_source(Box::new(source))
        .bootstrap_provider(fixture_support::component_name(), Box::new(seed))
        .bind_stream(endpoint("source", "out"), stream("source/out"))
        .connect(
            EdgeDefinition::new(
                endpoint("provider", "snapshot"),
                endpoint("source", "bootstrap"),
            ),
            pipe(),
        );
    let builder = with_query(builder, "upstream", upstream);
    let mut graph = with_query(builder, "left", left)
        .connect(
            EdgeDefinition::new(endpoint("upstream", "out"), endpoint("left", "in")),
            pipe(),
        )
        .build()
        .unwrap();
    let run = graph.start().unwrap();
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        wait_started(&control, &["upstream", "left"]).await;
        assert_eq!(rows(&control, &upstream_results).await, names(&["Alice"]));
        assert_eq!(
            rows(&control, &left_results).await,
            [serde_json::json!({ "total": 2 })]
        );
        let subscribers: Vec<_> = handle
            .requests()
            .into_iter()
            .map(|r| r.subscriber)
            .collect();
        assert!(subscribers.contains(&id("upstream")) && subscribers.contains(&id("left")));
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
}

#[tokio::test(flavor = "current_thread")]
async fn a_restarted_subscriber_keeps_its_view_and_follows_live_changes() {
    let (source, handle) = relay_source();
    let (seed, seeded) = provider("provider", vec![person("a", "Alice", 1)], None);
    let (left, left_results) = query("left", PEOPLE).await;
    let builder = Graph::builder("bootstrap-graph")
        .fixture_source(Box::new(source))
        .bootstrap_provider(fixture_support::component_name(), Box::new(seed))
        .bind_stream(endpoint("source", "out"), stream("source/out"))
        .connect(
            EdgeDefinition::new(
                endpoint("provider", "snapshot"),
                endpoint("source", "bootstrap"),
            ),
            pipe(),
        );
    let mut graph = with_query(builder, "left", left).build().unwrap();
    let run = graph.start().unwrap();
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        wait_started(&control, &["left"]).await;
        handle.live.send(person("b", "Bob", 2)).unwrap();
        eventually!("live change", {
            rows(&control, &left_results).await == names(&["Alice", "Bob"])
        });
        let left = control.component_handle_by_id(&id("left")).unwrap();
        left.stop().await.unwrap();
        left.start().await.unwrap();
        wait_started(&control, &["left"]).await;
        // A restart keeps the volatile query's view (7.2): nothing was
        // sent while it was stopped, so it resumes without a new session.
        assert_eq!(seeded.sessions.lock().unwrap().len(), 1);
        assert_eq!(handle.requests().len(), 1);
        assert_eq!(
            rows(&control, &left_results).await,
            names(&["Alice", "Bob"])
        );
        handle.live.send(person("c", "Carol", 3)).unwrap();
        eventually!("live change after restart", {
            rows(&control, &left_results).await == names(&["Alice", "Bob", "Carol"])
        });
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
}

#[tokio::test(flavor = "current_thread")]
async fn a_failing_provider_fails_the_subscriber_bootstrap_with_its_reason() {
    let (source, _handle) = relay_source();
    let (seed, _seeded) = provider("provider", Vec::new(), Some("snapshot store unavailable"));
    let (left, _left_results) = query("left", PEOPLE).await;
    let builder = Graph::builder("bootstrap-graph")
        .fixture_source(Box::new(source))
        .bootstrap_provider(fixture_support::component_name(), Box::new(seed))
        .bind_stream(endpoint("source", "out"), stream("source/out"))
        .connect(
            EdgeDefinition::new(
                endpoint("provider", "snapshot"),
                endpoint("source", "bootstrap"),
            ),
            pipe(),
        );
    let mut graph = with_query(builder, "left", left).build().unwrap();
    let run = graph.start().unwrap();
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        let error = tokio::time::timeout(
            Duration::from_secs(10),
            control
                .component_handle_by_id(&id("left"))
                .unwrap()
                .wait_started(),
        )
        .await
        .expect("bootstrap failure must not hang")
        .expect_err("bootstrap failure must fail the subscriber");
        let rendered = format!("{error:#} {error:?}");
        assert!(
            rendered.contains("snapshot store unavailable"),
            "missing provider reason: {rendered}"
        );
        control.cancel();
    });
    assert!(result.is_err());
}

#[tokio::test(flavor = "current_thread")]
async fn a_late_subscriber_gets_its_own_snapshot_while_live_changes_continue() {
    late_subscription_during_scan(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_over_budget_subscription_cancels_its_scan_without_stopping_the_live_branch() {
    late_subscription_during_scan(true).await;
}

async fn late_subscription_during_scan(exhaust_window: bool) {
    let (source, handle) = relay_source();
    let (seed, seeded) = provider("provider", vec![person("a", "Alice", 1)], None);
    let (left, left_results) = query("left", PEOPLE).await;
    let (right, right_results) = query("right", PEOPLE).await;
    let right = right.auto_reset();
    let builder = Graph::builder("bootstrap-graph")
        .fixture_source(Box::new(source))
        .bootstrap_provider(fixture_support::component_name(), Box::new(seed))
        .bind_stream(endpoint("source", "out"), stream("source/out"))
        .connect(
            EdgeDefinition::new(
                endpoint("provider", "snapshot"),
                endpoint("source", "bootstrap"),
            ),
            pipe(),
        );
    let mut graph = with_query(builder, "left", left).build().unwrap();
    let run = graph.start().unwrap();
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        wait_started(&control, &["left"]).await;
        for (key, name, time) in [("b", "Bob", 2), ("c", "Carol", 3)] {
            handle.live.send(person(key, name, time)).unwrap();
        }
        eventually!("live changes", {
            rows(&control, &left_results).await == names(&["Alice", "Bob", "Carol"])
        });

        let right_handle = control
            .add_component(
                right
                    .addition("right")
                    .bind_stream(port("out"), stream("right/out"))
                    .auto_start(false),
            )
            .await
            .unwrap();
        control
            .add_component(
                ComponentAddition::new(
                    ComponentName::try_new("right-reaction").unwrap(),
                    ConstructedComponent::reaction(Box::new(reaction("right-reaction"))),
                )
                .auto_start(false),
            )
            .await
            .unwrap();
        for (from, to) in [
            (endpoint("source", "out"), endpoint("right", "in")),
            (endpoint("right", "out"), endpoint("right-reaction", "in")),
        ] {
            let mut policy = RelationshipPolicy::default();
            if exhaust_window && to == endpoint("right", "in") {
                policy.bootstrap_window.max_envelopes = NonZeroUsize::new(1).unwrap();
            }
            let report = control
                .connect(
                    EdgeDefinition::new(from, to),
                    Box::new(BoundedPipeConfig { capacity: 1 }),
                    policy,
                )
                .await
                .unwrap();
            assert!(report.committed, "{report:?}");
        }
        control
            .component_handle_by_id(&id("right-reaction"))
            .unwrap()
            .start()
            .await
            .unwrap();
        let pause = Arc::new(ScanPause::default());
        *seeded.pause.lock().unwrap() = Some((id("right"), pause.clone()));
        let (started, ()) = tokio::join!(right_handle.start(), async {
            tokio::time::timeout(Duration::from_secs(10), pause.captured.notified())
                .await
                .expect("subscribing reader captured its seed");
            for (key, name, time) in [("d", "Dan", 4), ("e", "Eve", 5), ("f", "Finn", 6)] {
                handle.live.send(person(key, name, time)).unwrap();
            }
            eventually!(
                "active subscriber passes the subscribing pipe's capacity before release",
                rows(&control, &left_results).await
                    == names(&["Alice", "Bob", "Carol", "Dan", "Eve", "Finn"])
            );
            if exhaust_window {
                // Do not unblock the provider: the failed reader must release it.
                tokio::time::timeout(Duration::from_secs(5), pause.stopped.notified())
                    .await
                    .expect("abandoned provider must stop while its scan is paused");
            } else {
                pause.release.notify_one();
            }
        });
        if exhaust_window {
            assert!(
                started.is_err(),
                "lost live data cannot produce a successful handoff"
            );
            let failure = right_handle
                .wait_started()
                .await
                .expect_err("late subscriber must fail");
            assert!(
                format!("{failure:#}").contains("bootstrap live suffix exceeded"),
                "{failure:#}"
            );
            let observed = right_handle.observed().unwrap();
            assert!(!observed.started);
            assert_eq!(
                observed.failure.as_ref().map(|failure| failure.disposition),
                Some(FailureDisposition::Retryable),
                "the next start reads a new starting state"
            );
            handle.live.send(person("g", "Gail", 7)).unwrap();
            eventually!("active subscriber continues after sibling overflows", {
                rows(&control, &left_results).await
                    == names(&["Alice", "Bob", "Carol", "Dan", "Eve", "Finn", "Gail"])
            });
            // Starting again captures a new suffix within the same limit and
            // reads a new starting state. This fixture's snapshot is its
            // static seed, so the new state is the seed, not the live rows.
            let sessions = seeded.sessions.lock().unwrap().len();
            *seeded.pause.lock().unwrap() = None;
            right_handle.stop().await.unwrap();
            right_handle.start().await.unwrap();
            wait_started(&control, &["right"]).await;
            assert_eq!(
                seeded.sessions.lock().unwrap().len(),
                sessions + 1,
                "the restart reads a new starting state"
            );
            handle.live.send(person("h", "Hana", 8)).unwrap();
            eventually!(
                "the recaptured subscriber follows live changes",
                rows(&control, &right_results).await == names(&["Alice", "Hana"])
            );
            control.cancel();
            return;
        }
        started.unwrap();
        wait_started(&control, &["right"]).await;

        // The late subscriber's snapshot covers the live changes emitted before
        // it subscribed; its handover boundary is its own.
        let handovers = handle.handovers();
        assert_eq!(handovers.len(), 2);
        assert_eq!(handovers[0].0, id("left"));
        assert_eq!(handovers[0].2, 0);
        assert_eq!(handovers[1].0, id("right"));
        assert_eq!(handovers[1].2, 2);
        assert_eq!(seeded.sessions.lock().unwrap().len(), 2);
        eventually!(
            "late subscriber keeps the change made during its scan",
            rows(&control, &right_results).await == names(&["Alice", "Dan", "Eve", "Finn"])
        );
        handle.live.send(person("g", "Gail", 7)).unwrap();
        eventually!("live change for both subscribers after handoff", {
            rows(&control, &left_results).await
                == names(&["Alice", "Bob", "Carol", "Dan", "Eve", "Finn", "Gail"])
                && rows(&control, &right_results).await
                    == names(&["Alice", "Dan", "Eve", "Finn", "Gail"])
        });
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
}

fn rejected(builder: GraphBuilder, expected: &str) {
    match builder.build() {
        Ok(_) => panic!("accepted invalid bootstrap wiring: {expected}"),
        Err(error) => {
            let rendered = format!("{error:#} {error:?}").to_lowercase();
            assert!(rendered.contains(expected), "{expected}: {rendered}");
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn graph_validation_rejects_invalid_bootstrap_wiring() {
    async fn base() -> GraphBuilder {
        let (source, _) = relay_source();
        let (left, _) = query("left", PEOPLE).await;
        with_query(
            Graph::builder("bootstrap-graph")
                .fixture_source(Box::new(source))
                .bind_stream(endpoint("source", "out"), stream("source/out")),
            "left",
            left,
        )
    }

    // A bootstrap output never feeds a data input, and vice versa.
    rejected(
        base().await.connect(
            EdgeDefinition::new(endpoint("source", "snapshot"), endpoint("left", "in")),
            pipe(),
        ),
        "bootstrap",
    );
    let (data, _) = query("upstream", PEOPLE).await;
    rejected(
        with_query(base().await, "upstream", data).connect(
            EdgeDefinition::new(endpoint("upstream", "out"), endpoint("left", "bootstrap")),
            pipe(),
        ),
        "bootstrap",
    );

    // A local provider and the inputs' bootstrap outputs are exclusive.
    let (seed, _) = provider("local", Vec::new(), None);
    rejected(
        base()
            .await
            .bootstrap_provider(fixture_support::component_name(), Box::new(seed))
            .connect(
                EdgeDefinition::new(endpoint("local", "snapshot"), endpoint("left", "bootstrap")),
                pipe(),
            )
            .connect(
                EdgeDefinition::new(
                    endpoint("source", "snapshot"),
                    endpoint("left", "bootstrap"),
                ),
                pipe(),
            ),
        "provider attachment",
    );

    // A subscriber bootstraps only from producers whose data it consumes.
    let (upstream, _) = query("upstream", PEOPLE).await;
    rejected(
        with_query(base().await, "upstream", upstream).connect(
            EdgeDefinition::new(
                endpoint("upstream", "snapshot"),
                endpoint("left", "bootstrap"),
            ),
            pipe(),
        ),
        "provider attachment",
    );

    // A source's bootstrap input accepts only a local provider.
    let (other, _) = query("upstream", PEOPLE).await;
    rejected(
        with_query(base().await, "upstream", other).connect(
            EdgeDefinition::new(
                endpoint("upstream", "snapshot"),
                endpoint("source", "bootstrap"),
            ),
            pipe(),
        ),
        "bootstrap",
    );

    // Providers declare only bootstrap outputs.
    let descriptor = ComponentDescriptor::try_new(
        id("provider"),
        vec![graph_change_port("out", PortDirection::Output, false)],
    )
    .unwrap();
    assert!(BootstrapProviderComponent::with_descriptor(
        descriptor,
        Arc::new(|_: &BootstrapRequest| anyhow::bail!("unused")),
    )
    .is_err());

    // Unused ports are valid; they create no connection or bootstrap wait.
    assert!(base().await.build().is_ok());
}

#[tokio::test(flavor = "current_thread")]
async fn bootstrap_nodes_and_edges_are_inspectable_like_other_components() {
    let (source, _) = relay_source();
    let (seed, _) = provider("provider", Vec::new(), None);
    let graph = Graph::builder("bootstrap-graph")
        .fixture_source(Box::new(source))
        .bootstrap_provider(fixture_support::component_name(), Box::new(seed))
        .bind_stream(endpoint("source", "out"), stream("source/out"))
        .fixture_reaction(Box::new(TestReaction {
            descriptor: ComponentDescriptor::try_new(
                id("left-reaction"),
                vec![graph_change_port("in", PortDirection::Input, false)],
            )
            .unwrap(),
        }))
        .connect(
            EdgeDefinition::new(endpoint("source", "out"), endpoint("left-reaction", "in")),
            pipe(),
        )
        .connect(
            EdgeDefinition::new(
                endpoint("provider", "snapshot"),
                endpoint("source", "bootstrap"),
            ),
            pipe(),
        )
        .build()
        .unwrap();
    let snapshot = graph.snapshot();
    let node = snapshot
        .nodes
        .iter()
        .find(|node| node.descriptor.id() == &id("provider"))
        .expect("bootstrap provider node");
    assert_eq!(node.role, ComponentRole::BootstrapProvider);
    assert!(snapshot.edges.iter().any(|edge| edge.definition
        == EdgeDefinition::new(
            endpoint("provider", "snapshot"),
            endpoint("source", "bootstrap")
        )));
    assert!(snapshot.is_bootstrap_relationship(&EdgeDefinition::new(
        endpoint("provider", "snapshot"),
        endpoint("source", "bootstrap"),
    )));
}

/// A reaction that runs its bootstrap session by hand and records every raw
/// envelope its bootstrap edge delivers.
struct Probe {
    descriptor: ComponentDescriptor,
    control: Option<ComponentControl>,
    ports: Arc<Mutex<Option<BootstrapPorts>>>,
    seen: Arc<Mutex<Vec<BootstrapSessionId>>>,
    own: Arc<Mutex<Option<BootstrapSessionId>>>,
}

fn probe(name: &str) -> Probe {
    Probe {
        descriptor: ComponentDescriptor::try_new(
            id(name),
            vec![
                graph_change_port("in", PortDirection::Input, false),
                graph_change_port("bootstrap", PortDirection::Input, true),
            ],
        )
        .unwrap(),
        control: None,
        ports: Arc::default(),
        seen: Arc::default(),
        own: Arc::default(),
    }
}

#[async_trait]
impl Component for Probe {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn bind_control(&mut self, control: ComponentControl) {
        self.control = Some(control);
    }
    fn bind_bootstrap(&mut self, ports: BootstrapPorts) {
        *self.ports.lock().unwrap() = Some(ports);
    }
    async fn start(&mut self, _context: &StartContext) -> anyhow::Result<()> {
        let ports = self.ports.lock().unwrap().clone().unwrap();
        let edge = ports.inputs().pop().unwrap();
        let reader = BootstrapSessionReader::new(ports.clone(), edge.clone());
        *self.own.lock().unwrap() = Some(reader.session());
        reader
            .request(self.control.as_ref().unwrap(), false, None, None)
            .await?;
        loop {
            let envelope = ports.receive(&edge).await?.unwrap();
            let marker = BootstrapMarker::of(&envelope)?.unwrap();
            self.seen.lock().unwrap().push(marker.session);
            if matches!(marker.event, BootstrapSessionEvent::Complete { .. }) {
                return Ok(());
            }
        }
    }
    drasi_lib::passive_component_lifecycle!(@hook stop, StopContext);
    drasi_lib::passive_component_lifecycle!(@hook initialize, InitializeContext);
    drasi_lib::passive_component_lifecycle!(@hook pause, PauseContext);
    drasi_lib::passive_component_lifecycle!(@hook resume, ResumeContext);
    drasi_lib::passive_component_lifecycle!(@hook dispose, DisposeContext);
}

#[async_trait]
impl Reaction for Probe {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, _input: InputEnvelope) -> anyhow::Result<()> {
        Ok(())
    }
}

#[tokio::test(flavor = "current_thread")]
async fn bootstrap_replies_are_delivered_only_on_the_requesting_edge() {
    let (source, _handle) = relay_source();
    let (seed, _seeded) = provider("provider", vec![person("a", "Alice", 1)], None);
    let mut builder = Graph::builder("bootstrap-graph")
        .fixture_source(Box::new(source))
        .bootstrap_provider(fixture_support::component_name(), Box::new(seed))
        .bind_stream(endpoint("source", "out"), stream("source/out"))
        .connect(
            EdgeDefinition::new(
                endpoint("provider", "snapshot"),
                endpoint("source", "bootstrap"),
            ),
            pipe(),
        );
    let mut probes = Vec::new();
    for name in ["left", "right"] {
        let probe = probe(name);
        probes.push((probe.ports.clone(), probe.seen.clone(), probe.own.clone()));
        builder = builder.fixture_reaction(Box::new(probe)).connect(
            EdgeDefinition::new(endpoint("source", "out"), endpoint(name, "in")),
            pipe(),
        );
    }
    let mut graph = builder.build().unwrap();
    let run = graph.start().unwrap();
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        wait_started(&control, &["left", "right"]).await;
        for (ports, seen, own) in &probes {
            let own = own.lock().unwrap().unwrap();
            // Begin, one record and completion: nothing from the other session.
            assert_eq!(*seen.lock().unwrap(), vec![own; 3]);
            let ports = ports.lock().unwrap().clone().unwrap();
            let edge = ports.inputs().pop().unwrap();
            assert!(
                tokio::time::timeout(Duration::from_millis(100), ports.receive(&edge))
                    .await
                    .is_err(),
                "another subscriber's session reached this edge"
            );
        }
        let sessions: Vec<_> = probes
            .iter()
            .map(|(_, _, own)| own.lock().unwrap().unwrap())
            .collect();
        assert_ne!(sessions[0], sessions[1]);
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
}

#[tokio::test(flavor = "current_thread")]
async fn a_first_start_holds_live_changes_until_the_first_boundary() {
    let (mut source, handle) = relay_source();
    source.hold = true;
    let (seed, _seeded) = provider("provider", vec![person("a", "Alice", 1)], None);
    let (left, left_results) = query("left", PEOPLE).await;
    // Sent before any subscriber bootstrapped: held until the first boundary.
    handle.live.send(person("b", "Bob", 2)).unwrap();
    let builder = Graph::builder("bootstrap-graph")
        .fixture_source(Box::new(source))
        .bootstrap_provider(fixture_support::component_name(), Box::new(seed))
        .bind_stream(endpoint("source", "out"), stream("source/out"))
        .connect(
            EdgeDefinition::new(
                endpoint("provider", "snapshot"),
                endpoint("source", "bootstrap"),
            ),
            pipe(),
        );
    let mut graph = with_query(builder, "left", left).build().unwrap();
    let run = graph.start().unwrap();
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        wait_started(&control, &["left"]).await;
        eventually!("held live change", {
            rows(&control, &left_results).await == names(&["Alice", "Bob"])
        });
        // Nothing was emitted before the first session's handover boundary.
        let handovers = handle.handovers();
        assert_eq!(handovers.len(), 1);
        assert_eq!(handovers[0].2, 0);
        assert!(!handle.relay.relay.is_live_held());
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
}

/// Persistent subscriber state recording every write.
#[derive(Default)]
struct DurableState {
    writes: Mutex<Vec<bytes::Bytes>>,
    second: Option<Arc<SecondIntent>>,
}

#[derive(Default)]
struct SecondIntent {
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
    committed: std::sync::atomic::AtomicBool,
    effects: AtomicU64,
    reject: bool,
}

#[async_trait]
impl BootstrapState for DurableState {
    fn durability(&self) -> drasi_core::interface::StorageDurability {
        drasi_core::interface::StorageDurability::LOCAL_PROCESS_RESTART
    }
    async fn read(&self) -> anyhow::Result<Option<bytes::Bytes>> {
        Ok(self.writes.lock().unwrap().last().cloned())
    }
    async fn write(&self, state: bytes::Bytes) -> anyhow::Result<()> {
        let second = self
            .second
            .as_ref()
            .filter(|_| self.writes.lock().unwrap().len() == 1);
        if let Some(gate) = second {
            gate.entered.notify_one();
            gate.release.notified().await;
            anyhow::ensure!(!gate.reject, "injected subscriber checkpoint failure");
        }
        self.writes.lock().unwrap().push(state);
        if let Some(gate) = second {
            gate.committed.store(true, Ordering::SeqCst);
        }
        Ok(())
    }
}

/// A provider that records its handover in durable state before its first
/// record, as a provider creating an external snapshot resource does.
struct Handover {
    seen: Arc<Mutex<Vec<Option<bytes::Bytes>>>>,
    token: &'static str,
    second: Option<Arc<SecondIntent>>,
}

#[async_trait]
impl SubscriberBootstrapProvider for Handover {
    async fn snapshot(&self) -> anyhow::Result<BootstrapSnapshot> {
        anyhow::bail!("requires state")
    }
    async fn prepare_with_state(
        &self,
        state: &dyn BootstrapState,
    ) -> anyhow::Result<BootstrapPreparation> {
        let saved = state.read().await?;
        self.seen.lock().unwrap().push(saved);
        Ok(BootstrapPreparation::Ready)
    }
    async fn snapshot_with_state(
        &self,
        state: &dyn BootstrapState,
    ) -> anyhow::Result<BootstrapSnapshot> {
        state
            .write(bytes::Bytes::from_static(self.token.as_bytes()))
            .await?;
        if let Some(gate) = &self.second {
            gate.effects.fetch_add(1, Ordering::SeqCst);
            anyhow::ensure!(
                gate.committed.load(Ordering::SeqCst),
                "external effect before subscriber commit"
            );
        }
        Ok(BootstrapSnapshot {
            changes: Box::pin(futures::stream::iter(vec![
                GraphChangeCodec::encode_change(
                    person("a", "Alice", 1),
                    stream(self.token),
                    1,
                    None,
                )
                .map_err(anyhow::Error::from),
            ])),
            watermarks: Vec::new(),
        })
    }
}

/// A reaction that bootstraps a persistent subscriber through its bootstrap edge.
struct DurableProbe {
    descriptor: ComponentDescriptor,
    control: Option<ComponentControl>,
    ports: Option<BootstrapPorts>,
    state: Arc<DurableState>,
    first_write_before_records: Arc<Mutex<Option<bool>>>,
}

#[async_trait]
impl Component for DurableProbe {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn bind_control(&mut self, control: ComponentControl) {
        self.control = Some(control);
    }
    fn bind_bootstrap(&mut self, ports: BootstrapPorts) {
        self.ports = Some(ports);
    }
    async fn start(&mut self, _context: &StartContext) -> anyhow::Result<()> {
        use futures::StreamExt as _;
        for _ in 0..2 {
            let provider = PipeBootstrapProvider::new(
                "bootstrap-graph",
                self.ports.clone().unwrap(),
                self.control.clone().unwrap(),
                None,
            )?;
            assert_eq!(
                provider.prepare_with_state(self.state.as_ref()).await?,
                BootstrapPreparation::Ready
            );
            let mut snapshot = provider.open_snapshot(self.state.clone()).await?;
            let written = !self.state.writes.lock().unwrap().is_empty();
            let mut records = 0;
            while let Some(record) = snapshot.changes.next().await {
                record?;
                records += 1;
            }
            assert_eq!(records, self.ports.as_ref().unwrap().inputs().len());
            drop(snapshot);
            provider.complete_snapshot().await?;
            if let Some(state) = provider.completion_state()? {
                self.state.write(state).await?;
            }
            self.first_write_before_records
                .lock()
                .unwrap()
                .get_or_insert(written);
        }
        Ok(())
    }
    drasi_lib::passive_component_lifecycle!(@hook stop, StopContext);
    drasi_lib::passive_component_lifecycle!(@hook initialize, InitializeContext);
    drasi_lib::passive_component_lifecycle!(@hook pause, PauseContext);
    drasi_lib::passive_component_lifecycle!(@hook resume, ResumeContext);
    drasi_lib::passive_component_lifecycle!(@hook dispose, DisposeContext);
}

#[async_trait]
impl Reaction for DurableProbe {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, _input: InputEnvelope) -> anyhow::Result<()> {
        Ok(())
    }
}

#[tokio::test(flavor = "current_thread")]
async fn provider_state_is_retained_by_a_persistent_subscriber_and_replayed() {
    let (source, _handle) = relay_source();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let durable = BootstrapProviderComponent::new(id("provider"), {
        let seen = seen.clone();
        Arc::new(move |_: &BootstrapRequest| {
            Ok(Arc::new(Handover {
                seen: seen.clone(),
                token: "slot-1",
                second: None,
            }) as Arc<dyn SubscriberBootstrapProvider>)
        })
    })
    .unwrap();
    let state = Arc::new(DurableState::default());
    let before = Arc::new(Mutex::new(None));
    let subscriber = DurableProbe {
        descriptor: ComponentDescriptor::try_new(
            id("durable"),
            vec![
                graph_change_port("in", PortDirection::Input, false),
                graph_change_port("spare", PortDirection::Input, false),
                graph_change_port("bootstrap", PortDirection::Input, true)
                    .for_data_port(port("in")),
            ],
        )
        .unwrap(),
        control: None,
        ports: None,
        state: state.clone(),
        first_write_before_records: before.clone(),
    };
    let mut graph = Graph::builder("bootstrap-graph")
        .fixture_source(Box::new(source))
        .bootstrap_provider(fixture_support::component_name(), Box::new(durable))
        .fixture_reaction(Box::new(subscriber))
        .bind_stream(endpoint("source", "out"), stream("source/out"))
        .connect(
            EdgeDefinition::new(endpoint("source", "out"), endpoint("durable", "in")),
            pipe(),
        )
        .connect(
            EdgeDefinition::new(
                endpoint("provider", "snapshot"),
                endpoint("source", "bootstrap"),
            ),
            pipe(),
        )
        .build()
        .unwrap();
    let run = graph.start().unwrap();
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        wait_started(&control, &["durable"]).await;
        // The handover reached durable state before any record was consumed.
        assert_eq!(*before.lock().unwrap(), Some(true));
        // The first session started fresh; the second got the retained handover.
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0], None);
        assert_eq!(seen[1], Some(bytes::Bytes::from_static(b"slot-1")));
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
}

async fn second_provider_intent(transfer: StateTransfer, reject: bool) -> anyhow::Result<()> {
    let gate = Arc::new(SecondIntent {
        reject,
        ..Default::default()
    });
    let state = Arc::new(DurableState {
        second: Some(gate.clone()),
        ..Default::default()
    });
    let probe = DurableProbe {
        descriptor: ComponentDescriptor::try_new(
            id("durable"),
            vec![
                graph_change_port("in", PortDirection::Input, false),
                graph_change_port("bootstrap", PortDirection::Input, true),
            ],
        )?,
        control: None,
        ports: None,
        state,
        first_write_before_records: Default::default(),
    };
    let mut builder = Graph::builder("bootstrap-graph").fixture_reaction(Box::new(probe));
    let mut history = Vec::new();
    let mut keep_live = Vec::new();
    for (source, provider, token, second) in [
        ("source", "provider", "slot-1", None),
        (
            "second-source",
            "second-provider",
            "slot-2",
            Some(gate.clone()),
        ),
    ] {
        let (relay, live) = named_relay_source(source);
        keep_live.push(live);
        let seen = Arc::new(Mutex::new(Vec::new()));
        history.push((seen.clone(), token));
        let provider_node = BootstrapProviderComponent::new(
            id(provider),
            Arc::new(move |_| {
                Ok(Arc::new(Handover {
                    seen: seen.clone(),
                    token,
                    second: second.clone(),
                }))
            }),
        )?;
        let data = EdgeDefinition::new(endpoint(source, "out"), endpoint("durable", "in"));
        builder = builder
            .fixture_source(Box::new(relay))
            .bootstrap_provider(fixture_support::component_name(), Box::new(provider_node))
            .bind_stream(endpoint(source, "out"), stream(&format!("{source}/out")))
            .connect(
                EdgeDefinition::new(
                    endpoint(provider, "snapshot"),
                    endpoint(source, "bootstrap"),
                ),
                pipe(),
            )
            .connect(data.clone(), pipe())
            .relationship_policy(
                data,
                RelationshipPolicy {
                    state_transfer: transfer,
                    ..Default::default()
                },
            );
    }
    let mut graph = builder.build()?;
    let run = graph.start()?;
    let control = run.control();
    let (result, check) = tokio::join!(run, async {
        let check = tokio::time::timeout(Duration::from_secs(8), async {
            gate.entered.notified().await;
            assert_eq!(
                gate.effects.load(Ordering::SeqCst),
                0,
                "receiving an intent is not a commit"
            );
            gate.release.notify_one();
            let started = control
                .component_handle_by_id(&id("durable"))?
                .wait_started()
                .await;
            if reject {
                let failure = started.expect_err("failed checkpoint must fail bootstrap");
                anyhow::ensure!(
                    format!("{failure:#}").contains("injected subscriber checkpoint failure"),
                    "{failure:#}"
                );
                assert_eq!(gate.effects.load(Ordering::SeqCst), 0);
            } else {
                started?;
                assert_eq!(gate.effects.load(Ordering::SeqCst), 2);
                for (seen, token) in history {
                    assert_eq!(
                        *seen.lock().unwrap(),
                        [None, Some(bytes::Bytes::from_static(token.as_bytes()))]
                    );
                }
            }
            anyhow::Ok(())
        })
        .await;
        control.cancel();
        check
    });
    check??;
    anyhow::ensure!(
        result.is_err(),
        "graph should end by cancellation or failed start"
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn second_relayed_provider_waits_for_its_own_committed_intent() -> anyhow::Result<()> {
    second_provider_intent(StateTransfer::Stream, false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_second_checkpoint_cannot_release_a_file_bootstrap_provider() -> anyhow::Result<()>
{
    second_provider_intent(
        StateTransfer::TemporaryFile {
            max_file_bytes: std::num::NonZeroU64::new(1024 * 1024).expect("file quota"),
        },
        true,
    )
    .await
}

/// A provider node whose start waits for a release, so bootstrap requests can
/// arrive before it runs.
struct DelayedProvider {
    inner: BootstrapProviderComponent,
    release: Arc<tokio::sync::Notify>,
}

#[async_trait]
impl Component for DelayedProvider {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        self.inner.descriptor()
    }
    fn bind_bootstrap(&mut self, ports: BootstrapPorts) {
        self.inner.bind_bootstrap(ports);
    }
    fn control_handler(&self) -> Option<Arc<dyn ControlHandler>> {
        self.inner.control_handler()
    }
    async fn initialize(&mut self, context: &InitializeContext) -> anyhow::Result<()> {
        self.inner.initialize(context).await
    }
    async fn start(&mut self, context: &StartContext) -> anyhow::Result<()> {
        self.release.notified().await;
        self.inner.start(context).await
    }
    async fn pause(&mut self, context: &PauseContext) -> anyhow::Result<()> {
        self.inner.pause(context).await
    }
    async fn resume(&mut self, context: &ResumeContext) -> anyhow::Result<()> {
        self.inner.resume(context).await
    }
    async fn stop(&mut self, context: &StopContext) -> anyhow::Result<()> {
        self.inner.stop(context).await
    }
    async fn dispose(&mut self, context: &DisposeContext) -> anyhow::Result<()> {
        self.inner.dispose(context).await
    }
}

impl BootstrapProvider for DelayedProvider {}

#[tokio::test(flavor = "current_thread")]
async fn a_request_before_the_provider_starts_waits_for_it() {
    let (source, handle) = relay_source();
    let (seed, seeded) = provider("provider", vec![person("a", "Alice", 1)], None);
    let release = Arc::new(tokio::sync::Notify::new());
    let delayed = DelayedProvider {
        inner: seed,
        release: release.clone(),
    };
    let (left, left_results) = query("left", PEOPLE).await;
    let builder = Graph::builder("bootstrap-graph")
        .fixture_source(Box::new(source))
        .bootstrap_provider(fixture_support::component_name(), Box::new(delayed))
        .bind_stream(endpoint("source", "out"), stream("source/out"))
        .connect(
            EdgeDefinition::new(
                endpoint("provider", "snapshot"),
                endpoint("source", "bootstrap"),
            ),
            pipe(),
        );
    let mut graph = with_query(builder, "left", left).build().unwrap();
    let run = graph.start().unwrap();
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        // The source relays the subscriber's request before the provider runs.
        eventually!("relayed request", !handle.requests().is_empty());
        tokio::time::sleep(Duration::from_millis(50)).await;
        // The waiting query has not started, so it serves no rows yet.
        assert!(plugin_query::snapshot_within(
            &control,
            &left_results.id,
            Duration::from_millis(50)
        )
        .await
        .map_or(true, |snapshot| snapshot.rows.is_empty()));
        release.notify_one();
        wait_started(&control, &["provider", "left"]).await;
        assert_eq!(rows(&control, &left_results).await, names(&["Alice"]));
        assert_eq!(seeded.sessions.lock().unwrap().len(), 1);
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
}
