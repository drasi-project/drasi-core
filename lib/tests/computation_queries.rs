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

#![cfg(test)]

#[path = "support/mod.rs"]
mod fixture_support;
use fixture_support::FixtureGraphBuilderExt as _;

#[path = "query_support/mod.rs"]
mod query_support;

use std::{
    collections::VecDeque,
    num::NonZeroUsize,
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use drasi_core::{
    computation::{ComputationIndexProvider, InMemoryComputationProvider},
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
};
use drasi_lib::{channels::ResultDiff, computation::v1::*};

struct Source {
    descriptor: ComponentDescriptor,
    events: VecDeque<OutputEnvelope>,
    progress: Option<Arc<ConsumerProgressSet>>,
    positions: Option<Arc<InputPositionPolicy>>,
    keep_alive: bool,
    lifecycle: Arc<SourceLifecycle>,
    stop_gate: Option<Arc<StopGate>>,
}

#[derive(Default)]
struct SourceLifecycle {
    starts: std::sync::atomic::AtomicUsize,
    stops: std::sync::atomic::AtomicUsize,
}

#[derive(Default)]
struct StopGate {
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}
#[async_trait]
impl ComputationComponent for Source {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn recovery_contract(&self) -> ComponentRecovery {
        self.progress
            .as_ref()
            .map_or_else(ComponentRecovery::default, |progress| {
                match &self.positions {
                    Some(policy) => ComponentRecovery::default()
                        .with_consumer_positions(progress.clone(), policy.clone()),
                    None => ComponentRecovery::default().with_consumer_progress(progress.clone()),
                }
            })
    }
    async fn start(
        &mut self,
        _context: &drasi_lib::computation::v1::StartContext,
    ) -> anyhow::Result<()> {
        self.lifecycle
            .starts
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
    async fn stop(
        &mut self,
        _context: &drasi_lib::computation::v1::StopContext,
    ) -> anyhow::Result<()> {
        if let Some(gate) = &self.stop_gate {
            gate.entered.notify_one();
            gate.release.notified().await;
            self.stop_gate = None;
        }
        self.lifecycle
            .stops
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
    drasi_lib::passive_component_lifecycle!(@hook initialize, InitializeContext);
    drasi_lib::passive_component_lifecycle!(@hook pause, PauseContext);
    drasi_lib::passive_component_lifecycle!(@hook resume, ResumeContext);
    async fn dispose(
        &mut self,
        context: &drasi_lib::computation::v1::DisposeContext,
    ) -> anyhow::Result<()> {
        if context.erases_owned_state() {
            anyhow::bail!("this component does not support permanent state removal");
        }
        Ok(())
    }
}
#[async_trait]
impl EnvelopeSource for Source {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        if self.keep_alive && self.events.is_empty() {
            std::future::pending::<()>().await;
        }
        Ok(self.events.pop_front())
    }
}

struct Sink {
    descriptor: ComponentDescriptor,
    events: Arc<Mutex<Vec<ChangeEnvelope>>>,
}
#[async_trait]
impl ComputationComponent for Sink {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl EnvelopeSink for Sink {
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        self.events.lock().expect("results").push(input.envelope);
        Ok(())
    }
}

fn id(value: &str) -> ComponentId {
    fixture_support::component_id(match value {
        "query" => 1,
        "floor" => 2,
        "building" => 3,
        "source" => 4,
        "left" => 5,
        "right" => 6,
        "another-source" => 7,
        "relay" => 8,
        "sink" => 9,
        "ahead" => 10,
        "left-one" => 11,
        "left-two" => 12,
        "right-one" => 13,
        "right-two" => 14,
        "ahead-sink" => 15,
        "joining" => 16,
        "joining-sink" => 17,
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

fn person(name: &str, update: bool, time: u64) -> SourceChange {
    let element = Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new("people", "one"),
            labels: Arc::from([Arc::from("Person")]),
            effective_from: time,
        },
        properties: ElementPropertyMap::from(serde_json::json!({ "name": name })),
    };
    if update {
        SourceChange::update(element)
    } else {
        SourceChange::Insert { element }
    }
}

fn definition(query: &str) -> ContinuousQueryDefinition {
    ContinuousQueryDefinition {
        graph_id: "query-graph".into(),
        id: id("query"),
        query: query.into(),
        language: ComputationQueryLanguage::Cypher,
        output_stream: stream("query/out"),
        outbox_capacity: NonZeroUsize::new(8).expect("capacity"),
    }
}

fn room(name: &str, value: i64, time: u64) -> SourceChange {
    SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("rooms", name),
                labels: Arc::from([Arc::from("Room")]),
                effective_from: time,
            },
            properties: ElementPropertyMap::from(serde_json::json!({"value":value})),
        },
    }
}

/// Wait until `condition` holds, polling the running graph's observations.
async fn eventually(what: &str, mut condition: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(15), async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

/// Run `builder` until `observe` finishes, then cancel it. A run whose
/// components were all stopped gracefully ends by itself.
async fn observe<T>(
    builder: ComputationGraphBuilder,
    observe: impl FnOnce(GraphControl) -> futures::future::BoxFuture<'static, T>,
) -> T {
    let mut graph = builder.build().expect("graph");
    let run = graph.start().expect("scope");
    let control = run.control();
    let observation = observe(control.clone());
    let (result, observed) = tokio::join!(run, async move {
        let observed = observation.await;
        control.cancel();
        observed
    });
    assert!(
        matches!(result, Ok(()) | Err(GraphError::Cancelled)),
        "{result:?}"
    );
    observed
}

/// Chain a floor total's result nodes, without a format adapter, into a
/// building query, both run by the query plugin. Returns the building
/// query's published changes once its total is `expected`.
async fn result_nodes_chain_into_another_query(
    floor: ContinuousQueryDefinition,
    floor_bindings: plugin_query::Bindings,
    building_query: &str,
    rooms: Vec<(SourceChange, u64)>,
    expected: f64,
) -> Vec<ChangeEnvelope> {
    let mut building = definition(building_query);
    building.id = id("building");
    building.output_stream = stream("building/out");
    let catalog = QueryResultsCatalog::new("query-graph").unwrap();
    let building_events = Arc::new(Mutex::new(Vec::new()));
    let mut input = timed_source(rooms);
    input.keep_alive = true;
    let mut builder = ComputationGraph::builder("query-graph")
        .fixture_source(Box::new(input))
        .bind_stream(endpoint("source", "out"), stream("source/out"));
    builder = plugin_query::add(
        builder,
        ComponentName::try_new("floor").unwrap(),
        &floor,
        floor_bindings,
    )
    .unwrap();
    builder = plugin_query::add(
        builder,
        ComponentName::try_new("building").unwrap(),
        &building,
        plugin_query::Bindings::default().catalog(catalog.clone()),
    )
    .unwrap()
    .fixture_sink(Box::new(sink("sink", building_events.clone())))
    .connect(
        EdgeDefinition::new(endpoint("source", "out"), endpoint("floor", "in")),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    )
    .connect(
        EdgeDefinition::new(endpoint("floor", "out"), endpoint("building", "in")),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    )
    .connect(
        EdgeDefinition::new(endpoint("building", "out"), endpoint("sink", "in")),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    );
    let observed = building_events.clone();
    let rows = observe(builder, move |_| {
        Box::pin(async move {
            let expected = serde_json::json!({"total": expected});
            let mut rows = Vec::new();
            tokio::time::timeout(Duration::from_secs(15), async {
                loop {
                    if !observed.lock().unwrap().is_empty() {
                        rows = plugin_query::rows(&catalog, &id("building")).await.unwrap();
                        if rows == [expected.clone()] {
                            break;
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("building total never reached {expected}: {rows:?}"));
            rows
        })
    })
    .await;
    assert_eq!(rows.len(), 1);
    let events = building_events.lock().unwrap().clone();
    events
}

async fn room_totals_chain(second_time: u64) {
    let mut floor = definition("MATCH (n:Room) RETURN sum(n.value) AS total");
    floor.id = id("floor");
    floor.output_stream = stream("floor/out");
    let changes: Vec<_> = result_nodes_chain_into_another_query(
        floor,
        plugin_query::Bindings::default(),
        "MATCH (n:Result) RETURN n.total AS total",
        vec![(room("a", 20, 2000), 2000), (room("b", 10, second_time), second_time)],
        30.0,
    )
    .await
    .iter()
    .flat_map(|event| QueryChangeCodec::to_legacy_result(event).unwrap().results)
    .collect();
    assert!(
        matches!(changes.first(), Some(ResultDiff::Add { data, .. }) if data["total"] == 20.0),
        "{changes:?}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn query_result_nodes_chain_without_a_format_adapter() {
    room_totals_chain(3000).await;
}

#[tokio::test(flavor = "current_thread")]
async fn derived_aggregate_correction_is_not_dropped_for_an_older_business_time() {
    room_totals_chain(1000).await;
}

fn source(changes: Vec<SourceChange>) -> Source {
    timed_source(changes.into_iter().map(|change| (change, 0)).collect())
}

/// A source emitting `changes` on `source/out`, each at its business time in
/// milliseconds (none for zero).
fn timed_source(changes: Vec<(SourceChange, u64)>) -> Source {
    Source {
        progress: None,
        positions: None,
        keep_alive: false,
        lifecycle: Arc::new(SourceLifecycle::default()),
        stop_gate: None,
        descriptor: ComponentDescriptor::try_new(
            id("source"),
            vec![PortDescriptor::new(
                port("out"),
                PortDirection::Output,
                GraphChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
        )
        .expect("source"),
        events: changes
            .into_iter()
            .enumerate()
            .map(|(index, (change, time))| OutputEnvelope {
                execution_context: Default::default(),
                port: port("out"),
                envelope: GraphChangeCodec::encode_change(
                    change,
                    stream("source/out"),
                    index as u64 + 1,
                    (time > 0).then(|| {
                        chrono::DateTime::from_timestamp_millis(time as i64).expect("time")
                    }),
                )
                .expect("graph change"),
            })
            .collect(),
    }
}

fn sink(name: &str, events: Arc<Mutex<Vec<ChangeEnvelope>>>) -> Sink {
    Sink {
        descriptor: ComponentDescriptor::try_new(
            id(name),
            vec![PortDescriptor::new(
                port("in"),
                PortDirection::Input,
                QueryChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
        )
        .expect("sink"),
        events,
    }
}

/// What a running plugin query published and retained.
struct Observed {
    snapshot: QueryResultSnapshot,
    replay: Vec<ChangeEnvelope>,
    output: Vec<ChangeEnvelope>,
}

/// Run `definition` through the query plugin over `changes` until its sink
/// has received `expected` envelopes, then read its results.
async fn run_query(
    definition: ContinuousQueryDefinition,
    provider: Arc<dyn ComputationIndexProvider>,
    changes: Vec<SourceChange>,
    expected: usize,
) -> Observed {
    let catalog = QueryResultsCatalog::new("query-graph").unwrap();
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut input = source(changes);
    input.keep_alive = true;
    let builder = plugin_query::add(
        ComputationGraph::builder("query-graph").fixture_source(Box::new(input)),
        ComponentName::try_new("query").unwrap(),
        &definition,
        plugin_query::Bindings::default()
            .provider(provider)
            .catalog(catalog.clone()),
    )
    .expect("plugin query")
    .fixture_sink(Box::new(sink("sink", events.clone())))
    .bind_stream(endpoint("source", "out"), stream("source/out"))
    .connect(
        EdgeDefinition::new(endpoint("source", "out"), endpoint("query", "in")),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    )
    .connect(
        EdgeDefinition::new(endpoint("query", "out"), endpoint("sink", "in")),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    );
    let observed = events.clone();
    let query = definition.id.clone();
    let (snapshot, replay) = observe(builder, move |control| {
        Box::pin(async move {
            eventually("query output", || {
                observed.lock().unwrap().len() >= expected
            })
            .await;
            let timeout = Duration::from_secs(5);
            let results = (
                catalog.snapshot(&query, timeout).await.expect("snapshot"),
                catalog
                    .replay(&query, 0, timeout)
                    .await
                    .expect("retained output"),
            );
            // The sink can record an output before the query durably confirms
            // its handoff; a cancellation in that window replays the output in
            // a later graph. A graceful stop finishes that confirmation.
            let revision = control.desired_snapshot().revision;
            let report = control
                .stop_components(revision, GraphSelection::All)
                .await
                .expect("stop");
            assert_eq!(report.summary, OperationSummary::Completed, "{report:?}");
            results
        })
    })
    .await;
    let output = events.lock().expect("events").clone();
    Observed {
        snapshot,
        replay,
        output,
    }
}

#[tokio::test(flavor = "current_thread")]
async fn real_cypher_query_runs_inside_computation_graph_with_typed_add_update_delete() {
    let removed = SourceChange::Delete {
        metadata: ElementMetadata {
            reference: ElementReference::new("people", "one"),
            labels: Arc::from([Arc::from("Person")]),
            effective_from: 3000,
        },
    };
    let Observed {
        snapshot,
        replay,
        output,
    } = run_query(
        definition("MATCH (n:Person) RETURN n.name AS name"),
        Arc::new(InMemoryComputationProvider),
        vec![person("Alice", false, 1000), person("Alicia", true, 2000), removed],
        3,
    )
    .await;
    assert_eq!(output.len(), 3);
    let first = QueryChangeCodec::to_legacy_result(&output[0]).expect("projection");
    assert!(matches!(&first.results[0], ResultDiff::Add { data, .. } if data["name"] == "Alice"));
    assert!(matches!(
        QueryChangeCodec::to_legacy_result(&output[1])
            .expect("projection")
            .results[0],
        ResultDiff::Update { .. }
    ));
    assert!(matches!(
        QueryChangeCodec::to_legacy_result(&output[2])
            .expect("projection")
            .results[0],
        ResultDiff::Delete { .. }
    ));
    assert_eq!(snapshot.as_of_sequence, 3);
    assert!(snapshot.rows.is_empty());
    assert_eq!(replay.len(), 3);
}

/// An in-place update applies at the pause boundary even when the query's
/// processing already ended: the graph pauses it before applying.
#[tokio::test(flavor = "current_thread")]
async fn an_exhausted_plugin_query_is_updated_in_place() {
    let definition = definition("MATCH (n:Person) RETURN n.name AS name");
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut graph = plugin_query::add(
        ComputationGraph::builder("query-graph")
            .bind_stream(endpoint("source", "out"), stream("source/out"))
            .fixture_source(Box::new(source(vec![person("Alice", false, 1000)]))),
        ComponentName::try_new("query").unwrap(),
        &definition,
        plugin_query::Bindings::default(),
    )
    .unwrap()
    .fixture_sink(Box::new(sink("sink", events.clone())))
    .connect(
        EdgeDefinition::new(endpoint("source", "out"), endpoint("query", "in")),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    )
    .connect(
        EdgeDefinition::new(endpoint("query", "out"), endpoint("sink", "in")),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    )
    .build()
    .unwrap();
    let run = graph.run().unwrap();
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        let revision = control.desired_snapshot().revision;
        assert_eq!(
            control
                .start_components(revision, GraphSelection::All)
                .await
                .unwrap()
                .summary,
            OperationSummary::Completed
        );
        control
            .subscribe_observed()
            .wait_for(|state| state.components[&id("query")].exhausted)
            .await
            .unwrap();
        let mut desired = control
            .desired_snapshot()
            .select(GraphSelection::Exact(vec![id("query")]))
            .unwrap()
            .components
            .remove(0);
        let ComponentConstruction::Factory(specification) = &mut desired.construction else {
            panic!("factory query");
        };
        specification.configuration.insert(
            Arc::from("outbox_capacity"),
            ConfigurationValue::Literal(serde_json::json!(16)),
        );
        let generation = control.observed().components[&id("query")].generation;
        let preview = control
            .preview(revision, vec![DesiredMutation::UpdateComponent(desired)])
            .await
            .unwrap();
        let report = control
            .reconcile(preview, TopologyBindings::default())
            .await
            .unwrap();
        assert_eq!(report.summary, OperationSummary::Completed, "{report:?}");
        assert_eq!(
            control.observed().components[&id("query")].generation,
            generation,
            "an in-place update keeps the object"
        );
        assert_eq!(events.lock().unwrap().len(), 1);
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
}

async fn source_fanout_to_real_queries_and_multiple_sinks(fault: Option<(&str, &str)>) {
    let removed = SourceChange::Delete {
        metadata: ElementMetadata {
            reference: ElementReference::new("people", "one"),
            labels: Arc::from([Arc::from("Person")]),
            effective_from: 3000,
        },
    };
    let mut input = source(vec![
        person("Alice", false, 1000),
        person("Alicia", true, 2000),
        removed,
    ]);
    input.keep_alive = true;
    let catalog = QueryResultsCatalog::new("query-graph").unwrap();
    let mut builder = ComputationGraph::builder("query-graph")
        .bind_stream(endpoint("source", "out"), stream("source/out"));
    let mut owners = Vec::new();
    let mut observations = Vec::new();
    for (name, alias) in [("left", "name"), ("right", "label")] {
        let mut definition = definition(&format!("MATCH (n:Person) RETURN n.name AS {alias}"));
        definition.id = id(name);
        definition.output_stream = stream(&format!("{name}/out"));
        let progress = Arc::new(QuerySourceProgress::new("query-graph", id(name)).unwrap());
        owners.push(progress.clone());
        builder = plugin_query::add(
            builder,
            ComponentName::try_new(name).unwrap(),
            &definition,
            plugin_query::Bindings::default()
                .progress(progress)
                .catalog(catalog.clone()),
        )
        .unwrap()
        .connect(
            EdgeDefinition::new(endpoint("source", "out"), endpoint(name, "in")),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        );
        let mut subscribers = Vec::new();
        for suffix in ["one", "two"] {
            let sink_name = format!("{name}-{suffix}");
            let events = Arc::new(Mutex::new(Vec::new()));
            subscribers.push(events.clone());
            builder = builder
                .fixture_sink(Box::new(sink(&sink_name, events)))
                .connect(
                    EdgeDefinition::new(endpoint(name, "out"), endpoint(&sink_name, "in")),
                    Box::new(BoundedPipeConfig { capacity: 1 }),
                );
        }
        observations.push((name, alias, subscribers));
    }
    let mut graph_id = "query-graph";
    let mut producer = id("source");
    match fault.map(|(kind, _)| kind) {
        Some("impostor") => {
            owners[0] = Arc::new(QuerySourceProgress::new("query-graph", id("left")).unwrap());
        }
        Some("omitted") => {
            owners.pop();
        }
        Some("foreign") => {
            graph_id = "foreign";
            owners = ["left", "right"]
                .into_iter()
                .map(|name| Arc::new(QuerySourceProgress::new("foreign", id(name)).unwrap()))
                .collect();
        }
        Some("producer") => producer = id("another-source"),
        None => {}
        Some(kind) => panic!("unknown binding fault {kind}"),
    }
    let progress = Arc::new(ConsumerProgressSet::new(graph_id, producer, owners).unwrap());
    input.progress = Some(progress.clone());
    let graph = builder.fixture_source(Box::new(input)).build();
    if let Some((kind, expected)) = fault {
        // A plugin query binds its committed-input owner when it is created,
        // so a binding fault is rejected by the graph build or, once the
        // queries exist, by the producer's activation.
        let error = match graph {
            Ok(mut graph) => {
                let run = graph.start().unwrap();
                let control = run.control();
                let (result, failure) = tokio::join!(run, async {
                    let failure = tokio::time::timeout(Duration::from_secs(15), async {
                        loop {
                            if let Some(failure) = control
                                .observed()
                                .components
                                .get(&id("source"))
                                .and_then(|source| source.failure.clone())
                            {
                                assert!(!control.observed().components[&id("source")].started);
                                return failure.cause.to_string();
                            }
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                    })
                    .await;
                    control.cancel();
                    failure
                });
                match (result, failure) {
                    (Err(GraphError::Cancelled), Ok(failure)) => failure,
                    (Err(error), _) if !matches!(error, GraphError::Cancelled) => error.to_string(),
                    other => panic!("accepted invalid consumer progress: {kind}: {other:?}"),
                }
            }
            Err(error) => error.to_string(),
        };
        assert!(error.contains(expected), "{kind}: {error}");
        return;
    }
    let mut graph = graph.unwrap();
    let run = graph.start().unwrap();
    let control = run.control();
    let observed = observations
        .iter()
        .flat_map(|(_, _, subscribers)| subscribers.clone())
        .collect::<Vec<_>>();
    let checkpoints = progress.clone();
    let (result, snapshots) = tokio::join!(run, async {
        eventually("every sink to receive the query changes", || {
            observed
                .iter()
                .all(|events| events.lock().unwrap().len() >= 3)
        })
        .await;
        let mut snapshots = Vec::new();
        for name in ["left", "right"] {
            snapshots.push(
                catalog
                    .snapshot(&id(name), Duration::from_secs(5))
                    .await
                    .unwrap(),
            );
        }
        eventually("committed consumer checkpoints", || {
            let observed = checkpoints.snapshot().unwrap();
            observed.consumers.len() == 2
                && observed.consumers.values().all(|consumer| {
                    consumer
                        .checkpoints
                        .values()
                        .next()
                        .is_some_and(|checkpoint| checkpoint.sequence == 3)
                })
        })
        .await;
        let observed = checkpoints.snapshot().unwrap();
        for consumer in observed.consumers.values() {
            assert!(!consumer.persistent);
            assert_eq!(consumer.checkpoints.len(), 1);
        }
        control.cancel();
        snapshots
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
    for snapshot in snapshots {
        assert_eq!(snapshot.as_of_sequence, 3);
        assert!(snapshot.rows.is_empty());
    }
    for (name, alias, subscribers) in observations {
        let first = subscribers[0].lock().unwrap();
        let second = subscribers[1].lock().unwrap();
        assert_eq!(first.len(), 3, "{name}");
        assert_eq!(second.len(), 3, "{name}");
        for (left, right) in first.iter().zip(second.iter()) {
            assert!(Arc::ptr_eq(left.event(), right.event()));
            assert_eq!(QueryChangeCodec::metadata(left).unwrap().query_id, id(name));
        }
        let changes: Vec<_> = first
            .iter()
            .flat_map(|event| QueryChangeCodec::to_legacy_result(event).unwrap().results)
            .collect();
        assert_eq!(changes.len(), 3);
        assert!(matches!(&changes[0], ResultDiff::Add { data, .. }
            if data[alias] == "Alice" && data.as_object().unwrap().len() == 1));
        assert!(
            matches!(&changes[1], ResultDiff::Update { before, after, .. }
            if before[alias] == "Alice" && after[alias] == "Alicia")
        );
        assert!(matches!(&changes[2], ResultDiff::Delete { data, .. }
            if data[alias] == "Alicia"));
    }
}

#[tokio::test(flavor = "current_thread")]
async fn real_query_fanout_current_thread() {
    source_fanout_to_real_queries_and_multiple_sinks(None).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_query_fanout_multi_thread() {
    source_fanout_to_real_queries_and_multiple_sinks(None).await;
}

#[tokio::test(flavor = "current_thread")]
async fn consumer_progress_requires_every_actual_owner_in_the_producer_graph() {
    let missing = format!("does not cover required branch {}", id("right"));
    for fault in [
        ("omitted", missing.as_str()),
        ("foreign", "another graph"),
        ("producer", "another producer"),
    ] {
        source_fanout_to_real_queries_and_multiple_sinks(Some(fault)).await;
    }
}

#[tokio::test(flavor = "current_thread")]
async fn consumer_progress_rejects_an_impostor_committed_input_owner() {
    source_fanout_to_real_queries_and_multiple_sinks(Some((
        "impostor",
        "actual committed-input owner",
    )))
    .await;
}

async fn consumer_changes_await_the_feedback_producer_stop() {
    use std::sync::atomic::Ordering;

    let mut input = source(Vec::new());
    input.keep_alive = true;
    let lifecycle = input.lifecycle.clone();
    let gate = Arc::new(StopGate::default());
    input.stop_gate = Some(gate.clone());
    let mut builder = ComputationGraph::builder("query-graph")
        .bind_stream(endpoint("source", "out"), stream("source/out"));
    let mut owners = Vec::new();
    for name in ["left", "right"] {
        let owner = Arc::new(QuerySourceProgress::new("query-graph", id(name)).unwrap());
        let mut definition = definition("MATCH (n:Person) RETURN n.name AS name");
        definition.id = id(name);
        definition.output_stream = stream(&format!("{name}/out"));
        owners.push(owner.clone());
        builder = plugin_query::add(
            builder,
            ComponentName::try_new(name).unwrap(),
            &definition,
            plugin_query::Bindings::default().progress(owner),
        )
        .unwrap()
        .connect(
            EdgeDefinition::new(endpoint("source", "out"), endpoint(name, "in")),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        );
        for suffix in ["one", "two"] {
            let sink_id = format!("{name}-{suffix}");
            builder = builder
                .fixture_sink(Box::new(sink(&sink_id, Arc::new(Mutex::new(Vec::new())))))
                .connect(
                    EdgeDefinition::new(endpoint(name, "out"), endpoint(&sink_id, "in")),
                    Box::new(BoundedPipeConfig { capacity: 1 }),
                );
        }
    }
    input.progress = Some(Arc::new(
        ConsumerProgressSet::new("query-graph", id("source"), owners).unwrap(),
    ));
    let mut graph = builder.fixture_source(Box::new(input)).build().unwrap();
    let run = graph.start().unwrap();
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        assert_eq!(
            control.startup_report().await.unwrap().summary,
            OperationSummary::Completed
        );
        let revision = control.desired_snapshot().revision;
        let observer = control
            .preview(
                revision,
                vec![DesiredMutation::Unbind {
                    edge: EdgeDefinition::new(endpoint("left", "out"), endpoint("left-two", "in")),
                    policy: RemovalPolicy::Orphan,
                }],
            )
            .await
            .unwrap();
        assert!(
            !observer.restarted().contains(&id("source")),
            "changing sinks after an input owner must not restart its upstream source"
        );
        let error = control
            .set_subscriptions(vec![(id("source"), id("left"))])
            .await
            .expect_err("uncoordinated membership change");
        assert!(error.to_string().contains("reconciled lifecycle"));
        assert_eq!(control.desired_snapshot().revision, revision);
        let preview = control
            .preview(
                revision,
                vec![DesiredMutation::Restart(GraphSelection::Exact(vec![id("left")]))],
            )
            .await
            .unwrap();
        assert!(preview.restarted().contains(&id("source")));
        assert!(preview.restarted().contains(&id("left")));
        assert!(!preview.restarted().contains(&id("right")));
        let change = control.reconcile(preview, TopologyBindings::default());
        tokio::pin!(change);
        tokio::select! {
            result = &mut change => panic!("reconciliation bypassed source stop: {result:?}"),
            _ = gate.entered.notified() => {}
        }
        assert_eq!(control.desired_snapshot().revision, revision);
        assert_eq!(lifecycle.starts.load(Ordering::SeqCst), 1);
        assert_eq!(lifecycle.stops.load(Ordering::SeqCst), 0);
        gate.release.notify_one();
        let report = change.await.unwrap();
        assert!(report.committed);
        assert_eq!(report.summary, OperationSummary::Completed);
        assert_eq!(lifecycle.starts.load(Ordering::SeqCst), 2);
        assert_eq!(lifecycle.stops.load(Ordering::SeqCst), 1);
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)));
}

#[tokio::test(flavor = "current_thread")]
async fn consumer_progress_lifecycle_current_thread() {
    tokio::time::timeout(
        Duration::from_secs(15),
        consumer_changes_await_the_feedback_producer_stop(),
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn consumer_progress_lifecycle_multi_thread() {
    tokio::time::timeout(
        Duration::from_secs(15),
        consumer_changes_await_the_feedback_producer_stop(),
    )
    .await
    .unwrap();
}

/// A consumer-progress producer whose Start, like the MySQL source, waits
/// until every actual input owner has published readiness.
struct ReadyWaitingSource {
    descriptor: ComponentDescriptor,
    consumers: Arc<ConsumerProgressSet>,
}
#[async_trait]
impl ComputationComponent for ReadyWaitingSource {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn recovery_contract(&self) -> ComponentRecovery {
        ComponentRecovery::default().with_consumer_progress(self.consumers.clone())
    }
    async fn start(
        &mut self,
        _context: &drasi_lib::computation::v1::StartContext,
    ) -> anyhow::Result<()> {
        self.consumers.read_only().wait_ready().await?;
        Ok(())
    }
    drasi_lib::passive_component_lifecycle!(@hook initialize, InitializeContext);
    drasi_lib::passive_component_lifecycle!(@hook pause, PauseContext);
    drasi_lib::passive_component_lifecycle!(@hook resume, ResumeContext);
    drasi_lib::passive_component_lifecycle!(@hook stop, StopContext);
    drasi_lib::passive_component_lifecycle!(@hook dispose, DisposeContext);
}
#[async_trait]
impl EnvelopeSource for ReadyWaitingSource {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        std::future::pending().await
    }
}

/// A sink whose creation finishes only after the source-to-query edges have
/// bound, so the query-to-sink edges bind in a later deferred pass.
struct LateSink {
    descriptor: ComponentDescriptor,
    inputs_bound: tokio::sync::watch::Receiver<bool>,
}
#[async_trait]
impl ComputationComponent for LateSink {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    async fn initialize(
        &mut self,
        _context: &drasi_lib::computation::v1::InitializeContext,
    ) -> anyhow::Result<()> {
        self.inputs_bound.wait_for(|bound| *bound).await?;
        Ok(())
    }
    drasi_lib::passive_component_lifecycle!(@hook start, StartContext);
    drasi_lib::passive_component_lifecycle!(@hook pause, PauseContext);
    drasi_lib::passive_component_lifecycle!(@hook resume, ResumeContext);
    drasi_lib::passive_component_lifecycle!(@hook stop, StopContext);
    drasi_lib::passive_component_lifecycle!(@hook dispose, DisposeContext);
}
#[async_trait]
impl EnvelopeSink for LateSink {
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Handled
    }
    async fn handle(&mut self, _input: InputEnvelope) -> anyhow::Result<()> {
        Ok(())
    }
}

/// The source's Start waits for both queries, which can start only after the
/// later query-to-sink edges bind. Neither that binding nor the queries'
/// activation may wait for the source's unfinished start group: the queries
/// have already settled in it and wait for their own later activation.
async fn staggered_bindings_start_a_consumer_progress_graph() {
    let core = query_support::builder()
        .with_allow_external_component_ids(true)
        .build()
        .await
        .unwrap();
    let graph_id = core
        .computation_control()
        .unwrap()
        .desired_snapshot()
        .id
        .to_string();
    let (bound, inputs_bound) = tokio::sync::watch::channel(false);
    let name = |value: &str| ComponentName::try_new(value).unwrap();
    let mut builder = ComputationGraph::builder(graph_id.as_str())
        .bind_stream(endpoint("source", "out"), stream("source/out"));
    let mut owners = Vec::new();
    for query in ["left", "right"] {
        let owner = Arc::new(QuerySourceProgress::new(graph_id.as_str(), id(query)).unwrap());
        let mut definition = definition("MATCH (n:Person) RETURN n.name AS name");
        definition.graph_id = graph_id.clone();
        definition.id = id(query);
        definition.output_stream = stream(&format!("{query}/out"));
        owners.push(owner.clone());
        let sink = format!("{query}-one");
        builder = plugin_query::add(
            builder,
            name(query),
            &definition,
            plugin_query::Bindings::default().progress(owner),
        )
        .unwrap()
        .sink(
            name(&sink),
            Box::new(LateSink {
                descriptor: ComponentDescriptor::try_new(
                    id(&sink),
                    vec![PortDescriptor::new(
                        port("in"),
                        PortDirection::Input,
                        QueryChangeCodec::schema().descriptor().clone(),
                        PipeRequirements::default(),
                    )],
                )
                .unwrap(),
                inputs_bound: inputs_bound.clone(),
            }),
        )
        .connect(
            EdgeDefinition::new(endpoint("source", "out"), endpoint(query, "in")),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        )
        .connect(
            EdgeDefinition::new(endpoint(query, "out"), endpoint(&sink, "in")),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        );
    }
    let source = ReadyWaitingSource {
        descriptor: ComponentDescriptor::try_new(
            id("source"),
            vec![PortDescriptor::new(
                port("out"),
                PortDirection::Output,
                GraphChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
        )
        .unwrap(),
        consumers: Arc::new(
            ConsumerProgressSet::new(graph_id.as_str(), id("source"), owners).unwrap(),
        ),
    };
    let batch = builder
        .source(name("source"), Box::new(source))
        .build_components()
        .unwrap();
    // The source-to-query binding still awaits its start report for up to the
    // cleanup timeout, but a reservation that outlived it would never start.
    tokio::time::timeout(Duration::from_secs(15), async {
        let control = core.computation_control().unwrap();
        let inputs = ["left", "right"]
            .map(|query| EdgeDefinition::new(endpoint("source", "out"), endpoint(query, "in")));
        // Observation has no change stream here, so release the sinks by polling.
        let gate = tokio::spawn(async move {
            while !inputs.iter().all(|edge| {
                control
                    .observed()
                    .relationships
                    .get(edge)
                    .is_some_and(|state| state.binding == BindingState::Bound)
            }) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            bound.send_replace(true);
        });
        core.add_components(batch).await.unwrap();
        core.start().await.unwrap();
        for component in ["source", "left", "right", "left-one", "right-one"] {
            core.component_by_name(&name(component))
                .unwrap()
                .wait_started()
                .await
                .unwrap();
        }
        gate.await.unwrap();
    })
    .await
    .unwrap_or_else(|_| {
        let observed = core.computation_control().unwrap().observed();
        panic!(
            "staggered bindings must not wait for the blocked source start: {:#?}",
            observed.components
        )
    });
    core.shutdown().await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn staggered_consumer_progress_bindings_current_thread() {
    staggered_bindings_start_a_consumer_progress_graph().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn staggered_consumer_progress_bindings_multi_thread() {
    staggered_bindings_start_a_consumer_progress_graph().await;
}

struct OrdinalPosition;

impl InputPositionComparator for OrdinalPosition {
    fn is_after(&self, event: &[u8], handled: &[u8]) -> anyhow::Result<bool> {
        Ok(u64::from_be_bytes(event.try_into()?) > u64::from_be_bytes(handled.try_into()?))
    }
}

struct SeedAtPosition {
    name: &'static str,
    logical: u64,
    position: u64,
    cursor: bool,
}

#[async_trait]
impl ComputationBootstrapProvider for SeedAtPosition {
    async fn snapshot(&self) -> anyhow::Result<ComputationBootstrapSnapshot> {
        Ok(ComputationBootstrapSnapshot {
            changes: Box::pin(futures::stream::iter([Ok(
                GraphChangeCodec::encode_change(
                    person(self.name, false, self.position * 100),
                    stream("source/out"),
                    1,
                    None,
                )?,
            )])),
            watermarks: vec![BootstrapWatermark {
                producer: None,
                stream: stream("source/out"),
                source_id: Some(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                        .expect("fixture UUID"),
                ),
                sequence: self.logical,
                position: self
                    .cursor
                    .then(|| bytes::Bytes::copy_from_slice(&self.position.to_be_bytes())),
            }],
        })
    }
}

struct GraphRelay {
    descriptor: ComponentDescriptor,
    sequence: u64,
}

#[async_trait]
impl ComputationComponent for GraphRelay {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn recovery_contract(&self) -> ComponentRecovery {
        ComponentRecovery::stateless()
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl Transformer for GraphRelay {
    async fn transform(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        self.sequence += 1;
        let changes = GraphChangeCodec::decode_changes(&input.envelope)?;
        Ok(vec![OutputEnvelope {
            execution_context: Default::default(),
            port: port("out"),
            envelope: GraphChangeCodec::derive_changes(
                &input.envelope,
                &changes,
                stream("relay/out"),
                self.sequence,
            )?,
        }])
    }
}

async fn independent_bootstrap_positions_filter_replay(relay: bool, positions: bool) {
    use drasi_computation_contracts::exchange::{SourceEvent, SourceEventWrapper};

    let stale_delete = SourceChange::Delete {
        metadata: ElementMetadata {
            reference: ElementReference::new("people", "one"),
            labels: Arc::from([Arc::from("Person")]),
            effective_from: 5000,
        },
    };
    let mut input = source(Vec::new());
    input.events = [
        (10, stale_delete),
        (20, person("Alicia", true, 2000)),
        (30, person("Bob", true, 3000)),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (position, change))| {
        let sequence = if positions {
            u64::try_from(index).unwrap() + 101
        } else {
            position
        };
        let event = SourceEventWrapper::new(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                .expect("fixture UUID"),
            SourceEvent::Change(change),
            chrono::Utc::now(),
            sequence,
        )
        .with_source_position(bytes::Bytes::copy_from_slice(&u64::to_be_bytes(position)));
        OutputEnvelope {
            execution_context: Default::default(),
            port: port("out"),
            envelope: GraphChangeCodec::encode_source_event(
                Arc::new(event),
                &id("source"),
                stream("source/out"),
                u64::try_from(index).unwrap() + 501,
                None,
            )
            .unwrap(),
        }
    })
    .collect();
    let mut builder = ComputationGraph::builder("query-graph")
        .bind_stream(endpoint("source", "out"), stream("source/out"));
    if relay {
        builder = builder
            .fixture_transformer(Box::new(GraphRelay {
                descriptor: ComponentDescriptor::try_new(
                    id("relay"),
                    vec![
                        PortDescriptor::new(
                            port("in"),
                            PortDirection::Input,
                            GraphChangeCodec::schema().descriptor().clone(),
                            PipeRequirements::default(),
                        ),
                        PortDescriptor::new(
                            port("out"),
                            PortDirection::Output,
                            GraphChangeCodec::schema().descriptor().clone(),
                            PipeRequirements::default(),
                        ),
                    ],
                )
                .unwrap(),
                sequence: 0,
            }))
            .bind_stream(endpoint("relay", "out"), stream("relay/out"))
            .connect(
                EdgeDefinition::new(endpoint("source", "out"), endpoint("relay", "in")),
                Box::new(BoundedPipeConfig { capacity: 1 }),
            );
    }
    let upstream = if relay { "relay" } else { "source" };
    let catalog = QueryResultsCatalog::new("query-graph").unwrap();
    let mut owners = Vec::new();
    let mut observations = Vec::new();
    for (name, initial, position, logical) in [
        ("ahead", "Alicia", 20, if positions { 100 } else { 20 }),
        ("joining", "Alice", 10, if positions { 0 } else { 10 }),
    ] {
        let owner = Arc::new(QuerySourceProgress::new("query-graph", id(name)).unwrap());
        let mut definition = definition("MATCH (n:Person) RETURN n.name AS name");
        definition.id = id(name);
        definition.output_stream = stream(&format!("{name}/out"));
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink_id = format!("{name}-sink");
        builder = plugin_query::add(
            builder,
            ComponentName::try_new(name).unwrap(),
            &definition,
            plugin_query::Bindings::default()
                .progress(owner.clone())
                .catalog(catalog.clone())
                .bootstrap(Arc::new(SeedAtPosition {
                    name: initial,
                    logical,
                    position,
                    cursor: positions,
                })),
        )
        .unwrap()
        .fixture_sink(Box::new(sink(&sink_id, events.clone())))
        .connect(
            EdgeDefinition::new(endpoint(upstream, "out"), endpoint(name, "in")),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        )
        .connect(
            EdgeDefinition::new(endpoint(name, "out"), endpoint(&sink_id, "in")),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        );
        owners.push(owner);
        observations.push((name, events));
    }
    let progress = Arc::new(ConsumerProgressSet::new("query-graph", id("source"), owners).unwrap());
    input.progress = Some(progress.clone());
    input.positions = positions.then(|| {
        Arc::new(
            InputPositionPolicy::new(
                SourceProgressKey::Source(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                        .expect("fixture UUID"),
                ),
                Arc::new(OrdinalPosition),
            )
            .unwrap(),
        )
    });
    input.keep_alive = true;
    let checkpoints = progress.clone();
    let sinks = observations
        .iter()
        .map(|(name, events)| (if *name == "ahead" { 1 } else { 2 }, events.clone()))
        .collect::<Vec<_>>();
    let rows = observe(builder.fixture_source(Box::new(input)), move |_| {
        Box::pin(async move {
            eventually("both queries' checkpoints at the last input", || {
                let observed = checkpoints.snapshot().unwrap();
                sinks
                    .iter()
                    .all(|(expected, events)| events.lock().unwrap().len() >= *expected)
                    && observed.consumers.len() == 2
                    && observed.consumers.values().all(|state| {
                        state
                            .transport_sequences
                            .get(&stream("source/out"))
                            .is_some_and(|sequence| *sequence == 503)
                    })
            })
            .await;
            for state in checkpoints.snapshot().unwrap().consumers.values() {
                let checkpoint = &state.checkpoints[&SourceProgressKey::Source(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                        .expect("fixture UUID"),
                )];
                assert_eq!(checkpoint.sequence, if positions { 103 } else { 30 });
                assert_eq!(
                    checkpoint.source_position.as_deref(),
                    Some(&30_u64.to_be_bytes()[..])
                );
                assert_eq!(state.transport_sequences[&stream("source/out")], 503);
                if relay {
                    assert_eq!(state.transport_sequences[&stream("relay/out")], 3);
                }
                assert!(!state.persistent);
            }
            let mut rows = Vec::new();
            for name in ["ahead", "joining"] {
                rows.push(plugin_query::rows(&catalog, &id(name)).await.unwrap());
            }
            rows
        })
    })
    .await;
    for rows in rows {
        assert_eq!(rows, [serde_json::json!({"name":"Bob"})]);
    }
    for (name, events) in observations {
        let changes: Vec<_> = events
            .lock()
            .unwrap()
            .iter()
            .flat_map(|event| QueryChangeCodec::to_legacy_result(event).unwrap().results)
            .collect();
        let expected = if name == "ahead" { 1 } else { 2 };
        assert_eq!(changes.len(), expected, "{name}: {changes:?}");
        assert!(changes
            .iter()
            .all(|change| matches!(change, ResultDiff::Update { .. })));
    }
}

#[tokio::test(flavor = "current_thread")]
async fn independent_bootstrap_position_fanout_current_thread() {
    independent_bootstrap_positions_filter_replay(false, true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn independent_bootstrap_position_fanout_multi_thread() {
    independent_bootstrap_positions_filter_replay(false, true).await;
}

#[tokio::test(flavor = "current_thread")]
async fn stateless_path_position_fanout_current_thread() {
    independent_bootstrap_positions_filter_replay(true, true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stateless_path_position_fanout_multi_thread() {
    independent_bootstrap_positions_filter_replay(true, true).await;
}

#[tokio::test(flavor = "current_thread")]
async fn stable_sequence_fanout_through_stateless_path_current_thread() {
    independent_bootstrap_positions_filter_replay(true, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stable_sequence_fanout_through_stateless_path_multi_thread() {
    independent_bootstrap_positions_filter_replay(true, false).await;
}

async fn scheduled_result_times_and_provenance() {
    let earliest = chrono::Utc::now();
    let Observed {
        snapshot, output, ..
    } = run_query(
        definition("MATCH (n:Person) WHERE drasi.trueLater(true, 2000) RETURN n.name AS name"),
        Arc::new(InMemoryComputationProvider),
        vec![person("Alice", false, 1000)],
        1,
    )
    .await;
    assert_eq!(output.len(), 1);
    let metadata = QueryChangeCodec::metadata(&output[0]).expect("metadata");
    assert!(
        metadata.timestamp >= earliest,
        "result timestamp must represent production time"
    );
    assert!(metadata.timestamp <= chrono::Utc::now());
    assert_eq!(
        QueryChangeCodec::metadata(&output[0])
            .expect("metadata")
            .input_origin,
        Some(drasi_computation_contracts::QueryInputOrigin::Scheduled(
            ElementReference::new("people", "one")
        ))
    );
    assert_eq!(
        output[0]
            .system()
            .timestamp()
            .expect("future time")
            .timestamp_millis(),
        2000
    );
    assert!(output[0].lineage().is_some());
    assert_eq!(snapshot.as_of_sequence, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn future_work_runs_after_source_eof_and_preserves_original_source_provenance() {
    scheduled_result_times_and_provenance().await;
}

#[tokio::test(flavor = "current_thread")]
async fn scheduled_results_keep_production_and_logical_event_times_separate() {
    scheduled_result_times_and_provenance().await;
}

#[cfg(feature = "computation-rocksdb-tests")]
#[tokio::test]
async fn graph_query_atomically_persists_and_recovers_typed_output_without_legacy_managers() {
    use drasi_index_rocksdb::{
        computation::RocksDbComputationProvider, RocksDbMemoryBudget, RocksIndexOptions,
    };
    let temp = tempfile::tempdir().expect("temp");
    let provider: Arc<dyn ComputationIndexProvider> = Arc::new(RocksDbComputationProvider::new(
        temp.path(),
        RocksIndexOptions::new(
            false,
            false,
            RocksDbMemoryBudget::from_total_budget_bytes(32 << 20).expect("budget"),
        ),
    ));
    let definition = definition("MATCH (n:Person) RETURN n.name AS name");
    let first = run_query(
        definition.clone(),
        provider.clone(),
        vec![person("Alice", false, 1000)],
        1,
    )
    .await;
    assert_eq!(first.output.len(), 1);
    // A new graph reopens the committed bundle: the duplicate first input is
    // deduplicated by its checkpoint, and only the later input is evaluated.
    let reopened = run_query(
        definition,
        provider,
        vec![person("Alice", false, 1000), person("Bob", true, 2000)],
        1,
    )
    .await;
    assert_eq!(reopened.output.len(), 1);
    assert!(matches!(
        &QueryChangeCodec::to_legacy_result(&reopened.output[0])
            .expect("projection")
            .results[..],
        [ResultDiff::Update { before, after, .. }] if before["name"] == "Alice" && after["name"] == "Bob"
    ));
    assert_eq!(reopened.snapshot.as_of_sequence, 2);
    assert_eq!(reopened.snapshot.rows.len(), 1);
    assert_eq!(reopened.replay.len(), 2);
}

#[tokio::test]
async fn gql_and_multi_change_envelopes_use_the_same_graph_owned_query_path() {
    let mut gql = definition("MATCH (n:Person) RETURN n.name AS name");
    gql.language = ComputationQueryLanguage::Gql;
    let Observed { output, .. } = run_query(
        gql,
        Arc::new(InMemoryComputationProvider),
        vec![person("Alice", false, 1000)],
        1,
    )
    .await;
    assert_eq!(output.len(), 1);
    assert!(
        matches!(&QueryChangeCodec::to_legacy_result(&output[0]).expect("row").results[0],
        ResultDiff::Add { data, .. } if data["name"] == "Alice")
    );
}

#[cfg(feature = "computation-rocksdb-tests")]
mod atomic_failure {
    use super::*;
    use drasi_core::{
        computation::{ComputationIndexes, ComputationResource, TransactionDomain},
        interface::{IndexError, IndexSet, OutboxWriter, OutputPartition},
    };
    use drasi_index_rocksdb::{
        computation::RocksDbComputationProvider, RocksDbMemoryBudget, RocksIndexOptions,
    };
    use std::result::Result;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct FailingOutbox {
        inner: Arc<dyn OutboxWriter>,
        fail: Arc<AtomicBool>,
        calls: Arc<AtomicUsize>,
    }
    #[async_trait]
    impl OutboxWriter for FailingOutbox {
        async fn append(
            &self,
            output: &OutputPartition,
            sequence: u64,
            data: &[u8],
        ) -> Result<(), IndexError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.fail.swap(false, Ordering::SeqCst) {
                return Err(IndexError::CorruptedData);
            }
            self.inner.append(output, sequence, data).await
        }
        async fn read_from(
            &self,
            output: &OutputPartition,
            after: u64,
        ) -> Result<Vec<(u64, Vec<u8>)>, IndexError> {
            self.inner.read_from(output, after).await
        }
        async fn read_page(
            &self,
            output: &OutputPartition,
            after: u64,
            limits: drasi_core::interface::OutboxPageLimits,
        ) -> Result<Vec<(u64, Vec<u8>)>, IndexError> {
            self.inner.read_page(output, after, limits).await
        }
        async fn read_latest_sequence(
            &self,
            output: &OutputPartition,
        ) -> Result<Option<u64>, IndexError> {
            self.inner.read_latest_sequence(output).await
        }
        async fn trim_before(
            &self,
            output: &OutputPartition,
            retain_from: u64,
        ) -> Result<usize, IndexError> {
            self.inner.trim_before(output, retain_from).await
        }
        async fn clear(&self, output: &OutputPartition) -> Result<(), IndexError> {
            self.inner.clear(output).await
        }
        async fn trim_to_capacity(
            &self,
            output: &OutputPartition,
            capacity: usize,
        ) -> Result<usize, IndexError> {
            self.inner.trim_to_capacity(output, capacity).await
        }
    }

    struct Provider {
        inner: Arc<dyn ComputationIndexProvider>,
        fail: Arc<AtomicBool>,
        calls: Arc<AtomicUsize>,
    }
    #[async_trait]
    impl ComputationIndexProvider for Provider {
        async fn create_indexes(
            &self,
            graph: &str,
            query: &ComponentId,
        ) -> Result<ComputationIndexes, IndexError> {
            let original = self.inner.create_indexes(graph, query).await?;
            let set = original.indexes();
            let domain = TransactionDomain::new(set.session_control.clone());
            let resources = ComputationIndexes::try_new(
                IndexSet {
                    element_index: set.element_index.clone(),
                    archive_index: set.archive_index.clone(),
                    result_index: set.result_index.clone(),
                    future_queue: set.future_queue.clone(),
                    session_control: set.session_control.clone(),
                },
                Some(domain.clone()),
                Some(ComputationResource::participating(
                    original.checkpoint_store().expect("checkpoint").clone(),
                    &domain,
                )),
                Some(ComputationResource::participating(
                    Arc::new(FailingOutbox {
                        inner: original.outbox_writer().expect("outbox").clone(),
                        fail: self.fail.clone(),
                        calls: self.calls.clone(),
                    }),
                    &domain,
                )),
                Some(ComputationResource::participating(
                    original.live_results_writer().expect("live").clone(),
                    &domain,
                )),
            )
            .map_err(IndexError::other)?;
            Ok(resources
                .with_cleanup(original.cleanup().expect("cleanup").clone())
                .with_durability(original.durability()))
        }
        fn is_volatile(&self) -> bool {
            false
        }
        fn durability(&self) -> drasi_core::computation::StorageDurability {
            self.inner.durability()
        }
    }

    /// Run `definition` over `changes` until the graph ends or the query
    /// fails, returning the query's failure and what its sink received.
    async fn run_to_end(
        definition: &ContinuousQueryDefinition,
        provider: Arc<dyn ComputationIndexProvider>,
        publication: QueryPublicationMode,
        changes: Vec<SourceChange>,
    ) -> (Option<String>, Vec<ChangeEnvelope>) {
        let events = Arc::new(Mutex::new(Vec::new()));
        let mut graph = plugin_query::add(
            ComputationGraph::builder("query-graph").fixture_source(Box::new(source(changes))),
            ComponentName::try_new("query").unwrap(),
            definition,
            plugin_query::Bindings::default()
                .provider(provider)
                .publication(publication),
        )
        .expect("plugin query")
        .fixture_sink(Box::new(sink("sink", events.clone())))
        .bind_stream(endpoint("source", "out"), stream("source/out"))
        .connect(
            EdgeDefinition::new(endpoint("source", "out"), endpoint("query", "in")),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        )
        .connect(
            EdgeDefinition::new(endpoint("query", "out"), endpoint("sink", "in")),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        )
        .build()
        .expect("graph");
        let run = graph.start().expect("scope");
        let control = run.control();
        tokio::pin!(run);
        let (failure, ended) = tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                tokio::select! {
                    result = &mut run => {
                        return (result.err().map(|error| format!("{error:#}")), true);
                    }
                    _ = tokio::time::sleep(Duration::from_millis(5)) => {
                        // A failed component is held for inspection; the graph keeps running.
                        if let Some(failure) = control
                            .observed()
                            .components
                            .get(&definition.id)
                            .and_then(|component| component.failure.clone())
                        {
                            return (Some(format!("{:#}", failure.cause)), false);
                        }
                    }
                }
            }
        })
        .await
        .expect("query graph deadlocked");
        if !ended {
            control.cancel();
            let _ = run.await;
        }
        let received = events.lock().expect("events").clone();
        (failure, received)
    }

    #[tokio::test]
    async fn query_output_failure_rolls_back_and_fences_before_any_later_input_can_mutate_indexes()
    {
        let temp = tempfile::tempdir().expect("temp");
        let base: Arc<dyn ComputationIndexProvider> = Arc::new(RocksDbComputationProvider::new(
            temp.path(),
            RocksIndexOptions::new(
                false,
                false,
                RocksDbMemoryBudget::from_total_budget_bytes(32 << 20).expect("budget"),
            ),
        ));
        let calls = Arc::new(AtomicUsize::new(0));
        let provider = Arc::new(Provider {
            inner: base.clone(),
            fail: Arc::new(AtomicBool::new(true)),
            calls: calls.clone(),
        });
        let definition = definition("MATCH (n:Person) RETURN n.name AS name");
        let (failure, received) = run_to_end(
            &definition,
            provider,
            QueryPublicationMode::Atomic,
            vec![person("Alice", false, 1000), person("Alicia", true, 2000)],
        )
        .await;
        assert!(failure.is_some(), "failed output must fail the query");
        assert!(received.is_empty());
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "failure ingress fence rejects later input"
        );
        let recovered = run_query(definition, base, vec![person("Alice", false, 1000)], 1).await;
        assert_eq!(
            recovered.output.len(),
            1,
            "input checkpoint did not advance on failed output"
        );
        assert_eq!(recovered.output[0].system().sequence(), 1);
    }

    #[tokio::test]
    async fn non_atomic_publication_failure_keeps_a_visible_durable_pending_fence() {
        let temp = tempfile::tempdir().expect("temp");
        let base: Arc<dyn ComputationIndexProvider> = Arc::new(RocksDbComputationProvider::new(
            temp.path(),
            RocksIndexOptions::new(
                false,
                false,
                RocksDbMemoryBudget::from_total_budget_bytes(32 << 20).expect("budget"),
            ),
        ));
        let provider = Arc::new(Provider {
            inner: base.clone(),
            fail: Arc::new(AtomicBool::new(true)),
            calls: Arc::new(AtomicUsize::new(0)),
        });
        let definition = definition("MATCH (n:Person) RETURN n.name AS name");
        let (result, _) = run_to_end(
            &definition,
            provider,
            QueryPublicationMode::NonAtomic,
            vec![person("Alice", false, 1000)],
        )
        .await;
        assert!(result.is_some(), "failed publication must fail the query");
        let (result, received) = run_to_end(
            &definition,
            base,
            QueryPublicationMode::NonAtomic,
            vec![person("Alice", false, 1000)],
        )
        .await;
        let error = result.expect("incomplete publication cannot silently resume");
        assert!(error.contains("publication is incomplete"), "{error}");
        assert!(received.is_empty());
    }
}

/// The floor total query, publishing its result nodes under `label`.
fn labelled_room_total(label: Option<&str>) -> (ContinuousQueryDefinition, plugin_query::Bindings) {
    let mut definition = definition("MATCH (n:Room) RETURN sum(n.value) AS total");
    definition.id = id("floor");
    definition.output_stream = stream("floor/out");
    let execution = QueryExecutionSettings {
        result: drasi_lib::config::QueryResultConfig {
            label: label.map(str::to_owned),
        },
        ..Default::default()
    };
    (
        definition,
        plugin_query::Bindings::default().set(
            "execution",
            serde_json::to_value(execution).expect("execution settings"),
        ),
    )
}

#[tokio::test(flavor = "current_thread")]
async fn result_label_names_published_nodes_without_changing_the_output_schema() {
    let mut node_labels = Vec::new();
    for label in [None, Some("RoomTotal")] {
        let (definition, bindings) = labelled_room_total(label);
        let events = Arc::new(Mutex::new(Vec::new()));
        let mut input = timed_source(vec![(room("a", 20, 2000), 2000)]);
        input.keep_alive = true;
        let builder = plugin_query::add(
            ComputationGraph::builder("query-graph").fixture_source(Box::new(input)),
            ComponentName::try_new("floor").unwrap(),
            &definition,
            bindings,
        )
        .unwrap()
        .fixture_sink(Box::new(Sink {
            descriptor: ComponentDescriptor::try_new(
                id("sink"),
                vec![PortDescriptor::new(
                    port("in"),
                    PortDirection::Input,
                    GraphChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )],
            )
            .unwrap(),
            events: events.clone(),
        }))
        .bind_stream(endpoint("source", "out"), stream("source/out"))
        .connect(
            EdgeDefinition::new(endpoint("source", "out"), endpoint("floor", "in")),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        )
        .connect(
            EdgeDefinition::new(endpoint("floor", "out"), endpoint("sink", "in")),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        );
        let observed = events.clone();
        observe(builder, move |_| {
            Box::pin(async move {
                eventually("the floor total", || !observed.lock().unwrap().is_empty()).await;
            })
        })
        .await;
        let output = events.lock().unwrap().clone();
        assert_eq!(output.len(), 1);
        assert_eq!(
            output[0].changes().schema(),
            GraphChangeCodec::schema().descriptor()
        );
        let changes = GraphChangeCodec::decode_changes(&output[0]).unwrap();
        // An aggregate's first result is a canonical full replacement of its result node.
        let [SourceChange::Replace {
            element: Element::Node { metadata, .. },
        }] = changes.as_slice()
        else {
            panic!("expected one result node replacement, got {changes:?}");
        };
        node_labels.push(
            metadata
                .labels
                .iter()
                .map(|l| l.to_string())
                .collect::<Vec<_>>(),
        );
    }
    assert_eq!(node_labels, [vec!["Result"], vec!["RoomTotal"]]);
}

#[tokio::test(flavor = "current_thread")]
async fn labelled_result_nodes_chain_into_a_query_matching_that_label() {
    let (floor, bindings) = labelled_room_total(Some("RoomTotal"));
    result_nodes_chain_into_another_query(
        floor,
        bindings,
        "MATCH (n:RoomTotal) RETURN n.total AS total",
        vec![(room("a", 20, 2000), 2000)],
        20.0,
    )
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn empty_result_label_is_rejected_before_construction() {
    let (definition, bindings) = labelled_room_total(Some(""));
    let rejected = match plugin_query::specification(&definition, &bindings) {
        Err(_) => true,
        Ok(_) => plugin_query::add(
            ComputationGraph::builder("query-graph"),
            ComponentName::try_new("floor").unwrap(),
            &definition,
            bindings,
        )
        .and_then(|builder| Ok(builder.build()?))
        .is_err(),
    };
    assert!(rejected, "an empty result label was accepted");
}

/// A query run by the query plugin in a graph, with the optional resources
/// the in-process evaluator used to receive directly.
#[allow(dead_code)]
mod plugin_query {
    use std::sync::Arc;

    use drasi_core::computation::{ComputationIndexProvider, InMemoryComputationProvider};
    use drasi_lib::computation::v1::*;

    pub struct Bindings {
        pub provider: Arc<dyn ComputationIndexProvider>,
        pub publication: QueryPublicationMode,
        pub progress: Option<Arc<QuerySourceProgress>>,
        pub bootstrap: Option<Arc<dyn ComputationBootstrapProvider>>,
        pub catalog: Option<QueryResultsCatalog>,
        pub configuration: serde_json::Map<String, serde_json::Value>,
        pub factory: Option<Arc<dyn ComponentFactory>>,
    }

    impl Default for Bindings {
        fn default() -> Self {
            Self {
                provider: Arc::new(InMemoryComputationProvider),
                publication: QueryPublicationMode::Atomic,
                progress: None,
                bootstrap: None,
                catalog: None,
                configuration: serde_json::Map::new(),
                factory: None,
            }
        }
    }

    impl Bindings {
        pub fn provider(mut self, provider: Arc<dyn ComputationIndexProvider>) -> Self {
            self.provider = provider;
            self
        }
        pub fn publication(mut self, publication: QueryPublicationMode) -> Self {
            self.publication = publication;
            self
        }
        pub fn progress(mut self, progress: Arc<QuerySourceProgress>) -> Self {
            self.progress = Some(progress);
            self
        }
        pub fn bootstrap(mut self, bootstrap: Arc<dyn ComputationBootstrapProvider>) -> Self {
            self.bootstrap = Some(bootstrap);
            self
        }
        pub fn catalog(mut self, catalog: QueryResultsCatalog) -> Self {
            self.catalog = Some(catalog);
            self
        }
        /// Use another query plugin's authoring factory.
        pub fn factory(mut self, factory: Arc<dyn ComponentFactory>) -> Self {
            self.factory = Some(factory);
            self
        }
        pub fn set(mut self, key: &str, value: serde_json::Value) -> Self {
            self.configuration.insert(key.to_owned(), value);
            self
        }
    }

    pub fn specification(
        definition: &ContinuousQueryDefinition,
        bindings: &Bindings,
    ) -> anyhow::Result<ComponentSpecification> {
        let mut configuration = serde_json::json!({
            "query": definition.query,
            "stream": definition.output_stream.as_str(),
            "language": match definition.language {
                ComputationQueryLanguage::Cypher => "cypher",
                ComputationQueryLanguage::Gql => "gql",
            },
            "outbox_capacity": definition.outbox_capacity.get(),
            "publication": match bindings.publication {
                QueryPublicationMode::Atomic => "atomic",
                QueryPublicationMode::NonAtomic => "non_atomic",
            },
        });
        for (key, value) in &bindings.configuration {
            configuration[key] = value.clone();
        }
        bindings
            .factory
            .clone()
            .unwrap_or_else(super::query_support::query_factory)
            .specification_from_config(definition.id.clone(), configuration)
    }

    fn resource(kind: &str, definition: &ContinuousQueryDefinition) -> anyhow::Result<ResourceId> {
        Ok(ResourceId::try_new(format!("{kind}/{}", definition.id))?)
    }

    /// Declare `definition` as a plugin query with its bound resources; its
    /// output stream is bound to its `out` port.
    pub fn add(
        mut builder: ComputationGraphBuilder,
        name: ComponentName,
        definition: &ContinuousQueryDefinition,
        bindings: Bindings,
    ) -> anyhow::Result<ComputationGraphBuilder> {
        let mut specification = specification(definition, &bindings)?;
        let factory = bindings
            .factory
            .clone()
            .unwrap_or_else(super::query_support::query_factory);
        let indexes = resource("query-indexes", definition)?;
        let handle =
            QueryIndexProviderResource::handle(ResourceRole::IndexBackend, bindings.provider);
        let capabilities = handle.capabilities();
        builder = builder
            .declare_resource(ResourceSpecification {
                id: indexes.clone(),
                role: ResourceRole::IndexBackend,
                ownership: ResourceOwnership::Borrowed,
                binding: Arc::from(format!("query-indexes:{}", definition.id)),
            })?
            .provide_resource(indexes.clone(), handle)?;
        specification
            .dependencies
            .insert(Arc::from("indexes"), vec![indexes]);
        if let Some(progress) = bindings.progress {
            let id = resource("query-progress", definition)?;
            builder = builder
                .declare_resource(ResourceSpecification {
                    id: id.clone(),
                    role: ResourceRole::Checkpoint,
                    ownership: ResourceOwnership::Borrowed,
                    binding: Arc::from(format!("query-progress:{}", definition.id)),
                })?
                .provide_resource(
                    id.clone(),
                    ResourceHandle::new(
                        ResourceRole::Checkpoint,
                        Arc::new(QuerySourceProgressResource(progress)),
                    )
                    .with_capabilities(capabilities),
                )?;
            specification
                .dependencies
                .insert(Arc::from("source_progress"), vec![id]);
        }
        if let Some(bootstrap) = bindings.bootstrap {
            let id = resource("query-bootstrap", definition)?;
            builder = builder
                .declare_resource(ResourceSpecification {
                    id: id.clone(),
                    role: ResourceRole::Bootstrap,
                    ownership: ResourceOwnership::Graph,
                    binding: Arc::from(format!("query-bootstrap:{}", definition.id)),
                })?
                .provide_resource(
                    id.clone(),
                    ResourceHandle::new(
                        ResourceRole::Bootstrap,
                        Arc::new(QueryBootstrapResource(bootstrap)),
                    ),
                )?;
            specification
                .dependencies
                .insert(Arc::from("bootstrap"), vec![id]);
        }
        if let Some(catalog) = bindings.catalog {
            let id = resource("query-catalog", definition)?;
            builder = builder
                .declare_resource(ResourceSpecification {
                    id: id.clone(),
                    role: ResourceRole::QueryCatalog,
                    ownership: ResourceOwnership::Borrowed,
                    binding: Arc::from(format!("query-catalog:{}", definition.id)),
                })?
                .provide_resource(
                    id.clone(),
                    ResourceHandle::new(ResourceRole::QueryCatalog, Arc::new(catalog)),
                )?;
            specification
                .dependencies
                .insert(Arc::from("catalog"), vec![id]);
        }
        let output = Endpoint::new(definition.id.clone(), PortId::try_new("out")?);
        Ok(builder
            .component(name, specification, factory)
            .bind_stream(output, definition.output_stream.clone()))
    }

    /// The rows of `query`'s current result snapshot, as JSON.
    pub async fn rows(
        catalog: &QueryResultsCatalog,
        query: &ComponentId,
    ) -> anyhow::Result<Vec<serde_json::Value>> {
        let snapshot = catalog
            .snapshot(query, std::time::Duration::from_secs(5))
            .await?;
        Ok(
            QueryChangeCodec::legacy_snapshot_rows(&snapshot.projector, snapshot.rows)?
                .map(|(_, row)| row)
                .collect(),
        )
    }
}
