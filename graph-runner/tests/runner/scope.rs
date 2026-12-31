// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The scope that the host gives the work of a component: code of the component finds
//! its own there, wherever it runs, and never the one of another component.

use std::{
    sync::{Arc, Mutex},
    task::Poll,
};

use async_trait::async_trait;
use drasi_contracts::{contract::prelude::*, sync::MutexExt};
use drasi_core::in_memory_index::in_memory_session::in_memory_index_set;
use drasi_core_types::interface::{IndexError, SessionControl};
use drasi_graph_runner::{Failure, IndexStore, Options, SettingsAnswer, Start, TaskScope};
use drasi_scripted_components::ScriptedReaction;
use futures_util::stream::poll_fn;
use serde_json::json;
use tokio::{sync::MutexGuard, task::yield_now};

use crate::host::{id, order, quiet, Host, BEGIN};

tokio::task_local! {
    static SCOPE: ComponentId;
}

/// What was called for which component, and the scope that the call found.
static SEEN: Mutex<Vec<(String, &str, Option<ComponentId>)>> = Mutex::new(Vec::new());

/// Under nextest each test has a process of its own; this keeps them apart elsewhere.
static ONE_TEST: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn note(name: &str, call: &'static str) {
    let scope = SCOPE.try_with(Clone::clone).ok();
    SEEN.lock_recover().push((name.to_owned(), call, scope));
}

/// Each of these calls was seen, and every call in the scope of its own component.
fn saw(calls: &[(&str, &str)]) {
    let seen = SEEN.lock_recover();
    for (name, call, scope) in seen.iter() {
        assert_eq!(*scope, Some(id(name)), "`{call}` of `{name}`");
    }
    for (name, call) in calls {
        let was_seen = seen.iter().any(|seen| (&*seen.0, seen.1) == (*name, *call));
        assert!(was_seen, "no `{call}` of `{name}`");
    }
}

/// The scope of a component is its id.
async fn host() -> (Host, MutexGuard<'static, ()>) {
    let one_test = ONE_TEST.lock().await;
    SEEN.lock_recover().clear();
    let scope: TaskScope = Arc::new(|id, work| Box::pin(SCOPE.scope(id.clone(), work)));
    let host = Host::with(Options {
        graph_time: Some(BEGIN),
        task_scope: Some(scope),
        ..Options::default()
    });
    (host, one_test)
}

/// Notes its drop, and can panic then.
struct Dropped(String, &'static str, bool);

impl Drop for Dropped {
    fn drop(&mut self) {
        note(&self.0, self.1);
        assert!(!self.2, "a panic of the drop");
    }
}

#[derive(Settings)]
struct NoSettings {
    /// The present state ends with a panic.
    #[setting(default = false)]
    panics: bool,
    /// The drop of the present state panics.
    #[setting(default = false)]
    drop_panics: bool,
}

struct Noted {
    name: String,
    panics: bool,
    drop_panics: bool,
}

impl Noted {
    /// Waits once, so that what comes after it is in a later poll.
    async fn notes(&self, call: &'static str) {
        note(&self.name, call);
        yield_now().await;
        note(&self.name, call);
    }

    /// Two changes, with a wait before each.
    fn data(&self, call: &'static str) -> ChangeStream {
        let (name, panics) = (self.name.clone(), self.panics);
        let dropped = Dropped(name.clone(), "the drop of a stream", self.drop_panics);
        let mut polls = 0;
        ChangeStream::from(poll_fn(move |context| {
            let _ = &dropped;
            note(&name, call);
            polls += 1;
            if polls % 2 == 1 {
                context.waker().wake_by_ref();
                return Poll::Pending;
            }
            assert!(!panics || polls < 4, "a panic of the stream");
            let n = polls / 2;
            Poll::Ready((n <= 2).then(|| Ok(order(&format!("{name}-{n}"), 1))))
        }))
    }
}

macro_rules! noted {
    ($type:ident) => {
        struct $type(Noted);

        impl $type {
            fn new(settings: NoSettings, build: &Build) -> Self {
                Self(Noted {
                    name: build.name.clone(),
                    panics: settings.panics,
                    drop_panics: settings.drop_panics,
                })
            }
        }
    };
}

noted!(Orders);
noted!(BigOrders);
noted!(Email);
noted!(OldOrders);

#[component("example/noted-source")]
impl Source for Orders {
    type Settings = NoSettings;

    fn build(settings: NoSettings, build: &Build) -> Result<Self> {
        Ok(Self::new(settings, build))
    }

    fn ports(_: &NoSettings, ports: &mut Ports) -> Result<()> {
        ports.output("out");
        Ok(())
    }

    async fn run(&self, out: &Outputs) -> Result<()> {
        let _dropped = Dropped(self.0.name.clone(), "the drop of `run`", false);
        self.0.notes("run").await;
        out.push("out", order("1", 1)).await?;
        self.0.notes("run").await;
        std::future::pending().await
    }

    async fn present_state(&self, _: &str, _: &StateView) -> Result<Present> {
        self.0.notes("present_state").await;
        Ok(Present::from(self.0.data("the present state")))
    }
}

#[component("example/noted-model")]
impl ContinuousModel for BigOrders {
    type Settings = NoSettings;

    fn build(settings: NoSettings, build: &Build) -> Result<Self> {
        Ok(Self::new(settings, build))
    }

    fn ports(_: &NoSettings, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.output("out");
        ports.needs(Need::IndexStore);
        Ok(())
    }

    async fn run(&self) -> Result<()> {
        self.0.notes("run").await;
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        self.0.notes("step").await;
        step.push("out", record.changes().to_vec())?;
        Ok(())
    }
}

#[component("example/noted-reaction")]
impl Reaction for Email {
    type Settings = NoSettings;

    fn build(settings: NoSettings, build: &Build) -> Result<Self> {
        Ok(Self::new(settings, build))
    }

    fn ports(_: &NoSettings, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        Ok(())
    }

    async fn settings_changed(&self, _: NoSettings) -> Result<()> {
        self.0.notes("settings_changed").await;
        Ok(())
    }

    async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
        self.0.notes("step").await;
        Ok(())
    }
}

#[component("example/noted-provider")]
impl BootstrapProvider for OldOrders {
    type Settings = NoSettings;

    fn build(settings: NoSettings, build: &Build) -> Result<Self> {
        Ok(Self::new(settings, build))
    }

    async fn provide(&self, _: &StartRequest) -> Result<ChangeStream> {
        self.0.notes("provide").await;
        Ok(self.0.data("the data"))
    }
}

/// The index store of `big-orders`. Each call waits once, so it goes on in a task of its
/// own.
struct Store(Arc<dyn SessionControl>);

impl Store {
    async fn notes(&self, call: &'static str) {
        note("big-orders", call);
        yield_now().await;
        note("big-orders", call);
    }
}

#[async_trait]
impl SessionControl for Store {
    async fn begin(&self) -> std::result::Result<(), IndexError> {
        self.notes("begin").await;
        self.0.begin().await
    }

    async fn commit(&self) -> std::result::Result<(), IndexError> {
        self.notes("commit").await;
        self.0.commit().await
    }

    fn rollback(&self) -> std::result::Result<(), IndexError> {
        note("big-orders", "rollback");
        self.0.rollback()
    }
}

fn index_store() -> IndexStore {
    let set = in_memory_index_set(false);
    IndexStore {
        handle: IndexHandle {
            elements: set.element_index,
            archive: None,
            results: set.result_index,
            delayed: set.future_queue,
        },
        session: Arc::new(Store(set.session_control)),
    }
}

/// `orders`, `big-orders` and `email`, which start in this way.
async fn line(host: &mut Host, start: Start) {
    host.add::<Orders>("orders", 100);
    host.begins("orders").await;
    host.add_with::<BigOrders>("big-orders", 100, json!({}), |plan| {
        plan.start = start;
        plan.index = Some(index_store());
    });
    host.connect("big-orders", "orders");
    host.begins("big-orders").await;
    host.add::<Email>("email", 1);
    host.connect("email", "big-orders");
    host.begins("email").await;
}

/// The end of the work comes in the scope too.
#[tokio::test(start_paused = true)]
async fn run_and_a_step_are_in_the_scope_of_their_component() {
    let (mut host, _one_test) = host().await;
    host.add::<Email>("email", 1);
    host.add_with::<BigOrders>("big-orders", 100, json!({}), |plan| {
        plan.start = Start::Empty;
        plan.index = Some(index_store());
    });
    host.add::<Orders>("orders", 100);
    host.connect("big-orders", "orders");
    host.connect("email", "big-orders");
    // The readers first: none of them misses the order that `run` sends.
    for name in ["email", "big-orders", "orders"] {
        host.begins(name).await;
    }
    let changed = host.runner.settings_changed(&id("email"), json!({}));
    changed.expect("new settings");
    let answer = host.settings_answer("email").await;
    assert!(matches!(answer, SettingsAnswer::Taken), "{answer:?}");
    host.fail("orders").await;
    saw(&[
        ("orders", "run"),
        ("orders", "the drop of `run`"),
        ("big-orders", "run"),
        ("big-orders", "step"),
        ("email", "step"),
        ("email", "settings_changed"),
    ]);
}

/// A call to the store that waits goes on in a task of its own.
#[tokio::test(start_paused = true)]
async fn the_session_of_an_index_store_is_in_the_scope_of_its_component() {
    let (mut host, _one_test) = host().await;
    line(&mut host, Start::FromInputs).await;
    saw(&[("big-orders", "begin"), ("big-orders", "commit")]);
}

/// The reader reads the stream, and it is code of the sender.
#[tokio::test(start_paused = true)]
async fn a_present_state_is_in_the_scope_of_the_sender() {
    let (mut host, _one_test) = host().await;
    line(&mut host, Start::FromInputs).await;
    saw(&[
        ("orders", "present_state"),
        ("orders", "the present state"),
        ("orders", "the drop of a stream"),
        ("big-orders", "step"),
    ]);
    host.starts::<ScriptedReaction>("ledger", "orders", Start::FromInputs)
        .await;
    assert_eq!(host.received("ledger"), ["orders-1", "orders-2"]);
}

#[tokio::test(start_paused = true)]
async fn the_data_of_a_provider_is_in_the_scope_of_the_provider() {
    let (mut host, _one_test) = host().await;
    host.add::<OldOrders>("history", 1);
    host.begins("history").await;
    line(&mut host, Start::FromProvider(id("history"))).await;
    saw(&[
        ("history", "provide"),
        ("history", "the data"),
        ("history", "the drop of a stream"),
        ("big-orders", "step"),
    ]);
}

/// The panic is a failure of the load of the reader, as without a scope.
#[tokio::test(start_paused = true)]
async fn a_panic_of_a_present_state_in_a_scope_fails_the_load_of_the_reader() {
    let (mut host, _one_test) = host().await;
    host.add_with::<Orders>("orders", 100, json!({"panics": true}), |_| {});
    host.begins("orders").await;
    host.starts::<ScriptedReaction>("email", "orders", Start::FromInputs)
        .await;
    let failure = host.failure("email").await;
    let Failure::StartingData { from, error, .. } = &failure else {
        panic!("{failure:?}");
    };
    assert_eq!(from, "orders");
    assert!(
        error.to_string().contains("a panic of the stream"),
        "{error}"
    );
    host.gets_back("email").await;
    assert_eq!(host.damage("email"), None);
    quiet().await;
    host.no_event().await;
    saw(&[("orders", "the drop of a stream")]);
}

#[tokio::test(start_paused = true)]
async fn a_panic_in_the_drop_of_a_present_state_in_a_scope_does_not_reach_the_reader() {
    let (mut host, _one_test) = host().await;
    let settings = json!({"dropPanics": true});
    host.add_with::<Orders>("orders", 100, settings, |_| {});
    host.begins("orders").await;
    host.starts::<ScriptedReaction>("email", "orders", Start::FromInputs)
        .await;
    host.no_event().await;
    assert_eq!(host.received("email"), ["orders-1", "orders-2"]);
    saw(&[("orders", "the drop of a stream")]);
}
