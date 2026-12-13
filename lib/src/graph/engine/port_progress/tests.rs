// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::graph::{
    ComponentDescriptor, ComponentRecovery, EdgeDefinition, Endpoint, EnvelopeReaction, Graph,
    GraphChangeCodec, GraphControl, GraphError, GraphSelection, InputEnvelope,
    InputPositionComparator, PipeRequirements, PortDescriptor, PortDirection, ReactionCompletion,
};
use crate::test_fixtures::eventually;
use crate::test_fixtures::replayable_source::{
    position, position_value, ReplayLog, ReplayableSource,
};
use drasi_core::{
    graph::{IndexBundle, IndexProvider},
    in_memory_index::{
        in_memory_element_index::InMemoryElementIndex, in_memory_future_queue::InMemoryFutureQueue,
        in_memory_result_index::InMemoryResultIndex,
    },
    interface::{IndexError, IndexSet, StorageDurability},
};

const GRAPH: &str = "port-progress";
const SOURCE: u128 = 0x5401;
const FIRST: u128 = 0x5402;
const SECOND: u128 = 0x5403;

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

fn rule() -> Arc<InputPositionPolicy> {
    Arc::new(InputPositionPolicy::new(
        SourceProgressKey::Source(id(SOURCE)),
        Arc::new(Ordinal),
    ))
}

/// A saved position at `at` numbered `sequence`.
fn at(at: u64, sequence: u64) -> SourceCheckpoint {
    SourceCheckpoint::new(sequence, Some(position(at)))
}

fn key() -> SourceProgressKey {
    SourceProgressKey::Source(id(SOURCE))
}

fn active(checkpoint: Option<SourceCheckpoint>) -> MemberState {
    MemberState::Active {
        checkpoints: checkpoint.map(|saved| (key(), saved)).into_iter().collect(),
        bootstrap_complete: false,
    }
}

fn confirmed(
    previous: Option<SourceCheckpoint>,
    policy: Option<&InputPositionPolicy>,
    members: &[MemberState],
) -> Option<SourceCheckpoint> {
    reduce(
        &Recorded {
            checkpoints: previous.map(|saved| (key(), saved)).into_iter().collect(),
            ..Recorded::default()
        },
        policy,
        members,
        &BTreeMap::new(),
        &[],
    )
    .expect("reduce")
    .checkpoints
    .remove(&key())
}

#[test]
fn the_view_confirms_the_oldest_position_its_active_subscribers_saved() {
    let rule = rule();
    // No subscriber, or none with a saved position: nothing to confirm.
    assert_eq!(confirmed(None, Some(&rule), &[]), None);
    assert_eq!(
        confirmed(None, Some(&rule), &[active(None), active(None)]),
        None
    );
    // One subscriber: its own position.
    assert_eq!(
        confirmed(None, Some(&rule), &[active(Some(at(7, 70)))]),
        Some(at(7, 70))
    );
    // Several: the oldest by the ordering rule, never by number. A subscriber
    // without a saved position does not hold the others.
    assert_eq!(
        confirmed(
            None,
            Some(&rule),
            &[
                active(Some(at(50, 1))),
                active(None),
                active(Some(at(30, 900))),
                active(Some(at(90, 5))),
            ]
        ),
        Some(at(30, 900)),
        "the actual checkpoint of the oldest subscriber, unchanged"
    );
}

#[test]
fn a_recovering_subscriber_holds_confirmation_until_it_recovers_or_stops() {
    let rule = rule();
    let held = confirmed(
        Some(at(3, 3)),
        Some(&rule),
        &[active(Some(at(9, 9))), MemberState::Recovering],
    );
    assert_eq!(
        held,
        Some(at(3, 3)),
        "a recovering subscriber may be behind"
    );
    // Nothing is confirmed yet: a recovering subscriber still holds.
    assert_eq!(
        confirmed(
            None,
            Some(&rule),
            &[active(Some(at(9, 9))), MemberState::Recovering]
        ),
        None
    );
    assert_eq!(
        confirmed(
            Some(at(3, 3)),
            Some(&rule),
            &[active(Some(at(9, 9))), active(Some(at(5, 5)))]
        ),
        Some(at(5, 5)),
        "it recovered"
    );
    assert_eq!(
        confirmed(
            Some(at(3, 3)),
            Some(&rule),
            &[active(Some(at(9, 9))), MemberState::Excluded]
        ),
        Some(at(9, 9)),
        "it stopped"
    );
}

#[test]
fn a_stopped_or_removed_subscriber_releases_the_producers_history() {
    let rule = rule();
    let members = [active(Some(at(8, 8))), MemberState::Excluded];
    assert_eq!(
        confirmed(Some(at(2, 2)), Some(&rule), &members),
        Some(at(8, 8))
    );
    // A removed subscriber is simply no longer a member.
    assert_eq!(
        confirmed(Some(at(2, 2)), Some(&rule), &members[..1]),
        Some(at(8, 8))
    );
}

#[test]
fn confirmation_never_moves_backward() {
    let rule = rule();
    assert_eq!(
        confirmed(Some(at(5, 5)), Some(&rule), &[active(Some(at(3, 3)))]),
        Some(at(5, 5)),
        "a returning subscriber behind the view does not lower it"
    );
    assert_eq!(
        confirmed(Some(at(5, 5)), None, &[active(Some(at(3, 3)))]),
        Some(at(5, 5))
    );
}

#[test]
fn without_an_ordering_rule_the_producers_numbering_orders_positions() {
    // A whole-commit source (PostgreSQL transactions, MySQL binlog) numbers
    // its changes by their position, so its own numbering is a sound order.
    let whole =
        |lsn: u64| SourceCheckpoint::new(lsn, Some(Bytes::from(format!("{{\"lsn\":{lsn}}}"))));
    assert_eq!(
        confirmed(
            None,
            None,
            &[active(Some(whole(400))), active(Some(whole(120))), active(None)]
        ),
        Some(whole(120))
    );
    assert_eq!(
        confirmed(Some(whole(120)), None, &[active(Some(whole(400)))]),
        Some(whole(400))
    );
}

#[test]
fn reserved_numbers_rise_with_every_subscriber_and_never_fall() {
    let streams = |values: &[(&str, u64)]| -> BTreeMap<StreamId, u64> {
        values
            .iter()
            .map(|(name, value)| (stream(name), *value))
            .collect()
    };
    let previous = Recorded {
        reserved: streams(&[("out", 100)]),
        ..Recorded::default()
    };
    // Every subscriber's numbers count, whatever its state and position, and
    // the floors compose in any order.
    let members = [MemberState::Recovering, MemberState::Excluded];
    for floors in [streams(&[("out", 40), ("other", 7)]), streams(&[("other", 7), ("out", 400)])] {
        let next = reduce(&previous, None, &members, &floors, &[]).expect("reduce");
        let expected = floors[&stream("out")].max(100);
        assert_eq!(next.reserved[&stream("out")], expected);
        assert_eq!(next.reserved[&stream("other")], 7);
        let again = reduce(&next, None, &members, &streams(&[("out", 1)]), &[]).expect("reduce");
        assert_eq!(again.reserved, next.reserved, "a floor never lowers");
    }
}

#[test]
fn a_saved_view_round_trips_and_refuses_another_version() {
    let largest = Bytes::from(vec![0xab; drasi_contracts::MAX_SOURCE_POSITION_BYTES]);
    let recorded = Recorded {
        checkpoints: BTreeMap::from([
            (key(), SourceCheckpoint::new(9, Some(largest))),
            (
                SourceProgressKey::Stream(stream("out")),
                SourceCheckpoint::new(4, None),
            ),
        ]),
        bootstrap_complete: true,
        reserved: BTreeMap::from([(stream("out"), 1 << 21)]),
        incarnations: BTreeMap::from([(stream("out"), 1_765_000_000_000_000)]),
    };
    let bytes = recorded.encode().expect("encode");
    assert!(bytes.len() <= drasi_contracts::component::state::MAX_STATE_VALUE_BYTES);
    assert_eq!(Recorded::decode(&bytes).expect("decode"), recorded);
    let mut other: serde_json::Value = serde_json::from_slice(&bytes).expect("json");
    other["version"] = 2.into();
    assert!(Recorded::decode(&serde_json::to_vec(&other).expect("json")).is_err());
}

/// A provider that keeps each scope's indexes for the life of the test, so a
/// view reopened after a "crash" reads what was saved.
#[derive(Default)]
struct Kept(std::sync::Mutex<BTreeMap<(String, ComponentId), Arc<InMemoryElementIndex>>>);

#[async_trait::async_trait]
impl IndexProvider for Kept {
    async fn create_indexes(
        &self,
        scope: &str,
        component: &ComponentId,
    ) -> Result<IndexBundle, IndexError> {
        let elements = self
            .0
            .lock()
            .expect("kept indexes")
            .entry((scope.to_owned(), component.clone()))
            .or_insert_with(|| Arc::new(InMemoryElementIndex::new()))
            .clone();
        IndexBundle::try_new(
            IndexSet {
                element_index: elements.clone(),
                archive_index: elements,
                result_index: Arc::new(InMemoryResultIndex::new()),
                future_queue: Arc::new(InMemoryFutureQueue::new()),
                session_control: Arc::new(drasi_core::interface::NoOpSessionControl),
            },
            None,
            None,
            None,
            None,
        )
        .map(|indexes| indexes.with_durability(StorageDurability::LOCAL_PROCESS_RESTART))
        .map_err(IndexError::other)
    }
    fn durability(&self) -> drasi_core::interface::StorageDurability {
        drasi_core::interface::StorageDurability::LOCAL_PROCESS_RESTART
    }
}

fn subscriber(component: u128) -> Arc<QuerySourceProgress> {
    Arc::new(QuerySourceProgress::new(GRAPH, id(component)).expect("progress"))
}

fn ready(progress: &QuerySourceProgress, saved: Option<SourceCheckpoint>) {
    progress.publish(SourceProgressSnapshot {
        ready: true,
        admitting: true,
        recovered: true,
        checkpoints: saved
            .into_iter()
            .map(|saved| (SourceProgressKey::Source(id(SOURCE)), saved))
            .collect(),
        ..SourceProgressSnapshot::default()
    });
}

fn port_view(store: &Arc<Kept>) -> PortView {
    let view = Arc::new(
        QuerySourceProgress::port_view(
            GRAPH,
            id(SOURCE),
            Some(store.clone() as Arc<dyn IndexProvider>),
        )
        .expect("view"),
    );
    PortView::new(
        id(SOURCE),
        view,
        ComponentRole::Source,
        Some(rule()),
        &BTreeMap::from([(port("out"), stream("source/out"))]),
        Arc::new(Notify::new()),
    )
}

fn subscribe(view: &PortView, members: &[(u128, &Arc<QuerySourceProgress>)]) {
    view.set_members(Members {
        subscribers: members
            .iter()
            .map(|(component, progress)| {
                (
                    id(*component),
                    Subscriber {
                        progress: (*progress).clone(),
                        excluded: false,
                    },
                )
            })
            .collect(),
        journals: BTreeMap::new(),
    });
}

async fn view_shows(
    view: &PortView,
    what: &str,
    condition: impl Fn(&SourceProgressSnapshot) -> bool,
) {
    let mut updates = view.view().subscribe();
    tokio::time::timeout(
        Duration::from_secs(10),
        updates.wait_for(|snapshot| condition(snapshot)),
    )
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for the view to show {what}"))
    .expect("view");
}

fn view_position(snapshot: &SourceProgressSnapshot) -> Option<u64> {
    snapshot
        .checkpoints
        .get(&SourceProgressKey::Source(id(SOURCE)))
        .and_then(|checkpoint| checkpoint.source_position.as_deref())
        .map(|at| position_value(at).expect("position"))
}

fn emission(transport: u64, logical: u64, at: u64) -> OutputEnvelope {
    let event = drasi_contracts::graph::exchange::SourceEventWrapper::new(
        id(SOURCE),
        drasi_contracts::graph::exchange::SourceEvent::Change(
            crate::test_fixtures::replayable_source::change(&id(SOURCE), at),
        ),
        chrono::Utc::now(),
        logical,
    )
    .with_source_position(position(at));
    OutputEnvelope {
        execution_context: Default::default(),
        port: port("out"),
        envelope: GraphChangeCodec::encode_source_event(
            Arc::new(event),
            &id(SOURCE),
            stream("source/out"),
            transport,
            None,
        )
        .expect("emission"),
    }
}

#[tokio::test]
async fn the_view_keeps_each_subscribers_actual_progress_and_reports_the_oldest() {
    let store = Arc::new(Kept::default());
    let view = port_view(&store);
    let (first, second) = (subscriber(FIRST), subscriber(SECOND));
    subscribe(&view, &[(FIRST, &first), (SECOND, &second)]);
    view.activate().await.expect("activate");
    // The actual owners, not synthesized copies.
    assert!(Arc::ptr_eq(
        &view.view().subscriber_progress(&id(FIRST)).expect("first"),
        &first
    ));
    assert_eq!(view.view().subscriber_ids(), [id(FIRST), id(SECOND)]);
    assert!(view.view().subscriber_progress(&id(SOURCE)).is_none());
    ready(&first, Some(at(9, 9)));
    ready(&second, Some(at(4, 4)));
    view_shows(&view, "the oldest saved position", |snapshot| {
        view_position(snapshot) == Some(4)
    })
    .await;
    // Independent subscriptions: a cancelled wait consumes nothing.
    let mut left = view.view().subscribe();
    let mut right = view.view().subscribe();
    let mut cancelled = Box::pin(left.changed());
    assert!(futures::poll!(cancelled.as_mut()).is_pending());
    drop(cancelled);
    ready(&second, Some(at(6, 6)));
    left.changed().await.expect("left");
    right.changed().await.expect("right");
    assert_eq!(view_position(&left.borrow_and_update()), Some(6));
    assert_eq!(view_position(&right.borrow_and_update()), Some(6));
    let snapshot = view.view().snapshot();
    assert!(snapshot.ready && snapshot.recovered && snapshot.persistent);
    assert_eq!(snapshot.reset_generation, 0);
}

fn members(view: &PortView, members: &[(u128, &Arc<QuerySourceProgress>, bool)], journal: bool) {
    view.set_members(Members {
        subscribers: members
            .iter()
            .map(|(component, progress, excluded)| {
                (
                    id(*component),
                    Subscriber {
                        progress: (*progress).clone(),
                        excluded: *excluded,
                    },
                )
            })
            .collect(),
        journals: if journal {
            BTreeMap::from([(0, view.journal())])
        } else {
            BTreeMap::new()
        },
    });
}

#[tokio::test]
async fn the_view_says_when_no_running_subscriber_holds_the_history() {
    let store = Arc::new(Kept::default());
    let view = port_view(&store);
    let (first, second) = (subscriber(FIRST), subscriber(SECOND));
    members(
        &view,
        &[(FIRST, &first, false), (SECOND, &second, false)],
        false,
    );
    view.activate().await.expect("activate");
    ready(&first, Some(at(9, 9)));
    ready(&second, Some(at(4, 4)));
    view_shows(&view, "the oldest saved position", |snapshot| {
        view_position(snapshot) == Some(4) && !snapshot.history_unheld
    })
    .await;
    // One running subscriber holds the history; the stopped one does not.
    members(
        &view,
        &[(FIRST, &first, false), (SECOND, &second, true)],
        false,
    );
    view_shows(&view, "the running subscriber's position", |snapshot| {
        view_position(snapshot) == Some(9) && !snapshot.history_unheld
    })
    .await;
    members(
        &view,
        &[(FIRST, &first, true), (SECOND, &second, true)],
        false,
    );
    view_shows(&view, "that nobody holds the history", |snapshot| {
        snapshot.history_unheld && view_position(snapshot) == Some(9)
    })
    .await;
    // A durable pipe always holds.
    members(
        &view,
        &[(FIRST, &first, true), (SECOND, &second, true)],
        true,
    );
    view_shows(
        &view,
        "that the durable pipe holds the history",
        |snapshot| !snapshot.history_unheld,
    )
    .await;
    // So does a subscriber that is recovering, and one that returns.
    let returning = subscriber(SECOND);
    members(
        &view,
        &[(FIRST, &first, true), (SECOND, &returning, false)],
        false,
    );
    view_shows(
        &view,
        "that the recovering subscriber holds the history",
        |snapshot| !snapshot.history_unheld,
    )
    .await;
    members(&view, &[], false);
    view_shows(
        &view,
        "that a producer without subscribers holds nothing",
        |snapshot| snapshot.history_unheld,
    )
    .await;
    // A view without a store says nothing until it has settled.
    let fresh = PortView::new(
        id(SOURCE),
        Arc::new(QuerySourceProgress::port_view(GRAPH, id(SOURCE), None).expect("view")),
        ComponentRole::Source,
        Some(rule()),
        &BTreeMap::from([(port("out"), stream("source/out"))]),
        Arc::new(Notify::new()),
    );
    let pending = subscriber(FIRST);
    members(&fresh, &[(FIRST, &pending, false)], false);
    fresh.activate().await.expect("activate");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!fresh.view().snapshot().history_unheld);
    members(&fresh, &[(FIRST, &pending, true)], false);
    view_shows(
        &fresh,
        "that the stopped subscriber holds nothing",
        |snapshot| snapshot.ready && snapshot.history_unheld,
    )
    .await;
}

#[tokio::test]
async fn persisting_comes_before_publishing_so_a_crash_never_leaves_the_store_behind() {
    let store = Arc::new(Kept::default());
    let first = subscriber(FIRST);
    {
        let view = port_view(&store);
        subscribe(&view, &[(FIRST, &first)]);
        view.activate().await.expect("activate");
        ready(&first, Some(at(3, 3)));
        view_shows(&view, "the first position", |snapshot| {
            view_position(snapshot) == Some(3)
        })
        .await;
        // Hold the next save between persisting and publishing, then crash.
        let hold = Arc::new(tokio::sync::Semaphore::new(0));
        *view.inner.hold.lock().expect("hold") = Some(hold.clone());
        ready(&first, Some(at(7, 7)));
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let state =
                    ComponentState::open_scope(store.as_ref(), STORE_SCOPE, GRAPH, &id(SOURCE))
                        .await
                        .expect("store");
                let saved = state.get(STORE_KEY).await.expect("read");
                if saved.is_some_and(|saved| {
                    Recorded::decode(&saved)
                        .expect("decode")
                        .checkpoints
                        .get(&key())
                        == Some(&at(7, 7))
                }) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the save reached the store");
        assert_eq!(
            view_position(&view.view().snapshot()),
            Some(3),
            "nothing is published before it is saved"
        );
    }
    // After the crash, the producer starts from what was saved, at once.
    let view = port_view(&store);
    view.activate().await.expect("reopen");
    let snapshot = view.view().snapshot();
    assert!(snapshot.ready, "a stored view never waits for subscribers");
    assert_eq!(view_position(&snapshot), Some(7));
}

#[tokio::test]
async fn reserved_numbers_are_saved_before_they_are_sent_and_survive_a_crash() {
    let store = Arc::new(Kept::default());
    let streams = BTreeMap::from([(port("out"), stream("source/out"))]);
    {
        let view = port_view(&store);
        view.activate().await.expect("activate");
        view.admit(&streams, &[emission(1, 1, 1), emission(2, 2, 2)])
            .await
            .expect("admit");
        assert_eq!(
            view.view().snapshot().transport_sequences[&stream("source/out")],
            2 + RESERVATION
        );
        // Inside the reserved block nothing is saved again.
        view.admit(&streams, &[emission(3, 1000, 3)])
            .await
            .expect("admit");
        assert_eq!(
            view.view().snapshot().transport_sequences[&stream("source/out")],
            2 + RESERVATION
        );
    }
    let view = port_view(&store);
    view.activate().await.expect("reopen");
    let snapshot = view.view().snapshot();
    let reserved = 2 + RESERVATION;
    assert_eq!(
        snapshot.transport_sequences[&stream("source/out")],
        reserved
    );
    assert_eq!(
        snapshot.checkpoints[&SourceProgressKey::Stream(stream("source/out"))],
        SourceCheckpoint::new(reserved, None),
        "the logical floor equals the reserved floor"
    );
}

#[tokio::test]
async fn a_new_position_numbered_below_the_last_one_fails_the_producer() {
    let store = Arc::new(Kept::default());
    let streams = BTreeMap::from([(port("out"), stream("source/out"))]);
    let view = port_view(&store);
    view.activate().await.expect("activate");
    view.admit(&streams, &[emission(1, 10, 1), emission(2, 11, 2)])
        .await
        .expect("increasing");
    // A re-read sends old positions with their old numbers: repeats.
    view.admit(&streams, &[emission(3, 10, 1)])
        .await
        .expect("a repeat");
    let error = view
        .admit(&streams, &[emission(4, 11, 3)])
        .await
        .expect_err("a new position must be numbered above the last");
    assert!(
        error
            .to_string()
            .contains("logical numbering must increase"),
        "{error:#}"
    );
    // A new activation may send its positions again.
    view.restart();
    view.admit(&streams, &[emission(5, 1, 1)])
        .await
        .expect("after a restart");
}

// Graph scenarios.

#[derive(Clone, Default)]
struct Received(Arc<std::sync::Mutex<Vec<u64>>>);

impl Received {
    fn count(&self) -> usize {
        self.0.lock().expect("received").len()
    }
}

/// A Handled reaction with volatile input progress (the graph publishes it), or
/// with committed progress the test publishes itself.
struct Collect {
    descriptor: ComponentDescriptor,
    received: Received,
    recovery: ComponentRecovery,
}

impl Collect {
    fn new(component: u128, received: &Received, recovery: ComponentRecovery) -> Self {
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
            recovery,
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
        self.recovery.clone()
    }
    crate::passive_component_lifecycle!();
}

#[async_trait::async_trait]
impl EnvelopeReaction for Collect {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        let at = match input.envelope.system().source_position() {
            Some(at) => position_value(at)?,
            None => input.envelope.system().sequence(),
        };
        self.received.0.lock().expect("received").push(at);
        Ok(())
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

async fn stop(control: &GraphControl, component: u128) {
    let revision = control.desired_snapshot().revision;
    control
        .stop_components(revision, GraphSelection::Exact(vec![id(component)]))
        .await
        .expect("stop");
}

/// The source with a stored port view, fanned out to a reaction with volatile
/// progress (`first`) and a reaction whose committed progress the test publishes
/// (`second`).
fn graph(
    log: &Arc<ReplayLog>,
    store: &Arc<Kept>,
    first: &Received,
    second: &Arc<QuerySourceProgress>,
) -> (Graph, Arc<QuerySourceProgress>, Arc<QuerySourceProgress>) {
    let view = Arc::new(
        QuerySourceProgress::port_view(
            GRAPH,
            id(SOURCE),
            Some(store.clone() as Arc<dyn IndexProvider>),
        )
        .expect("view"),
    );
    let progress = subscriber(FIRST);
    let graph = Graph::builder(GRAPH)
        .source(
            name("source"),
            Box::new(
                // It re-reads its log for a returning subscriber, so its
                // durable subscriber is accepted at bind.
                ReplayableSource::new(id(SOURCE), stream("source/out"), log.clone())
                    .with_port_view(view.clone())
                    .rereading(),
            ),
        )
        .bind_stream(Endpoint::new(id(SOURCE), port("out")), stream("source/out"))
        .reaction(
            name("first"),
            Box::new(Collect::new(
                FIRST,
                first,
                ComponentRecovery::default().with_volatile_input_progress(progress.clone()),
            )),
        )
        .reaction(
            name("second"),
            Box::new(Collect::new(
                SECOND,
                &Received::default(),
                ComponentRecovery::default().with_committed_progress(second.clone()),
            )),
        )
        .connect(edge(SOURCE, FIRST), bounded())
        .connect(edge(SOURCE, SECOND), bounded())
        .build()
        .expect("graph");
    (graph, view, progress)
}

fn view_at(view: &QuerySourceProgress) -> Option<u64> {
    view_position(&view.snapshot())
}

async fn the_producer_starts_at_once_and_a_recovering_subscriber_holds_confirmation() {
    let log = Arc::new(ReplayLog::default());
    let store = Arc::new(Kept::default());
    // First run: both subscribers save; the view confirms the older one.
    {
        let second = subscriber(SECOND);
        let first = Received::default();
        let (mut graph, view, _) = graph(&log, &store, &first, &second);
        let run = graph.start().expect("run");
        let control = run.control();
        let (result, ()) = tokio::join!(run, async {
            // The second subscriber recovers with no saved position.
            ready(&second, None);
            eventually("the producer to start", || log.starts() == 1).await;
            // It reports 3 before the first subscriber can pass it:
            // confirmation never moves backward, so a view that had already
            // folded the first subscriber's 5 could never reach 3.
            ready(&second, Some(at(3, 3)));
            log.append(5);
            eventually("the first subscriber", || first.count() == 5).await;
            eventually("the view to confirm the older position", || {
                view_at(&view) == Some(3)
            })
            .await;
            control.cancel();
        });
        assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
    }
    // After a crash, the second subscriber's recovery is blocked: the
    // producer still starts at once, from the recorded position.
    let second = subscriber(SECOND);
    let first = Received::default();
    let (mut graph, view, first_progress) = graph(&log, &store, &first, &second);
    let run = graph.start().expect("run");
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        eventually("the producer to start again", || log.starts() == 2).await;
        let resumed = log.started_with().last().cloned().expect("resumed");
        assert_eq!(view_position(&resumed), Some(3));
        assert!(
            resumed.transport_sequences[&stream("source/out")] >= 5,
            "numbering continues above everything sent before"
        );
        // It resumed after 3 and re-read 4 and 5.
        eventually("the first subscriber", || first.count() == 2).await;
        let last = log.append(4);
        eventually("the first subscriber", || first.count() == 6).await;
        eventually("the first subscriber's progress", || {
            first_progress
                .snapshot()
                .checkpoints
                .get(&SourceProgressKey::Source(id(SOURCE)))
                .and_then(|saved| saved.source_position.as_deref())
                .is_some_and(|saved| position_value(saved).expect("position") == last)
        })
        .await;
        tokio::time::sleep(SAVE_INTERVAL * 5).await;
        assert_eq!(
            view_at(&view),
            Some(3),
            "a recovering subscriber holds confirmation"
        );
        // It recovers behind the first: confirmation moves to it.
        ready(&second, Some(at(6, 6)));
        eventually("the view to follow the recovered subscriber", || {
            view_at(&view) == Some(6)
        })
        .await;
        // Stopped, it no longer holds the producer's history.
        stop(&control, SECOND).await;
        eventually("the view to release the stopped subscriber", || {
            view_at(&view) == Some(last)
        })
        .await;
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
}

/// Adding a subscriber to a running producer neither restarts nor holds it,
/// and removing it releases its position: no start gate.
async fn subscribing_and_unsubscribing_never_waits_for_or_restarts_the_producer() {
    let log = Arc::new(ReplayLog::default());
    let store = Arc::new(Kept::default());
    let second = subscriber(SECOND);
    let first = Received::default();
    let (mut graph, view, _) = graph(&log, &store, &first, &second);
    let run = graph.start().expect("run");
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        ready(&second, None);
        eventually("the producer to start", || log.starts() == 1).await;
        log.append(2);
        eventually("the first subscriber", || first.count() == 2).await;
        eventually("the view", || view_at(&view) == Some(2)).await;
        let late = subscriber(0x5404);
        let handle = control
            .add_component(crate::graph::ComponentAddition::new(
                name("late"),
                crate::graph::ConstructedComponent::reaction(Box::new(Collect::new(
                    0x5404,
                    &Received::default(),
                    ComponentRecovery::default().with_committed_progress(late.clone()),
                ))),
            ))
            .await
            .expect("add subscriber");
        handle.wait_created().await.expect("created");
        let report = loop {
            match control
                .connect(
                    edge(SOURCE, 0x5404),
                    bounded(),
                    crate::graph::RelationshipPolicy::default(),
                )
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
        eventually("the late subscriber to subscribe to the view", || {
            view.subscriber_ids().contains(&id(0x5404))
        })
        .await;
        let last = log.append(2);
        eventually("the first subscriber", || first.count() == 4).await;
        // The late subscriber has not recovered: confirmation holds, but the
        // producer was neither restarted nor stopped.
        tokio::time::sleep(SAVE_INTERVAL * 5).await;
        assert_eq!(view_at(&view), Some(2));
        assert_eq!(log.starts(), 1);
        ready(&late, Some(at(last, last)));
        eventually("the view to move on", || view_at(&view) == Some(last)).await;
        // Unsubscribing removes the member.
        let preview = control
            .preview(
                control.desired_snapshot().revision,
                vec![crate::graph::DesiredMutation::Unbind {
                    edge: edge(SOURCE, 0x5404),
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
        eventually("the late subscriber to leave the view", || {
            !view.subscriber_ids().contains(&id(0x5404))
        })
        .await;
        assert_eq!(log.starts(), 1);
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
}

/// A producer's view must be its own: another component's progress, or a
/// plain progress with the producer's name, is refused.
#[test]
fn a_producers_progress_must_be_its_own_port_view() {
    let log = Arc::new(ReplayLog::default());
    for (substitute, reason) in [
        (subscriber(FIRST), "another component's progress"),
        (
            Arc::new(QuerySourceProgress::new(GRAPH, id(SOURCE)).expect("progress")),
            "a plain progress with the producer's name",
        ),
        (
            Arc::new(QuerySourceProgress::port_view("other", id(SOURCE), None).expect("view")),
            "a view of another graph",
        ),
    ] {
        let built = Graph::builder(GRAPH)
            .source(
                name("source"),
                Box::new(
                    ReplayableSource::new(id(SOURCE), stream("source/out"), log.clone())
                        .with_port_view(substitute),
                ),
            )
            .bind_stream(Endpoint::new(id(SOURCE), port("out")), stream("source/out"))
            .build();
        assert!(
            matches!(&built, Err(GraphError::Topology { reason, .. }) if reason.contains("own port view")),
            "{reason} was accepted"
        );
    }
    // A view is never an input progress writer.
    let view = QuerySourceProgress::port_view(GRAPH, id(SOURCE), None).expect("view");
    let view = Arc::new(view);
    assert!(view.claim_volatile_writer(&Arc::new(())).is_err());
    assert!(crate::graph::CommittedProgressPublication::for_reader(view).is_err());
}

/// A continuous model that numbers its own outputs and binds a port view, without
/// an ordering rule.
struct Numbering {
    descriptor: ComponentDescriptor,
    view: Arc<QuerySourceProgress>,
    sequence: u64,
}

#[async_trait::async_trait]
impl crate::graph::Component for Numbering {
    fn description(&self) -> crate::graph::ComponentDescription {
        crate::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn recovery_contract(&self) -> ComponentRecovery {
        ComponentRecovery::default().with_port_progress(self.view.clone())
    }
    crate::passive_component_lifecycle!();
}

#[async_trait::async_trait]
impl crate::graph::ContinuousModel for Numbering {
    async fn transform(&mut self, _input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        self.sequence += 1;
        Ok(vec![OutputEnvelope {
            execution_context: Default::default(),
            port: port("out"),
            envelope: GraphChangeCodec::encode_changes(
                &[],
                stream("numbering/out"),
                self.sequence,
                None,
            )?,
        }])
    }
}

/// Nothing is source-only: a continuous model without an ordering rule keeps a
/// port view too, ordered by its own numbering under its stream.
async fn a_continuous_model_keeps_a_port_view_ordered_by_its_own_numbering() {
    const NUMBERING: u128 = 0x5405;
    let log = Arc::new(ReplayLog::default());
    let received = Received::default();
    let schema = GraphChangeCodec::schema().descriptor().clone();
    let view = Arc::new(
        QuerySourceProgress::port_view(GRAPH, id(NUMBERING), None).expect("continuous model view"),
    );
    let subscriber = subscriber(FIRST);
    let mut graph = Graph::builder(GRAPH)
        .source(
            name("source"),
            Box::new(ReplayableSource::new(
                id(SOURCE),
                stream("source/out"),
                log.clone(),
            )),
        )
        .bind_stream(Endpoint::new(id(SOURCE), port("out")), stream("source/out"))
        .continuous_model(
            name("numbering"),
            Box::new(Numbering {
                descriptor: ComponentDescriptor::try_new(
                    id(NUMBERING),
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
                .expect("continuous model descriptor"),
                view: view.clone(),
                sequence: 0,
            }),
        )
        .bind_stream(
            Endpoint::new(id(NUMBERING), port("out")),
            stream("numbering/out"),
        )
        .reaction(
            name("first"),
            Box::new(Collect::new(
                FIRST,
                &received,
                ComponentRecovery::default().with_volatile_input_progress(subscriber.clone()),
            )),
        )
        .connect(edge(SOURCE, NUMBERING), bounded())
        .connect(edge(NUMBERING, FIRST), bounded())
        .build()
        .expect("graph");
    let run = graph.start().expect("run");
    let control = run.control();
    let key = SourceProgressKey::Stream(stream("numbering/out"));
    let (result, ()) = tokio::join!(run, async {
        log.append(3);
        eventually("the subscriber", || received.count() == 3).await;
        eventually("the continuous model's view", || {
            view.snapshot()
                .checkpoints
                .get(&key)
                .is_some_and(|confirmed| confirmed.sequence == 3)
        })
        .await;
        assert_eq!(view.subscriber_ids(), [id(FIRST)]);
        // The first send reserved a block above it, which covers the rest.
        assert_eq!(
            view.snapshot()
                .transport_sequences
                .get(&stream("numbering/out"))
                .copied(),
            Some(1 + RESERVATION),
            "numbers are reserved before they are sent"
        );
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
}

/// A stop keeps the producer's view and its subscribers: the next start reads
/// the same view, resumes from the oldest saved position and numbers above
/// everything sent before.
async fn a_stopped_producer_resumes_from_the_same_view() {
    let log = Arc::new(ReplayLog::default());
    let store = Arc::new(Kept::default());
    let second = subscriber(SECOND);
    let first = Received::default();
    let (mut graph, view, _) = graph(&log, &store, &first, &second);
    let run = graph.start().expect("run");
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        ready(&second, None);
        eventually("the producer to start", || log.starts() == 1).await;
        // The second subscriber saves its position before the first one
        // passes it, so the view never confirms past it.
        ready(&second, Some(at(2, 2)));
        log.append(4);
        eventually("the first subscriber", || first.count() == 4).await;
        eventually("the view", || view_at(&view) == Some(2)).await;
        stop(&control, SOURCE).await;
        loop {
            let revision = control.desired_snapshot().revision;
            match control
                .start_components(revision, GraphSelection::Exact(vec![id(SOURCE)]))
                .await
            {
                Err(GraphError::StaleGeneration | GraphError::OperationInProgress) => {
                    tokio::task::yield_now().await
                }
                result => {
                    result.expect("start");
                    break;
                }
            }
        }
        eventually("the producer to start again", || log.starts() == 2).await;
        let resumed = log.started_with().last().cloned().expect("resumed");
        assert_eq!(
            view_position(&resumed),
            Some(2),
            "the same view, read again"
        );
        assert!(resumed.transport_sequences[&stream("source/out")] >= 4);
        let mut members = view.subscriber_ids();
        members.sort();
        assert_eq!(
            members,
            [id(FIRST), id(SECOND)],
            "the stop kept its subscribers"
        );
        // It re-reads after the oldest position; the first subscriber drops
        // the repeats it has handled.
        log.append(1);
        eventually("the first subscriber", || first.count() == 5).await;
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
}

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
    the_producer_starts_at_once_and_a_recovering_subscriber_holds_confirmation,
    subscribing_and_unsubscribing_never_waits_for_or_restarts_the_producer,
    a_continuous_model_keeps_a_port_view_ordered_by_its_own_numbering,
    a_stopped_producer_resumes_from_the_same_view,
);

mod catch_up;

/// A restartable output's incarnation is assigned at its first start and
/// saved with its port view: a restarted producer (a new view on the same
/// store) keeps it, and one whose store was erased (recreated or reset) gets
/// the new one assigned. A view without a persistent store keeps none.
#[tokio::test]
async fn a_restartable_outputs_incarnation_is_kept_with_its_port_view() {
    let out = stream("source/out");
    let store = Arc::new(Kept::default());
    let first = port_view(&store);
    assert_eq!(
        first
            .durable_incarnation(&out, || 100)
            .await
            .expect("assign"),
        Some(100)
    );
    drop(first);
    let restarted = port_view(&store);
    assert_eq!(
        restarted
            .durable_incarnation(&out, || panic!("a kept incarnation is not assigned again"))
            .await
            .expect("keep"),
        Some(100)
    );
    let erased = port_view(&Arc::new(Kept::default()));
    assert_eq!(
        erased
            .durable_incarnation(&out, || 200)
            .await
            .expect("assign"),
        Some(200)
    );
    let unstored = PortView::new(
        id(SOURCE),
        Arc::new(QuerySourceProgress::port_view(GRAPH, id(SOURCE), None).expect("view")),
        ComponentRole::Source,
        None,
        &BTreeMap::from([(port("out"), out.clone())]),
        Arc::new(Notify::new()),
    );
    assert_eq!(
        unstored
            .durable_incarnation(&out, || panic!("nothing keeps it"))
            .await
            .expect("none"),
        None
    );
}
