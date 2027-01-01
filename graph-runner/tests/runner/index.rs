// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A component with an index store (C7): each step is one session of the store,
//! which is committed with the step or not at all (C6).

use std::{
    future::Future,
    sync::{
        atomic::{AtomicBool, Ordering::SeqCst},
        Arc, Mutex,
    },
    time::Duration,
};

use async_trait::async_trait;
use drasi_contracts::{contract::prelude::*, sync::MutexExt, Role};
use drasi_core_types::{interface::*, models::*};
use drasi_graph_runner::{
    Command, Doing, EndedBy, Failure, IndexStore, LaterIndex, PutOffCall, RunnerError, Start,
    StartedBy, StateStore, StoreCall, Switch,
};
use drasi_scripted_components::ScriptedReaction;
use ordered_float::OrderedFloat;
use serde_json::json;
use tokio::{sync::Semaphore, time::timeout};

use crate::{
    host::{id, orders, quiet, Host},
    store::{is_the_store, Fragile, WRITE},
};

/// Counts the changes in its index and in its state, and sends the count of the
/// state with each order.
pub struct Counted {
    index: IndexHandle,
}

#[derive(Settings)]
pub struct NoSettings {}

#[component("example/counted")]
impl ContinuousModel for Counted {
    type Settings = NoSettings;

    fn build(_: NoSettings, build: &Build) -> Result<Self> {
        Ok(Self {
            index: build.index()?,
        })
    }

    fn ports(_: &NoSettings, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.output("out");
        ports.needs(Need::IndexStore);
        ports.needs(Need::Archive);
        Ok(())
    }

    async fn present_state(&self, _: &str, _: &StateView) -> Result<Present> {
        panic!("a panic beside the step")
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        let mut count: i64 = step.state().get("count").await?.unwrap_or(0);
        let mut counted = Changes::new();
        for change in record.changes() {
            let value = OrderedFloat(1.0);
            let results = &self.index.results;
            results.increment_value_count(0, value, 1).await?;
            count += 1;
            let node = Node::new("Order", change.id()).set("count", count);
            counted.push(Change::insert(node));
        }
        step.push("out", counted)?;
        let first = &record.changes()[0];
        if first.number("total") == Some(0.0) {
            std::future::pending::<()>().await;
        }
        assert!(first.id() != "panics", "a panic of the step");
        if first.id() == "bad" {
            return Err(Error::permanent("a bad change"));
        }
        step.state().put("count", count).await
    }
}

/// A place where a call waits until the test lets it go on.
pub struct Hold {
    is_set: AtomicBool,
    entered: Semaphore,
    released: Semaphore,
}

impl Default for Hold {
    fn default() -> Self {
        Self {
            is_set: AtomicBool::new(false),
            entered: Semaphore::new(0),
            released: Semaphore::new(0),
        }
    }
}

impl Hold {
    pub fn set(&self) {
        self.is_set.store(true, SeqCst);
    }

    pub async fn pass(&self) {
        if self.is_set.swap(false, SeqCst) {
            self.entered.add_permits(1);
            self.released.acquire().await.expect("open").forget();
        }
    }

    pub async fn entered(&self) {
        self.entered.acquire().await.expect("open").forget();
    }

    pub fn release(&self) {
        self.released.add_permits(1);
    }
}

/// An index store that holds one count, and records the calls.
#[derive(Default)]
pub struct Store {
    calls: Mutex<Vec<&'static str>>,
    count: Mutex<isize>,
    /// The count when the open session began.
    before: Mutex<Option<isize>>,
    fails_commit: AtomicBool,
    fails_clear: AtomicBool,
    /// The next change of the count fails.
    pub fails_add: AtomicBool,
    /// Each call takes a few turns.
    is_slow: AtomicBool,
    begin: Hold,
    pub commit: Hold,
}

impl Store {
    fn called(&self, call: &'static str) -> Result<(), IndexError> {
        self.calls.lock_recover().push(call);
        Ok(())
    }

    async fn takes_turns(&self) {
        if self.is_slow.load(SeqCst) {
            for _ in 0..3 {
                tokio::task::yield_now().await;
            }
        }
    }

    /// The calls since the last time, and the count.
    pub fn seen(&self) -> (Vec<&'static str>, isize) {
        let calls = std::mem::take(&mut *self.calls.lock_recover());
        (calls, *self.count.lock_recover())
    }
}

#[async_trait]
impl SessionControl for Store {
    async fn begin(&self) -> Result<(), IndexError> {
        let count = *self.count.lock_recover();
        let open = self.before.lock_recover().replace(count);
        assert_eq!(open, None, "a session is open already");
        self.called("begin")?;
        self.takes_turns().await;
        self.begin.pass().await;
        Ok(())
    }

    async fn commit(&self) -> Result<(), IndexError> {
        self.called("commit")?;
        self.takes_turns().await;
        self.commit.pass().await;
        if self.fails_commit.load(SeqCst) {
            return Err(IndexError::CorruptedData);
        }
        *self.before.lock_recover() = None;
        Ok(())
    }

    fn rollback(&self) -> Result<(), IndexError> {
        if let Some(before) = self.before.lock_recover().take() {
            *self.count.lock_recover() = before;
        }
        self.called("rollback")
    }
}

#[async_trait]
impl ElementIndex for Store {
    async fn get_element(&self, _: &ElementReference) -> Result<Option<Arc<Element>>, IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn set_element(&self, _: &Element, _: &Vec<usize>) -> Result<(), IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn delete_element(&self, _: &ElementReference) -> Result<(), IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn get_slot_element_by_ref(
        &self,
        _: usize,
        _: &ElementReference,
    ) -> Result<Option<Arc<Element>>, IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn get_slot_elements_by_inbound(
        &self,
        _: usize,
        _: &ElementReference,
    ) -> Result<ElementStream, IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn get_slot_elements_by_outbound(
        &self,
        _: usize,
        _: &ElementReference,
    ) -> Result<ElementStream, IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn clear(&self) -> Result<(), IndexError> {
        self.called("clear elements")?;
        match self.fails_clear.load(SeqCst) {
            true => Err(IndexError::CorruptedData),
            false => Ok(()),
        }
    }

    async fn set_joins(&self, _: &[IndexJoin]) -> Result<(), IndexError> {
        self.called("set joins")
    }
}

#[async_trait]
impl ElementArchiveIndex for Store {
    async fn get_element_as_at(
        &self,
        _: &ElementReference,
        _: ElementTimestamp,
    ) -> Result<Option<Arc<Element>>, IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn get_element_versions(
        &self,
        _: &ElementReference,
        _: TimestampRange<ElementTimestamp>,
    ) -> Result<ElementStream, IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn clear(&self) -> Result<(), IndexError> {
        self.called("clear archive")
    }
}

#[async_trait]
impl LazySortedSetStore for Store {
    async fn get_next(
        &self,
        _: u64,
        _: Option<OrderedFloat<f64>>,
    ) -> Result<Option<(OrderedFloat<f64>, isize)>, IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn get_value_count(&self, _: u64, _: OrderedFloat<f64>) -> Result<isize, IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn increment_value_count(
        &self,
        _: u64,
        _: OrderedFloat<f64>,
        delta: isize,
    ) -> Result<(), IndexError> {
        if self.fails_add.swap(false, SeqCst) {
            return Err(IndexError::CorruptedData);
        }
        *self.count.lock_recover() += delta;
        self.called("add")
    }
}

#[async_trait]
impl AccumulatorIndex for Store {
    async fn clear(&self) -> Result<(), IndexError> {
        *self.count.lock_recover() = 0;
        self.called("clear results")
    }

    async fn get(
        &self,
        _: &ResultKey,
        _: &ResultOwner,
    ) -> Result<Option<ValueAccumulator>, IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn set(
        &self,
        _: ResultKey,
        _: ResultOwner,
        _: Option<ValueAccumulator>,
    ) -> Result<(), IndexError> {
        Err(IndexError::NotSupported)
    }
}

#[async_trait]
impl ResultSequenceCounter for Store {
    async fn apply_sequence(&self, _: u64, _: &str) -> Result<(), IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn sequence(&self) -> Result<ResultSequence, IndexError> {
        Err(IndexError::NotSupported)
    }
}

impl ResultIndex for Store {}

pub fn index_store(store: &Arc<Store>) -> IndexStore {
    IndexStore {
        handle: IndexHandle {
            elements: store.clone(),
            archive: Some(store.clone()),
            results: store.clone(),
            delayed: store.clone(),
        },
        session: store.clone(),
    }
}

#[async_trait]
impl FutureQueue for Store {
    async fn push(
        &self,
        _: PushType,
        _: usize,
        _: u64,
        _: &ElementReference,
        _: ElementTimestamp,
        _: ElementTimestamp,
    ) -> Result<bool, IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn remove(&self, _: usize, _: u64) -> Result<(), IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn pop(&self) -> Result<Option<FutureElementRef>, IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn peek_due_time(&self) -> Result<Option<ElementTimestamp>, IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn clear(&self) -> Result<(), IndexError> {
        self.called("clear delayed")
    }
}

/// `orders`, `big-orders` as [`Counted`], and `email`. The store has not been
/// called yet but to empty it.
async fn counted(buffer: usize, start: Start) -> (Host, Arc<Store>) {
    counted_in(buffer, start, Arc::default()).await
}

/// The same, with this state store.
async fn counted_in(buffer: usize, start: Start, state: Arc<Fragile>) -> (Host, Arc<Store>) {
    let store = Arc::new(Store::default());
    let mut host = Host::new();
    host.source("orders", buffer).await;
    host.script("orders").present_state(orders(["a", "b"]));
    // `email` never loses its place (S3), however slow the machine is.
    host.add_with::<Counted>("big-orders", 1000, json!({}), |plan| {
        plan.start = start;
        plan.state = Some(state);
        plan.index = Some(index_store(&store));
    });
    host.connect("big-orders", "orders");
    host.begins("big-orders").await;
    host.reaction("email", "big-orders").await;
    (host, store)
}

const CLEARED: [&str; 6] = [
    "begin",
    "clear elements",
    "clear archive",
    "clear results",
    "clear delayed",
    "commit",
];
const DONE: [&str; 3] = ["begin", "add", "commit"];
const UNDONE: [&str; 3] = ["begin", "add", "rollback"];

/// Never ends its step.
fn slow(id: &str) -> Change {
    crate::host::order(id, 0)
}

/// What `email` got: the orders with their counts.
fn counts(host: &Host) -> Vec<(String, i64)> {
    let received = host.script("email").received();
    let count = |change: &Change| change.number("count").expect("a count") as i64;
    let counts = received.iter();
    counts
        .map(|change| (change.id().to_owned(), count(change)))
        .collect()
}

fn expected(orders: &[&str]) -> Vec<(String, i64)> {
    let orders = orders.iter().zip(1..);
    orders.map(|(id, n)| ((*id).to_owned(), n)).collect()
}

#[tokio::test(start_paused = true)]
async fn c6_the_index_is_committed_with_the_step_or_rolled_back() {
    let (mut host, store) = counted(10, Start::Empty).await;
    assert_eq!(store.seen(), (CLEARED.to_vec(), 0));
    host.push("1").await.expect("a push");
    quiet().await;
    assert_eq!(store.seen(), (DONE.to_vec(), 1));

    host.push("bad").await.expect("a push");
    let failure = host.failure("big-orders").await;
    assert_eq!(failure.to_string().split(": ").last(), Some("a bad change"));
    assert_eq!(store.seen(), (UNDONE.to_vec(), 1));
    host.fail("big-orders").await;
    host.start("big-orders").await;
    host.failure("big-orders").await;
    assert_eq!(store.seen(), (UNDONE.to_vec(), 1), "the record comes again");
    assert_eq!(counts(&host), expected(&["1"]));
}

#[tokio::test(start_paused = true)]
async fn c6_a_panic_of_the_step_rolls_its_session_back() {
    let (mut host, store) = counted(10, Start::Empty).await;
    store.seen();
    host.push("panics").await.expect("a push");
    let failure = host.failure("big-orders").await;
    assert!(matches!(failure, Failure::Panicked(_)));
    assert_eq!(store.seen(), (UNDONE.to_vec(), 0));
}

#[tokio::test(start_paused = true)]
async fn c6_a_step_that_a_stop_drops_is_rolled_back_and_its_record_comes_again() {
    for aborts in [false, true] {
        let (mut host, store) = counted(10, Start::Empty).await;
        store.seen();
        let pushed = host.script("orders").push("out", slow("1")).await;
        pushed.expect("a push");
        quiet().await;
        if aborts {
            host.fail("big-orders").await;
        } else {
            host.command("big-orders", Command::Stop);
            quiet().await;
        }
        assert_eq!(store.seen(), (UNDONE.to_vec(), 0), "{aborts}");
        if aborts {
            host.start("big-orders").await;
        } else {
            host.command("big-orders", Command::Start);
            quiet().await;
        }
        assert_eq!(store.seen(), (vec!["begin", "add"], 1), "{aborts}");
        assert!(counts(&host).is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn c6_nothing_of_the_step_is_taken_when_the_commit_fails() {
    let (mut host, store) = counted(10, Start::Empty).await;
    store.seen();
    store.fails_commit.store(true, SeqCst);
    host.push("1").await.expect("a push");
    let failure = host.failure("big-orders").await;
    assert!(matches!(&failure, Failure::Step { record, .. } if record.port() == "out"));
    let calls = vec!["begin", "add", "commit", "rollback"];
    assert_eq!(store.seen(), (calls, 0));
    assert!(counts(&host).is_empty());
    host.fail("big-orders").await;
    store.fails_commit.store(false, SeqCst);
    host.start("big-orders").await;
    assert_eq!(store.seen(), (DONE.to_vec(), 1));
    assert_eq!(counts(&host), expected(&["1"]));
}

/// The commit and the taking of the writes are one piece. Whatever the controller
/// or the user asks in the middle of it, the step counts, and its record does not
/// come again.
#[tokio::test(start_paused = true)]
async fn c6_an_abort_that_arrives_during_the_commit_does_not_cut_it() {
    for asked in ["abort", "pause", "switch", "drain and abort"] {
        let (mut host, store) = counted(10, Start::Empty).await;
        store.seen();
        store.commit.set();
        host.push("1").await.expect("a push");
        store.commit.entered().await;
        host.push("2").await.expect("a push");
        let model = id("big-orders");
        match asked {
            "abort" => host.runner.stops(&model, StopMode::Abort).expect("a stop"),
            "pause" => host.runner.pauses(&model).expect("a pause"),
            "switch" => host.command("big-orders", Command::Stop),
            _ => {
                host.runner.stops(&model, StopMode::Drain).expect("a stop");
                host.runner.stops(&model, StopMode::Abort).expect("a stop");
            }
        }
        // The object does not go back before the store has answered, and the host sees
        // what waits for it.
        host.no_event().await;
        let flow = host.flow_of("big-orders");
        assert_eq!(flow.waits_for_store, Some(StoreCall::Commit));
        let abort = PutOffCall::Stops(StopMode::Abort);
        let put_off = match asked {
            "abort" => vec![abort],
            "pause" => vec![PutOffCall::Pauses],
            "switch" => vec![PutOffCall::Command(Command::Stop)],
            _ => vec![abort],
        };
        assert_eq!(flow.put_off, put_off, "{asked}");
        assert!(flow.switched_on);
        assert_eq!(store.seen(), (vec!["begin", "add", "commit"], 1));
        store.commit.release();
        quiet().await;
        assert_eq!(counts(&host), expected(&["1"]), "{asked}");
        assert_eq!(store.seen(), (vec![], 1), "{asked}");
        if asked == "switch" {
            assert_eq!(host.flow_of("big-orders").doing, Doing::Stopped);
            host.command("big-orders", Command::Start);
            quiet().await;
        } else {
            host.stops_now("big-orders", StopMode::Abort).await;
            host.start("big-orders").await;
        }
        assert_eq!(counts(&host), expected(&["1", "2"]), "{asked}");
        assert_eq!(store.seen(), (DONE.to_vec(), 2), "{asked}");
        let flow = host.flow_of("big-orders");
        assert_eq!((flow.waits_for_store, &*flow.put_off), (None, &[][..]));
        host.no_event().await;
    }
}

/// F2: the step whose commit has begun counts, and the stop then ends the drain.
#[tokio::test(start_paused = true)]
async fn f2_c6_a_stop_in_a_drain_waits_for_the_commit_and_for_nothing_more() {
    let (mut host, store) = counted(10, Start::Empty).await;
    store.seen();
    store.commit.set();
    host.push("1").await.expect("a push");
    store.commit.entered().await;
    host.push("2").await.expect("a push");
    host.command("big-orders", Command::Drain);
    host.command("big-orders", Command::Stop);
    let flow = host.flow_of("big-orders");
    assert_eq!(flow.switch, Switch::Draining);
    assert_eq!(*flow.put_off, [PutOffCall::Command(Command::Stop)]);
    let again = host.runner.command(&id("big-orders"), Command::Stop);
    assert!(matches!(
        again,
        Err(RunnerError::SwitchIsThere { on: false, .. })
    ));
    store.commit.release();
    quiet().await;
    assert_eq!(counts(&host), expected(&["1"]));
    assert_eq!(store.seen(), (DONE.to_vec(), 1));
    assert_eq!(host.flow_of("big-orders").doing, Doing::Stopped);
    host.command("big-orders", Command::Start);
    quiet().await;
    assert_eq!(counts(&host), expected(&["1", "2"]));
    host.no_event().await;
}

/// The drain can end by itself while the stop waits for the commit: here the component
/// loses its place. The stop has nothing to end then, and it is no fault.
#[tokio::test(start_paused = true)]
async fn f2_c6_a_stop_that_waited_for_the_commit_can_find_the_drain_over() {
    let (mut host, store) = counted(1, Start::Empty).await;
    store.commit.set();
    host.push("1").await.expect("a push");
    store.commit.entered().await;
    host.command("big-orders", Command::Drain);
    host.command("big-orders", Command::Stop);
    host.push("2").await.expect("a push");
    store.commit.release();
    let failure = host.failure("big-orders").await;
    assert!(matches!(failure, Failure::LostItsPlace(_)), "{failure}");
    assert!(!host.flow_of("big-orders").switched_on);
    host.no_event().await;
}

/// A failure beside the step ends the work, and the piece that nothing cuts goes on:
/// the step counts, and then the component has failed.
#[tokio::test(start_paused = true)]
async fn s5_c6_a_failure_during_the_commit_waits_for_the_commit() {
    let (mut host, store) = counted(10, Start::Empty).await;
    store.seen();
    store.commit.set();
    host.push("1").await.expect("a push");
    store.commit.entered().await;
    host.push("2").await.expect("a push");
    host.starts::<ScriptedReaction>("log", "big-orders", Start::FromInputs)
        .await;
    host.no_event().await;
    let pause = host.runner.pauses(&id("big-orders"));
    assert!(matches!(pause, Err(RunnerError::HasFailed(_))), "{pause:?}");
    store.commit.release();
    let failure = host.failure("big-orders").await;
    assert!(matches!(failure, Failure::Panicked(_)), "{failure}");
    quiet().await;
    assert_eq!(counts(&host), expected(&["1"]));
    assert_eq!(store.seen(), (DONE.to_vec(), 1));
    host.fail("big-orders").await;
    let damage = host.damage("big-orders");
    assert_eq!(damage.as_deref(), Some("a panic beside the step"));
    // A new object that keeps the data goes on after the step.
    host.build("big-orders", true);
    host.runner
        .stops(&id("log"), StopMode::Abort)
        .expect("a stop");
    host.stops_now("log", StopMode::Abort).await;
    host.start("big-orders").await;
    assert_eq!(counts(&host), expected(&["1", "2"]));
    host.no_event().await;
}

/// The index has the step and the state does not, so nothing can go on from them.
#[tokio::test(start_paused = true)]
async fn c6_a_state_that_fails_after_the_commit_needs_an_object_that_begins_again() {
    let state = Arc::new(Fragile::default());
    let (mut host, store) = counted_in(10, Start::Empty, state.clone()).await;
    store.seen();
    state.panics_at(WRITE);
    host.push("1").await.expect("a push");
    let failure = host.failure("big-orders").await;
    assert!(is_the_store(&failure), "{failure}");
    assert_eq!(store.seen(), (DONE.to_vec(), 1));
    assert!(counts(&host).is_empty());
    host.fail("big-orders").await;
    let refused = host.try_start("big-orders", StartedBy::Person).await;
    assert!(matches!(refused, Err(RunnerError::Torn(_))), "{refused:?}");
    let refused = host.try_build("big-orders", true);
    assert!(matches!(refused, Err(RunnerError::Torn(_))), "{refused:?}");
    host.build("big-orders", false);
    host.start("big-orders").await;
    assert_eq!(store.seen(), (CLEARED.to_vec(), 0));
    host.push("2").await.expect("a push");
    quiet().await;
    assert_eq!(counts(&host), expected(&["2"]));
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn c6_f2_the_commands_during_a_commit_are_done_after_it_in_their_order() {
    let (mut host, store) = counted(10, Start::Empty).await;
    store.commit.set();
    host.push("1").await.expect("a push");
    store.commit.entered().await;
    let model = id("big-orders");
    let runner = &host.runner;
    assert!(runner.command(&model, Command::Start).is_err(), "it is on");
    runner.command(&model, Command::Stop).expect("a stop");
    assert!(runner.command(&model, Command::Stop).is_err());
    runner.command(&model, Command::Start).expect("a start");
    runner.command(&model, Command::Stop).expect("a stop");
    store.commit.release();
    quiet().await;
    let flow = host.flow_of("big-orders");
    assert_eq!((flow.switched_on, flow.doing), (false, Doing::Stopped));
    assert_eq!(counts(&host), expected(&["1"]));
    host.no_event().await;
}

/// S3: a sender does not wait for a commit. The reader that loses its place in the
/// middle of one begins again, and what was committed goes with its other data.
#[tokio::test(start_paused = true)]
async fn c6_s3_b6_a_place_that_is_lost_during_the_commit_empties_the_index() {
    let (mut host, store) = counted(1, Start::Empty).await;
    store.commit.set();
    host.push("1").await.expect("a push");
    store.commit.entered().await;
    host.push("2").await.expect("a push");
    let failure = host.failure("big-orders").await;
    assert!(matches!(failure, Failure::LostItsPlace(_)));
    let stop = host.runner.stops(&id("big-orders"), StopMode::Abort);
    stop.expect("a stop");
    host.no_event().await;
    store.seen();
    store.commit.release();
    host.stops_now("big-orders", StopMode::Abort).await;
    assert_eq!(store.seen(), (vec![], 1));
    assert!(counts(&host).is_empty());
    host.start("big-orders").await;
    assert_eq!(store.seen(), (CLEARED.to_vec(), 0));
    host.push("3").await.expect("a push");
    quiet().await;
    assert_eq!(counts(&host), expected(&["3"]));
}

/// A drain goes on beside the commit, and the lost place ends it at once. The object
/// still waits for the store.
#[tokio::test(start_paused = true)]
async fn g4_c6_the_object_does_not_come_back_before_the_commit_has_ended() {
    let (mut host, store) = counted(1, Start::Empty).await;
    store.commit.set();
    host.push("1").await.expect("a push");
    store.commit.entered().await;
    let stop = host.runner.stops(&id("big-orders"), StopMode::Drain);
    stop.expect("a stop");
    host.push("2").await.expect("a push");
    let failure = host.failure("big-orders").await;
    assert!(matches!(failure, Failure::LostItsPlace(_)), "{failure}");
    host.nothing_came("big-orders").await;
    store.commit.release();
    host.stops_now("big-orders", StopMode::Drain).await;
}

/// Nothing is put off here, and the end of the commit alone wakes what waits for it.
#[tokio::test(start_paused = true)]
async fn g4_c6_a_drain_that_is_asked_for_in_a_commit_is_over_with_the_commit() {
    let (mut host, store) = counted(10, Start::Empty).await;
    store.commit.set();
    host.push("1").await.expect("a push");
    store.commit.entered().await;
    let stop = host.runner.stops(&id("big-orders"), StopMode::Drain);
    stop.expect("a stop");
    host.nothing_came("big-orders").await;
    let before = host.runner.graph_time();
    store.commit.release();
    host.stops_now("big-orders", StopMode::Drain).await;
    assert_eq!(host.runner.graph_time(), before);
    assert_eq!(counts(&host), expected(&["1"]));
}

#[tokio::test(start_paused = true)]
async fn g4_c6_the_object_does_not_come_back_before_a_begin_that_was_cut_is_rolled_back() {
    let (mut host, store) = counted(10, Start::Empty).await;
    store.seen();
    store.begin.set();
    host.push("1").await.expect("a push");
    store.begin.entered().await;
    let stop = host.runner.stops(&id("big-orders"), StopMode::Abort);
    stop.expect("a stop");
    // The store has not answered, and the object waits for it as at a commit.
    host.nothing_came("big-orders").await;
    let waits = host.flow_of("big-orders").waits_for_store;
    assert_eq!(waits, Some(StoreCall::Begin));
    assert_eq!(store.seen(), (vec!["begin"], 0));
    store.begin.release();
    host.stops_now("big-orders", StopMode::Abort).await;
    assert_eq!(store.seen(), (vec!["rollback"], 0));
    host.start("big-orders").await;
    let calls = vec!["begin", "add", "commit"];
    assert_eq!(store.seen(), (calls, 1));
    assert_eq!(counts(&host), expected(&["1"]));
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn b2_b6_a_component_that_begins_again_has_an_empty_index_before_its_load() {
    let (mut host, store) = counted(10, Start::FromInputs).await;
    let mut calls = [CLEARED.to_vec(), vec!["begin", "add", "add", "commit"]].concat();
    assert_eq!(store.seen(), (calls.clone(), 2));
    host.push("1").await.expect("a push");
    quiet().await;
    assert_eq!(store.seen(), (DONE.to_vec(), 3));
    // An object that keeps the data keeps the index.
    host.stop("big-orders").await;
    host.build("big-orders", true);
    host.start("big-orders").await;
    assert_eq!(store.seen(), (vec![], 3));
    host.stop("big-orders").await;
    host.build("big-orders", false);
    host.start("big-orders").await;
    calls[6..].copy_from_slice(&["begin", "add", "add", "commit"]);
    // It may be emptied more than once before the load, and never after.
    let (seen, count) = store.seen();
    assert_eq!(count, 2);
    assert!(seen.ends_with(&calls), "{seen:?}");
    // B7: its sender begins again.
    host.stop("orders").await;
    host.build("orders", false);
    host.start("orders").await;
    let (seen, count) = store.seen();
    assert_eq!(count, 2);
    assert!(seen.ends_with(&calls), "{seen:?}");
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn b6_an_index_that_cannot_be_emptied_fails_the_component_until_it_can() {
    let (mut host, store) = counted(10, Start::Empty).await;
    host.push("1").await.expect("a push");
    quiet().await;
    store.seen();
    host.stop("big-orders").await;
    host.build("big-orders", false);
    store.fails_clear.store(true, SeqCst);
    host.start("big-orders").await;
    assert!(matches!(
        host.failure("big-orders").await,
        Failure::Index(_)
    ));
    let calls = vec!["begin", "clear elements", "rollback"];
    assert_eq!(store.seen(), (calls, 1));
    host.push("2").await.expect("a push");
    host.fail("big-orders").await;
    store.fails_clear.store(false, SeqCst);
    host.start("big-orders").await;
    let calls = [&CLEARED[..], &DONE[..]].concat();
    assert_eq!(store.seen(), (calls, 1));
    let last = counts(&host).pop();
    assert_eq!(last, Some(("2".to_owned(), 1)));
}

/// The controller and the user ask at every moment of a step and of its commit.
/// Returns how many steps were cut. The first one always is.
async fn interrupted_everywhere() -> usize {
    const ORDERS: usize = 200;
    let (mut host, store) = counted(1000, Start::Empty).await;
    store.is_slow.store(true, SeqCst);
    let model = id("big-orders");
    let ids: Vec<String> = (1..=ORDERS).map(|n| n.to_string()).collect();
    store.begin.set();
    host.push(&ids[0]).await.expect("a push");
    store.begin.entered().await;
    host.runner
        .stops(&model, StopMode::Abort)
        .expect("a stop in the middle of a step");
    store.begin.release();
    host.stops_now("big-orders", StopMode::Abort).await;
    host.start_now("big-orders").await;
    for (n, order) in ids.iter().enumerate().skip(1) {
        host.push(order).await.expect("a push");
        // Another number of turns each time, so each `await` is met.
        for _ in 0..n % 11 {
            tokio::task::yield_now().await;
        }
        match n % 4 {
            0 => {
                host.command("big-orders", Command::Stop);
                tokio::task::yield_now().await;
                host.command("big-orders", Command::Start);
            }
            1 => host.fail("big-orders").await,
            2 => {
                host.runner.pauses(&model).expect("a pause");
                host.gets_back("big-orders").await;
                host.build("big-orders", true);
            }
            _ => host.stop("big-orders").await,
        }
        if n % 4 != 0 {
            host.start_now("big-orders").await;
        }
    }
    let email = host.script("email");
    email.wait_records(ORDERS).await.expect("every order");
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    assert_eq!(counts(&host), expected(&ids));
    host.stop("big-orders").await;
    let (calls, count) = store.seen();
    assert_eq!(count, ORDERS as isize, "the index and the state agree");
    let rolled_back = calls.iter().filter(|call| **call == "rollback").count();
    host.no_event().await;
    rolled_back
}

#[tokio::test(start_paused = true)]
async fn c6_the_index_and_the_state_agree_whenever_a_step_is_cut() {
    assert!(interrupted_everywhere().await > 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn c6_the_index_and_the_state_agree_on_several_threads() {
    assert!(interrupted_everywhere().await > 0);
}

#[tokio::test(start_paused = true)]
async fn c7_a_component_without_an_index_store_is_told_so() {
    let host = Host::line().await;
    let side = host.runner.graph_side(&id("big-orders")).expect("a side");
    let error = side.index().err().expect("no index store");
    let why = "the component has no index store: ask for one with `ports.needs(Need::IndexStore)`";
    assert_eq!(error.to_string(), why);
}

/// The plan has a store for each of the three, and only the one that needs it or uses
/// it gets it. The store of the first one is not touched.
#[tokio::test(start_paused = true)]
async fn c7_a_component_gets_an_index_store_only_when_its_ports_ask_for_one() {
    let mut host = Host::new();
    host.source("orders", 10).await;
    for (name, settings, asks) in [
        ("email", json!({}), false),
        ("audit", json!({"needs": ["indexStore"]}), true),
        ("log", json!({"accepts": ["indexStore"]}), true),
    ] {
        let store = Arc::new(Store::default());
        host.add_with::<ScriptedReaction>(name, 1, settings, |plan| {
            plan.start = Start::Empty;
            plan.index = Some(index_store(&store));
        });
        host.connect(name, "orders");
        host.begins(name).await;
        host.push(name).await.expect("a push");
        quiet().await;
        let side = host.runner.graph_side(&id(name)).expect("a side");
        assert_eq!(side.index().is_ok(), asks, "{name}");
        assert_eq!(!store.seen().0.is_empty(), asks, "{name}");
        assert_eq!(host.received(name), [name]);
    }
}

/// The same for the index of an object that is built before the runner has its plan.
#[test]
fn c7_uf3_a_later_index_is_for_a_component_that_asks_for_one() {
    let both = [Need::IndexStore, Need::Archive];
    for (needs, has_store, has_archive) in [
        (&both[..0], true, None),
        (&both, false, None),
        (&both[..1], true, Some(false)),
        (&both, true, Some(true)),
    ] {
        let mut ports = Ports::default();
        needs.iter().for_each(|need| ports.needs(*need));
        let index = LaterIndex::new(&ports, has_store).handle().ok();
        let found = index.map(|index| index.archive.is_some());
        assert_eq!(found, has_archive, "{needs:?}");
    }
}

/// The object has the indexes that its `Build` gave it.
#[tokio::test(start_paused = true)]
async fn c7_another_plan_brings_another_index_store_only_before_the_object_is_built() {
    let [first, second] = [0, 1].map(|_| Arc::new(Store::default()));
    let mut host = Host::new();
    host.source("orders", 10).await;
    let with = |store: &Arc<Store>| {
        let index = Some(index_store(store));
        move |plan: &mut drasi_graph_runner::ComponentPlan| {
            (plan.start, plan.index) = (Start::Empty, index);
        }
    };
    host.add_with::<Counted>("big-orders", 10, json!({}), with(&first));
    host.connect("big-orders", "orders");
    let plan = |store| Host::plan::<Counted>("big-orders", 10, &json!({}), with(store));
    host.runner.replan(plan(&second)).expect("a new plan");
    host.build("big-orders", false);
    let refused = host.runner.replan(plan(&first));
    assert!(matches!(refused, Err(RunnerError::HasAnObject(_))));
    // The same store is no change, and what it must do first stays.
    host.runner.replan(plan(&second)).expect("the same plan");
    host.start("big-orders").await;
    host.push("1").await.expect("a push");
    quiet().await;
    assert!(first.calls.lock_recover().is_empty());
    assert_eq!(*second.calls.lock_recover(), [&CLEARED[..], &DONE].concat());
}

/// C7: another component has the place of the one that the side was made for.
#[tokio::test(start_paused = true)]
async fn c7_g5_a_side_of_a_component_that_was_removed_has_no_index() {
    let mut host = Host::line().await;
    host.stop("email").await;
    host.leaves("email").await;
    host.runner.remove(&id("email")).expect("removed");
    host.runner
        .add(drasi_graph_runner::ComponentPlan::new(
            id("log"),
            "log",
            Role::Reaction,
            Ports::default(),
        ))
        .expect("a component");
    let old = host.runner.graph_side(&id("log")).expect("a side");
    host.runner.remove(&id("log")).expect("removed");
    let store = Arc::new(Store::default());
    let mut ports = Ports::default();
    ports.output("out");
    ports.needs(Need::IndexStore);
    let mut plan =
        drasi_graph_runner::ComponentPlan::new(id("audit"), "audit", Role::ContinuousModel, ports);
    plan.index = Some(index_store(&store));
    host.runner.add(plan).expect("a component");
    let new = host.runner.graph_side(&id("audit")).expect("a side");
    assert!(new.index().is_ok());
    let error = old.index().err().expect("not its index");
    assert!(error.to_string().contains("has ended"), "{error}");
    assert_eq!((old.size("out"), new.size("out")), (0, 1000));
    assert!(old.resize("out", 1).await.is_err());
}

/// K4: what a component cannot work without is there before it is in the graph.
#[tokio::test(start_paused = true)]
async fn k4_c7_a_plan_without_what_the_ports_need_is_refused_when_it_is_added() {
    let host = Host::new();
    let store = Arc::new(Store::default());
    let whole = index_store(&store);
    let mut without_archive = whole.clone();
    without_archive.handle.archive = None;
    let plan = |needs: &[Need], index: Option<&IndexStore>| {
        let mut ports = Ports::default();
        needs.iter().for_each(|need| ports.needs(*need));
        let mut plan = drasi_graph_runner::ComponentPlan::new(
            id("audit"),
            "audit",
            Role::ContinuousModel,
            ports,
        );
        plan.index = index.cloned();
        plan
    };
    let both = [Need::IndexStore, Need::Archive];
    for (needs, index, what) in [
        (&both[..1], None, "an index store"),
        (&both, None, "an index store"),
        (
            &both,
            Some(&without_archive),
            "an index store with an archive",
        ),
    ] {
        let refused = host.runner.add(plan(needs, index)).expect_err("refused");
        let text = format!("`audit` needs {what}, and its plan has none");
        assert_eq!(refused.to_string(), text);
        assert!(matches!(refused, RunnerError::Lacks { .. }));
    }
    // C7: an archive only grows, so a component that does not ask for it has none.
    for (needs, index, has_archive) in [
        (&both[..1], &without_archive, false),
        (&both[..1], &whole, false),
        (&both, &whole, true),
    ] {
        host.runner.add(plan(needs, Some(index))).expect("added");
        let side = host.runner.graph_side(&id("audit")).expect("a side");
        let handle = side.index().expect("an index store");
        assert_eq!(handle.archive.is_some(), has_archive);
        host.runner.remove(&id("audit")).expect("removed");
    }
}

/// A reader gives up its load while the question waits for the sender. The snapshot
/// that goes with the question is code of the host.
#[tokio::test(start_paused = true)]
async fn a8_the_state_of_a_load_that_was_given_up_is_dropped_without_the_lock() {
    let state = Arc::new(Fragile::default());
    let (mut host, store) = counted_in(10, Start::Empty, state.clone()).await;
    host.stop("big-orders").await;
    host.build("big-orders", false);
    store.begin.set();
    host.start("big-orders").await;
    state.gives_a_bad_snapshot.store(true, SeqCst);
    host.starts::<ScriptedReaction>("log", "big-orders", Start::FromInputs)
        .await;
    host.fail("log").await;
    host.start("log").await;
    assert_eq!(host.flow_of("log").doing, Doing::Loads);
    store.begin.release();
    // It answers `log` now, and its `present_state` is the one that panics.
    let failure = host.failure("big-orders").await;
    assert!(matches!(&failure, Failure::Panicked(text) if text == "a panic beside the step"));
    host.no_event().await;
}

/// Whether the call has ended, without giving it any time.
async fn has_ended(call: impl Future<Output = ()>) -> bool {
    timeout(Duration::from_millis(1), call).await.is_ok()
}

/// A shutdown in the middle of a commit: when `close` returns, both stores have the
/// step, and nothing is written any more.
#[tokio::test(start_paused = true)]
async fn c6_the_end_of_the_runner_waits_for_the_commit_and_nothing_is_written_after_it() {
    let state = Arc::new(Fragile::default());
    let (mut host, store) = counted_in(10, Start::Empty, state.clone()).await;
    store.seen();
    store.commit.set();
    host.pushes(["1", "2"]).await;
    store.commit.entered().await;
    assert!(!has_ended(host.runner.close()).await);
    // The runner takes no call from here on.
    let stop = host.runner.stops(&id("orders"), StopMode::Abort);
    assert!(matches!(stop, Err(RunnerError::Closed)), "{stop:?}");
    assert!(matches!(host.push("3").await, Err(PushError::NotRunning)));
    store.commit.release();
    host.runner.close().await;
    assert_eq!(store.seen(), (DONE.to_vec(), 1));
    let count = state.snapshot().read("", "count").await;
    assert_eq!(count.expect("a read").as_deref(), Some(&[1][..]));
    quiet().await;
    assert_eq!(store.seen(), (vec![], 1));
    // It can be asked again, and no object comes back.
    host.runner.close().await;
    host.no_event().await;
}

/// The same for a session that begins: it is rolled back before `close` returns.
#[tokio::test(start_paused = true)]
async fn c6_the_end_of_the_runner_waits_for_a_begin() {
    let (host, store) = counted(10, Start::Empty).await;
    store.seen();
    store.begin.set();
    host.push("1").await.expect("a push");
    store.begin.entered().await;
    assert!(!has_ended(host.runner.close()).await);
    store.begin.release();
    host.runner.close().await;
    assert_eq!(store.seen(), (vec!["begin", "rollback"], 0));
}

/// The shutdown of the page: a drain down the line, `rests`, and `close`. Both
/// stores have every step.
#[tokio::test(start_paused = true)]
async fn c6_g4_a_shutdown_after_a_drain_keeps_the_data() {
    let state = Arc::new(Fragile::default());
    let (mut host, store) = counted_in(10, Start::Empty, state.clone()).await;
    host.pushes(["1", "2", "3"]).await;
    for name in ["orders", "big-orders", "email"] {
        host.stop(name).await;
        assert_eq!(host.ended_by(name), EndedBy::Stop(StopMode::Drain));
    }
    assert_eq!(counts(&host), expected(&["1", "2", "3"]));
    host.runner.close().await;
    store.seen();
    let count = state.snapshot().read("", "count").await;
    assert_eq!(count.expect("a read").as_deref(), Some(&[3][..]));
    assert_eq!(store.seen(), (vec![], 3));
}
