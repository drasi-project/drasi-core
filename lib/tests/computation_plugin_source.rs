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

use async_trait::async_trait;
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};
use drasi_lib::{computation::v1::*, DrasiLib};
use drasi_source_application::{ApplicationSource, ApplicationSourceConfig, PropertyMapBuilder};
#[allow(dead_code)]
#[path = "computation_support/instance.rs"]
mod instance_support;
use instance_support::{instance_graph_id, InstalledComponents};
#[path = "query_support/mod.rs"]
mod query_support;

use std::{
    collections::{BTreeMap, HashSet},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::mpsc;

struct Bootstrap {
    rows: Arc<Mutex<Vec<SourceChange>>>,
    calls: Arc<AtomicUsize>,
}
#[async_trait]
impl drasi_lib::bootstrap::BootstrapProvider for Bootstrap {
    async fn bootstrap(
        &self,
        request: drasi_lib::bootstrap::BootstrapRequest,
        context: &drasi_lib::bootstrap::BootstrapContext,
        sender: drasi_lib::channels::BootstrapEventSender,
        _: Option<&drasi_lib::SourceSubscriptionSettings>,
    ) -> anyhow::Result<drasi_lib::bootstrap::BootstrapResult> {
        assert!(request.node_labels.contains(&"Item".to_owned()));
        self.calls.fetch_add(1, Ordering::SeqCst);
        let rows = self.rows.lock().expect("rows").clone();
        let count = rows.len();
        for (sequence, change) in rows.into_iter().enumerate() {
            sender
                .send(drasi_lib::channels::BootstrapEvent {
                    source_id: context.source_id.clone(),
                    change,
                    timestamp: chrono::Utc::now(),
                    sequence: sequence as u64,
                })
                .await?;
        }
        Ok(drasi_lib::bootstrap::BootstrapResult {
            event_count: count,
            source_position: None,
        })
    }
}
fn row(id: &str) -> SourceChange {
    SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("app", id),
                labels: Arc::from([Arc::from("Item")]),
                effective_from: 1000,
            },
            properties: ElementPropertyMap::from(serde_json::json!({"name":id})),
        },
    }
}

#[test]
fn subscription_replacement_preserves_the_source_and_rejects_rebinding() -> anyhow::Result<()> {
    let factory = SourcePluginAdapterFactory::default();
    let current = ComponentSpecification {
        descriptor: ComponentDescriptor::try_new(
            id("source"),
            vec![PortDescriptor::new(
                port("out"),
                PortDirection::Output,
                GraphChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
        )?,
        role: ComponentRole::Source,
        completion: None,
        implementation: factory.descriptor().implementation.clone(),
        configuration_version: 1,
        configuration: BTreeMap::from([(
            Arc::from("stream"),
            ConfigurationValue::Literal("app/out".into()),
        )]),
        dependencies: BTreeMap::from([
            (Arc::from("source"), vec![resource("host")]),
            (Arc::from("subscription"), vec![resource("subscription")]),
        ]),
    };
    let mut proposed = current.clone();
    proposed.dependencies.insert(
        Arc::from("subscription"),
        vec![resource("replacement-subscription")],
    );
    assert_eq!(
        factory.plan_update(&current, &proposed)?,
        ComponentUpdatePlan {
            mode: ComponentUpdateMode::Recreate,
            data: ComponentUpdateData::Preserve,
        }
    );
    proposed
        .dependencies
        .insert(Arc::from("source"), vec![resource("another-host")]);
    assert!(factory.plan_update(&current, &proposed).is_err());
    proposed = current.clone();
    proposed.configuration.insert(
        Arc::from("stream"),
        ConfigurationValue::Literal("another/out".into()),
    );
    assert!(factory.plan_update(&current, &proposed).is_err());
    Ok(())
}

struct Sink {
    descriptor: ComponentDescriptor,
    output: mpsc::Sender<ChangeEnvelope>,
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
        self.output.send(input.envelope).await?;
        Ok(())
    }
}
fn id(value: &str) -> ComponentId {
    match value {
        "first" => {
            ComponentId::try_new("00000000-0000-0000-0000-0000000001c3").expect("fixture UUID")
        }
        "second" => {
            ComponentId::try_new("00000000-0000-0000-0000-000000000300").expect("fixture UUID")
        }
        "query" => fixture_support::component_id(46),
        "source" | "app" => fixture_support::component_id(77),
        "sink" => fixture_support::component_id(101),
        other => panic!("missing explicit fixture component ID for {other}"),
    }
}
fn port(value: &str) -> PortId {
    PortId::try_new(value).expect("port")
}
fn endpoint(node: &str, name: &str) -> Endpoint {
    Endpoint::new(id(node), port(name))
}
fn resource(value: &str) -> ResourceId {
    ResourceId::try_new(value).expect("resource")
}
#[derive(Default)]
struct ApplicationFactory {
    input: Mutex<Option<drasi_source_application::ApplicationSourceHandle>>,
    durable: bool,
    subscription_control: bool,
    subscriptions: Arc<Mutex<Vec<drasi_lib::SourceSubscriptionSettings>>>,
    removed: Arc<Mutex<Vec<ComponentId>>>,
}
#[async_trait]
impl SourcePluginConstructor for ApplicationFactory {
    async fn create(&self) -> anyhow::Result<Box<dyn drasi_lib::Source>> {
        let (source, input) = ApplicationSource::new(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001c4")
                .expect("fixture UUID"),
            ApplicationSourceConfig {
                properties: Default::default(),
                durability: self.durable.then(|| drasi_lib::DurabilityConfig {
                    enabled: true,
                    ..Default::default()
                }),
            },
        )?;
        *self.input.lock().expect("input") = Some(input);
        Ok(Box::new(TrackedApplication {
            source,
            subscriptions: self.subscriptions.clone(),
            removed: self.removed.clone(),
            subscription_control: self.subscription_control,
        }))
    }
}

struct TrackedApplication {
    source: ApplicationSource,
    subscriptions: Arc<Mutex<Vec<drasi_lib::SourceSubscriptionSettings>>>,
    removed: Arc<Mutex<Vec<ComponentId>>>,
    subscription_control: bool,
}

struct ControlBeforeData {
    control: Option<Arc<drasi_lib::channels::SourceEventWrapper>>,
    receiver: Box<dyn drasi_lib::channels::ChangeReceiver<drasi_lib::channels::SourceEventWrapper>>,
}
#[async_trait]
impl drasi_lib::channels::ChangeReceiver<drasi_lib::channels::SourceEventWrapper>
    for ControlBeforeData
{
    async fn recv(&mut self) -> anyhow::Result<Arc<drasi_lib::channels::SourceEventWrapper>> {
        if let Some(control) = self.control.take() {
            return Ok(control);
        }
        self.receiver.recv().await
    }
}
#[async_trait]
impl drasi_lib::Source for TrackedApplication {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn id(&self) -> &drasi_core_types::ComponentId {
        self.source.id()
    }
    fn type_name(&self) -> &str {
        self.source.type_name()
    }
    fn properties(&self) -> std::collections::HashMap<String, serde_json::Value> {
        self.source.properties()
    }
    fn supports_replay(&self) -> bool {
        self.source.supports_replay()
    }
    async fn bind_runtime_context(&self, context: drasi_lib::SourceRuntimeContext) {
        self.source.bind_runtime_context(context).await;
    }
    async fn start(&self) -> anyhow::Result<()> {
        self.source.start().await
    }
    async fn stop(&self) -> anyhow::Result<()> {
        self.source.stop().await
    }
    async fn status(&self) -> drasi_lib::ComponentStatus {
        self.source.status().await
    }
    async fn set_bootstrap_provider(
        &self,
        bootstrap: Box<dyn drasi_lib::bootstrap::BootstrapProvider>,
    ) {
        self.source.set_bootstrap_provider(bootstrap).await;
    }
    async fn subscribe(
        &self,
        mut settings: drasi_lib::SourceSubscriptionSettings,
    ) -> anyhow::Result<drasi_lib::channels::SubscriptionResponse> {
        self.subscriptions
            .lock()
            .expect("subscriptions")
            .push(settings.clone());
        let control = if self.subscription_control {
            let sequence = settings
                .resume_sequence
                .unwrap_or(0)
                .checked_add(1)
                .expect("subscription control sequence");
            // Reserve the control's sequence before the application allocates live data.
            settings.resume_sequence = Some(sequence);
            Some(Arc::new(drasi_lib::channels::SourceEventWrapper::new(
                self.source.id().to_owned(),
                drasi_lib::channels::SourceEvent::Control(
                    drasi_lib::channels::SourceControl::Subscription {
                        query_id: settings.query_id.clone(),
                        query_instance_id: "subscription".into(),
                        node_labels: vec![],
                        rel_labels: vec![],
                        operation: drasi_lib::channels::ControlOperation::Insert,
                    },
                ),
                chrono::Utc::now(),
                sequence,
            )))
        } else {
            None
        };
        let mut response = self.source.subscribe(settings).await?;
        if let Some(control) = control {
            response.receiver = Box::new(ControlBeforeData {
                control: Some(control),
                receiver: response.receiver,
            });
        }
        Ok(response)
    }
    async fn remove_position_handle(&self, id: &drasi_core_types::ComponentId) {
        self.removed.lock().expect("removed").push(id.to_owned());
        self.source.remove_position_handle(id).await;
    }
    async fn on_subscriptions_complete(&self) {
        self.source.on_subscriptions_complete().await;
    }
}

async fn scenario() {
    let drasi = DrasiLib::builder()
        .with_allow_external_component_ids(true)
        .with_query_factory(query_support::query_factory())
        .with_id("plugin-source-instance")
        .build()
        .await
        .expect("instance");
    let services = drasi.computation_plugin_services().expect("services");
    let factory = Arc::new(ApplicationFactory::default());
    let host = SourcePluginHost::from_constructor(factory.clone(), services.clone())
        .await
        .expect("real source factory");
    let input = factory
        .input
        .lock()
        .expect("input")
        .clone()
        .expect("created handle");
    let rows = Arc::new(Mutex::new(vec![row("bootstrap")]));
    let calls = Arc::new(AtomicUsize::new(0));
    host.set_bootstrap_provider(Box::new(Bootstrap {
        rows: rows.clone(),
        calls: calls.clone(),
    }))
    .await
    .expect("bootstrap plugin");
    let progress =
        Arc::new(QuerySourceProgress::new(instance_graph_id(), id("query")).expect("progress"));
    let stream = StreamId::try_new("app/out").expect("stream");
    let subscription = LegacySourceSubscription::new(
        host.clone(),
        SourceSubscriptionOptions {
            enable_bootstrap: true,
            nodes: HashSet::from(["Item".into()]),
            bootstrap_timeout_secs: 5,
            ..Default::default()
        },
        stream.clone(),
        Some(progress.clone()),
        &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
            .expect("fixture UUID"),
    )
    .expect("subscription");
    let bootstrap = LegacySourceBootstrap::new(vec![subscription.clone()]);
    let catalog = QueryResultsCatalog::new(instance_graph_id()).expect("catalogue");
    let mut query = query_support::query_factory()
        .specification_from_config(
            id("query"),
            serde_json::json!({
                "query": "MATCH (n:Item) RETURN n.name AS name",
                "stream": "query/out",
                "outbox_capacity": 16,
            }),
        )
        .expect("query specification");
    query.dependencies.extend([
        (Arc::from("indexes"), vec![resource("indexes")]),
        (Arc::from("source_progress"), vec![resource("progress")]),
        (Arc::from("bootstrap"), vec![resource("bootstrap")]),
        (Arc::from("catalog"), vec![resource("catalog")]),
    ]);
    let rows_of = |catalog: QueryResultsCatalog| async move {
        catalog
            .snapshot(&id("query"), Duration::from_secs(5))
            .await
            .expect("query snapshot")
            .rows
            .len()
    };
    let (sender, mut output) = mpsc::channel(8);
    let source_factory = FactoryRegistry::standard()
        .get(
            &SourcePluginAdapterFactory::default()
                .descriptor()
                .implementation,
        )
        .expect("registered source adapter factory")
        .clone();
    let source_descriptor = ComponentDescriptor::try_new(
        id("source"),
        vec![PortDescriptor::new(
            port("out"),
            PortDirection::Output,
            GraphChangeCodec::schema().descriptor().clone(),
            PipeRequirements::default(),
        )],
    )
    .expect("descriptor");
    let mut builder = services
        .declare(ComputationGraph::builder(instance_graph_id()))
        .expect("services")
        .component(
            ComponentName::try_new("source").expect("fixture name"),
            ComponentSpecification {
                descriptor: source_descriptor,
                role: ComponentRole::Source,
                completion: None,
                implementation: source_factory.descriptor().implementation.clone(),
                configuration_version: 1,
                configuration: BTreeMap::from([(
                    Arc::from("stream"),
                    ConfigurationValue::Literal("app/out".into()),
                )]),
                dependencies: [
                    (Arc::from("source"), vec![resource("host")]),
                    (Arc::from("subscription"), vec![resource("subscription")]),
                    (Arc::from("progress"), vec![resource("progress")]),
                    (Arc::from("bootstrap"), vec![resource("source-bootstrap")]),
                ]
                .into_iter()
                .chain(services.dependencies())
                .collect(),
            },
            source_factory,
        )
        .fixture_component(query, query_support::query_factory())
        .fixture_sink(Box::new(Sink {
            descriptor: ComponentDescriptor::try_new(
                id("sink"),
                vec![PortDescriptor::new(
                    port("in"),
                    PortDirection::Input,
                    QueryChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )],
            )
            .expect("sink"),
            output: sender,
        }))
        .bind_stream(endpoint("source", "out"), stream)
        .bind_stream(
            endpoint("query", "out"),
            StreamId::try_new("query/out").expect("stream"),
        )
        .connect(
            EdgeDefinition::new(endpoint("source", "out"), endpoint("query", "in")),
            Box::new(BoundedPipeConfig { capacity: 8 }),
        )
        .connect(
            EdgeDefinition::new(endpoint("query", "out"), endpoint("sink", "in")),
            Box::new(BoundedPipeConfig { capacity: 8 }),
        )
        .relationship_policy(
            EdgeDefinition::new(endpoint("source", "out"), endpoint("query", "in")),
            RelationshipPolicy {
                activation: ActivationCoupling::RequiresRunning,
                rebind_on_consumer_replace: true,
                ..Default::default()
            },
        );
    for (name, role, ownership, handle) in [
        (
            "indexes",
            ResourceRole::IndexBackend,
            ResourceOwnership::Borrowed,
            QueryIndexProviderResource::handle(
                ResourceRole::IndexBackend,
                Arc::new(drasi_core::computation::InMemoryComputationProvider),
            ),
        ),
        (
            "catalog",
            ResourceRole::QueryCatalog,
            ResourceOwnership::Borrowed,
            ResourceHandle::new(ResourceRole::QueryCatalog, Arc::new(catalog.clone())),
        ),
        (
            "source-bootstrap",
            ResourceRole::Bootstrap,
            ResourceOwnership::Borrowed,
            host.bootstrap_resource()
                .expect("bootstrap")
                .expect("provider"),
        ),
        (
            "host",
            ResourceRole::LegacySource,
            ResourceOwnership::Graph,
            host.resource(),
        ),
        (
            "subscription",
            ResourceRole::SourceSubscription,
            ResourceOwnership::Graph,
            ResourceHandle::new(ResourceRole::SourceSubscription, subscription.clone())
                .with_cleanup(subscription),
        ),
        (
            "progress",
            ResourceRole::Checkpoint,
            ResourceOwnership::Borrowed,
            ResourceHandle::new(
                ResourceRole::Checkpoint,
                Arc::new(QuerySourceProgressResource(progress)),
            ),
        ),
        (
            "bootstrap",
            ResourceRole::Bootstrap,
            ResourceOwnership::Borrowed,
            ResourceHandle::new(
                ResourceRole::Bootstrap,
                Arc::new(QueryBootstrapResource(bootstrap)),
            ),
        ),
    ] {
        builder = builder
            .declare_resource(ResourceSpecification {
                id: resource(name),
                role,
                ownership,
                binding: Arc::from(name),
            })
            .expect("declare")
            .provide_resource(resource(name), handle)
            .expect("provide");
    }
    let graph = builder.build_components().expect("components");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "creation does not execute bootstrap"
    );
    let managed = InstalledComponents::add(&drasi, graph.auto_start(false))
        .await
        .expect("register");
    assert_eq!(
        managed.start().await.expect("start").summary,
        OperationSummary::Completed
    );
    assert_eq!(rows_of(catalog.clone()).await, 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    rows.lock().expect("rows").push(row("live"));
    input
        .send_node_insert(
            "live",
            vec!["Item"],
            PropertyMapBuilder::new()
                .with_string("name", "live")
                .build(),
        )
        .await
        .expect("real source live input");
    let live = output.recv().await.expect("native query output");
    assert_eq!(live.system().sequence(), 1);
    assert_eq!(rows_of(catalog.clone()).await, 2);
    managed.stop().await.expect("soft stop");
    let restarted = managed.start().await.expect("restart");
    assert_eq!(
        restarted.summary,
        OperationSummary::Completed,
        "{restarted:?}"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "volatile state is explicitly re-bootstrapped"
    );
    assert_eq!(rows_of(catalog.clone()).await, 2);
    let input = factory
        .input
        .lock()
        .expect("input")
        .clone()
        .expect("reconstructed handle");
    input
        .send_node_insert(
            "after",
            vec!["Item"],
            PropertyMapBuilder::new()
                .with_string("name", "after")
                .build(),
        )
        .await
        .expect("input after restart");
    assert_eq!(
        output
            .recv()
            .await
            .expect("continued output")
            .system()
            .sequence(),
        2
    );
    drasi.shutdown().await.expect("all plugin work stopped");
}
#[tokio::test(flavor = "current_thread")]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn real_source_bootstrap_live_and_restart_current_thread() {
    tokio::time::timeout(Duration::from_secs(20), scenario())
        .await
        .expect("adapter deadlock");
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn real_source_bootstrap_live_and_restart_multi_thread() {
    tokio::time::timeout(Duration::from_secs(20), scenario())
        .await
        .expect("adapter deadlock");
}

struct QueryDelivery {
    transport_sequence: u64,
    query_sequence: u64,
    results: Vec<drasi_lib::channels::ResultDiff>,
}

async fn receive_queries(
    output: &mut tokio::sync::broadcast::Receiver<ChangeEnvelope>,
    sequence: u64,
    deliveries: &mut BTreeMap<ComponentId, QueryDelivery>,
    permitted_replay: Option<u64>,
) {
    let mut queries = std::collections::BTreeSet::new();
    let mut replayed = std::collections::BTreeSet::new();
    while queries.len() < 2 {
        let envelope = output.recv().await.expect("both queries publish");
        let query = QueryChangeCodec::metadata(&envelope)
            .expect("metadata")
            .query_id;
        assert!([id("first"), id("second")].contains(&query));
        let logical = QueryChangeCodec::query_sequence(&envelope).expect("query position");
        let results = QueryChangeCodec::to_legacy_result(&envelope)
            .expect("logical result")
            .results;
        let transport = envelope.system().sequence();
        assert!(
            transport >= logical,
            "transport cannot precede the logical output position"
        );
        if let Some(previous) = deliveries.get_mut(&query) {
            assert!(
                transport > previous.transport_sequence,
                "query {query} reused delivery position {transport}"
            );
            previous.transport_sequence = transport;
            if logical != sequence {
                assert_eq!(permitted_replay, Some(logical), "unexpected query replay");
                assert_eq!(previous.query_sequence, logical);
                assert_eq!(
                    previous.results, results,
                    "replayed output changed its rows or row identities"
                );
                assert!(
                    replayed.insert(query),
                    "the same pending output replayed more than once"
                );
                continue;
            }
        }
        assert_eq!(logical, sequence);
        deliveries.insert(
            query.clone(),
            QueryDelivery {
                transport_sequence: transport,
                query_sequence: logical,
                results,
            },
        );
        assert!(
            queries.insert(query),
            "duplicate newly committed query output"
        );
    }
    assert_eq!(
        queries,
        std::collections::BTreeSet::from([
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001c3")
                .expect("fixture UUID"),
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000300")
                .expect("fixture UUID")
        ])
    );
}
