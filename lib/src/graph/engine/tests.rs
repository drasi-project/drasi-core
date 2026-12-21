// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Durable pipes take their subscribers from edges: subscribing or
//! unsubscribing on a running producer adds or retires one read position and
//! leaves the producer, every other subscriber's pipe, position and delivery
//! untouched.

use super::*;
use crate::graph::{
    ComponentAddition, ComponentDescriptor, ComponentGeneration, ConstructedComponent,
    EdgeDefinition, Endpoint, Graph, GraphChangeCodec, GraphControl, GraphSelection, InputEnvelope,
    PipeRequirements, PortDescriptor, PortDirection, PortId, QosChannel, QosChannelDefinition,
    Reaction, ReactionCompletion, RelationshipPolicy, ResourceOwnership, ResourceSpecification,
    StreamId, SubscriptionStart,
};
use crate::test_fixtures::eventually;
use crate::test_fixtures::replayable_source::{position_value, ReplayLog, ReplayableSource};
use std::time::Duration;

const GRAPH: &str = "qos-subscription";
const SOURCE: u128 = 0x5401;
const FIRST: u128 = 0x5402;
const LATE: u128 = 0x5403;

fn id(value: u128) -> ComponentId {
    ComponentId::from_uuid(uuid::Uuid::from_u128(value))
}

fn port(name: &str) -> PortId {
    PortId::try_new(name).expect("fixture port")
}

fn name(value: &str) -> crate::graph::ComponentName {
    crate::graph::ComponentName::try_new(value).expect("fixture name")
}

fn edge(from: u128, to: u128) -> EdgeDefinition {
    EdgeDefinition::new(
        Endpoint::new(id(from), port("out")),
        Endpoint::new(id(to), port("in")),
    )
}

fn journal_id() -> ResourceId {
    ResourceId::try_new("journal").expect("fixture resource")
}

/// The subscriber name an edge into `component` uses.
fn subscriber(component: u128) -> String {
    format!("{}/in", id(component))
}

fn journal(capacity: usize) -> Arc<QosChannel> {
    QosChannel::volatile(QosChannelDefinition {
        stream: StreamId::try_new("source/out").expect("fixture stream"),
        capacity: std::num::NonZeroUsize::new(capacity).expect("capacity"),
        durable: false,
        retention: crate::graph::RetentionPolicy::Backpressure,
    })
    .expect("journal")
}

fn qos(
    channel: &QosChannel,
    component: u128,
    start: SubscriptionStart,
) -> Box<crate::graph::QosPipeConfig> {
    Box::new(
        channel
            .definition()
            .pipe(journal_id(), subscriber(component), start),
    )
}

#[derive(Clone, Default)]
struct Received(Arc<std::sync::Mutex<Vec<u64>>>);

impl Received {
    fn positions(&self) -> Vec<u64> {
        self.0.lock().expect("received").clone()
    }
}

struct Collect {
    descriptor: ComponentDescriptor,
    received: Received,
}

impl Collect {
    fn new(component: u128, received: &Received) -> Self {
        Self {
            descriptor: ComponentDescriptor::try_new(
                id(component),
                vec![PortDescriptor::new(
                    port("in"),
                    PortDirection::Input,
                    GraphChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )],
            )
            .expect("reaction descriptor"),
            received: received.clone(),
        }
    }
}

#[async_trait::async_trait]
impl crate::graph::Component for Collect {
    fn description(&self) -> crate::graph::ComponentDescription {
        crate::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    crate::passive_component_lifecycle!(@hook initialize, InitializeContext);
    crate::passive_component_lifecycle!(@hook start, StartContext);
    crate::passive_component_lifecycle!(@hook pause, PauseContext);
    crate::passive_component_lifecycle!(@hook resume, ResumeContext);
    crate::passive_component_lifecycle!(@hook stop, StopContext);
    /// It keeps nothing, so erasing its state has nothing to remove.
    async fn dispose(&mut self, _context: &crate::graph::DisposeContext) -> anyhow::Result<()> {
        Ok(())
    }
}

#[async_trait::async_trait]
impl Reaction for Collect {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        let at = input
            .envelope
            .system()
            .source_position()
            .ok_or_else(|| anyhow::anyhow!("unpositioned"))?;
        self.received
            .0
            .lock()
            .expect("received")
            .push(position_value(at)?);
        Ok(())
    }
}

async fn started(control: &GraphControl) {
    eventually("every component running", || {
        control
            .observed()
            .components
            .values()
            .all(|node| node.lifecycle == crate::graph::ComponentLifecycle::Running)
    })
    .await;
}

/// A source fanned out through one QoS journal to the `first` subscriber.
fn graph(log: &Arc<ReplayLog>, channel: &Arc<QosChannel>, first: &Received) -> Graph {
    Graph::builder(GRAPH)
        .declare_resource(ResourceSpecification {
            id: journal_id(),
            purpose: ResourcePurpose::State,
            ownership: ResourceOwnership::Borrowed,
            binding: "journal".into(),
        })
        .expect("journal declaration")
        .provide_resource(journal_id(), channel.resource())
        .expect("journal binding")
        .source(
            name("source"),
            Box::new(ReplayableSource::new(
                id(SOURCE),
                StreamId::try_new("source/out").expect("stream"),
                log.clone(),
            )),
        )
        .bind_stream(
            Endpoint::new(id(SOURCE), port("out")),
            StreamId::try_new("source/out").expect("stream"),
        )
        .reaction(name("first"), Box::new(Collect::new(FIRST, first)))
        .connect(
            edge(SOURCE, FIRST),
            qos(channel, FIRST, SubscriptionStart::Earliest),
        )
        .build()
        .expect("graph")
}

#[tokio::test]
async fn registry_publication_does_not_consume_pending_delivery_failures() {
    use crate::graph::ComponentLifecycle;

    let graph = graph(&Arc::default(), &journal(2), &Received::default());
    let reaction = id(FIRST);
    controller::update(&graph, |state| {
        state.components.get_mut(&reaction).unwrap().lifecycle = ComponentLifecycle::Running;
    });
    let delivery = graph.components[graph.ids[&reaction]].delivery();
    delivery.retrying(GraphError::Pipe {
        edge: 0,
        source: PipeError::Closed,
    });
    // A lifecycle update may publish the registry before the controller
    // handles the reaction's notification.
    controller::update(&graph, |state| {
        state.components.get_mut(&id(SOURCE)).unwrap().lifecycle = ComponentLifecycle::Quiesced;
    });
    reaction_delivery::publish(&graph);
    let observed = graph.observed();
    let failure = observed.components[&reaction]
        .failure
        .as_ref()
        .expect("delivery failure");
    assert!(matches!(
        failure.cause.as_ref(),
        GraphError::Pipe {
            source: PipeError::Closed,
            ..
        }
    ));

    delivery.recovered();
    registry::publish(&graph);
    reaction_delivery::publish(&graph);
    assert!(graph.observed().components[&reaction].failure.is_none());
}

/// What a subscription change must leave alone: the producer's construction
/// generation and start count, and the sibling edge's binding generation.
#[derive(Debug, PartialEq, Eq)]
struct Untouched {
    producer: ComponentGeneration,
    starts: u64,
    sibling: u64,
}

fn untouched(control: &GraphControl, log: &ReplayLog) -> Untouched {
    let observed = control.observed();
    Untouched {
        producer: observed.components[&id(SOURCE)].generation,
        starts: log.starts(),
        sibling: observed.relationships[&edge(SOURCE, FIRST)].generation,
    }
}

async fn add_subscriber(
    control: &GraphControl,
    channel: &QosChannel,
    received: &Received,
    start: SubscriptionStart,
) {
    let handle = control
        .add_component(ComponentAddition::new(
            name("late"),
            ConstructedComponent::reaction(Box::new(Collect::new(LATE, received))),
        ))
        .await
        .expect("add subscriber");
    // The running graph auto-starts the addition. Connecting pauses the
    // subscriber, which the graph refuses with `OperationInProgress` while
    // that Start is still running, so wait for it to settle first.
    handle.wait_started().await.expect("auto-started");
    let report = loop {
        match control
            .connect(
                edge(SOURCE, LATE),
                qos(channel, LATE, start),
                RelationshipPolicy::default(),
            )
            .await
        {
            Err(GraphError::StaleGeneration) => tokio::task::yield_now().await,
            result => break result.expect("connect"),
        }
    };
    report.ensure_committed().expect("committed");
    handle.start().await.expect("start subscriber");
}

/// Removes the late subscriber; `erase` deletes its data as a deprovision does.
async fn remove_subscriber(control: &GraphControl, erase: bool) {
    let previous = control
        .desired_snapshot()
        .select(GraphSelection::All)
        .expect("topology");
    let mut desired = previous.clone();
    desired
        .components
        .retain(|component| component.descriptor.id() != &id(LATE));
    desired
        .relationships
        .retain(|relationship| relationship.definition.to.component != id(LATE));
    desired
        .boundary_relationships
        .retain(|relationship| relationship.definition.to.component != id(LATE));
    desired
        .subscriptions
        .retain(|(_, subscriber)| subscriber != &id(LATE));
    desired
        .control_connections
        .retain(|(from, to)| from != &id(LATE) && to != &id(LATE));
    desired.readiness_required.remove(&id(LATE));
    desired.component_resources.remove(&id(LATE));
    desired.component_plugins.remove(&id(LATE));
    control
        .management_control()
        .reconcile_components(
            previous,
            desired,
            Default::default(),
            BTreeMap::new(),
            if erase {
                BTreeSet::from([id(LATE)])
            } else {
                BTreeSet::new()
            },
            BTreeMap::new(),
        )
        .await
        .expect("remove subscriber")
        .ensure_committed()
        .expect("removal committed");
}

async fn subscribing_and_erasing_a_subscriber_leaves_the_producer_and_its_siblings_untouched() {
    let log = Arc::new(ReplayLog::default());
    // Two retained changes: an unread unretired position would stall the
    // producer quickly.
    let channel = journal(2);
    let first = Received::default();
    let mut graph = graph(&log, &channel, &first);
    let run = graph.start().expect("run");
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        started(&control).await;
        log.append(3);
        eventually("the first subscriber", || first.positions().len() == 3).await;
        let before = untouched(&control, &log);
        assert_eq!(before.starts, 1);
        let sibling = channel.progress().await.expect("progress").processed[&subscriber(FIRST)];

        let late = Received::default();
        add_subscriber(&control, &channel, &late, SubscriptionStart::Latest).await;
        assert_eq!(
            untouched(&control, &log),
            before,
            "subscribing touched others"
        );
        let progress = channel.progress().await.expect("progress");
        assert_eq!(progress.processed[&subscriber(FIRST)], sibling);
        assert_eq!(progress.processed[&subscriber(LATE)], progress.accepted);
        assert_eq!(channel.definition().capacity.get(), 2);

        let last = log.append(4);
        eventually("both subscribers", || {
            first.positions().len() == last as usize && late.positions().len() == 4
        })
        .await;
        assert_eq!(first.positions(), (1..=last).collect::<Vec<_>>());
        assert_eq!(late.positions(), (4..=last).collect::<Vec<_>>());

        remove_subscriber(&control, true).await;
        assert_eq!(
            untouched(&control, &log),
            before,
            "unsubscribing touched others"
        );
        let progress = channel.progress().await.expect("progress");
        assert_eq!(progress.retired, [subscriber(LATE)]);
        // The retired position no longer holds history: the producer and the
        // sibling move on well past the journal's capacity.
        let last = log.append(6);
        eventually("the sibling after the removal", || {
            first.positions().len() == last as usize
        })
        .await;
        assert_eq!(first.positions(), (1..=last).collect::<Vec<_>>());
        assert_eq!(late.positions(), (4..=7).collect::<Vec<_>>());
        assert_eq!(untouched(&control, &log), before);
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
    graph.shutdown().await.expect("shutdown");
}

#[tokio::test(flavor = "current_thread")]
async fn subscribing_and_erasing_a_subscriber_leaves_others_untouched_current_thread() {
    tokio::time::timeout(
        Duration::from_secs(60),
        subscribing_and_erasing_a_subscriber_leaves_the_producer_and_its_siblings_untouched(),
    )
    .await
    .expect("scenario");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn subscribing_and_erasing_a_subscriber_leaves_others_untouched_multi_thread() {
    tokio::time::timeout(
        Duration::from_secs(60),
        subscribing_and_erasing_a_subscriber_leaves_the_producer_and_its_siblings_untouched(),
    )
    .await
    .expect("scenario");
}

/// A subscriber removed without erasing its data keeps its read position, and
/// returning with the same identity reads on exactly from it.
#[tokio::test(flavor = "current_thread")]
async fn a_preserved_subscriber_returns_to_its_read_position() {
    let log = Arc::new(ReplayLog::default());
    let channel = journal(16);
    let first = Received::default();
    let mut graph = graph(&log, &channel, &first);
    let run = graph.start().expect("run");
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        started(&control).await;
        let late = Received::default();
        add_subscriber(&control, &channel, &late, SubscriptionStart::Earliest).await;
        log.append(2);
        eventually("the late subscriber", || late.positions().len() == 2).await;
        let before = untouched(&control, &log);

        remove_subscriber(&control, false).await;
        let progress = channel.progress().await.expect("progress");
        assert!(progress.retired.is_empty());
        assert_eq!(progress.processed[&subscriber(LATE)], 2);
        let last = log.append(3);
        eventually("the sibling", || first.positions().len() == last as usize).await;
        assert_eq!(
            channel.progress().await.expect("progress").processed[&subscriber(LATE)],
            2,
            "a preserved position waits for its subscriber"
        );

        let returned = Received::default();
        // The edge's start applies only to a new position.
        add_subscriber(&control, &channel, &returned, SubscriptionStart::Latest).await;
        eventually("the returning subscriber", || {
            returned.positions().len() == 3
        })
        .await;
        assert_eq!(returned.positions(), (3..=last).collect::<Vec<_>>());
        assert_eq!(late.positions(), [1, 2]);
        assert_eq!(first.positions(), (1..=last).collect::<Vec<_>>());
        assert_eq!(untouched(&control, &log), before);
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
    graph.shutdown().await.expect("shutdown");
}

/// Removing only the edge unsubscribes it: its read position is retired and
/// the history held for it released, while the subscriber component keeps
/// running. Subscribing the same edge again later is a fresh start from the
/// new edge's start.
async fn unsubscribing_releases_the_position_and_subscribing_again_starts_afresh() {
    let log = Arc::new(ReplayLog::default());
    let channel = journal(2);
    let first = Received::default();
    let mut graph = graph(&log, &channel, &first);
    let run = graph.start().expect("run");
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        started(&control).await;
        let late = Received::default();
        add_subscriber(&control, &channel, &late, SubscriptionStart::Earliest).await;
        let last = log.append(2);
        eventually("the late subscriber", || late.positions().len() == 2).await;
        let before = untouched(&control, &log);

        let preview = control
            .preview(
                control.desired_snapshot().revision,
                vec![crate::graph::DesiredMutation::Unbind {
                    edge: edge(SOURCE, LATE),
                    policy: crate::graph::RemovalPolicy::Reject,
                }],
            )
            .await
            .expect("preview");
        control
            .reconcile(preview, crate::graph::TopologyBindings::default())
            .await
            .expect("unsubscribe")
            .ensure_committed()
            .expect("committed");
        tokio::time::timeout(Duration::from_secs(10), async {
            while !channel
                .progress()
                .await
                .expect("progress")
                .retired
                .contains(&subscriber(LATE))
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the position to be retired");
        assert_eq!(
            untouched(&control, &log),
            before,
            "unsubscribing touched others"
        );
        // The retired position no longer holds history: the producer and the
        // sibling move on well past the journal's capacity.
        let unsubscribed = log.append(6);
        eventually("the sibling", || {
            first.positions().len() == unsubscribed as usize
        })
        .await;
        assert_eq!(late.positions(), (1..=last).collect::<Vec<_>>());

        // The same edge again, from the head: a new position, not the old one.
        let report = loop {
            match control
                .connect(
                    edge(SOURCE, LATE),
                    qos(&channel, LATE, SubscriptionStart::Latest),
                    RelationshipPolicy::default(),
                )
                .await
            {
                Err(GraphError::StaleGeneration) => tokio::task::yield_now().await,
                result => break result.expect("connect"),
            }
        };
        report.ensure_committed().expect("committed");
        let progress = channel.progress().await.expect("progress");
        assert!(progress.retired.is_empty());
        assert_eq!(progress.processed[&subscriber(LATE)], progress.accepted);
        let resubscribed = log.append(2);
        eventually("the resubscribed subscriber", || {
            late.positions().len() == 4
        })
        .await;
        assert_eq!(
            late.positions(),
            [1, 2, resubscribed - 1, resubscribed],
            "it reads on from the head, not the retired position"
        );
        assert_eq!(first.positions(), (1..=resubscribed).collect::<Vec<_>>());
        assert_eq!(untouched(&control, &log), before);
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
    graph.shutdown().await.expect("shutdown");
}

#[tokio::test(flavor = "current_thread")]
async fn unsubscribing_releases_the_position_and_subscribing_again_starts_afresh_current_thread() {
    tokio::time::timeout(
        Duration::from_secs(60),
        unsubscribing_releases_the_position_and_subscribing_again_starts_afresh(),
    )
    .await
    .expect("scenario");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unsubscribing_releases_the_position_and_subscribing_again_starts_afresh_multi_thread() {
    tokio::time::timeout(
        Duration::from_secs(60),
        unsubscribing_releases_the_position_and_subscribing_again_starts_afresh(),
    )
    .await
    .expect("scenario");
}
