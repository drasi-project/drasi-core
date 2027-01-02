// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{collections::BTreeSet, panic::AssertUnwindSafe};

use async_trait::async_trait;
use drasi_contracts::contract::{graph_side, prelude::*, ComponentType, IndexHandle};
use drasi_core::in_memory_index::in_memory_session::in_memory_index_set;
use drasi_core_types::interface::{GraphLogStore, IndexError, SessionControl};
use drasi_scripted_components::{
    ScriptedModel, ScriptedReaction, ScriptedSource, ScriptedStateStore, Scripts,
};
use serde_json::{json, Value};
use tokio::{sync::Semaphore, time::timeout};

use super::*;
use crate::{EndedBy, Failure, IndexStore, LogOptions, Returned, SettingsAnswer, Start};

fn id(name: &str) -> ComponentId {
    ComponentId::predictable([("test", name)])
}

/// Adds a component, builds it and starts it.
fn begins<C: Component>(runner: &Runner, scripts: &Scripts, name: &str, sender: Option<&str>) {
    begins_with::<C>(runner, scripts, (name, &json!({}), None), sender);
}

fn begins_with<C: Component>(
    runner: &Runner,
    scripts: &Scripts,
    (name, settings, index): (&str, &Value, Option<IndexStore>),
    sender: Option<&str>,
) {
    let kind = ComponentType::of::<C>().expect("a kind");
    let ports = kind.ports(settings).expect("the ports");
    let mut plan = ComponentPlan::new(id(name), name, kind.kind().role(), ports);
    plan.start = Start::Empty;
    plan.index = index;
    runner.add(plan).expect("a component");
    if let Some(sender) = sender {
        let input = Input {
            reader: id(name),
            in_port: "in".to_owned(),
            sender: id(sender),
            out_port: "out".to_owned(),
        };
        runner.connect(&input).expect("a connection");
    }
    let side = runner.graph_side(&id(name)).expect("a side");
    let build = graph_side::build(id(name), scripts.instance().clone(), name, None, side);
    let object = kind.build(settings, &build).expect("an object");
    let object = runner.built(&id(name), object, false, None).expect("built");
    let started = runner.runs(object, StartedBy::Person);
    started.expect("it runs");
}

fn poisons(runner: &Runner) {
    let panics = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let _world = runner.shared.world().expect("the lock");
        panic!("a fault of the runner");
    }));
    assert!(panics.is_err());
}

/// S5, P3: a fault of the runner itself. Nobody knows the flow any more, and no object
/// is lost for that. One component waits, one is in a step and one in its `run`.
#[tokio::test(start_paused = true)]
async fn s5_every_object_comes_back_when_the_lock_of_the_flow_is_poisoned() {
    let (runner, mut events) = Runner::new(Handle::current(), Options::default()).expect("one");
    let scripts = Scripts::new();
    begins::<ScriptedSource>(&runner, &scripts, "orders", None);
    begins::<ScriptedModel>(&runner, &scripts, "big-orders", Some("orders"));
    begins::<ScriptedReaction>(&runner, &scripts, "email", Some("big-orders"));
    let gate = scripts.script("big-orders").hold_step();
    let change = Change::insert(Node::new("Order", "1"));
    let pushed = scripts.script("orders").push("out", change).await;
    pushed.expect("a push");
    gate.entered().await.expect("the step has begun");

    poisons(&runner);
    let (mut failed, mut back) = (BTreeSet::new(), BTreeSet::new());
    while back.len() < 3 {
        let event = tokio::time::timeout(Duration::from_secs(60), events.recv()).await;
        match event
            .expect("an event in time")
            .expect("the runner is there")
        {
            Event::Failed {
                component, failure, ..
            } => {
                assert!(
                    matches!(failure, crate::Failure::Runner(RunnerError::Poisoned(_))),
                    "{failure}"
                );
                assert!(failed.insert(component));
            }
            Event::WorkEnded {
                component,
                object,
                ended_by,
            } => {
                assert!(matches!(object, Returned::Whole(_)));
                assert_eq!(ended_by, EndedBy::Failure);
                assert!(failed.contains(&component), "the failure comes first");
                assert!(back.insert(component));
            }
            Event::Ready { .. } => {}
            other => panic!("{other:?}"),
        }
    }
    let refused = runner.rests(&id("orders"));
    assert!(matches!(refused, Err(RunnerError::Poisoned(_))));
    let source = scripts.script("orders");
    let change = Change::insert(Node::new("Order", "2"));
    assert!(source.push("out", change).await.is_err());
}

/// L3: nobody waits for a notice, and the flow counts it as it counts a push.
#[tokio::test(start_paused = true)]
async fn l3_a_notice_sender_is_accepted_too() {
    let scripts = Scripts::new();
    let disk = Scripts::new().script("disk");
    let log = LogOptions {
        log: ScriptedStateStore::new(&disk)
            .open_log("shop")
            .await
            .expect("a log"),
        steps_behind: 50,
    };
    let options = Options::default();
    let logged = Runner::logged(Handle::current(), options, log, WholeGraph::default());
    let (runner, _events) = logged.await.expect("one");
    runner.idle().await.expect("idle");
    begins::<ScriptedSource>(&runner, &scripts, "orders", None);
    let model = ("big-orders", &json!({"notices": ["due"]}), None);
    begins_with::<ScriptedModel>(&runner, &scripts, model, Some("orders"));
    let minute = Duration::from_secs(60);
    scripts.script("big-orders").notify("due", "look", minute);
    let change = Change::insert(Node::new("Order", "1"));
    let pushed = scripts.script("orders").push("out", change).await;
    pushed.expect("a push");
    runner.idle().await.expect("idle");
    let accepted = || {
        let accepted = runner.shared.world().expect("the lock").accepted();
        let counts: Vec<_> = accepted.into_iter().map(|(_, count)| count).collect();
        counts
    };
    // `orders`, and the sender of the notices of `big-orders`.
    assert_eq!(accepted(), [Some(1), Some(0)]);
    let held = disk.hold_write();
    tokio::time::sleep(minute).await;
    held.entered().await.expect("the notice");
    assert_eq!(accepted(), [Some(1), Some(0)]);
    held.release();
    runner.idle().await.expect("idle");
    assert_eq!(accepted(), [Some(1), Some(1)]);
}

/// A session whose commit waits for the test.
struct Waits {
    session: Arc<dyn SessionControl>,
    entered: Semaphore,
    released: Semaphore,
}

#[async_trait]
impl SessionControl for Waits {
    async fn begin(&self) -> Result<(), IndexError> {
        self.session.begin().await
    }

    async fn commit(&self) -> Result<(), IndexError> {
        self.entered.add_permits(1);
        self.released.acquire().await.expect("open").forget();
        self.session.commit().await
    }

    fn rollback(&self) -> Result<(), IndexError> {
        self.session.rollback()
    }
}

/// The same in the middle of a commit, with new settings and a notice that wait. The
/// call is answered, the commit ends whole, and only then the object comes back.
#[tokio::test(start_paused = true)]
async fn s5_c6_uf4_a_poisoned_lock_leaves_no_call_without_an_answer() {
    let (runner, mut events) = Runner::new(Handle::current(), Options::default()).expect("one");
    let scripts = Scripts::new();
    let set = in_memory_index_set(false);
    let session = Arc::new(Waits {
        session: set.session_control,
        entered: Semaphore::new(0),
        released: Semaphore::new(0),
    });
    let index = IndexStore {
        handle: IndexHandle {
            elements: set.element_index,
            archive: None,
            results: set.result_index,
            delayed: set.future_queue,
        },
        session: session.clone(),
    };
    begins::<ScriptedSource>(&runner, &scripts, "orders", None);
    let settings = json!({"needs": ["indexStore"], "notices": ["due"], "liveSetting": "a"});
    let model = ("big-orders", &settings, Some(index));
    begins_with::<ScriptedModel>(&runner, &scripts, model, Some("orders"));
    // The store is emptied first.
    session.released.add_permits(1);
    session.entered.acquire().await.expect("open").forget();
    let script = scripts.script("big-orders");
    script.notify("due", "look", Duration::ZERO);
    let push = |order| {
        let change = Change::insert(Node::new("Order", order));
        let source = scripts.script("orders");
        async move { source.push("out", change).await }
    };
    push("1").await.expect("a push");
    // The first step is whole, and its notice waits behind the second one.
    session.released.add_permits(1);
    session.entered.acquire().await.expect("open").forget();
    push("2").await.expect("a push");
    session.entered.acquire().await.expect("open").forget();
    let asked = runner.settings_changed(&id("big-orders"), json!({"liveSetting": "b"}));
    asked.expect("new settings");

    poisons(&runner);
    let mut seen = Vec::new();
    let mut next = async |is_there: bool| {
        let event = timeout(Duration::from_secs(1), events.recv()).await;
        assert_eq!(event.is_ok(), is_there, "{event:?}");
        event.ok().flatten()
    };
    let mut others = 0;
    let model = id("big-orders");
    while let Some(event) = next(seen.is_empty() || others < 2).await {
        match event {
            Event::Failed {
                component, failure, ..
            } if component == model => {
                assert!(matches!(failure, Failure::Runner(RunnerError::Poisoned(_))));
                seen.push("failed");
            }
            Event::Failed { .. } | Event::WorkEnded { .. } => others += 1,
            Event::Ready { .. } => {}
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(seen, ["failed"], "the store has not answered");
    session.released.add_permits(1);
    let answer = next(true).await;
    let Some(Event::SettingsChanged { answer, .. }) = answer else {
        panic!("{answer:?}");
    };
    assert!(matches!(answer, SettingsAnswer::WorkEnded));
    let ended = next(true).await;
    let Some(Event::WorkEnded {
        component,
        ended_by,
        ..
    }) = ended
    else {
        panic!("{ended:?}");
    };
    assert_eq!((component, ended_by), (model, EndedBy::Failure));
}
