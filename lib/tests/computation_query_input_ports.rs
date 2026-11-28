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

//! Ordinary queries over a native source with two graph outputs. The first
//! declared output ("audit") carries `Audit` nodes and the second ("data")
//! carries `Item` nodes, each with its own snapshot, live emissions and
//! producer identity. A query that bound the first port by accident would read
//! the wrong dataset, so these tests distinguish the factory-designated primary
//! and explicitly selected outputs from a first-port guess.

#![cfg(test)]

#[path = "support/mod.rs"]
mod fixture_support;
#[path = "query_support/mod.rs"]
mod query_support;
use fixture_support::FixtureGraphBuilderExt as _;

use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use async_trait::async_trait;
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};
use drasi_core_types::ComponentName;
use drasi_lib::{computation::v1::*, DrasiLib, Query};
use serde_json::json;
use tokio::sync::mpsc;

const SCOPE: &str = "query-input-ports";

fn component(id: &str) -> ComponentId {
    fixture_support::component_id(match id {
        "plugin" => 1,
        "audit-sink" => 2,
        "data-sink" => 3,
        other => panic!("missing explicit fixture component ID for {other}"),
    })
}

fn port(id: &str) -> PortId {
    PortId::try_new(id).expect("port id")
}

fn endpoint(component_id: &str, port_id: &str) -> Endpoint {
    Endpoint::new(component(component_id), port(port_id))
}

fn stream(component_id: &str, port_id: &str) -> StreamId {
    StreamId::try_new(format!("{component_id}/{port_id}")).expect("stream id")
}

/// `Audit` nodes are on the first declared port, `Item` nodes on the second.
fn label(port_id: &str) -> &'static str {
    match port_id {
        "audit" => "Audit",
        "data" => "Item",
        other => panic!("unexpected fixture port {other}"),
    }
}

struct LiveEvent {
    port: &'static str,
    key: &'static str,
    value: i64,
    /// `SystemMetadata.timestamp` is optional; `None` is a valid emission.
    timestamp: Option<chrono::DateTime<chrono::Utc>>,
}

struct PortState {
    producer: GraphProducerIdentity,
    rows: BTreeMap<String, i64>,
    /// Logical position of the output's content, including seeded data.
    sequence: u64,
    /// Transport sequence of this output's stream: its first emission is 1,
    /// whatever the logical position at that time.
    emitted: u64,
}

/// The fixture's own per-output state. Providers derive graph records from it
/// on demand; the source emits live events from the same state.
struct Fixture {
    component: String,
    ports: Mutex<BTreeMap<&'static str, PortState>>,
    events: tokio::sync::Mutex<mpsc::Receiver<LiveEvent>>,
    sender: mpsc::Sender<LiveEvent>,
    creates: AtomicUsize,
}

type Failure = OutputReadError;
type ReadResult<T> = std::result::Result<T, Failure>;

impl Fixture {
    fn new(component_id: &str) -> Arc<Self> {
        let (sender, events) = mpsc::channel(8);
        let ports = ["audit", "data"]
            .into_iter()
            .map(|name| {
                let producer = GraphProducerIdentity::volatile(
                    SCOPE.into(),
                    SCOPE.into(),
                    component(component_id),
                    stream(component_id, name),
                )
                .expect("producer identity");
                (
                    name,
                    PortState {
                        producer,
                        rows: BTreeMap::new(),
                        sequence: 0,
                        emitted: 0,
                    },
                )
            })
            .collect();
        Arc::new(Self {
            component: component_id.into(),
            ports: Mutex::new(ports),
            events: tokio::sync::Mutex::new(events),
            sender,
            creates: AtomicUsize::new(0),
        })
    }

    /// Data that exists before any query starts; it is only visible through the
    /// output's snapshot.
    fn seed(&self, port_id: &'static str, key: &str, value: i64) {
        let mut ports = self.ports.lock().expect("fixture state");
        let state = ports.get_mut(port_id).expect("fixture port");
        state.sequence += 1;
        state.rows.insert(key.into(), value);
    }

    async fn send(&self, port_id: &'static str, key: &'static str, value: i64) {
        self.send_at(port_id, key, value, Some(chrono::Utc::now()))
            .await;
    }

    /// An emission whose envelope carries no source timestamp.
    async fn send_untimed(&self, port_id: &'static str, key: &'static str, value: i64) {
        self.send_at(port_id, key, value, None).await;
    }

    async fn send_at(
        &self,
        port_id: &'static str,
        key: &'static str,
        value: i64,
        timestamp: Option<chrono::DateTime<chrono::Utc>>,
    ) {
        self.sender
            .send(LiveEvent {
                port: port_id,
                key,
                value,
                timestamp,
            })
            .await
            .expect("fixture source is running");
    }

    #[allow(clippy::too_many_arguments)]
    fn insert(
        &self,
        port_id: &str,
        key: &str,
        value: i64,
        effective_from: u64,
        sequence: u64,
        timestamp: Option<chrono::DateTime<chrono::Utc>>,
        producer: &GraphProducerIdentity,
    ) -> ChangeEnvelope {
        GraphChangeCodec::encode_change(
            SourceChange::Insert {
                element: Element::Node {
                    metadata: ElementMetadata {
                        reference: ElementReference::new(&self.component, key),
                        labels: Arc::from(vec![Arc::<str>::from(label(port_id))]),
                        effective_from,
                    },
                    properties: ElementPropertyMap::from(json!({ "value": value })),
                },
            },
            producer.stream().clone(),
            sequence,
            timestamp,
        )
        .expect("graph-change envelope")
    }

    fn emit(&self, event: LiveEvent) -> anyhow::Result<OutputEnvelope> {
        let mut ports = self.ports.lock().expect("fixture state");
        let state = ports.get_mut(event.port).expect("fixture port");
        state.sequence += 1;
        state.emitted += 1;
        state.rows.insert(event.key.into(), event.value);
        let mut envelope = self.insert(
            event.port,
            event.key,
            event.value,
            state.sequence,
            state.emitted,
            event.timestamp,
            &state.producer,
        );
        GraphProducerProgress::annotate(&mut envelope, &state.producer, state.sequence)?;
        Ok(OutputEnvelope {
            execution_context: Default::default(),
            port: port(event.port),
            envelope,
        })
    }

    fn snapshot(&self, port_id: &'static str) -> ReadResult<OutputSnapshot> {
        let ports = self.ports.lock().expect("fixture state");
        let state = &ports[port_id];
        let records: Vec<_> = state
            .rows
            .iter()
            .map(|(key, value)| {
                let envelope = self.insert(port_id, key, *value, 1, 1, None, &state.producer);
                let ChangeOperation::Added { after, .. } = &envelope.changes().operations()[0]
                else {
                    panic!("fixture inserts are additions");
                };
                (after.identity().clone(), after.clone())
            })
            .collect();
        OutputSnapshot::try_new(
            OutputCursor::try_new(state.producer.clone(), state.sequence)?,
            format!("{}/{port_id}", self.component),
            GraphChangeCodec::schema().descriptor().clone(),
            records.into_iter().collect(),
        )
    }
}

struct PortSnapshot {
    fixture: Arc<Fixture>,
    port: &'static str,
}

#[async_trait]
impl SnapshotProvider for PortSnapshot {
    async fn snapshot(&self) -> ReadResult<OutputSnapshot> {
        self.fixture.snapshot(self.port)
    }
}

struct FixtureSource {
    descriptor: ComponentDescriptor,
    fixture: Arc<Fixture>,
}

#[async_trait]
impl ComputationComponent for FixtureSource {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    fn output_readers(&self) -> OutputReaders {
        ["audit", "data"]
            .into_iter()
            .fold(OutputReaders::new(), |readers, name| {
                readers.with_snapshot(
                    port(name),
                    Arc::new(PortSnapshot {
                        fixture: self.fixture.clone(),
                        port: name,
                    }),
                )
            })
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl EnvelopeSource for FixtureSource {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        let mut events = self.fixture.events.lock().await;
        match events.recv().await {
            Some(event) => self.fixture.emit(event).map(Some),
            None => Ok(None),
        }
    }
}

type Received = Arc<Mutex<Vec<ChangeEnvelope>>>;

struct FixtureSink {
    descriptor: ComponentDescriptor,
    received: Received,
}

#[async_trait]
impl ComputationComponent for FixtureSink {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl EnvelopeSink for FixtureSink {
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Handled
    }

    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        self.received.lock().expect("sink").push(input.envelope);
        Ok(())
    }
}

fn graph_port(id: &str, direction: PortDirection) -> PortDescriptor {
    PortDescriptor::new(
        port(id),
        direction,
        GraphChangeCodec::schema().descriptor().clone(),
        PipeRequirements::default(),
    )
}

/// A native source factory with two graph outputs, `audit` before `data`.
struct SourceFactory {
    descriptor: FactoryDescriptor,
    primaries: PortPrimaries,
    fixture: Arc<Fixture>,
}

impl SourceFactory {
    fn new(fixture: Arc<Fixture>, primaries: PortPrimaries) -> Arc<Self> {
        Arc::new(Self {
            descriptor: FactoryDescriptor {
                implementation: ImplementationIdentity::try_new("test/two-output-source", "1")
                    .expect("implementation"),
                role: ComponentRole::Source,
                configuration_version: 1,
                configuration: ConfigurationSchema::default(),
                dependencies: BTreeMap::new(),
            },
            primaries,
            fixture,
        })
    }

    fn specification(&self) -> ComponentSpecification {
        ComponentSpecification {
            descriptor: ComponentDescriptor::try_new(
                component(&self.fixture.component),
                vec![
                    graph_port("audit", PortDirection::Output),
                    graph_port("data", PortDirection::Output),
                ],
            )
            .expect("descriptor"),
            role: ComponentRole::Source,
            completion: None,
            implementation: self.descriptor.implementation.clone(),
            configuration_version: 1,
            configuration: BTreeMap::new(),
            dependencies: BTreeMap::new(),
        }
    }
}

#[async_trait]
impl ComponentFactory for SourceFactory {
    fn describe(
        &self,
        _context: &drasi_lib::computation::v1::ConstructionContext,
    ) -> anyhow::Result<drasi_lib::computation::v1::ComponentDescription> {
        Ok(drasi_lib::computation::v1::ComponentDescription::undeclared())
    }
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }

    fn primary_ports(&self) -> PortPrimaries {
        self.primaries.clone()
    }

    fn validate(&self, specification: &ComponentSpecification) -> anyhow::Result<()> {
        anyhow::ensure!(
            specification.descriptor == self.specification().descriptor,
            "unexpected two-output source interface"
        );
        Ok(())
    }

    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        self.fixture.creates.fetch_add(1, Ordering::SeqCst);
        Ok(ConstructedComponent::source(Box::new(FixtureSource {
            descriptor: context.specification.descriptor.clone(),
            fixture: self.fixture.clone(),
        })))
    }
}

struct Installed {
    core: Arc<DrasiLib>,
    fixture: Arc<Fixture>,
    audit_received: Received,
    data_received: Received,
}

fn primary(port_id: &str) -> PortPrimaries {
    PortPrimaries::new(None, Some(port(port_id)))
}

/// Install `native` with an `audit` consumer and a `data` consumer: every
/// declared output of the source stays connected, as the architecture requires.
async fn install(primaries: PortPrimaries) -> Installed {
    let fixture = Fixture::new("plugin");
    fixture.seed("audit", "a1", 10);
    fixture.seed("data", "i1", 1);
    fixture.seed("data", "i2", 2);
    let audit_received = Received::default();
    let data_received = Received::default();
    let factory = SourceFactory::new(fixture.clone(), primaries);
    let specification = factory.specification();
    let mut batch = ComponentBatch::builder().component(
        ComponentName::try_new("plugin").expect("fixture name"),
        specification,
        factory,
    );
    for (name, received) in [("audit", &audit_received), ("data", &data_received)] {
        let sink = format!("{name}-sink");
        batch = batch
            .sink(
                ComponentName::try_new(sink.as_str()).expect("fixture name"),
                Box::new(FixtureSink {
                    descriptor: ComponentDescriptor::try_new(
                        component(&sink),
                        vec![graph_port("in", PortDirection::Input)],
                    )
                    .expect("sink descriptor"),
                    received: received.clone(),
                }),
            )
            .bind_stream(endpoint("plugin", name), stream("plugin", name))
            .connect(
                EdgeDefinition::new(endpoint("plugin", name), endpoint(&sink, "in")),
                Box::new(BoundedPipeConfig { capacity: 8 }),
            );
    }
    let core = Arc::new(
        DrasiLib::builder()
            .with_allow_external_component_ids(true)
            .with_query_factory(query_support::query_factory())
            .with_id("query-input-ports")
            .build()
            .await
            .expect("instance"),
    );
    core.add_components(batch.build().expect("batch").auto_start(false))
        .await
        .expect("add components");
    let status = core
        .reconcile_desired_state()
        .await
        .expect("declared topology");
    assert!(status.applied && status.error.is_none(), "{status:?}");
    core.component_by_name(
        &drasi_core_types::ComponentName::try_new("plugin").expect("fixture component name"),
    )
    .expect("source")
    .wait_created()
    .await
    .expect("source construction");
    Installed {
        core,
        fixture,
        audit_received,
        data_received,
    }
}

impl Installed {
    async fn start_components(&self) {
        for id in ["audit-sink", "data-sink", "plugin"] {
            let name =
                drasi_core_types::ComponentName::try_new(id).expect("fixture component name");
            self.core
                .component_by_name(&name)
                .expect("component")
                .start()
                .await
                .unwrap_or_else(|error| panic!("start {id}: {error:#?}"));
        }
    }

    async fn start_query(&self, id: &drasi_core_types::ComponentName) {
        self.core
            .start_query_by_name(id)
            .await
            .unwrap_or_else(|error| panic!("start query {id}: {error:#}"));
        self.core
            .component_by_name(id)
            .expect("query component")
            .wait_started()
            .await
            .unwrap_or_else(|error| panic!("query {id} did not start: {error:#}"));
    }

    /// The data endpoints this query's input edges actually bind. The query's
    /// own scheduled-work helper is infrastructure, not input.
    fn upstream(&self, query: &drasi_core_types::ComponentName) -> Vec<(ComponentId, PortId)> {
        let query_id = self
            .core
            .component_by_name(query)
            .expect("query component")
            .id()
            .clone();
        let snapshot = self.core.computation_control().unwrap().desired_snapshot();
        let scheduled = QueryScheduledSourceFactory::default();
        let mut upstream: Vec<_> = snapshot
            .edges
            .iter()
            .filter(|edge| edge.definition.to.component == query_id)
            .filter(|edge| {
                snapshot.specifications[&edge.definition.from.component].implementation
                    != scheduled.descriptor().implementation
            })
            .map(|edge| {
                (
                    edge.definition.from.component.clone(),
                    edge.definition.from.port.clone(),
                )
            })
            .collect();
        upstream.sort();
        upstream
    }

    /// The recorded failure, if any, of each named component.
    fn failures(&self, ids: &[&str]) -> Vec<(String, Option<String>)> {
        let observed = self.core.computation_control().unwrap().observed();
        ids.iter()
            .map(|id| {
                let component = self
                    .core
                    .component_by_name(&ComponentName::try_new(*id).expect("fixture name"))
                    .expect("admitted component");
                let failure = observed
                    .components
                    .get(component.id())
                    .expect("observed component")
                    .failure
                    .as_ref()
                    .map(|failure| format!("{failure:?}"));
                (id.to_string(), failure)
            })
            .collect()
    }

    async fn values(&self, query: &drasi_core_types::ComponentName) -> Vec<i64> {
        let mut values: Vec<_> = self
            .core
            .get_query_results_by_name(query)
            .await
            .unwrap_or_else(|error| panic!("results of {query}: {error:#}"))
            .iter()
            .map(|row| row["value"].as_i64().expect("integer result"))
            .collect();
        values.sort_unstable();
        values
    }

    async fn wait_for(&self, query: &drasi_core_types::ComponentName, expected: &[i64]) {
        let query_id = self
            .core
            .component_by_name(query)
            .expect("query component")
            .id()
            .to_string();
        let outcome = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if self.values(query).await == expected {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(
            outcome.is_ok(),
            "query {query} never reached {expected:?}; it has {:?}; status {:?}; observed {:?}",
            self.values(query).await,
            self.core.get_query_status_by_name(query).await,
            self.core
                .computation_control()
                .unwrap()
                .observed()
                .relationships
                .iter()
                .filter(|(edge, _)| edge.to.component.as_str() == query_id)
                .collect::<Vec<_>>()
        );
    }

    /// Return the failure of declaring or starting `config`. Admission may keep
    /// a failed declaration, so the failure may surface on start instead of add.
    async fn failure(&self, config: drasi_lib::config::QueryConfig) -> String {
        let name = config.name.clone();
        if let Err(error) = self.core.add_query(config).await {
            return format!("{error:#}");
        }
        let started = self.core.start_query_by_name(&name).await;
        let failure = match started {
            Err(error) => format!("{error:#}"),
            Ok(()) => {
                let waited = self
                    .core
                    .component_by_name(&name)
                    .expect("query component")
                    .wait_started()
                    .await;
                match waited {
                    Err(error) => format!("{error:#}"),
                    Ok(_) => panic!("query {name} started with an unresolvable input"),
                }
            }
        };
        assert!(
            self.core
                .get_query_results_by_name(&name)
                .await
                .map_or(true, |rows| rows.is_empty()),
            "query {name} must not process data"
        );
        failure
    }
}

fn query(id: drasi_core_types::ComponentName, label: &str) -> Query {
    Query::cypher(id)
        .query(format!("MATCH (n:{label}) RETURN n.value AS value"))
        .auto_start(false)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn primary_and_explicit_outputs_bind_and_read_their_own_data() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let installed = install(primary("data")).await;
        let core = &installed.core;
        for config in [
            // No port: the designated primary (`data`), not the first declared output.
            query(
                drasi_core_types::ComponentName::try_new("implicit-items")
                    .expect("fixture component name"),
                "Item",
            )
            .from_input_by_name(
                drasi_core_types::ComponentName::try_new("plugin").expect("fixture component name"),
            )
            .build()
            .expect("valid query"),
            query(
                drasi_core_types::ComponentName::try_new("implicit-audits")
                    .expect("fixture component name"),
                "Audit",
            )
            .from_input_by_name(
                drasi_core_types::ComponentName::try_new("plugin").expect("fixture component name"),
            )
            .build()
            .expect("valid query"),
            query(
                drasi_core_types::ComponentName::try_new("audit-audits")
                    .expect("fixture component name"),
                "Audit",
            )
            .from_input_port_by_name(
                drasi_core_types::ComponentName::try_new("plugin").expect("fixture component name"),
                drasi_contracts::PortId::try_new("audit").expect("fixture PortId"),
            )
            .build()
            .expect("valid query"),
            query(
                drasi_core_types::ComponentName::try_new("audit-items")
                    .expect("fixture component name"),
                "Item",
            )
            .from_input_port_by_name(
                drasi_core_types::ComponentName::try_new("plugin").expect("fixture component name"),
                drasi_contracts::PortId::try_new("audit").expect("fixture PortId"),
            )
            .build()
            .expect("valid query"),
            query(
                drasi_core_types::ComponentName::try_new("data-items")
                    .expect("fixture component name"),
                "Item",
            )
            .from_input_port_by_name(
                drasi_core_types::ComponentName::try_new("plugin").expect("fixture component name"),
                drasi_contracts::PortId::try_new("data").expect("fixture PortId"),
            )
            .with_result_label("DataItem")
            .build()
            .expect("valid query"),
        ] {
            core.add_query_with_handle(config)
                .await
                .expect("add query")
                .wait_created()
                .await
                .expect("query construction");
        }
        installed.start_components().await;
        for id in ["implicit-items", "implicit-audits", "audit-audits", "audit-items", "data-items"]
        {
            installed
                .start_query(
                    &drasi_core_types::ComponentName::try_new(id).expect("fixture component name"),
                )
                .await;
        }

        // Each query reads exactly one output of the source.
        for (name, selected) in [
            ("implicit-items", "data"),
            ("implicit-audits", "data"),
            ("audit-audits", "audit"),
            ("audit-items", "audit"),
            ("data-items", "data"),
        ] {
            assert_eq!(
                installed.upstream(
                    &drasi_core_types::ComponentName::try_new(name)
                        .expect("fixture component name"),
                ),
                [(component("plugin"), port(selected))],
                "{name}"
            );
        }

        // Bootstrap comes from the selected output's own snapshot.
        installed
            .wait_for(
                &drasi_core_types::ComponentName::try_new("implicit-items")
                    .expect("fixture component name"),
                &[1, 2],
            )
            .await;
        installed
            .wait_for(
                &drasi_core_types::ComponentName::try_new("data-items")
                    .expect("fixture component name"),
                &[1, 2],
            )
            .await;
        installed
            .wait_for(
                &drasi_core_types::ComponentName::try_new("audit-audits")
                    .expect("fixture component name"),
                &[10],
            )
            .await;
        assert_eq!(
            installed
                .values(
                    &drasi_core_types::ComponentName::try_new("implicit-audits")
                        .expect("fixture component name")
                )
                .await,
            Vec::<i64>::new()
        );
        assert_eq!(
            installed
                .values(
                    &drasi_core_types::ComponentName::try_new("audit-items")
                        .expect("fixture component name")
                )
                .await,
            Vec::<i64>::new()
        );

        // Live data follows the same selected output.
        installed.fixture.send("audit", "a2", 20).await;
        installed.fixture.send("data", "i3", 3).await;
        installed
            .wait_for(
                &drasi_core_types::ComponentName::try_new("implicit-items")
                    .expect("fixture component name"),
                &[1, 2, 3],
            )
            .await;
        installed
            .wait_for(
                &drasi_core_types::ComponentName::try_new("data-items")
                    .expect("fixture component name"),
                &[1, 2, 3],
            )
            .await;
        installed
            .wait_for(
                &drasi_core_types::ComponentName::try_new("audit-audits")
                    .expect("fixture component name"),
                &[10, 20],
            )
            .await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            installed
                .values(
                    &drasi_core_types::ComponentName::try_new("implicit-audits")
                        .expect("fixture component name")
                )
                .await,
            Vec::<i64>::new()
        );
        assert_eq!(
            installed
                .values(
                    &drasi_core_types::ComponentName::try_new("audit-items")
                        .expect("fixture component name")
                )
                .await,
            Vec::<i64>::new()
        );

        // The fixed output schemas and the other subscribers are unaffected.
        for (received, name) in
            [(&installed.audit_received, "audit"), (&installed.data_received, "data")]
        {
            tokio::time::timeout(Duration::from_secs(10), async {
                while received.lock().unwrap().is_empty() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("sink receives its own output");
            let received = received.lock().unwrap();
            assert_eq!(received.len(), 1, "{name}");
            assert_eq!(received[0].system().stream(), &stream("plugin", name));
            assert_eq!(
                received[0].changes().schema(),
                GraphChangeCodec::schema().descriptor()
            );
        }
        assert_eq!(installed.fixture.creates.load(Ordering::SeqCst), 1);
        core.shutdown().await.expect("shutdown");
    })
    .await
    .expect("query input ports stalled");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_outputs_without_a_primary_require_an_explicit_port() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let installed = install(PortPrimaries::default()).await;
        let failure = installed
            .failure(
                query(
                    drasi_core_types::ComponentName::try_new("ambiguous")
                        .expect("fixture component name"),
                    "Item",
                )
                .from_input_by_name(
                    drasi_core_types::ComponentName::try_new("plugin")
                        .expect("fixture component name"),
                )
                .build()
                .expect("valid query"),
            )
            .await;
        assert!(failure.contains("ambiguous Output port"), "{failure}");
        assert!(
            failure.contains(r#"[PortId("audit"), PortId("data")]"#),
            "{failure}"
        );

        // The same source works once the port is named, and the rejected query
        // never consumed or disturbed it.
        installed
            .core
            .add_query_with_handle(
                query(
                    drasi_core_types::ComponentName::try_new("named")
                        .expect("fixture component name"),
                    "Item",
                )
                .from_input_port_by_name(
                    drasi_core_types::ComponentName::try_new("plugin")
                        .expect("fixture component name"),
                    drasi_contracts::PortId::try_new("data").expect("fixture PortId"),
                )
                .build()
                .expect("valid query"),
            )
            .await
            .expect("add named query")
            .wait_created()
            .await
            .expect("query construction");
        installed.start_components().await;
        installed
            .start_query(
                &drasi_core_types::ComponentName::try_new("named").expect("fixture component name"),
            )
            .await;
        assert_eq!(
            installed.upstream(
                &drasi_core_types::ComponentName::try_new("named").expect("fixture component name")
            ),
            [(component("plugin"), port("data"))]
        );
        installed
            .wait_for(
                &drasi_core_types::ComponentName::try_new("named").expect("fixture component name"),
                &[1, 2],
            )
            .await;
        assert!(installed
            .upstream(
                &drasi_core_types::ComponentName::try_new("ambiguous")
                    .expect("fixture component name")
            )
            .is_empty());
        installed.core.shutdown().await.expect("shutdown");
    })
    .await
    .expect("ambiguous input stalled");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unknown_and_wrong_direction_ports_fail_before_processing() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let installed = install(primary("data")).await;
        installed
            .core
            .add_query_with_handle(query(drasi_core_types::ComponentName::try_new("upstream").expect("fixture component name"), "Item").from_input_by_name(drasi_core_types::ComponentName::try_new("plugin").expect("fixture component name")).build().expect("valid query"))
            .await
            .expect("add upstream query")
            .wait_created().await.expect("query construction");
        installed.start_components().await;
        installed.start_query(&drasi_core_types::ComponentName::try_new("upstream").expect("fixture component name")).await;
        installed.wait_for(&drasi_core_types::ComponentName::try_new("upstream").expect("fixture component name"), &[1, 2]).await;

        // A source has no input port, and a query's `in` is not an output.
        for (config, needle) in [
            (
                query(drasi_core_types::ComponentName::try_new("unknown").expect("fixture component name"), "Item")
                    .from_input_port_by_name(drasi_core_types::ComponentName::try_new("plugin").expect("fixture component name"), drasi_contracts::PortId::try_new("missing").expect("fixture PortId"))
                    .build().expect("valid query"),
                r#"no Output port PortId("missing") is declared (declared Output ports: [PortId("audit"), PortId("data")])"#,
            ),
            (
                query(drasi_core_types::ComponentName::try_new("source-input").expect("fixture component name"), "Item")
                    .from_input_port_by_name(drasi_core_types::ComponentName::try_new("plugin").expect("fixture component name"), drasi_contracts::PortId::try_new("in").expect("fixture PortId"))
                    .build().expect("valid query"),
                r#"no Output port PortId("in") is declared (declared Output ports: [PortId("audit"), PortId("data")])"#,
            ),
            (
                query(drasi_core_types::ComponentName::try_new("wrong-direction").expect("fixture component name"), "Item")
                    .from_input_port_by_name(drasi_core_types::ComponentName::try_new("upstream").expect("fixture component name"), drasi_contracts::PortId::try_new("in").expect("fixture PortId"))
                    .build().expect("valid query"),
                r#"no Output port PortId("in") is declared (declared Output ports: [PortId("out"), PortId("snapshot")])"#,
            ),
        ] {
            let name = config.name.clone();
            let failure = installed.failure(config).await;
            assert!(failure.contains(needle), "{name}: {failure}");
            assert!(installed.upstream(&name).is_empty(), "{name}");
        }

        // The healthy query and its source are unaffected by the failures.
        installed.fixture.send("data", "i3", 3).await;
        installed.wait_for(&drasi_core_types::ComponentName::try_new("upstream").expect("fixture component name"), &[1, 2, 3]).await;
        installed.core.shutdown().await.expect("shutdown");
    })
    .await
    .expect("invalid ports stalled");
}

/// `SystemMetadata.timestamp` is optional, so a native source may emit live
/// data without a source time. An ordinary query must process it like timed
/// data. The checks are ordered so a rejected send, a failed source or a failed
/// query is reported as such rather than as a quiet query.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn untimed_input_is_processed_after_the_snapshot() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let installed = install(primary("data")).await;
        installed
            .core
            .add_query_with_handle(
                query(
                    drasi_core_types::ComponentName::try_new("untimed")
                        .expect("fixture component name"),
                    "Item",
                )
                .from_input_by_name(
                    drasi_core_types::ComponentName::try_new("plugin")
                        .expect("fixture component name"),
                )
                .build()
                .expect("valid query"),
            )
            .await
            .expect("add query")
            .wait_created()
            .await
            .expect("query construction");
        installed.start_components().await;
        installed
            .start_query(
                &drasi_core_types::ComponentName::try_new("untimed")
                    .expect("fixture component name"),
            )
            .await;
        installed
            .wait_for(
                &drasi_core_types::ComponentName::try_new("untimed")
                    .expect("fixture component name"),
                &[1, 2],
            )
            .await;

        installed.fixture.send_untimed("data", "i3", 3).await;

        // The source accepted the emission and its other subscriber received it.
        let delivered = tokio::time::timeout(Duration::from_secs(5), async {
            while installed.data_received.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(
            delivered.is_ok(),
            "the untimed envelope was never delivered; failures: {:?}",
            installed.failures(&["plugin", "data-sink", "untimed"])
        );
        {
            let received = installed.data_received.lock().unwrap();
            assert_eq!(received.len(), 1);
            assert_eq!(received[0].system().timestamp(), None);
        }
        let failures = installed.failures(&["plugin", "data-sink", "untimed"]);
        assert!(
            failures.iter().all(|(_, failure)| failure.is_none()),
            "a component failed on untimed input: {failures:?}"
        );

        let processed = tokio::time::timeout(Duration::from_secs(5), async {
            while installed
                .values(
                    &drasi_core_types::ComponentName::try_new("untimed")
                        .expect("fixture component name"),
                )
                .await
                != [1, 2, 3]
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(
            processed.is_ok(),
            "the query did not process untimed input: it has {:?}, status {:?}, failures {:?}",
            installed
                .values(
                    &drasi_core_types::ComponentName::try_new("untimed")
                        .expect("fixture component name")
                )
                .await,
            installed
                .core
                .get_query_status_by_name(
                    &drasi_core_types::ComponentName::try_new("untimed")
                        .expect("fixture component name")
                )
                .await,
            installed.failures(&["plugin", "untimed"])
        );
        installed.core.shutdown().await.expect("shutdown");
    })
    .await
    .expect("untimed input stalled");
}
