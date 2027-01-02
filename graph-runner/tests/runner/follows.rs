// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Who follows the work of a component: each push, step and load has one begin and one end, its
//! code runs in the scope of that work, and a trace leads from a push to each reaction.

use std::{
    collections::BTreeSet,
    sync::{
        atomic::{AtomicBool, Ordering::SeqCst},
        Arc, Mutex, OnceLock, Weak,
    },
    task::Poll,
    time::Duration,
};

use async_trait::async_trait;
use drasi_contracts::{contract::prelude::*, sync::MutexExt};
use drasi_core_types::interface::{IndexError, SessionControl};
use drasi_graph_runner::{
    Begins, Command, ComponentPlan, ComponentWatcher, Ended, Failure, Follower, IndexStore, Moment,
    Options, Refusal, Runner, Start, Trace, Watched, Watcher,
};
use drasi_scripted_components::{Hook, ScriptedModel, ScriptedReaction, ScriptedSource};
use futures_util::{future::BoxFuture, FutureExt};
use serde_json::json;
use tokio::{task::yield_now, time::sleep};

use crate::{
    exchange::{no_change, pauses},
    fit::{typed, wrong},
    host::{id, order, orders, quiet, Host, BEGIN},
    index::{index_store, Counted, Store},
    logged::Logged,
};

const NAMES: [&str; 8] = [
    "orders",
    "big-orders",
    "email",
    "audit",
    "left",
    "right",
    "joined",
    "log",
];

tokio::task_local! {
    /// The number of the work that this code runs in.
    static WORK: usize;
}

/// Which code looked, and the number of the work that it found.
static LOOKS: Mutex<Vec<(&str, Option<usize>)>> = Mutex::new(Vec::new());

/// Under nextest each test has a process of its own; this keeps them apart elsewhere.
static ONE_TEST: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn look(code: &'static str) {
    let work = WORK.try_with(|number| *number).ok();
    LOOKS.lock_recover().push((code, work));
}

/// One piece of work that was followed.
struct One {
    what: String,
    /// The number of the work that the record came from, as the trace says it.
    from: Option<usize>,
    ends: Vec<Ended>,
}

/// Follows the work of a graph. Each piece gets the next number, and its records carry that.
#[derive(Clone, Default)]
struct Numbers {
    works: Arc<Mutex<Vec<One>>>,
    /// The ends, in their order.
    ends: Arc<Mutex<Vec<String>>>,
    /// Nobody follows the work of these.
    alone: BTreeSet<&'static str>,
    samples_nothing: bool,
}

/// Follows the work of one component.
struct OfIt {
    all: Numbers,
    name: &'static str,
    ins: Vec<Arc<str>>,
    outs: Vec<Arc<str>>,
    notices: Vec<Arc<str>>,
}

struct Numbered {
    all: Numbers,
    number: usize,
}

impl Numbers {
    fn begins(&self, what: String, from: Option<usize>) -> Option<Box<dyn Follower>> {
        let mut works = self.works.lock_recover();
        let ends = Vec::new();
        works.push(One { what, from, ends });
        let number = works.len();
        let all = self.clone();
        Some(Box::new(Numbered { all, number }))
    }

    fn what(&self, number: usize) -> String {
        self.works.lock_recover()[number - 1].what.clone()
    }

    /// Each piece of work, with the one that its record came from, in the order of this text:
    /// two readers can work in any order.
    fn tree(&self) -> Vec<String> {
        let works = self.works.lock_recover();
        let one = |one: &One| match one.from {
            Some(from) => format!("{} < {}", one.what, works[from - 1].what),
            None => one.what.clone(),
        };
        let mut tree: Vec<_> = works.iter().map(one).collect();
        tree.sort();
        tree
    }

    /// The ends since the last time, in their order.
    fn ends(&self) -> Vec<String> {
        std::mem::take(&mut self.ends.lock_recover())
    }

    /// Each piece of work has ended once.
    fn all_ended_once(&self) {
        for one in self.works.lock_recover().iter() {
            assert_eq!(one.ends.len(), 1, "{}", one.what);
        }
    }

    /// Where the code looked since the last time.
    fn looks(&self) -> Vec<String> {
        let looks = std::mem::take(&mut *LOOKS.lock_recover()).into_iter();
        let looks = looks.map(|(code, work)| match work {
            Some(number) => format!("{code} in {}", self.what(number)),
            None => format!("{code} alone"),
        });
        looks.collect()
    }
}

impl Watcher for Numbers {
    fn watches(&self, of: &Watched<'_>) -> Option<Arc<dyn ComponentWatcher>> {
        let mut names = NAMES.into_iter();
        let name = names.find(|name| id(name) == *of.component)?;
        Some(Arc::new(OfIt {
            all: self.clone(),
            name,
            ins: of.in_ports.to_vec(),
            outs: of.out_ports.to_vec(),
            notices: of.notice_ports.to_vec(),
        }))
    }
}

impl ComponentWatcher for OfIt {
    fn sees(&self, _: Moment<'_>) {}

    fn wants_to_follow(&self) -> bool {
        true
    }

    fn follows(&self, work: Begins<'_>) -> Option<Box<dyn Follower>> {
        let (all, name) = (&self.all, self.name);
        if all.alone.contains(name) {
            return None;
        }
        match work {
            Begins::Push { port, changes } => {
                let port = port.map_or("no one port", |port| &self.outs[port]);
                all.begins(format!("{name} push {changes} at {port}"), None)
            }
            Begins::Step {
                port,
                notice,
                late,
                changes,
                trace,
            } => {
                let port = match notice {
                    true => format!("{} notice", self.notices[port]),
                    false => self.ins[port].to_string(),
                };
                let late = if late { " late" } else { "" };
                let from = match trace {
                    Trace::Of(from) => Some(*from.downcast_ref().expect("a number")),
                    Trace::None => None,
                    Trace::NotSampled => return all.begins("not to be asked".to_owned(), None),
                };
                all.begins(format!("{name} step {changes} at {port}{late}"), from)
            }
            Begins::Load => all.begins(format!("{name} load"), None),
        }
    }
}

impl Follower for Numbered {
    fn scope<'a>(&self, work: BoxFuture<'a, ()>) -> BoxFuture<'a, ()> {
        WORK.scope(self.number, work).boxed()
    }

    fn trace(&self) -> Trace {
        match self.all.samples_nothing {
            true => Trace::NotSampled,
            false => Trace::Of(Arc::new(self.number)),
        }
    }

    fn commits(&self) -> Option<Box<dyn Follower>> {
        let what = format!("commit of {}", self.all.what(self.number));
        self.all.begins(what, None)
    }

    fn ends(self: Box<Self>, how: Ended) {
        let mut works = self.all.works.lock_recover();
        let one = &mut works[self.number - 1];
        one.ends.push(how);
        let refused = how.refused.map(|why| format!(" {why:?}"));
        let end = format!(
            "{}: {:?}{}, {} with {}",
            one.what,
            how.outcome,
            refused.unwrap_or_default(),
            how.records,
            how.changes
        );
        self.all.ends.lock_recover().push(end);
    }
}

fn followed_by(watcher: Arc<dyn Watcher>) -> Host {
    Host::with(Options {
        graph_time: Some(BEGIN),
        watcher: Some(watcher),
        ..Options::default()
    })
}

fn followed() -> (Host, Numbers) {
    let numbers = Numbers::default();
    (followed_by(Arc::new(numbers.clone())), numbers)
}

/// `orders`, which feeds `big-orders` and `audit`. `big-orders` feeds `email`.
async fn shop(host: &mut Host) {
    host.source("orders", 100).await;
    host.model("big-orders", "orders", 100).await;
    host.reaction("email", "big-orders").await;
    host.reaction("audit", "orders").await;
}

#[tokio::test(start_paused = true)]
async fn c6_one_trace_goes_from_a_push_to_each_reader() {
    let (mut host, numbers) = followed();
    shop(&mut host).await;
    let pushed = host.script("orders").push("out", orders(["7", "8"])).await;
    pushed.expect("a push");
    quiet().await;
    let (push, step) = ("orders push 2 at out", "big-orders step 2 at in");
    let tree = [
        format!("audit step 2 at in < {push}"),
        format!("{step} < {push}"),
        format!("email step 2 at in < {step}"),
        push.to_owned(),
    ];
    assert_eq!(numbers.tree(), tree);
    let mut ends = numbers.ends();
    assert_eq!(ends.remove(0), "orders push 2 at out: Done, 1 with 2");
    ends.sort();
    let expected = [
        "audit step 2 at in: Done, 0 with 0",
        "big-orders step 2 at in: Done, 1 with 2",
        "email step 2 at in: Done, 0 with 0",
    ];
    assert_eq!(ends, expected);
    numbers.all_ended_once();

    // A step that nobody follows hands on what its record carries.
    let alone = Numbers {
        alone: BTreeSet::from(["big-orders", "audit"]),
        ..Numbers::default()
    };
    let mut host = followed_by(Arc::new(alone.clone()));
    shop(&mut host).await;
    host.push("7").await.expect("a push");
    quiet().await;
    let push = "orders push 1 at out";
    let tree = [format!("email step 1 at in < {push}"), push.to_owned()];
    assert_eq!(alone.tree(), tree);
}

/// `joined` sends the order of `left` when the one of `right` comes.
#[tokio::test(start_paused = true)]
async fn c6_a_join_has_the_trace_of_the_record_that_caused_the_step() {
    let (mut host, numbers) = followed();
    for sender in ["left", "right"] {
        host.source(sender, 10).await;
    }
    let empty = |plan: &mut ComponentPlan| plan.start = Start::Empty;
    host.add_with::<ScriptedModel>("joined", 10, json!({ "inputs": ["l", "r"] }), empty);
    host.connect_to("joined", "l", "left");
    host.connect_to("joined", "r", "right");
    host.begins("joined").await;
    host.reaction("email", "joined").await;
    let both = |record: &Record| match record.port() {
        "r" => orders(["l1", "r1"]),
        _ => Changes::default(),
    };
    host.script("joined").sends("out", both);
    host.push_at("left", "l1", 1).await;
    host.push_at("right", "r1", 2).await;
    quiet().await;
    let expected = [
        "email step 2 at in < joined step 1 at r",
        "joined step 1 at l < left push 1 at out",
        "joined step 1 at r < right push 1 at out",
        "left push 1 at out",
        "right push 1 at out",
    ];
    assert_eq!(numbers.tree(), expected);
    // `joined` has processed a later one already.
    host.push_at("left", "l2", 1).await;
    quiet().await;
    let late = "joined step 1 at l late < left push 1 at out".to_owned();
    assert!(numbers.tree().contains(&late));
}

/// The notice was asked for by a record of `orders`, and has no trace of it.
#[tokio::test(start_paused = true)]
async fn c10_a_notice_and_a_load_begin_without_a_trace() {
    let (mut host, numbers) = followed();
    host.source("orders", 100).await;
    host.script("orders").present_state(orders(["a", "b"]));
    host.add_with::<ScriptedModel>("big-orders", 100, json!({ "notices": ["due"] }), |plan| {
        plan.start = Start::FromInputs;
    });
    host.connect("big-orders", "orders");
    host.begins("big-orders").await;
    assert_eq!(numbers.tree(), ["big-orders load"]);
    // A load sends nothing, and says how much it has loaded.
    assert_eq!(numbers.ends(), ["big-orders load: Done, 0 with 2"]);

    host.reaction("email", "big-orders").await;
    let model = host.script("big-orders");
    model.push_when(Record::is_notice);
    model.notify("due", "look", Duration::from_secs(60));
    host.push("7").await.expect("a push");
    sleep(Duration::from_secs(61)).await;
    let (push, notice) = ("orders push 1 at out", "big-orders step 1 at due notice");
    let tree = [
        "big-orders load".to_owned(),
        notice.to_owned(),
        format!("big-orders step 1 at in < {push}"),
        format!("email step 1 at in < {notice}"),
        push.to_owned(),
    ];
    assert_eq!(numbers.tree(), tree);
    numbers.all_ended_once();
}

/// A8: `email` is stopped while it loads.
#[tokio::test(start_paused = true)]
async fn a8_a_load_that_is_given_up_ends_once() {
    let (mut host, numbers) = followed();
    host.source("orders", 100).await;
    host.script("orders").present_state(orders(["a"]));
    let step = host.script("email").hold_step();
    host.starts::<ScriptedReaction>("email", "orders", Start::FromInputs)
        .await;
    step.entered().await.expect("a step");
    assert!(numbers.ends().is_empty());
    host.fail("email").await;
    assert_eq!(numbers.ends(), ["email load: Undone, 0 with 0"]);

    host.script("email")
        .fail_next(Hook::Step, Error::permanent("no mail server"));
    host.start("email").await;
    host.failure("email").await;
    assert_eq!(numbers.ends(), ["email load: Failed, 0 with 0"]);
    numbers.all_ended_once();
}

// ---- The scope

/// Looks where it is, before and after a wait, and in the drop of what its step has. The order
/// `waits` never ends.
struct Looks;

#[derive(Settings)]
struct NoSettings {}

struct Dropped;

impl Drop for Dropped {
    fn drop(&mut self) {
        look("drop");
    }
}

#[component("example/looks")]
impl Reaction for Looks {
    type Settings = NoSettings;

    fn build(_: NoSettings, _: &Build) -> Result<Self> {
        Ok(Self)
    }

    fn ports(_: &NoSettings, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        Ok(())
    }

    async fn run(&self) -> Result<()> {
        look("run");
        std::future::pending().await
    }

    async fn step(&self, record: Record, _: &mut Step<'_>) -> Result<()> {
        let _dropped = Dropped;
        look("step");
        yield_now().await;
        look("step goes on");
        if record.changes()[0].id() == "waits" {
            std::future::pending::<()>().await;
        }
        Ok(())
    }
}

/// The next commit of [`LooksAtCommits`] fails.
static FAILS: AtomicBool = AtomicBool::new(false);

/// Each commit looks where it is, before and after a wait: so it goes on in a task of its own.
struct LooksAtCommits(Arc<Store>);

#[async_trait]
impl SessionControl for LooksAtCommits {
    async fn begin(&self) -> std::result::Result<(), IndexError> {
        self.0.begin().await
    }

    async fn commit(&self) -> std::result::Result<(), IndexError> {
        look("commit");
        yield_now().await;
        look("commit goes on");
        if FAILS.swap(false, SeqCst) {
            return Err(IndexError::CorruptedData);
        }
        SessionControl::commit(&*self.0).await
    }

    fn rollback(&self) -> std::result::Result<(), IndexError> {
        self.0.rollback()
    }
}

/// `orders` with a buffer of one record, which feeds `big-orders`, which has this index store and
/// feeds `email`.
async fn counted(host: &mut Host, store: &Arc<Store>) {
    host.source("orders", 1).await;
    host.add_with::<Counted>("big-orders", 100, json!({}), |plan| {
        plan.start = Start::Empty;
        plan.index = Some(IndexStore {
            session: Arc::new(LooksAtCommits(store.clone())),
            ..index_store(store)
        });
    });
    host.connect("big-orders", "orders");
    host.begins("big-orders").await;
    host.reaction("email", "big-orders").await;
}

#[tokio::test(start_paused = true)]
async fn c6_the_code_of_a_step_runs_in_its_scope() {
    let _one_test = ONE_TEST.lock().await;
    let (mut host, numbers) = followed();
    host.source("orders", 100).await;
    host.script("orders").present_state(orders(["old"]));
    host.starts::<Looks>("email", "orders", Start::FromInputs)
        .await;
    let looks = |work: &str| {
        let code = ["step", "step goes on", "drop"];
        code.map(|code| format!("{code} in {work}")).to_vec()
    };
    let mut of_the_load = numbers.looks();
    of_the_load.retain(|look| look != "run alone");
    assert_eq!(of_the_load, looks("email load"));
    host.push("1").await.expect("a push");
    quiet().await;
    assert_eq!(numbers.looks(), looks("email step 1 at in"));

    // The step is dropped at its wait, in the scope too.
    numbers.ends();
    let pushed = host
        .script("orders")
        .push("out", orders(["waits", "2"]))
        .await;
    pushed.expect("a push");
    quiet().await;
    host.fail("email").await;
    assert_eq!(numbers.looks(), looks("email step 2 at in"));
    let ends = numbers.ends();
    assert_eq!(ends[1..], ["email step 2 at in: Undone, 0 with 0"]);
}

#[tokio::test(start_paused = true)]
async fn a11_a_step_that_is_dropped_ends_once() {
    let (mut host, numbers) = followed();
    host.source("orders", 100).await;
    host.reaction("email", "orders").await;
    let step = host.script("email").hold_step();
    host.push("1").await.expect("a push");
    step.entered().await.expect("a step");
    numbers.ends();
    host.fail("email").await;
    assert_eq!(numbers.ends(), ["email step 1 at in: Undone, 0 with 0"]);

    // The same record again, and another way out of the step each time.
    host.script("email").panic_next(Hook::Step);
    host.start("email").await;
    let failure = host.failure("email").await;
    assert!(matches!(failure, Failure::Panicked(_)), "{failure}");
    assert_eq!(numbers.ends(), ["email step 1 at in: Failed, 0 with 0"]);
    host.fail("email").await;
    host.build("email", true);
    host.start("email").await;
    assert_eq!(numbers.ends(), ["email step 1 at in: Done, 0 with 0"]);
    numbers.all_ended_once();
    // The three steps are of one push.
    let step = "email step 1 at in < orders push 1 at out";
    assert_eq!(numbers.tree(), [step, step, step, "orders push 1 at out"]);
}

/// The store holds the commit. Then the component is stopped, or it fails beside the step: the
/// present state of [`Counted`] panics, and the commit goes on without the step.
#[tokio::test(start_paused = true)]
async fn c6_a_commit_that_outlives_its_step_ends_in_it() {
    let _one_test = ONE_TEST.lock().await;
    for fails in [false, true] {
        let store = Arc::new(Store::default());
        let (mut host, numbers) = followed();
        counted(&mut host, &store).await;
        store.commit.set();
        host.push("1").await.expect("a push");
        store.commit.entered().await;
        numbers.ends();
        LOOKS.lock_recover().clear();
        if fails {
            host.starts::<ScriptedReaction>("log", "big-orders", Start::FromInputs)
                .await;
        } else {
            let stop = host.runner.stops(&id("big-orders"), StopMode::Abort);
            stop.expect("a stop");
        }
        quiet().await;
        assert!(numbers.ends().is_empty());
        store.commit.release();
        if fails {
            host.failure("big-orders").await;
        } else {
            host.stops_now("big-orders", StopMode::Abort).await;
        }
        quiet().await;
        let step = "big-orders step 1 at in";
        let expected = [
            format!("commit of {step}: Done, 0 with 0"),
            format!("{step}: Done, 1 with 1"),
        ];
        assert_eq!(numbers.ends()[..2], expected);
        // The next one has nothing in its way, and runs in the scope of the commit.
        if !fails {
            LOOKS.lock_recover().clear();
            host.start("big-orders").await;
            host.push("2").await.expect("a push");
            quiet().await;
            let code = ["commit", "commit goes on"];
            let looks = code.map(|code| format!("{code} in commit of {step}"));
            assert_eq!(numbers.looks(), looks);

            FAILS.store(true, SeqCst);
            numbers.ends();
            host.push("3").await.expect("a push");
            host.failure("big-orders").await;
            quiet().await;
            let expected = [
                "orders push 1 at out: Done, 1 with 1".to_owned(),
                format!("commit of {step}: Failed, 0 with 0"),
                format!("{step}: Failed, 0 with 0"),
            ];
            assert_eq!(numbers.ends(), expected);
            numbers.all_ended_once();
        }
    }
}

// ---- A push

#[tokio::test(start_paused = true)]
async fn c6_a_push_says_what_it_has_sent() {
    let (mut host, numbers) = followed();
    let two = json!({ "outputs": ["out", "other"] });
    host.add_with::<ScriptedSource>("orders", 10, two, |_| {});
    host.begins("orders").await;
    let out = host.script("orders").outputs().await.expect("`run`");
    let both = out.push("out", orders(["1", "2"]));
    both.and("other", orders(["3"])).await.expect("a push");
    let empty = Changes::default();
    out.push("out", empty).await.expect("no record");
    let expected = [
        "orders push 3 at no one port: Done, 2 with 3",
        "orders push 0 at out: Done, 0 with 0",
    ];
    assert_eq!(numbers.ends(), expected);
}

#[tokio::test(start_paused = true)]
async fn f3_a_refused_push_ends_with_its_reason() {
    let (mut host, numbers) = followed();
    host.add_with::<ScriptedSource>("orders", 10, json!({}), |plan| {
        let mut ports = Ports::default();
        typed(&mut ports);
        plan.ports = ports;
    });
    host.begins("orders").await;
    let source = host.script("orders");
    source.push("out", wrong("1")).await.expect_err("no number");
    let refused = |why: Refusal| [format!("orders push 1 at out: Failed {why:?}, 0 with 0")];
    assert_eq!(numbers.ends(), refused(Refusal::Schema));
    host.command("orders", Command::Stop);
    host.push("2").await.expect_err("the switch is off");
    assert_eq!(numbers.ends(), refused(Refusal::SwitchedOff));
    numbers.all_ended_once();
}

/// L3: the answer comes when the store has the push, and the end with it. The author of another
/// one does not wait for that.
#[tokio::test(start_paused = true)]
async fn l3_a_push_in_a_logged_graph_ends_with_its_answer() {
    let numbers = Numbers::default();
    let options = Options {
        watcher: Some(Arc::new(numbers.clone())),
        ..Options::default()
    };
    let graph = Logged::line_with(5, options).await;
    let held = graph.disk.hold_stored();
    let push = graph.push_beside("orders", "o1");
    held.entered().await.expect("asked");
    quiet().await;
    // The reader has it already.
    let step = "big-orders step 1 at in: Done, 1 with 1";
    assert_eq!(numbers.ends(), [step]);
    let dropped = graph.push_beside("orders", "o2");
    quiet().await;
    dropped.abort();
    quiet().await;
    let undone = "orders push 1 at out: Undone, 0 with 0";
    assert_eq!(numbers.ends(), [step, undone]);
    held.release();
    push.await.expect("no panic").expect("a push");
    graph.is_stored().await;
    let done = "orders push 1 at out: Done, 1 with 1".to_owned();
    assert!(numbers.ends().contains(&done));
    graph.disk.fail_write(1);
    let failed = graph.host.push("o3").await;
    failed.expect_err("the store fails");
    let failed = "orders push 1 at out: Failed Store, 0 with 0".to_owned();
    assert!(numbers.ends().contains(&failed));
    numbers.all_ended_once();
}

/// G6: the source gets another OUT port while the store does not have its push. Who pushed waits on.
#[tokio::test(start_paused = true)]
async fn l3_a_push_of_an_exchanged_source_ends_with_its_answer() {
    let numbers = Numbers::default();
    let options = Options {
        watcher: Some(Arc::new(numbers.clone())),
        ..Options::default()
    };
    // The line has room for both writes of the exchange too.
    let mut graph = Logged::line_with(5, options).await;
    let settings = json!({ "outputs": ["early", "out"] });
    let host = &graph.host;
    let prepared = host.prepares::<ScriptedSource>("orders", &settings, &[], no_change);
    let prepared = prepared.expect("prepared");
    let object = host.staged_for::<ScriptedSource>(&prepared, &settings);
    let held = graph.disk.hold_stored();
    let push = graph.push_beside("orders", "o1");
    held.entered().await.expect("asked");
    pauses(&mut graph.host, "orders").await;
    let object = object.expect("an object");
    let exchanged = graph.host.exchanges("orders", &prepared, object);
    exchanged.expect("exchanged");
    let of_the_push = |ends: Vec<String>| {
        let its = ends.into_iter().filter(|end| end.starts_with("orders"));
        its.collect::<Vec<_>>()
    };
    assert!(of_the_push(numbers.ends()).is_empty());
    held.release();
    push.await.expect("no panic").expect("the log has it");
    graph.is_stored().await;
    let done = ["orders push 1 at out: Done, 1 with 1"];
    assert_eq!(of_the_push(numbers.ends()), done);
    numbers.all_ended_once();
}

#[tokio::test(start_paused = true)]
async fn who_is_not_sampled_is_not_asked_again() {
    let numbers = Numbers {
        samples_nothing: true,
        ..Numbers::default()
    };
    let mut host = followed_by(Arc::new(numbers.clone()));
    shop(&mut host).await;
    host.push("7").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("email"), ["7"]);
    assert_eq!(numbers.tree(), ["orders push 1 at out"]);
    assert_eq!(numbers.ends(), ["orders push 1 at out: Done, 1 with 1"]);
}

/// The log has the order, and not its trace.
#[tokio::test(start_paused = true)]
async fn l4_a_record_from_the_log_has_no_trace() {
    let mut graph = Logged::line(1).await;
    let step = graph.host.script("big-orders").hold_step();
    graph.host.push("o1").await.expect("a push");
    step.entered().await.expect("a step");
    graph.ends().await;
    let numbers = Numbers::default();
    let options = Options {
        graph_time: Some(BEGIN),
        watcher: Some(Arc::new(numbers.clone())),
        ..Options::default()
    };
    let begun = graph.tries_next(1, options).await;
    begun.expect("the graph begins");
    graph.all_go_on(&["orders", "big-orders", "email"]).await;
    assert_eq!(graph.host.received("email"), ["o1"]);
    let step = "big-orders step 1 at in";
    let tree = [step.to_owned(), format!("email step 1 at in < {step}")];
    assert_eq!(numbers.tree(), tree);
}

/// Asks the runner at each call: that waits for ever when the call comes under the lock.
#[derive(Clone, Default)]
struct Asks {
    runner: Arc<OnceLock<Weak<Runner>>>,
    calls: Arc<Mutex<BTreeSet<&'static str>>>,
}

impl Asks {
    fn asks(&self, call: &'static str) {
        if let Some(runner) = self.runner.get().and_then(Weak::upgrade) {
            runner.flow_of(&id("orders")).expect("its flow");
            self.calls.lock_recover().insert(call);
        }
    }
}

impl Watcher for Asks {
    fn watches(&self, _: &Watched<'_>) -> Option<Arc<dyn ComponentWatcher>> {
        Some(Arc::new(self.clone()))
    }
}

impl ComponentWatcher for Asks {
    fn sees(&self, _: Moment<'_>) {}

    fn wants_to_follow(&self) -> bool {
        true
    }

    fn follows(&self, _: Begins<'_>) -> Option<Box<dyn Follower>> {
        self.asks("follows");
        Some(Box::new(self.clone()))
    }
}

impl Follower for Asks {
    fn scope<'a>(&self, work: BoxFuture<'a, ()>) -> BoxFuture<'a, ()> {
        self.asks("scope");
        work
    }

    fn trace(&self) -> Trace {
        self.asks("trace");
        Trace::None
    }

    fn commits(&self) -> Option<Box<dyn Follower>> {
        self.asks("commits");
        Some(Box::new(self.clone()))
    }

    fn ends(self: Box<Self>, _: Ended) {
        self.asks("ends");
    }
}

#[tokio::test(start_paused = true)]
async fn a_follower_can_ask_the_runner() {
    let _one_test = ONE_TEST.lock().await;
    let asks = Asks::default();
    let mut host = followed_by(Arc::new(asks.clone()));
    let runner = Arc::downgrade(&host.runner);
    asks.runner.set(runner).expect("once");
    counted(&mut host, &Arc::default()).await;
    host.push("1").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("email"), ["1"]);
    let calls = ["commits", "ends", "follows", "scope", "trace"];
    assert_eq!(*asks.calls.lock_recover(), BTreeSet::from(calls));
}

// ---- What a follower does wrong

/// Each does one thing wrong, at every piece of work.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Wrong {
    Follows,
    Scope,
    PollsInTheScope,
    /// The scope ends before the work does.
    EndsTheScope,
    DropsTheScope,
    Trace,
    DropsTheTrace,
    Commits,
    Ends,
}

impl Wrong {
    fn panics_as(self, other: Self) {
        assert!(self != other, "a panic of the follower");
    }
}

impl Watcher for Wrong {
    fn watches(&self, _: &Watched<'_>) -> Option<Arc<dyn ComponentWatcher>> {
        Some(Arc::new(*self))
    }
}

impl ComponentWatcher for Wrong {
    fn sees(&self, _: Moment<'_>) {}

    fn wants_to_follow(&self) -> bool {
        true
    }

    fn follows(&self, _: Begins<'_>) -> Option<Box<dyn Follower>> {
        self.panics_as(Self::Follows);
        Some(Box::new(*self))
    }
}

/// Is dropped as the first does it wrong, which can be the second.
struct DropsWrong(Wrong, Wrong);

impl Drop for DropsWrong {
    fn drop(&mut self) {
        self.0.panics_as(self.1);
    }
}

impl Follower for Wrong {
    fn scope<'a>(&self, mut work: BoxFuture<'a, ()>) -> BoxFuture<'a, ()> {
        self.panics_as(Self::Scope);
        let (wrong, dropped) = (*self, DropsWrong(*self, Self::DropsTheScope));
        let mut polls = 0;
        let scope = std::future::poll_fn(move |context| {
            let _ = &dropped;
            polls += 1;
            if polls == 2 {
                wrong.panics_as(Self::PollsInTheScope);
                if wrong == Self::EndsTheScope {
                    return Poll::Ready(());
                }
            }
            work.as_mut().poll(context)
        });
        scope.boxed()
    }

    fn trace(&self) -> Trace {
        self.panics_as(Self::Trace);
        Trace::Of(Arc::new(DropsWrong(*self, Self::DropsTheTrace)))
    }

    fn commits(&self) -> Option<Box<dyn Follower>> {
        self.panics_as(Self::Commits);
        Some(Box::new(*self))
    }

    fn ends(self: Box<Self>, _: Ended) {
        self.panics_as(Self::Ends);
    }
}

/// Every step of `audit` and every commit waits once, so that a scope is polled again. The second
/// push takes the record of the first one out of its buffer, with its trace.
#[tokio::test(start_paused = true)]
async fn what_a_follower_does_wrong_ends_in_the_runner() {
    let _one_test = ONE_TEST.lock().await;
    for wrong in [
        Wrong::Follows,
        Wrong::Scope,
        Wrong::PollsInTheScope,
        Wrong::EndsTheScope,
        Wrong::DropsTheScope,
        Wrong::Trace,
        Wrong::DropsTheTrace,
        Wrong::Commits,
        Wrong::Ends,
    ] {
        let mut host = followed_by(Arc::new(wrong));
        let store = Arc::new(Store::default());
        counted(&mut host, &store).await;
        host.starts::<Looks>("audit", "orders", Start::Empty).await;
        LOOKS.lock_recover().clear();
        for order in ["1", "2"] {
            host.push(order).await.expect("a push");
            quiet().await;
        }
        host.no_event().await;
        assert_eq!(host.received("email"), ["1", "2"], "{wrong:?}");
        let looks = std::mem::take(&mut *LOOKS.lock_recover());
        let drops = looks.iter().filter(|(code, _)| *code == "drop");
        assert_eq!(drops.count(), 2, "{wrong:?}");
        // The drop of a step that waits is not taken for a panic of the component.
        let pushed = host.script("orders").push("out", order("waits", 1)).await;
        pushed.expect("a push");
        quiet().await;
        host.fail("audit").await;
        assert_eq!(host.damage("audit"), None, "{wrong:?}");
        // A panic of the component is still one.
        host.script("email").panic_next(Hook::Step);
        host.push("4").await.expect("a push");
        let failure = host.failure("email").await;
        assert!(matches!(failure, Failure::Panicked(_)), "{failure}");
    }
}
