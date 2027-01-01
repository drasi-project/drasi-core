// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A component gets a second change before the graph has carried the first one out: H2, H3 and
//! H5 of `lib/spec/unit_change.qnt`, and K2, P8 and P12 of `lib/spec/rules/computation-graph.md`.
//! Through the public API of DrasiLib only.
//!
//! `big-orders` reads `orders`, and `email` reads `big-orders`. The changes give `big-orders`
//! settings that need a new object. Its index is in the store `disk`, which opens for the new
//! object at the exchange (rule 40).

use std::{
    future::{Future, IntoFuture as _},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, RecvTimeoutError},
        Arc,
    },
    time::Duration,
};

use drasi_contracts::contract::prelude::*;
use drasi_core::{
    graph::{
        BundleResource, IndexBundle, StateStore, StorageDurability, StorageOwner, TransactionDomain,
    },
    in_memory_index::{
        in_memory_checkpoint_store::InMemoryCheckpointStore,
        in_memory_live_results_writer::InMemoryLiveResultsWriter,
        in_memory_outbox_writer::InMemoryOutboxWriter, in_memory_session::in_memory_index_set,
    },
    interface::IndexError,
};
use drasi_lib::{
    definition::GraphDefinition,
    graph::LifecycleState,
    management::Request,
    status::{Cause, Flow, Problem, Started},
    ComponentId, DrasiLib,
};
use drasi_scripted_components::{Hook, Script, Scripts, With};
use tokio::{
    sync::{oneshot, watch, OwnedRwLockWriteGuard, RwLock},
    time::Instant,
};

use super::{new_data_path::ids, stores::STORE, unit_change::HOUR};
use crate::support::scripted_instance::{
    builder, called, disposed_with, entered, in_time, push, settle, state, yaml, DEFINITION,
};

/// A store that says it keeps its data, so that each object opens it. The test says when it
/// opens, and how many of the next openings fail.
#[derive(Default)]
struct Disk {
    openings: watch::Sender<usize>,
    opens: Arc<RwLock<()>>,
    failing: AtomicUsize,
}

#[async_trait::async_trait]
impl StateStore for Disk {
    async fn create_indexes(
        &self,
        scope: &str,
        _: &ComponentId,
    ) -> Result<IndexBundle, IndexError> {
        if !scope.starts_with("owner-record") {
            self.openings.send_modify(|openings| *openings += 1);
            let _open = self.opens.read().await;
            let (set, get) = (Ordering::SeqCst, Ordering::SeqCst);
            let left = self.failing.fetch_update(set, get, |it| it.checked_sub(1));
            if left.is_ok() {
                return Err(IndexError::other(std::io::Error::other("disk is busy")));
            }
        }
        let set = in_memory_index_set(false);
        let whole = TransactionDomain::new(set.session_control.clone());
        let checkpoints = Arc::new(InMemoryCheckpointStore::new());
        let outbox = Arc::new(InMemoryOutboxWriter::new());
        let results = Arc::new(InMemoryLiveResultsWriter::new());
        let bundle = IndexBundle::try_new(
            set,
            Some(whole.clone()),
            Some(BundleResource::participating(checkpoints, &whole)),
            Some(BundleResource::participating(outbox, &whole)),
            Some(BundleResource::participating(results, &whole)),
        );
        bundle.map_err(IndexError::other)
    }

    fn durability(&self) -> StorageDurability {
        StorageDurability::LOCAL_PROCESS_RESTART
    }

    async fn erase_owner(&self, _: &StorageOwner) -> Result<(), IndexError> {
        Ok(())
    }
}

/// The graph comes to a rest. While it does something the clock stands still, and no limit of
/// [`in_time`] ends one that goes on for ever. A thread has the limit for that.
async fn rests<T>(work: impl Future<Output = anyhow::Result<T>>) -> anyhow::Result<T> {
    let (ends, is_over) = oneshot::channel();
    let (_goes_on, has_ended) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        if has_ended.recv_timeout(Duration::from_secs(60)) == Err(RecvTimeoutError::Timeout) {
            let _ = ends.send(());
        }
    });
    tokio::select! {
        done = work => done,
        _ = is_over => panic!("the graph never rests"),
    }
}

/// Everything that can go on has gone on when this returns, because the clock is paused.
async fn a_moment() {
    tokio::time::sleep(Duration::from_millis(1)).await;
}

/// How `big-orders` is when the first change comes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Is {
    Running,
    SwitchedOff,
    Stopped,
    /// A step failed for good.
    Failed,
    /// A step panicked.
    Damaged,
    /// `orders` is away.
    Blocked,
}

impl Is {
    const EACH: [Self; 6] = [
        Self::Running,
        Self::SwitchedOff,
        Self::Stopped,
        Self::Failed,
        Self::Damaged,
        Self::Blocked,
    ];

    /// The state with a new object.
    fn then(self) -> LifecycleState {
        match self {
            Self::Stopped => LifecycleState::Stopped,
            Self::Blocked => LifecycleState::Blocked,
            _ => LifecycleState::Running,
        }
    }
}

/// How far the first change is when the second one comes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum First {
    /// The store of the new object opens slowly.
    Opens,
    /// It did not open, and the graph is to try it again.
    DidNotOpen,
    /// So it is after the `start` of the new object.
    DidNotStart,
    /// So it is after the `stop` of the old one.
    DidNotStop,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Second {
    Setting,
    /// A setting that the object takes while it works.
    LiveSetting,
    TwoSettings,
    /// A setting for which no object can be built, until a person asks for a retry.
    NotBuilt,
    AllOrNothing,
    Replace,
    Removal,
}

/// The graph with these settings of `big-orders`.
fn with(settings: &str) -> String {
    let inputs = "bootstrap: none, inputs: [orders]";
    let config = format!("config: {{ needs: [indexStore], {settings} }}");
    let text = DEFINITION.replace(inputs, &format!("{inputs}, stateStore: disk, {config}"));
    text + STORE + "\ninstance: { allowExternalComponentIds: true }\n"
}

/// A change of `big-orders` alone.
fn gets(settings: &str) -> anyhow::Result<Request> {
    let whole = with(settings);
    let mut lines = whole.lines();
    let entry = lines.find(|line| line.contains("big-orders: {"));
    let entry = entry.expect("the entry of big-orders");
    let text = format!("version: 1\ncontinuousModels:\n{entry}\n");
    Ok(Request::merge(yaml(&text)?))
}

fn nothing() -> Request {
    Request::merge(GraphDefinition::default())
}

fn orders() -> anyhow::Result<Request> {
    let text = "version: 1\nsources: { orders: { kind: test.source/scripted } }\n";
    Ok(Request::merge(yaml(text)?))
}

struct Shop {
    scripts: Scripts,
    disk: Arc<Disk>,
    core: DrasiLib,
}

impl Shop {
    async fn opens(definition: &str) -> anyhow::Result<Self> {
        let (scripts, disk) = (Scripts::new(), Arc::new(Disk::default()));
        let core = builder(&scripts, definition).with_state_store("disk", disk.clone());
        let core = core.build().await?;
        in_time("the start", core.start()).await?;
        settle(&core).await?;
        assert_eq!(state(&core, "email").await?, LifecycleState::Running);
        Ok(Self {
            scripts,
            disk,
            core,
        })
    }

    fn script(&self, name: &str) -> Script {
        self.scripts.script(name)
    }

    /// The request is accepted. The graph has still to carry it out.
    async fn asks(&self, request: impl Into<Request>) -> anyhow::Result<()> {
        in_time("the request", self.core.apply(request).into_future()).await?;
        Ok(())
    }

    /// `big-orders` gets these settings. The store of its new object opens when what this returns
    /// is dropped.
    async fn exchanges_slowly(&self, settings: &str) -> anyhow::Result<OwnedRwLockWriteGuard<()>> {
        let slow = self.disk.opens.clone().write_owned().await;
        let mut openings = self.disk.openings.subscribe();
        openings.mark_unchanged();
        self.asks(gets(settings)?).await?;
        in_time("the exchange", openings.changed()).await?;
        Ok(slow)
    }

    /// The graph waits longer than one step of the clock before it tries something again.
    async fn until(&self, expected: LifecycleState) -> anyhow::Result<()> {
        let reached = async {
            while state(&self.core, "big-orders").await? != expected {
                a_moment().await;
            }
            anyhow::Ok(())
        };
        in_time("the state", reached).await
    }

    /// The next step of `big-orders` fails so that it can pass.
    async fn fails(&self) -> anyhow::Result<()> {
        let busy = Error::retryable("it is busy");
        self.script("big-orders").fail_next(Hook::Step, busy);
        push(&self.script("orders"), 1).await?;
        self.until(LifecycleState::Failed).await
    }

    /// `big-orders` refuses these settings, which its object could take while it works. The error
    /// says that it can pass.
    async fn refuses(&self, settings: &str) -> anyhow::Result<()> {
        let busy = Error::retryable("it is busy");
        self.script("big-orders")
            .fail_next(Hook::SettingsChanged, busy);
        self.asks(gets(settings)?).await?;
        self.until(LifecycleState::Failed).await
    }

    async fn opens_as(is: Is) -> anyhow::Result<Self> {
        let shop = Self::opens(&with("keptSetting: 1")).await?;
        let model = shop.script("big-orders");
        match is {
            Is::Running => {}
            Is::SwitchedOff => shop.core.set_flow("big-orders", Flow::Off).await?,
            Is::Stopped => in_time("the stop", shop.core.stop_component("big-orders")).await?,
            Is::Blocked => shop.asks(nothing().remove("orders")).await?,
            Is::Failed | Is::Damaged => {
                match is {
                    Is::Failed => model.fail_next(Hook::Step, Error::permanent("a bad order")),
                    _ => model.panic_next(Hook::Step),
                }
                push(&shop.script("orders"), 1).await?;
                shop.until(LifecycleState::Failed).await?;
            }
        }
        settle(&shop.core).await?;
        Ok(shop)
    }

    async fn is_not_built(&self) -> anyhow::Result<()> {
        let causes = self.core.needs_fixing().await?;
        let is_told = |it: &&Cause| matches!(it.problem, Problem::UpdateNotBuilt { .. });
        assert_eq!(causes.iter().filter(is_told).count(), 1, "{causes:?}");
        Ok(())
    }

    /// Nothing is left to do. `big-orders` goes on when what holds it has gone, and the next
    /// order goes through an object with this setting.
    async fn is_whole(&self, is: Is, setting: u32) -> anyhow::Result<()> {
        settle(&self.core).await?;
        assert_eq!(state(&self.core, "big-orders").await?, is.then());
        assert_eq!(self.core.configuration()?.pending_updates, []);
        match is {
            Is::Stopped => {
                in_time("the start", self.core.start_component("big-orders")).await?;
            }
            Is::SwitchedOff => self.core.set_flow("big-orders", Flow::On).await?,
            Is::Blocked => self.asks(orders()?).await?,
            _ => {}
        }
        settle(&self.core).await?;
        assert_eq!(self.core.needs_fixing().await?, []);
        push(&self.script("orders"), 7).await?;
        in_time("the order", self.core.idle()).await?;
        assert_eq!(ids(&self.script("email")).pop().as_deref(), Some("7"));
        let calls = self.script("big-orders").calls();
        let step = calls.iter().rfind(|call| call.hook == Hook::Step);
        let took = step.expect("a step").object;
        let settings = calls.iter().find_map(|call| match &call.with {
            With::Build { settings, .. } if call.object == took => Some(settings),
            _ => None,
        });
        let settings = settings.expect("the build of the object");
        let given = [&settings.setting, &settings.live_setting, &settings.kept_setting];
        let newest = given.into_iter().flatten().filter_map(|it| it.as_u64());
        assert_eq!(newest.max(), Some(setting.into()));
        Ok(())
    }

    /// Each object that was built is disposed once, and no other one.
    async fn ends(self) -> anyhow::Result<()> {
        in_time("the shutdown", self.core.shutdown()).await.result?;
        for name in ["orders", "big-orders", "email"] {
            let script = self.script(name);
            let hooks = script.hooks().into_iter();
            let disposed = hooks.filter(|(hook, _)| *hook == Hook::Dispose);
            let mut disposed: Vec<_> = disposed.map(|(_, object)| object).collect();
            disposed.sort_unstable();
            assert_eq!(disposed, script.objects(), "{name}: {:?}", script.hooks());
        }
        Ok(())
    }
}

/// `big-orders` has the newest settings in the end, whatever came between.
async fn two_changes(first: First, is: Is, second: Second) -> anyhow::Result<()> {
    log::info!("{first:?}, {is:?}, {second:?}");
    let shop = Shop::opens_as(is).await?;
    let model = shop.script("big-orders");
    let objects = model.objects().len();
    let mut slow = None;
    let busy = || Error::retryable("it is busy");
    match first {
        First::Opens => slow = Some(shop.disk.opens.clone().write_owned().await),
        First::DidNotOpen => shop.disk.failing.store(1, Ordering::SeqCst),
        First::DidNotStart => model.fail_next(Hook::Start, busy()),
        First::DidNotStop => model.fail_next(Hook::Stop, busy()),
    }
    let mut openings = shop.disk.openings.subscribe();
    openings.mark_unchanged();
    shop.asks(gets("keptSetting: 2")?).await?;
    match first {
        First::DidNotStop => called(&model, Hook::Stop, 1).await?,
        _ => in_time("the exchange", openings.changed()).await?,
    }
    a_moment().await;
    let before = model.hooks();

    match second {
        Second::Setting => shop.asks(gets("keptSetting: 3")?).await?,
        Second::LiveSetting => shop.asks(gets("keptSetting: 2, liveSetting: 3")?).await?,
        Second::TwoSettings => {
            shop.asks(gets("keptSetting: 2, liveSetting: 3")?).await?;
            shop.asks(gets("keptSetting: 3")?).await?;
        }
        Second::NotBuilt => {
            model.fail_next(Hook::Initialize, Error::permanent("no room"));
            shop.asks(gets("keptSetting: 3")?).await?;
        }
        Second::AllOrNothing => {
            let change = shop.core.apply(gets("keptSetting: 3")?);
            let change = change.all_or_nothing(HOUR).into_future();
            in_time("the request", change).await?;
        }
        Second::Replace => {
            let change = shop.core.apply(nothing()).replace("big-orders");
            in_time("the request", change.into_future()).await?;
        }
        Second::Removal => shop.asks(nothing().remove("big-orders")).await?,
    }
    a_moment().await;
    if first == First::Opens {
        // The exchange has not ended, so the old object is there still, and no other one is built.
        assert_eq!(model.hooks(), before);
    }
    drop(slow);
    settle(&shop.core).await?;
    a_moment().await;

    if second == Second::Removal {
        assert!(shop.core.component("big-orders").await.is_err());
        let erased = disposed_with(&model).into_iter();
        assert_eq!(erased.filter(|data| *data == Data::Erase).count(), 1);
        return shop.ends().await;
    }
    let mut most = objects + 2;
    if second == Second::TwoSettings {
        most += 1;
    }
    if second == Second::NotBuilt {
        // A person has stopped it, and it has the object whose store did not open.
        let state_now = match (first, is) {
            (First::DidNotOpen, Is::Stopped) => LifecycleState::Failed,
            _ => is.then(),
        };
        assert_eq!(state(&shop.core, "big-orders").await?, state_now);
        shop.is_not_built().await?;
        in_time("the retry", shop.core.retry_component("big-orders")).await?;
        most += 1;
    }
    let newest = if second == Second::Replace { 2 } else { 3 };
    shop.is_whole(is, newest).await?;
    assert!(model.objects().len() <= most, "{:?}", model.hooks());
    shop.ends().await
}

const SECOND: [Second; 6] = [
    Second::Setting,
    Second::LiveSetting,
    Second::TwoSettings,
    Second::NotBuilt,
    Second::Replace,
    Second::Removal,
];

#[tokio::test(start_paused = true)]
async fn h2_h3_a_second_change_comes_while_the_store_opens() -> anyhow::Result<()> {
    for is in Is::EACH {
        for second in SECOND {
            rests(two_changes(First::Opens, is, second)).await?;
        }
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn h5_p12_a_second_change_comes_after_the_store_did_not_open() -> anyhow::Result<()> {
    for is in Is::EACH {
        for second in SECOND {
            rests(two_changes(First::DidNotOpen, is, second)).await?;
        }
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn p8_p12_a_second_change_comes_after_a_hook_that_failed_once() -> anyhow::Result<()> {
    for (first, is) in [
        (First::DidNotStart, Is::Running),
        (First::DidNotStart, Is::SwitchedOff),
        (First::DidNotStart, Is::Failed),
        (First::DidNotStop, Is::Running),
        (First::DidNotStop, Is::SwitchedOff),
    ] {
        for second in [Second::Setting, Second::NotBuilt, Second::AllOrNothing] {
            rests(two_changes(first, is, second)).await?;
        }
    }
    Ok(())
}

/// P8 and P12: `big-orders` has failed, and the graph is to try it again. That try does not wait
/// for the object of a newer setting, which takes long and cannot be built in the end.
#[tokio::test(start_paused = true)]
async fn p8_p12_the_graph_tries_again_while_the_next_object_is_built() -> anyhow::Result<()> {
    let shop = Shop::opens(&with("keptSetting: 1")).await?;
    let model = shop.script("big-orders");
    shop.fails().await?;
    let build = model.hold(Hook::Initialize);
    shop.asks(gets("keptSetting: 2")?).await?;
    entered(&build).await?;
    shop.until(LifecycleState::Running).await?;
    // The gate stays closed, so the graph gives the build up.
    settle(&shop.core).await?;
    assert_eq!(
        state(&shop.core, "big-orders").await?,
        LifecycleState::Running
    );
    assert_eq!(model.objects().len(), 2);
    shop.is_not_built().await?;
    shop.ends().await
}

/// P8 and P12: the next object of `big-orders` is ready. Its exchange waits for `email`, which has
/// still work and reads another port after it, so the graph leaves its own try out. Then comes a
/// newer setting, for which no object can be built.
#[tokio::test(start_paused = true)]
async fn p8_p12_a_try_that_was_left_out_for_an_exchange_comes_later() -> anyhow::Result<()> {
    let reads = |port: &str, settings: &str| {
        let input = format!("inputs: [{{ from: big-orders, port: {port} }}]");
        with(settings).replace("inputs: [big-orders]", &input)
    };
    let shop = Shop::opens(&reads("more", "keptSetting: 1, outputs: [out, more]")).await?;
    let [model, email] = ["big-orders", "email"].map(|name| shop.script(name));
    let works = email.hold_step();
    push(&shop.script("orders"), 0).await?;
    entered(&works).await?;
    shop.fails().await?;
    shop.asks(yaml(&reads("out", "keptSetting: 2"))?).await?;
    // It is longer than the graph waits before a try.
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        state(&shop.core, "big-orders").await?,
        LifecycleState::Failed
    );
    assert_eq!(model.objects().len(), 2);

    model.fail_next(Hook::Initialize, Error::permanent("no room"));
    let asked = Instant::now();
    shop.asks(yaml(&reads("out", "keptSetting: 3"))?).await?;
    // No pass waits for the exchange, so the request has its turn at once.
    assert!(asked.elapsed() < Duration::from_secs(1));
    shop.until(LifecycleState::Running).await?;
    works.release();
    settle(&shop.core).await?;
    assert_eq!(
        state(&shop.core, "big-orders").await?,
        LifecycleState::Running
    );
    shop.is_not_built().await?;
    shop.ends().await
}

/// P8: the graph has one try for `big-orders`. A newer setting does not use it up, and no object
/// can be built for that one. So the one that failed in its work starts again, and one that had
/// refused a setting gets another object.
#[tokio::test(start_paused = true)]
async fn p8_a_newer_setting_uses_no_try_up() -> anyhow::Result<()> {
    for has_refused in [false, true] {
        let limited = with("keptSetting: 1").replace("instance: {", "instance: { retryLimit: 1,");
        let shop = Shop::opens(&limited).await?;
        let model = shop.script("big-orders");
        if has_refused {
            shop.refuses("keptSetting: 1, liveSetting: 1").await?;
        } else {
            shop.fails().await?;
        }
        model.fail_next(Hook::Initialize, Error::permanent("no room"));
        shop.asks(gets("keptSetting: 2")?).await?;
        settle(&shop.core).await?;
        assert_eq!(
            state(&shop.core, "big-orders").await?,
            LifecycleState::Running
        );
        match has_refused {
            true => shop.is_whole(Is::Running, 2).await?,
            false => shop.is_not_built().await?,
        }
        shop.ends().await?;
    }
    Ok(())
}

/// P8 and P12: `big-orders` has refused a live setting so that it can pass. The graph does not
/// start that object again and builds another one, which takes longer than the wait before a try.
#[tokio::test(start_paused = true)]
async fn p8_p12_another_object_is_built_once_after_a_refused_setting() -> anyhow::Result<()> {
    let shop = Shop::opens(&with("keptSetting: 1")).await?;
    let model = shop.script("big-orders");
    let builds: Vec<_> = (0..5).map(|_| model.hold(Hook::Initialize)).collect();
    shop.refuses("keptSetting: 1, liveSetting: 2").await?;
    let take_long = async {
        for build in &builds {
            entered(build).await?;
            tokio::time::sleep(Duration::from_millis(300)).await;
            build.release();
        }
        anyhow::Ok(())
    };
    tokio::select! {
        done = shop.is_whole(Is::Running, 2) => done?,
        _ = take_long => panic!("it is built again and again: {:?}", model.hooks()),
    }
    assert_eq!(model.objects().len(), 2, "{:?}", model.hooks());
    shop.ends().await
}

/// P8 and P12: here no object can be built, so the graph rests after its five tries. Then a person
/// asks for a retry.
#[tokio::test(start_paused = true)]
async fn p8_p12_the_tries_after_a_refused_setting_come_to_an_end() -> anyhow::Result<()> {
    let shop = Shop::opens(&with("keptSetting: 1")).await?;
    let model = shop.script("big-orders");
    for _ in 0..5 {
        model.fail_next(Hook::Initialize, Error::permanent("no room"));
    }
    shop.refuses("keptSetting: 1, liveSetting: 2").await?;
    settle(&shop.core).await?;
    assert_eq!(
        state(&shop.core, "big-orders").await?,
        LifecycleState::Failed
    );
    assert_eq!(model.objects().len(), 6, "{:?}", model.hooks());
    in_time("the retry", shop.core.retry_component("big-orders")).await?;
    shop.is_whole(Is::Running, 2).await?;
    assert_eq!(model.objects().len(), 7, "{:?}", model.hooks());
    shop.ends().await
}

/// P12: the next object of `big-orders` is being built, and `orders` leaves. Its `stop` takes longer
/// than the rest of the build. The change does not wait for the exchange, which comes after it.
#[tokio::test(start_paused = true)]
async fn p12_a_change_does_not_wait_for_an_exchange_after_it() -> anyhow::Result<()> {
    let shop = Shop::opens(&with("keptSetting: 1")).await?;
    let model = shop.script("big-orders");
    let build = model.hold(Hook::Initialize);
    let stop = shop.script("orders").hold(Hook::Stop);
    shop.asks(gets("keptSetting: 2")?).await?;
    entered(&build).await?;
    shop.asks(nothing().remove("orders")).await?;
    entered(&stop).await?;
    build.release();
    a_moment().await;
    let began = Instant::now();
    stop.release();
    settle(&shop.core).await?;
    let took = began.elapsed();
    assert!(took < Duration::from_secs(1), "{took:?}");
    assert_eq!(
        state(&shop.core, "big-orders").await?,
        LifecycleState::Blocked
    );
    shop.asks(orders()?).await?;
    shop.is_whole(Is::Running, 2).await?;
    assert_eq!(model.objects().len(), 2, "{:?}", model.hooks());
    shop.ends().await
}

/// P8 and P12: the graph is to try `big-orders` again, and in the same pass `audit` leaves, whose
/// `stop` takes long. Meanwhile `big-orders` gets its new object, which has not failed.
#[tokio::test(start_paused = true)]
async fn p8_p12_a_new_object_comes_while_the_pass_with_the_next_try_waits() -> anyhow::Result<()> {
    let audit = "reactions:
  audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }\n";
    let both = with("keptSetting: 1").replace("reactions:\n", audit);
    let shop = Shop::opens(&both).await?;
    shop.fails().await?;
    let build = shop.script("big-orders").hold(Hook::Initialize);
    shop.asks(gets("keptSetting: 2")?).await?;
    entered(&build).await?;
    let stop = shop.script("audit").hold(Hook::Stop);
    let leaves = async {
        entered(&stop).await?;
        shop.asks(nothing().remove("audit")).await?;
        a_moment().await;
        build.release();
        shop.until(LifecycleState::Running).await?;
        stop.release();
        anyhow::Ok(())
    };
    let (_, left) = tokio::join!(shop.core.stop_component("audit"), leaves);
    left?;
    shop.is_whole(Is::Running, 2).await?;
    assert!(shop.core.component("audit").await.is_err());
    shop.ends().await
}

/// P13: the graph is to try `big-orders` again when that gets new settings, and the store opens
/// slowly for them. The next try does not wait for the store, so a request is answered.
#[tokio::test(start_paused = true)]
async fn p13_a_request_is_answered_while_the_store_opens() -> anyhow::Result<()> {
    let shop = Shop::opens(&with("keptSetting: 1")).await?;
    shop.fails().await?;
    let slow = shop.exchanges_slowly("keptSetting: 2").await?;
    shop.asks(gets("keptSetting: 3")?).await?;
    // It is longer than the graph waits before a try.
    tokio::time::sleep(Duration::from_secs(1)).await;
    shop.asks(gets("keptSetting: 4")?).await?;
    drop(slow);
    shop.is_whole(Is::Running, 4).await?;
    shop.ends().await
}

/// P13: a person asks for a retry, while the graph is to try the first object again and a newer
/// one is to come.
#[tokio::test(start_paused = true)]
async fn p13_a_retry_between_two_changes_is_answered() -> anyhow::Result<()> {
    let shop = Shop::opens(&with("keptSetting: 1")).await?;
    shop.disk.failing.store(1, Ordering::SeqCst);
    shop.asks(gets("keptSetting: 2")?).await?;
    shop.until(LifecycleState::Failed).await?;
    shop.asks(gets("keptSetting: 3")?).await?;
    in_time("the retry", shop.core.retry_component("big-orders")).await?;
    shop.is_whole(Is::Running, 3).await?;
    shop.ends().await
}

/// P8 and P13: a panic has damaged the object of `big-orders`, and a person asks for its start while
/// the next one is built. It starts with that one.
#[tokio::test(start_paused = true)]
async fn p8_p13_a_damaged_component_starts_with_the_object_that_is_built() -> anyhow::Result<()> {
    let shop = Shop::opens_as(Is::Damaged).await?;
    let model = shop.script("big-orders");
    let build = model.hold(Hook::Initialize);
    shop.asks(gets("keptSetting: 2")?).await?;
    entered(&build).await?;
    let starts = shop.core.start_component("big-orders");
    let goes_on = async {
        a_moment().await;
        build.release();
    };
    let (started, ()) = in_time("the start", async { tokio::join!(starts, goes_on) }).await;
    assert_eq!(started?, Started::Running);
    shop.is_whole(Is::Damaged, 2).await?;
    assert_eq!(model.objects().len(), 2, "{:?}", model.hooks());
    shop.ends().await
}

/// H3: the store of the new object of `big-orders` opens slowly. A newer setting waits for an
/// identity that nobody gives, and then comes an all-or-nothing change. It builds its object in
/// the second place too, so it waits for the end of the exchange.
#[tokio::test(start_paused = true)]
async fn h3_an_all_or_nothing_change_waits_for_the_end_of_an_exchange() -> anyhow::Result<()> {
    let shop = Shop::opens(&with("keptSetting: 1")).await?;
    let model = shop.script("big-orders");
    let slow = shop.exchanges_slowly("keptSetting: 2").await?;
    let needs = "needs: [indexStore, identity]";
    let waits = with("keptSetting: 3").replace("needs: [indexStore]", needs);
    shop.asks(yaml(&waits)?).await?;
    let before = model.hooks();
    let change = shop.core.apply(gets("keptSetting: 4")?);
    in_time("the request", change.all_or_nothing(HOUR).into_future()).await?;
    a_moment().await;
    assert_eq!(model.hooks(), before);
    drop(slow);
    shop.is_whole(Is::Running, 4).await?;
    shop.ends().await
}

/// U3: a person asks for another object while the one for a new setting is built, and gets it.
#[tokio::test(start_paused = true)]
async fn u3_a_request_for_another_object_counts_while_one_is_built() -> anyhow::Result<()> {
    let shop = Shop::opens(&with("keptSetting: 1")).await?;
    let model = shop.script("big-orders");
    let build = model.hold(Hook::Initialize);
    shop.asks(gets("keptSetting: 2")?).await?;
    entered(&build).await?;
    let change = shop.core.apply(nothing()).replace("big-orders");
    in_time("the request", change.into_future()).await?;
    a_moment().await;
    build.release();
    shop.is_whole(Is::Running, 2).await?;
    assert_eq!(model.objects().len(), 3, "{:?}", model.hooks());
    shop.ends().await
}

/// How `orders` changes while the next object of `big-orders` is built.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Orders {
    Leaves,
    LeavesAndIsBack,
    /// Another component has its name.
    IsAnother,
}

/// `big-orders` gets a setting, and `orders` changes while the object for it is built.
async fn orders_changes(is: Is, way: Orders) -> anyhow::Result<()> {
    log::info!("{is:?}, {way:?}");
    let shop = Shop::opens_as(is).await?;
    let model = shop.script("big-orders");
    let objects = model.objects().len();
    let build = model.hold(Hook::Initialize);
    shop.asks(gets("keptSetting: 2")?).await?;
    entered(&build).await?;
    if way == Orders::IsAnother {
        let id = "\n  orders: { id: 00000000-0000-4000-8000-000000000007,";
        let another = with("keptSetting: 2").replace("\n  orders: {", id);
        shop.asks(yaml(&another)?).await?;
    } else {
        shop.asks(nothing().remove("orders")).await?;
    }
    if way == Orders::LeavesAndIsBack {
        shop.asks(orders()?).await?;
    }
    a_moment().await;
    build.release();
    settle(&shop.core).await?;
    if way == Orders::Leaves {
        let now = state(&shop.core, "big-orders").await?;
        assert_eq!(now, LifecycleState::Blocked);
        shop.asks(orders()?).await?;
    }
    shop.is_whole(is, 2).await?;
    assert_eq!(model.objects().len(), objects + 1, "{:?}", model.hooks());
    shop.ends().await
}

/// K2 and P5: the inputs of `big-orders` are the same in each of these ways, so the object that
/// is being built for it is the one that goes on.
#[tokio::test(start_paused = true)]
async fn k2_p5_the_object_that_is_being_built_is_kept_when_its_sender_leaves() -> anyhow::Result<()>
{
    for is in Is::EACH.into_iter().filter(|is| *is != Is::Blocked) {
        for way in [Orders::Leaves, Orders::LeavesAndIsBack, Orders::IsAnother] {
            rests(orders_changes(is, way)).await?;
        }
    }
    Ok(())
}
