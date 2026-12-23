// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::graph::{
    ComponentDescriptor, ComponentRecovery, ContinuousModel, EdgeDefinition, Endpoint, Graph,
    GraphChangeCodec, GraphControl, GraphError, GraphSelection, InputEnvelope,
    InputPositionComparator, OutputEnvelope, PipeRequirements, PortDescriptor, PortDirection,
    PortId, Reaction, ReactionCompletion, RelationshipPolicy, SourceProgressKey, StreamId,
    SystemMetadata,
};
use crate::test_fixtures::eventually;
use crate::test_fixtures::replayable_source::{
    self, position, position_value, ReplayLog, ReplayableSource,
};

const GRAPH: &str = "edge-delivery";

fn id(value: u128) -> ComponentId {
    ComponentId::from_uuid(uuid::Uuid::from_u128(value))
}

fn port(name: &str) -> PortId {
    PortId::try_new(name).expect("fixture port")
}

fn stream(name: &str) -> StreamId {
    StreamId::try_new(name).expect("fixture stream")
}

struct Ordinal;

impl InputPositionComparator for Ordinal {
    fn is_after(&self, event: &[u8], handled: &[u8]) -> anyhow::Result<bool> {
        Ok(position_value(event)? > position_value(handled)?)
    }
}

fn policy() -> Arc<InputPositionPolicy> {
    Arc::new(InputPositionPolicy::new(
        SourceProgressKey::Stream(stream("source/out")),
        Arc::new(Ordinal),
    ))
}

fn envelope(sequence: u64, at: Option<u64>) -> ChangeEnvelope {
    let changes = GraphChangeCodec::encode_changes(&[], stream("source/out"), sequence, None)
        .expect("envelope");
    let mut system = SystemMetadata::new(stream("source/out"), sequence);
    if let Some(at) = at {
        system = system.with_source_position(position(at));
    }
    ChangeEnvelope::new(changes.id().clone(), changes.changes().clone(), system)
}

/// Offer `at` to the edge: `None` when skipped, else the marker it carries.
fn offer(
    edge: &EdgeDelivery,
    policy: &Arc<InputPositionPolicy>,
    sequence: u64,
    at: u64,
) -> Option<Option<u64>> {
    let input = envelope(sequence, Some(at));
    match edge.admit(Some(policy), &input) {
        Admission::Skip => None,
        Admission::Send { marker, start } => {
            edge.delivered(Some(policy), &input, start);
            Some(marker.map(|marker| position_value(&marker).expect("marker")))
        }
    }
}

fn reevaluate() -> ControlMessage {
    ControlMessage::try_new("custom/reevaluate", Bytes::new()).expect("control")
}

#[test]
fn every_edge_drops_positions_it_already_delivered_after_a_rewind() {
    // The legacy position filter's multi-subscriber rewind protection: a
    // re-read for one subscriber is invisible to the others.
    let policy = policy();
    let first = EdgeDelivery::new();
    let late = EdgeDelivery::new();
    assert_eq!(offer(&first, &policy, 1, 0x20), Some(None));
    assert_eq!(offer(&first, &policy, 2, 0x30), Some(None));
    assert_eq!(offer(&first, &policy, 3, 0x20), None);
    assert_eq!(offer(&late, &policy, 3, 0x20), Some(None));
    assert_eq!(offer(&first, &policy, 4, 0x30), None);
    assert_eq!(offer(&late, &policy, 4, 0x30), Some(None));
    assert_eq!(offer(&first, &policy, 5, 0x40), Some(None));
    assert_eq!(offer(&late, &policy, 5, 0x40), Some(None));
}

#[test]
fn a_new_subscribers_first_delivery_sets_its_high_water_mark() {
    let policy = policy();
    let edge = EdgeDelivery::new();
    assert_eq!(offer(&edge, &policy, 1, 0x10), Some(None));
    assert_eq!(offer(&edge, &policy, 2, 0x05), None);
    assert_eq!(offer(&edge, &policy, 3, 0x10), None, "equal is not after");
    // A change without a position is not filtered and moves nothing.
    assert!(matches!(
        edge.admit(Some(&policy), &envelope(4, None)),
        Admission::Send {
            marker: None,
            start: false
        }
    ));
    assert_eq!(offer(&edge, &policy, 5, 0x11), Some(None));
}

#[test]
fn an_unordered_position_restarts_the_edges_history() {
    let policy = policy();
    let edge = EdgeDelivery::new();
    assert_eq!(offer(&edge, &policy, 1, 0x20), Some(None));
    let unordered = envelope(2, None);
    let mut system = unordered.system().as_ref().clone();
    system = system.with_source_position(Bytes::from_static(b"other binding"));
    let unordered =
        ChangeEnvelope::new(unordered.id().clone(), unordered.changes().clone(), system);
    let Admission::Send { start, .. } = edge.admit(Some(&policy), &unordered) else {
        panic!("an unordered position is sent")
    };
    edge.delivered(Some(&policy), &unordered, start);
    // The old high-water mark no longer drops an earlier position.
    assert_eq!(offer(&edge, &policy, 3, 0x10), Some(None));
    assert_eq!(offer(&edge, &policy, 4, 0x10), None);
}

#[test]
fn a_replacement_edge_starts_without_the_old_high_water_mark() {
    // The legacy reset of position filter state for a new dispatcher.
    let policy = policy();
    let mut switches = Switches::default();
    let subscriber = id(9);
    let old = Arc::new(EdgeDelivery::new());
    switches.install(1, &subscriber, old.clone());
    assert_eq!(offer(&old, &policy, 1, 0x30), Some(None));
    switches.remove(1);
    let new = Arc::new(EdgeDelivery::new());
    switches.install(2, &subscriber, new.clone());
    assert_eq!(offer(&new, &policy, 2, 0x20), Some(None));
}

#[test]
fn a_replacement_edge_keeps_what_the_replaced_one_skipped() {
    let policy = policy();
    let mut switches = Switches::default();
    let (subscriber, producer) = (id(9), id(1));
    let old = Arc::new(EdgeDelivery::new());
    switches.install_replacement(1, &subscriber, &producer, old.clone());
    assert_eq!(offer(&old, &policy, 1, 3), Some(None));
    switches.set(&subscriber, false);
    // Skipped while the replaced instance stopped, before its replacement's
    // edge is installed.
    assert_eq!(offer(&old, &policy, 2, 4), None);
    switches.retire(1, &producer);
    let new = Arc::new(EdgeDelivery::new());
    switches.install_replacement(2, &subscriber, &producer, new.clone());
    new.await_reread_on_resume();
    switches.set(&subscriber, true);
    assert_eq!(
        new.awaits_reread(),
        Some(None),
        "it waits for the re-read of what the replaced edge skipped"
    );
    assert_eq!(offer(&new, &policy, 3, 5), None, "a new change waits too");
    new.request_reread();
    assert_eq!(offer(&new, &policy, 4, 4), Some(None), "the re-read");
}

/// A restarting subscriber resumes from its own progress only when its
/// edges skipped nothing while it was stopped. The producer can still skip
/// a change after the start first looks and before the edges are on; the
/// answer is taken as they are switched on, so that change is not missed.
#[test]
fn switching_on_reports_a_change_skipped_up_to_that_moment() {
    let policy = policy();
    let mut switches = Switches::default();
    let subscriber = id(9);
    let ordered = Arc::new(EdgeDelivery::new());
    let unordered = Arc::new(EdgeDelivery::new());
    switches.install(1, &subscriber, ordered.clone());
    switches.install(2, &subscriber, unordered.clone());
    let _ = switches.set(&subscriber, false);
    assert!(!switches.set(&subscriber, true), "nothing was skipped");

    // With an ordering rule: skipped after the start would have looked.
    let _ = switches.set(&subscriber, false);
    assert_eq!(offer(&ordered, &policy, 1, 3), None);
    assert!(
        switches.set(&subscriber, true),
        "the skipped change is reported"
    );
    assert!(
        !switches.set(&subscriber, true),
        "already on: nothing skipped"
    );

    // Without one.
    let _ = switches.set(&subscriber, false);
    assert!(matches!(
        unordered.admit(None, &envelope(2, None)),
        Admission::Skip
    ));
    assert!(
        switches.set(&subscriber, true),
        "the skipped change is reported"
    );
}

#[test]
fn an_edge_without_an_ordering_rule_only_switches() {
    let mut switches = Switches::default();
    let subscriber = id(9);
    let edge = Arc::new(EdgeDelivery::new());
    switches.install(1, &subscriber, edge.clone());
    let input = envelope(1, Some(1));
    assert!(matches!(
        edge.admit(None, &input),
        Admission::Send {
            marker: None,
            start: false
        }
    ));
    edge.delivered(None, &input, false);
    assert!(matches!(edge.admit(None, &input), Admission::Send { .. }));
    switches.set(&subscriber, false);
    assert!(matches!(edge.admit(None, &input), Admission::Skip));
    // A later edge of a switched-off subscriber is installed off.
    let later = Arc::new(EdgeDelivery::new());
    switches.install(2, &subscriber, later.clone());
    assert!(!later.is_on());
    switches.set(&subscriber, true);
    assert!(edge.is_on() && later.is_on());
    switches.set(&subscriber, false);
    switches.forget(&subscriber);
    let replacement = Arc::new(EdgeDelivery::new());
    switches.install(3, &subscriber, replacement.clone());
    assert!(replacement.is_on(), "a removed subscriber leaves no switch");
}

#[test]
fn a_held_subscriber_keeps_its_edges_on_through_its_stop() {
    let mut switches = Switches::default();
    let subscriber = id(9);
    let edge = Arc::new(EdgeDelivery::new());
    switches.install(1, &subscriber, edge.clone());
    switches.hold(subscriber.clone());
    assert!(!switches.switch(&subscriber, false));
    let input = envelope(1, Some(1));
    assert!(
        matches!(edge.admit(None, &input), Admission::Send { .. }),
        "what the producer sends during a restart waits in the pipe"
    );
    assert!(switches.release(&subscriber));
    assert!(switches.switch(&subscriber, false));
    assert!(matches!(edge.admit(None, &input), Admission::Skip));
    assert!(!switches.release(&subscriber));
}

#[test]
fn the_first_change_after_a_restart_carries_the_last_skipped_position() {
    let policy = policy();
    let mut switches = Switches::default();
    let subscriber = id(9);
    let edge = Arc::new(EdgeDelivery::new());
    switches.install(1, &subscriber, edge.clone());
    assert_eq!(offer(&edge, &policy, 1, 3), Some(None));
    switches.set(&subscriber, false);
    for (sequence, at) in [(2, 4), (3, 5), (4, 6)] {
        assert_eq!(offer(&edge, &policy, sequence, at), None);
    }
    switches.set(&subscriber, true);
    // A change that carries its own control cannot carry the marker.
    let controlled = envelope(5, Some(7)).with_event_control(Some(reevaluate()));
    let Admission::Send { marker, start } = edge.admit(Some(&policy), &controlled) else {
        panic!("a controlled change is sent")
    };
    assert!(marker.is_none() && !start);
    edge.delivered(Some(&policy), &controlled, start);
    assert_eq!(offer(&edge, &policy, 6, 8), Some(Some(6)));
    assert_eq!(offer(&edge, &policy, 7, 9), Some(None), "marked once");

    // A producer that re-reads from the first skipped change, or earlier,
    // delivers everything it skipped, so there is no marker.
    switches.set(&subscriber, false);
    assert_eq!(offer(&edge, &policy, 8, 10), None);
    assert_eq!(offer(&edge, &policy, 9, 11), None);
    switches.set(&subscriber, true);
    assert_eq!(offer(&edge, &policy, 10, 9), None, "already delivered");
    assert_eq!(offer(&edge, &policy, 11, 10), Some(None));
    assert_eq!(offer(&edge, &policy, 12, 11), Some(None));
}

#[test]
fn receiving_removes_the_marker_and_reports_a_gap_as_a_required_reset() {
    let policy = policy();
    let edge = EdgeDelivery::new();
    edge.switch(false);
    assert_eq!(offer(&edge, &policy, 1, 5), None);
    let marked = || {
        Delivery::new(
            mark(&envelope(2, Some(6)), position(5)).expect("marker"),
            None,
        )
    };
    // Without subscriber progress the marker is only removed.
    let delivery = edge.receive(marked()).expect("no progress");
    assert!(delivery.envelope().system().control().is_none());
    assert_eq!(delivery.envelope().system().sequence(), 2);

    let progress = Arc::new(QuerySourceProgress::new(GRAPH, id(9)).expect("progress"));
    edge.bind_subscriber(Some(progress.clone()));
    assert!(edge.receive(marked()).is_ok(), "no saved position");
    let key = SourceProgressKey::Stream(stream("source/out"));
    progress.confirm(
        key.clone(),
        drasi_core::interface::SourceCheckpoint::new(5, Some(position(5))),
    );
    assert!(edge.receive(marked()).is_ok(), "nothing after its position");
    progress.confirm(
        key,
        drasi_core::interface::SourceCheckpoint::new(4, Some(position(4))),
    );
    let Err(error) = edge.receive(marked()) else {
        panic!("a gap is reported")
    };
    assert!(matches!(
        error.downcast_ref::<drasi_contracts::QueryRecoveryError>(),
        Some(drasi_contracts::QueryRecoveryError::SourceResetRequired)
    ));
    // Other controls reach the subscriber unchanged.
    let other = envelope(3, Some(7)).with_event_control(Some(reevaluate()));
    let delivery = edge
        .receive(Delivery::new(other, None))
        .expect("other control");
    assert_eq!(
        delivery
            .envelope()
            .system()
            .control()
            .map(ControlMessage::kind),
        Some("custom/reevaluate")
    );
}

// Graph scenarios with the replayable source.

#[test]
fn a_siblings_replay_still_in_flight_does_not_start_our_reread() {
    let policy = policy();
    let edge = EdgeDelivery::new();
    assert_eq!(offer(&edge, &policy, 1, 3), Some(None));
    edge.switch(false);
    for at in 4..=8 {
        assert_eq!(offer(&edge, &policy, at, at), None);
    }
    edge.await_reread_on_resume();
    edge.switch(true);
    assert_eq!(edge.awaits_reread(), Some(Some(position(3))));
    assert_eq!(offer(&edge, &policy, 9, 6), None);
    edge.request_reread();
    assert_eq!(offer(&edge, &policy, 10, 7), None);
    assert_eq!(offer(&edge, &policy, 11, 4), Some(None));
}

#[test]
fn an_edge_waiting_for_a_reread_skips_new_changes_until_the_reread_arrives() {
    let policy = policy();
    let mut switches = Switches::default();
    let subscriber = id(9);
    let edge = Arc::new(EdgeDelivery::new());
    switches.install(1, &subscriber, edge.clone());
    assert_eq!(offer(&edge, &policy, 1, 3), Some(None));
    edge.await_reread_on_resume();
    assert!(
        edge.awaits_reread().is_none(),
        "an edge that is on waits for nothing"
    );
    switches.set(&subscriber, false);
    edge.await_reread_on_resume();
    switches.set(&subscriber, true);
    assert!(
        edge.awaits_reread().is_none(),
        "nothing skipped, nothing to wait for"
    );
    switches.set(&subscriber, false);
    assert_eq!(offer(&edge, &policy, 2, 4), None);
    edge.await_reread_on_resume();
    // Skipped after the subscriber began to start, before its edge is on:
    // waited for too.
    assert_eq!(offer(&edge, &policy, 3, 5), None);
    switches.set(&subscriber, true);
    assert_eq!(
        edge.awaits_reread(),
        Some(Some(position(3))),
        "the last delivery"
    );
    assert!(edge.is_awaiting());
    edge.request_reread();
    // New changes are skipped while the re-read has not arrived.
    assert_eq!(offer(&edge, &policy, 4, 6), None);
    assert_eq!(offer(&edge, &policy, 5, 7), None);
    // The re-read from the subscriber's position delivers everything,
    // including what it already had: its own progress drops that.
    assert_eq!(offer(&edge, &policy, 6, 3), Some(None));
    assert!(!edge.is_awaiting());
    for (sequence, at) in [(7, 4), (8, 5), (9, 6), (10, 7), (11, 8)] {
        assert_eq!(offer(&edge, &policy, sequence, at), Some(None));
    }

    // A re-read that cannot go back far enough is a gap.
    switches.set(&subscriber, false);
    assert_eq!(offer(&edge, &policy, 12, 9), None);
    assert_eq!(offer(&edge, &policy, 13, 10), None);
    edge.await_reread_on_resume();
    switches.set(&subscriber, true);
    assert!(edge.awaits_reread().is_some());
    edge.request_reread();
    assert_eq!(offer(&edge, &policy, 14, 11), None);
    assert_eq!(offer(&edge, &policy, 15, 10), Some(Some(10)));
    // Waiting ends when nothing will be re-read; the next change decides.
    switches.set(&subscriber, false);
    assert_eq!(offer(&edge, &policy, 16, 12), None);
    edge.await_reread_on_resume();
    switches.set(&subscriber, true);
    assert!(edge.awaits_reread().is_some());
    edge.abandon_reread();
    assert_eq!(offer(&edge, &policy, 17, 13), Some(Some(12)));
}

#[test]
fn a_stateless_relay_passes_a_start_marker_on_to_its_outputs() {
    let policy = policy();
    let input = EdgeDelivery::new();
    let output = Arc::new(EdgeDelivery::new());
    input.bind_forward(vec![output.clone()]);
    let marked = Delivery::new(
        mark(&envelope(1, Some(6)), position(5)).expect("marker"),
        None,
    );
    // The relay keeps no progress: the marker is removed from its input...
    input.switch(false);
    assert_eq!(offer(&input, &policy, 1, 5), None);
    let delivery = input.receive(marked).expect("no relay progress");
    assert!(delivery.envelope().system().control().is_none());
    // ...and its next output, which has no ordering rule of its own, carries
    // it to the relay's subscriber, checked against the origin's rule.
    let derived = envelope(1, Some(6));
    let Admission::Send { marker, start } = output.admit(None, &derived) else {
        panic!("the relay's output is sent")
    };
    assert_eq!(marker, Some(position(5)));
    assert!(!start);
    assert!(matches!(
        output.admit(None, &derived),
        Admission::Send { marker: None, .. }
    ));
    let progress = Arc::new(QuerySourceProgress::new(GRAPH, id(9)).expect("progress"));
    progress.confirm(
        SourceProgressKey::Stream(stream("source/out")),
        drasi_core::interface::SourceCheckpoint::new(4, Some(position(4))),
    );
    output.bind_subscriber(Some(progress));
    let error = output
        .receive(Delivery::new(
            mark(&derived, position(5)).expect("marker"),
            None,
        ))
        .err()
        .expect("the relay's subscriber missed position 5");
    assert!(matches!(
        error.downcast_ref::<drasi_contracts::QueryRecoveryError>(),
        Some(drasi_contracts::QueryRecoveryError::SourceResetRequired)
    ));
}

const SOURCE: u128 = 0x5301;
const FIRST: u128 = 0x5302;
const SECOND: u128 = 0x5303;
const RELAY: u128 = 0x5304;
const LATE: u128 = 0x5305;

#[derive(Clone, Default)]
struct Received(Arc<std::sync::Mutex<Vec<u64>>>);

impl Received {
    fn positions(&self) -> Vec<u64> {
        self.0.lock().expect("received").clone()
    }

    fn count(&self) -> usize {
        self.0.lock().expect("received").len()
    }
}

/// The source position of a change, or of the source change it derives from.
fn position_of(envelope: &ChangeEnvelope) -> Option<u64> {
    let mut at = envelope.system().source_position().cloned();
    let mut lineage = envelope.lineage();
    while at.is_none() {
        let parent = lineage?;
        at = parent.system().source_position().cloned();
        lineage = parent.parent();
    }
    at.map(|at| position_value(&at).expect("fixture position"))
}

struct Collect {
    descriptor: ComponentDescriptor,
    received: Received,
    progress: Option<Arc<QuerySourceProgress>>,
}

impl Collect {
    fn new(
        component: u128,
        received: &Received,
        progress: Option<&Arc<QuerySourceProgress>>,
    ) -> Self {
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
            progress: progress.cloned(),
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
    fn recovery_contract(&self) -> ComponentRecovery {
        self.progress
            .as_ref()
            .map_or_else(ComponentRecovery::default, |progress| {
                ComponentRecovery::default().with_volatile_input_progress(progress.clone())
            })
    }
    crate::passive_component_lifecycle!();
}

#[async_trait::async_trait]
impl Reaction for Collect {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        anyhow::ensure!(
            input.envelope.system().control().is_none(),
            "the start marker reached the subscriber"
        );
        let at = position_of(&input.envelope).ok_or_else(|| anyhow::anyhow!("unpositioned"))?;
        self.received.0.lock().expect("received").push(at);
        Ok(())
    }
}

/// A stateless relay, which fails at its `fail_at`th input when set.
struct Relay {
    descriptor: ComponentDescriptor,
    stream: StreamId,
    sequence: u64,
    fail_at: Option<u64>,
}

impl Relay {
    fn new(component: u128, out: &str, fail_at: Option<u64>) -> Self {
        let schema = GraphChangeCodec::schema().descriptor().clone();
        Self {
            descriptor: ComponentDescriptor::try_new(
                id(component),
                vec![
                    PortDescriptor::new(
                        port("in"),
                        PortDirection::Input,
                        schema.clone(),
                        PipeRequirements::default(),
                    ),
                    PortDescriptor::new(
                        port("out"),
                        PortDirection::Output,
                        schema,
                        PipeRequirements::default(),
                    ),
                ],
            )
            .expect("relay descriptor"),
            stream: stream(out),
            sequence: 0,
            fail_at,
        }
    }
}

#[async_trait::async_trait]
impl crate::graph::Component for Relay {
    fn description(&self) -> crate::graph::ComponentDescription {
        crate::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn recovery_contract(&self) -> ComponentRecovery {
        ComponentRecovery::stateless()
    }
    crate::passive_component_lifecycle!();
}

#[async_trait::async_trait]
impl ContinuousModel for Relay {
    async fn transform(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        self.sequence += 1;
        anyhow::ensure!(self.fail_at != Some(self.sequence), "relay fixture failure");
        let changes = GraphChangeCodec::decode_changes(&input.envelope)?;
        Ok(vec![OutputEnvelope {
            execution_context: Default::default(),
            port: port("out"),
            envelope: GraphChangeCodec::derive_changes(
                &input.envelope,
                &changes,
                self.stream.clone(),
                self.sequence,
            )?,
        }])
    }
}

fn edge(from: u128, to: u128) -> EdgeDefinition {
    EdgeDefinition::new(
        Endpoint::new(id(from), port("out")),
        Endpoint::new(id(to), port("in")),
    )
}

fn name(value: &str) -> crate::graph::ComponentName {
    crate::graph::ComponentName::try_new(value).expect("fixture name")
}

fn bounded() -> Box<crate::graph::BoundedPipeConfig> {
    Box::new(crate::graph::BoundedPipeConfig { capacity: 2 })
}

fn positions(range: std::ops::RangeInclusive<u64>) -> Vec<u64> {
    range.collect()
}

fn builder(log: &Arc<ReplayLog>) -> crate::graph::GraphBuilder {
    Graph::builder(GRAPH)
        .source(
            name("source"),
            Box::new(ReplayableSource::new(
                id(SOURCE),
                stream("source/out"),
                log.clone(),
            )),
        )
        .bind_stream(Endpoint::new(id(SOURCE), port("out")), stream("source/out"))
}

/// The source fanned out over capacity-2 bounded edges to two reactions.
fn fanout(log: &Arc<ReplayLog>, first: Collect, second: Collect) -> Graph {
    builder(log)
        .reaction(name("first"), Box::new(first))
        .reaction(name("second"), Box::new(second))
        .connect(edge(SOURCE, FIRST), bounded())
        .connect(edge(SOURCE, SECOND), bounded())
        .build()
        .expect("graph")
}

async fn stop(control: &GraphControl, component: u128) {
    let revision = control.desired_snapshot().revision;
    control
        .stop_components(revision, GraphSelection::Exact(vec![id(component)]))
        .await
        .expect("stop");
}

async fn start(control: &GraphControl, component: u128) {
    let revision = control.desired_snapshot().revision;
    control
        .start_components(revision, GraphSelection::Exact(vec![id(component)]))
        .await
        .expect("start");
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

fn failure_of(control: &GraphControl, component: u128) -> Option<String> {
    control.observed().components[&id(component)]
        .failure
        .as_ref()
        .map(|failure| format!("{:?}", failure.cause))
}

async fn a_stopped_subscriber_never_stalls_the_producer_or_its_siblings() {
    let log = Arc::new(ReplayLog::default());
    let (first, second) = (Received::default(), Received::default());
    let mut graph = fanout(
        &log,
        Collect::new(FIRST, &first, None),
        Collect::new(SECOND, &second, None),
    );
    let run = graph.start().expect("run");
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        started(&control).await;
        log.append(3);
        eventually("both subscribers", || {
            first.count() == 3 && second.count() == 3
        })
        .await;
        stop(&control, FIRST).await;
        let last = log.append(100);
        eventually("the running sibling to receive every change", || {
            second.count() == 103
        })
        .await;
        assert_eq!(second.positions(), positions(1..=last));
        assert_eq!(first.positions(), positions(1..=3));
        // Back on, without input progress: the skipped range is simply gone.
        start(&control, FIRST).await;
        let next = log.append(1);
        eventually("the restarted subscriber", || first.count() == 4).await;
        assert_eq!(first.positions(), [1, 2, 3, next]);
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
}

async fn a_failed_subscriber_never_stalls_the_producer_or_its_siblings() {
    let log = Arc::new(ReplayLog::default());
    let second = Received::default();
    let mut graph = builder(&log)
        .continuous_model(
            name("relay"),
            Box::new(Relay::new(RELAY, "relay/out", Some(2))),
        )
        .bind_stream(Endpoint::new(id(RELAY), port("out")), stream("relay/out"))
        .reaction(
            name("first"),
            Box::new(Collect::new(FIRST, &Received::default(), None)),
        )
        .reaction(
            name("second"),
            Box::new(Collect::new(SECOND, &second, None)),
        )
        .connect(edge(SOURCE, RELAY), bounded())
        .connect(edge(RELAY, FIRST), bounded())
        .connect(edge(SOURCE, SECOND), bounded())
        .build()
        .expect("graph");
    let run = graph.start().expect("run");
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        started(&control).await;
        let last = log.append(100);
        eventually("the relay to fail", || {
            failure_of(&control, RELAY).is_some()
        })
        .await;
        eventually("the sibling to receive every change", || {
            second.count() == 100
        })
        .await;
        assert_eq!(second.positions(), positions(1..=last));
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
}

async fn a_restarted_subscriber_is_told_what_it_missed() {
    let log = Arc::new(ReplayLog::default());
    let (first, second) = (Received::default(), Received::default());
    let progress = Arc::new(QuerySourceProgress::new(GRAPH, id(FIRST)).expect("progress"));
    let mut graph = fanout(
        &log,
        Collect::new(FIRST, &first, Some(&progress)),
        Collect::new(SECOND, &second, None),
    );
    let run = graph.start().expect("run");
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        started(&control).await;
        log.append(3);
        let key = SourceProgressKey::Source(id(SOURCE));
        eventually("the first subscriber's progress", || {
            progress
                .snapshot()
                .checkpoints
                .get(&key)
                .is_some_and(|checkpoint| checkpoint.sequence == 3)
        })
        .await;
        stop(&control, FIRST).await;
        log.append(5);
        eventually("the sibling", || second.count() == 8).await;

        // The producer re-reads its live stream: the restarted subscriber
        // receives what it missed and the sibling sees no repeats.
        start(&control, FIRST).await;
        log.reread_after(3);
        let caught_up = log.append(1);
        eventually("both subscribers", || {
            first.count() == 9 && second.count() == 9
        })
        .await;
        assert_eq!(first.positions(), positions(1..=caught_up));
        assert_eq!(second.positions(), positions(1..=caught_up));
        assert!(failure_of(&control, FIRST).is_none());

        // Without a re-read, the first change after the restart carries the
        // start marker, and the subscriber's saved position proves the gap.
        stop(&control, FIRST).await;
        let skipped_through = log.append(4);
        assert_eq!(
            log.catch_up_after(caught_up),
            positions(caught_up + 1..=skipped_through)
        );
        eventually("the sibling", || second.count() == 13).await;
        start(&control, FIRST).await;
        log.append(1);
        eventually("the gap to fail the subscriber", || {
            failure_of(&control, FIRST).is_some()
        })
        .await;
        let failure = failure_of(&control, FIRST).expect("failure");
        assert!(failure.contains("requires reset"), "{failure}");
        assert_eq!(first.positions(), positions(1..=caught_up));
        eventually("the sibling", || second.count() == 14).await;
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
}

async fn a_re_emitted_range_is_dropped_at_every_edge() {
    let log = Arc::new(ReplayLog::default());
    let (first, second, relayed) = (
        Received::default(),
        Received::default(),
        Received::default(),
    );
    let progress = Arc::new(QuerySourceProgress::new(GRAPH, id(LATE)).expect("progress"));
    let mut graph = builder(&log)
        .reaction(name("first"), Box::new(Collect::new(FIRST, &first, None)))
        .reaction(
            name("second"),
            Box::new(Collect::new(SECOND, &second, None)),
        )
        .continuous_model(
            name("relay"),
            Box::new(Relay::new(RELAY, "relay/out", None)),
        )
        .bind_stream(Endpoint::new(id(RELAY), port("out")), stream("relay/out"))
        .reaction(
            name("late"),
            Box::new(Collect::new(LATE, &relayed, Some(&progress))),
        )
        .connect(edge(SOURCE, FIRST), bounded())
        .connect(edge(SOURCE, SECOND), bounded())
        .connect(edge(SOURCE, RELAY), bounded())
        .connect(edge(RELAY, LATE), bounded())
        .build()
        .expect("graph");
    let run = graph.start().expect("run");
    let control = run.control();
    let every = |count: usize| {
        let all = [first.clone(), second.clone(), relayed.clone()];
        move || all.iter().all(|received| received.count() == count)
    };
    let (result, ()) = tokio::join!(run, async {
        started(&control).await;
        log.append(3);
        eventually("every subscriber", every(3)).await;
        // A re-read of the live stream, then a restart that re-reads again.
        log.reread_after(1);
        log.append(1);
        eventually("the change after the re-read", every(4)).await;
        log.reread_on_start(0);
        stop(&control, SOURCE).await;
        start(&control, SOURCE).await;
        let last = log.append(1);
        eventually("the change after the restart", every(5)).await;
        for received in [&first, &second, &relayed] {
            assert_eq!(received.positions(), positions(1..=last));
        }
        // The relayed subscriber keeps the source's positions under its own
        // path entry, bound through the stateless relay when its edges were
        // installed.
        let path = SourceProgressKey::Path {
            producer: id(SOURCE),
            streams: vec![stream("source/out"), stream("relay/out")],
        };
        let saved = progress.snapshot().checkpoints[&path].clone();
        assert_eq!(saved.source_position, Some(position(last)));
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
}

async fn a_subscriber_added_after_its_producer_started_gets_the_ordering_rule() {
    let log = Arc::new(ReplayLog::default());
    let first = Received::default();
    let source = ReplayableSource::new(id(SOURCE), stream("source/out"), log.clone());
    let rule = source.policy();
    let mut graph = Graph::builder(GRAPH)
        .source(name("source"), Box::new(source))
        .bind_stream(Endpoint::new(id(SOURCE), port("out")), stream("source/out"))
        .reaction(name("first"), Box::new(Collect::new(FIRST, &first, None)))
        .connect(edge(SOURCE, FIRST), bounded())
        .build()
        .expect("graph");
    let run = graph.start().expect("run");
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        started(&control).await;
        log.append(3);
        eventually("the first subscriber", || first.count() == 3).await;
        let late = Received::default();
        let progress = Arc::new(QuerySourceProgress::new(GRAPH, id(LATE)).expect("progress"));
        let handle = control
            .add_component(crate::graph::ComponentAddition::new(
                name("late"),
                crate::graph::ConstructedComponent::reaction(Box::new(Collect::new(
                    LATE,
                    &late,
                    Some(&progress),
                ))),
            ))
            .await
            .expect("add subscriber");
        handle.wait_created().await.expect("created");
        // The addition's own publication may still advance the revision.
        let report = loop {
            match control
                .connect(edge(SOURCE, LATE), bounded(), RelationshipPolicy::default())
                .await
            {
                Err(GraphError::StaleGeneration | GraphError::OperationInProgress) => {
                    tokio::task::yield_now().await
                }
                result => break result.expect("connect"),
            }
        };
        report.ensure_committed().expect("committed");
        handle.start().await.expect("start subscriber");
        let last = log.append(2);
        eventually("every subscriber", || {
            late.count() == 2 && first.count() == 5
        })
        .await;
        assert_eq!(late.positions(), positions(4..=last));
        assert_eq!(first.positions(), positions(1..=last));
        // Its input progress orders this producer's positions by the rule,
        // not by logical sequence: an older position with a higher sequence
        // is a repeat.
        let repeat = GraphChangeCodec::encode_source_event(
            Arc::new(
                drasi_contracts::graph::exchange::SourceEventWrapper::new(
                    id(SOURCE),
                    drasi_contracts::graph::exchange::SourceEvent::Change(
                        replayable_source::change(&id(SOURCE), 4),
                    ),
                    chrono::Utc::now(),
                    100,
                )
                .with_source_position(position(4)),
            ),
            &id(SOURCE),
            stream("source/out"),
            100,
            None,
        )
        .expect("repeat");
        let input = crate::graph::recovery::producer_progress::GraphInputProgress::for_query(
            &repeat,
            Some(&progress),
        )
        .expect("bound input");
        assert!(input
            .positioned
            .as_ref()
            .and_then(|positioned| positioned.policy.as_ref())
            .is_some_and(|bound| Arc::ptr_eq(bound, &rule)));
        let saved = progress.snapshot().checkpoints[&SourceProgressKey::Source(id(SOURCE))].clone();
        assert!(input
            .is_duplicate(Some(&saved), None, Some(&progress))
            .expect("compare"));
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
}

/// A subscriber reached from a producer with an ordering rule both directly
/// and through a stateless relay is refused. The relay's derived changes
/// carry the producer's positions, so one saved position cannot tell them
/// from the changes received directly: they would be dropped as repeats.
/// Only that subscriber's second path fails: the producer, the relay, the
/// subscriber's direct path and a sibling keep running.
macro_rules! both_flavors {
    ($($name:ident),* $(,)?) => {$(
        mod $name {
            #[tokio::test(flavor = "current_thread")]
            async fn current_thread() {
                tokio::time::timeout(std::time::Duration::from_secs(30), super::$name())
                    .await
                    .expect("scenario timed out");
            }
            #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
            async fn multi_thread() {
                tokio::time::timeout(std::time::Duration::from_secs(30), super::$name())
                    .await
                    .expect("scenario timed out");
            }
        }
    )*};
}

both_flavors!(
    a_stopped_subscriber_never_stalls_the_producer_or_its_siblings,
    a_failed_subscriber_never_stalls_the_producer_or_its_siblings,
    a_restarted_subscriber_is_told_what_it_missed,
    a_re_emitted_range_is_dropped_at_every_edge,
    a_subscriber_added_after_its_producer_started_gets_the_ordering_rule,
);
