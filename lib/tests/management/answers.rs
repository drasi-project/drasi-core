// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A start and a retry of a person get their answer, and the graph comes to the state that the
//! rules give, also when the request meets a step of the graph's own (P5, P9, P12, G9).
//!
//! `orders` is a source, `big-orders` reads it and `email` reads `big-orders`.

use std::{
    future::IntoFuture as _,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use async_trait::async_trait;
use drasi_contracts::contract::prelude::*;
use drasi_lib::{
    definition::{GraphDefinition, ResourceRole},
    graph::{
        LifecycleState, ResourceCleanup, ResourceEntry, ResourceHandle, ResourceSpecification,
    },
    management::{ManagementResourceResolver, Request},
    status::{Cause, ChangeEnd, ChangeStatus, Fix, Problem, PutBackReason, Started},
    DrasiError, DrasiLib,
};
use drasi_scripted_components::{Gate, Hook, Script, Scripts};
use tokio::task::JoinHandle;

use super::{new_data_path::disposed_with, stores};
use crate::support::{
    flowing::SMALL_BUFFER,
    query::Plugins,
    scripted_instance::{
        builder, called, entered, hooks, in_time, push, settle, started, state, yaml, DEFINITION,
    },
    wait_status, HostAccess as _,
};

const ONLY_ORDERS: &str = "
version: 1
sources: { orders: { kind: test.source/scripted } }
";

/// Each task that can go on has gone on when this returns, because the clock is paused.
pub(super) async fn a_moment() {
    tokio::time::sleep(Duration::from_millis(1)).await;
}

/// The step of the removal of `orders` that the start of `big-orders` meets.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Meets {
    /// The `start` goes on when the graph gets the change.
    NoRemovalYet,
    TheStop,
    TheDispose,
    /// `orders` has left.
    TheEnd,
}

const EACH: [Meets; 4] = [Meets::NoRemovalYet, Meets::TheStop, Meets::TheDispose, Meets::TheEnd];

type Answer = JoinHandle<drasi_lib::Result<Started>>;

pub(super) fn starts(core: &DrasiLib) -> Answer {
    let core = core.clone();
    tokio::spawn(async move { core.start_component("big-orders").await })
}

pub(super) async fn removes_orders(core: &DrasiLib) -> anyhow::Result<()> {
    let removal = core.apply(Request::removal("orders")).into_future();
    in_time("the removal", removal).await?;
    Ok(())
}

/// A person starts `big-orders` at this step of the removal. The answer, when the graph rests.
async fn starts_at(
    core: &DrasiLib,
    scripts: &Scripts,
    meets: Meets,
) -> anyhow::Result<drasi_lib::Result<Started>> {
    let [orders, model] = ["orders", "big-orders"].map(|name| scripts.script(name));
    let (gate, answer): (Option<Gate>, _) = match meets {
        Meets::NoRemovalYet => {
            let start = model.hold(Hook::Start);
            let answer = starts(core);
            entered(&start).await?;
            removes_orders(core).await?;
            (Some(start), answer)
        }
        Meets::TheStop | Meets::TheDispose => {
            let stop = meets == Meets::TheStop;
            let gate = orders.hold(if stop { Hook::Stop } else { Hook::Dispose });
            removes_orders(core).await?;
            entered(&gate).await?;
            (Some(gate), starts(core))
        }
        Meets::TheEnd => {
            removes_orders(core).await?;
            settle(core).await?;
            (None, starts(core))
        }
    };
    a_moment().await;
    gate.iter().for_each(Gate::release);
    let answer = in_time("the start", answer).await?;
    settle(core).await?;
    Ok(answer)
}

fn names_orders(causes: &[Cause]) -> bool {
    let mut causes = causes.iter();
    causes.any(|it| {
        it.component == "orders"
            && matches!(it.problem, Problem::NotInGraph)
            && it.holds_back.iter().any(|held| held == "big-orders")
    })
}

/// P5: `big-orders` is Blocked, and the cause is `orders`. It is to run, so it does when `orders`
/// is in the graph again.
pub(super) async fn waits_for_orders(core: &DrasiLib, what: &str) -> anyhow::Result<()> {
    assert_eq!(
        state(core, "big-orders").await?,
        LifecycleState::Blocked,
        "{what}"
    );
    assert_eq!(core.status().await?.change, ChangeStatus::Settled, "{what}");
    let causes = core.needs_fixing().await?;
    assert!(names_orders(&causes), "{what}: {causes:?}");
    let back = core.apply(Request::merge(yaml(ONLY_ORDERS)?)).into_future();
    in_time("the change", back).await?;
    settle(core).await?;
    let now = state(core, "big-orders").await?;
    assert_eq!(now, LifecycleState::Running, "{what}");
    assert_eq!(core.needs_fixing().await?, [], "{what}");
    Ok(())
}

/// The answer of a start says that `big-orders` waits for `orders`.
pub(super) fn says_that_it_waits(answer: &Started) -> bool {
    matches!(answer, Started::Waiting(causes) if names_orders(causes))
}

pub(super) async fn ends(core: &DrasiLib) -> anyhow::Result<()> {
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `big-orders` had failed when the removal of its sender began.
#[tokio::test(start_paused = true)]
async fn p5_p9_a_start_of_a_failed_reader_meets_the_removal_of_its_sender() -> anyhow::Result<()> {
    for meets in EACH {
        let what = format!("{meets:?}");
        let scripts = Scripts::new();
        let no = Error::permanent("no");
        scripts.script("big-orders").fail_next(Hook::Start, no);
        let core = builder(&scripts, DEFINITION).build().await?;
        assert!(core.start().await.is_err());
        settle(&core).await?;
        assert_eq!(state(&core, "big-orders").await?, LifecycleState::Failed);
        let answer = starts_at(&core, &scripts, meets).await?;
        // The start that the change stops again had come to its end before.
        match answer? {
            Started::Running => assert_eq!(meets, Meets::NoRemovalYet),
            answer => assert!(says_that_it_waits(&answer), "{what}: {answer:?}"),
        }
        waits_for_orders(&core, &what).await?;
        ends(&core).await?;
    }
    Ok(())
}

/// The object of `big-orders` is built while `orders` leaves.
#[tokio::test(start_paused = true)]
async fn p5_p9_a_reader_that_is_built_while_its_sender_leaves_is_blocked() -> anyhow::Result<()> {
    for hook in [Hook::Stop, Hook::Dispose] {
        for asks in [false, true] {
            let what = format!("{hook:?} {asks}");
            let scripts = Scripts::new();
            let core = started(&scripts, ONLY_ORDERS).await?;
            let model = scripts.script("big-orders");
            let builds = model.hold(Hook::Initialize);
            let all = core.apply(yaml(DEFINITION)?).into_future();
            in_time("the change", all).await?;
            entered(&builds).await?;
            let gate = scripts.script("orders").hold(hook);
            removes_orders(&core).await?;
            entered(&gate).await?;
            builds.release();
            a_moment().await;
            let now = state(&core, "big-orders").await?;
            assert_eq!(now, LifecycleState::Blocked, "{what}");
            let answer = asks.then(|| starts(&core));
            a_moment().await;
            gate.release();
            if let Some(answer) = answer {
                let answer = in_time("the start", answer).await??;
                assert!(says_that_it_waits(&answer), "{what}: {answer:?}");
            }
            settle(&core).await?;
            assert_eq!(model.count(Hook::Start), 0, "{what}");
            waits_for_orders(&core, &what).await?;
            ends(&core).await?;
        }
    }
    Ok(())
}

/// `big-orders` is built, and it starts when the object of `email` is built (rule 15).
#[tokio::test(start_paused = true)]
async fn p5_a_reader_that_could_start_while_its_sender_leaves_is_blocked() -> anyhow::Result<()> {
    for hook in [Hook::Stop, Hook::Dispose] {
        let what = format!("{hook:?}");
        let scripts = Scripts::new();
        let core = started(&scripts, ONLY_ORDERS).await?;
        let builds = scripts.script("email").hold(Hook::Initialize);
        let all = core.apply(yaml(DEFINITION)?).into_future();
        in_time("the change", all).await?;
        entered(&builds).await?;
        a_moment().await;
        let model = scripts.script("big-orders");
        assert_eq!(hooks(&model), [Hook::Build, Hook::Initialize], "{what}");
        let gate = scripts.script("orders").hold(hook);
        removes_orders(&core).await?;
        entered(&gate).await?;
        builds.release();
        a_moment().await;
        let now = state(&core, "big-orders").await?;
        assert_eq!(now, LifecycleState::Blocked, "{what}");
        gate.release();
        settle(&core).await?;
        assert_eq!(model.count(Hook::Start), 0, "{what}");
        waits_for_orders(&core, &what).await?;
        ends(&core).await?;
    }
    Ok(())
}

/// The states of `big-orders` in the publications from `since` on, each one once in a row.
async fn states(core: &DrasiLib, since: u64) -> anyhow::Result<Vec<LifecycleState>> {
    let id = core.component("big-orders").await?.id;
    let history = core.graph_control()?.inspector().history(since);
    let history = history.expect("the publications are kept");
    let components = history
        .iter()
        .filter_map(|it| it.observed.components.get(&id));
    let mut states: Vec<_> = components.map(|component| component.state()).collect();
    states.dedup();
    Ok(states)
}

/// The clean-up of `orders` fails, and the graph calls it again after a pause. The removal has
/// begun, so a start in that pause calls no hook.
#[tokio::test(start_paused = true)]
async fn p5_p9_a_start_waits_while_the_clean_up_of_the_sender_is_called_again() -> anyhow::Result<()>
{
    for hook in [Hook::Stop, Hook::Dispose] {
        for runs in [false, true] {
            let what = format!("{hook:?} {runs}");
            let scripts = Scripts::new();
            let core = started(&scripts, DEFINITION).await?;
            let [orders, model] = ["orders", "big-orders"].map(|name| scripts.script(name));
            if !runs {
                in_time("the stop", core.stop_component("big-orders")).await?;
            }
            orders.fail_next(hook, Error::retryable("busy"));
            removes_orders(&core).await?;
            called(&orders, hook, 1).await?;
            a_moment().await;
            assert_eq!(core.status().await?.change, ChangeStatus::Changing);
            let now = state(&core, "big-orders").await?;
            assert_eq!(now, LifecycleState::Blocked, "{what}");
            let before = core.graph_control()?.inspector().snapshot().sequence;
            // The graph does the rest by itself, so nothing needs fixing.
            let answer = in_time("the start", starts(&core)).await??;
            assert_eq!(answer, Started::Waiting(Vec::new()), "{what}");
            settle(&core).await?;
            let states = states(&core, before).await?;
            assert_eq!(states, [LifecycleState::Blocked], "{what}");
            assert_eq!(model.count(Hook::Start), 1, "{what}");
            waits_for_orders(&core, &what).await?;
            ends(&core).await?;
        }
    }
    Ok(())
}

/// The only thing that needs fixing is the clean-up of this component, and a retry does it.
pub(super) fn is_a_clean_up_of(name: &str, causes: &[Cause]) -> bool {
    matches!(causes, [it] if it.component == name
        && matches!(it.problem, Problem::CleanUpFailed { .. })
        && it.fix == Fix::Retry)
}

/// The clean-up of `orders` fails for good, so `orders` stays until a retry (P8).
#[tokio::test(start_paused = true)]
async fn p5_p12_a_reader_waits_while_the_clean_up_of_its_sender_waits_for_a_retry(
) -> anyhow::Result<()> {
    for hook in [Hook::Stop, Hook::Dispose] {
        let what = format!("{hook:?}");
        let scripts = Scripts::new();
        let core = started(&scripts, DEFINITION).await?;
        let [orders, model] = ["orders", "big-orders"].map(|name| scripts.script(name));
        in_time("the stop", core.stop_component("big-orders")).await?;
        orders.fail_next(hook, Error::permanent("it is in use"));
        removes_orders(&core).await?;
        settle(&core).await?;
        let now = state(&core, "big-orders").await?;
        assert_eq!(now, LifecycleState::Blocked, "{what}");
        let answer = in_time("the start", starts(&core)).await??;
        assert!(
            matches!(&answer, Started::Waiting(causes) if is_a_clean_up_of("orders", causes)),
            "{what}: {answer:?}"
        );
        assert_eq!(core.status().await?.change, ChangeStatus::Settled, "{what}");
        in_time("the retry", core.retry_component("orders")).await?;
        settle(&core).await?;
        assert_eq!(model.count(Hook::Start), 1, "{what}");
        waits_for_orders(&core, &what).await?;
        ends(&core).await?;
    }
    Ok(())
}

/// The identity provider of `orders`.
#[derive(Default)]
struct Identity {
    /// It cannot be closed while this is set.
    is_in_use: AtomicBool,
    /// How often somebody tried to close it.
    closes: AtomicUsize,
}

#[async_trait]
impl ResourceCleanup for Identity {
    async fn shutdown(&self) -> anyhow::Result<()> {
        self.closes.fetch_add(1, Ordering::SeqCst);
        anyhow::ensure!(!self.is_in_use.load(Ordering::SeqCst), "it is in use");
        Ok(())
    }
}

struct Host(Arc<Identity>);

#[async_trait]
impl ManagementResourceResolver for Host {
    async fn resolve(
        &self,
        _: &str,
        _: &str,
        specification: &ResourceSpecification,
        _: &ResourceEntry,
    ) -> anyhow::Result<ResourceHandle> {
        let handle = ResourceHandle::new(specification.purpose, self.0.clone());
        Ok(handle.with_cleanup(self.0.clone()))
    }
}

/// All runs, and `orders` has this identity provider, `corp`.
async fn with_corp(scripts: &Scripts, identity: &Arc<Identity>) -> anyhow::Result<DrasiLib> {
    let kind = "test.identity-provider/held";
    let kinds = stores::provider_kind(ResourceRole::IdentityProvider, kind)?;
    let host = Plugins::new(Arc::new(Host(identity.clone()))).providers(kinds);
    let orders = "orders: { identity: corp, config: { needs: [identity] }, kind";
    let with = DEFINITION.replacen("orders: { kind", orders, 1);
    let with = format!("{with}identityProviders: {{ corp: {{ kind: {kind} }} }}\n");
    let core = builder(scripts, &with).with_plugins(&host).build().await?;
    core.start().await?;
    settle(&core).await?;
    Ok(core)
}

/// One change removes `orders` and `corp`, which cannot be closed. No component has failed then, so
/// the graph does not try it again and again.
#[tokio::test(start_paused = true)]
async fn p6_p8_a_provider_that_cannot_be_closed_is_not_tried_for_ever() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let identity = Arc::new(Identity::default());
    let core = with_corp(&scripts, &identity).await?;
    identity.is_in_use.store(true, Ordering::SeqCst);
    let mut without = yaml(DEFINITION)?;
    without.sources.clear();
    let change = core.apply(Request::replace(without)).into_future();
    in_time("the change", change).await?;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let closes = identity.closes.load(Ordering::SeqCst);
    assert!(closes > 0);
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(identity.closes.load(Ordering::SeqCst), closes);

    identity.is_in_use.store(false, Ordering::SeqCst);
    core.reconcile().await?;
    settle(&core).await?;
    assert!(core.component("orders").await.is_err());
    ends(&core).await
}

/// `orders` is disposed, and a resource that it used holds it in the graph. A start and a retry of
/// `big-orders` do not wait for that.
#[tokio::test(start_paused = true)]
async fn p5_p12_a_reader_waits_while_a_resource_holds_its_sender() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let model = scripts.script("big-orders");
    let identity = Arc::new(Identity::default());
    let core = with_corp(&scripts, &identity).await?;
    model.fail_next(Hook::Initialize, Error::permanent("no room"));
    let change = core.apply(Request::merge(with_kept_setting()?));
    in_time("the change", change.into_future()).await?;
    settle(&core).await?;

    identity.is_in_use.store(true, Ordering::SeqCst);
    let mut without = with_kept_setting()?;
    without.sources.clear();
    let change = core.apply(Request::replace(without)).into_future();
    in_time("the change", change).await?;
    assert!(settle(&core).await.is_err(), "`orders` has not left");
    assert_eq!(state(&core, "orders").await?, LifecycleState::Disposing);
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Blocked);
    in_time("the retry", core.retry_component("big-orders")).await?;
    let answer = in_time("the start", starts(&core)).await??;
    // The graph tries the change again by itself, so the causes come and go.
    assert!(matches!(&answer, Started::Waiting(_)), "{answer:?}");
    assert_eq!(model.count(Hook::Start), 1);

    identity.is_in_use.store(false, Ordering::SeqCst);
    core.reconcile().await?;
    settle(&core).await?;
    waits_for_orders(&core, "the start").await?;
    ends(&core).await
}

/// The start has ended, and who asked for it hears that only after the removal of `orders`.
#[tokio::test(start_paused = true)]
async fn p9_a_start_is_answered_when_a_change_stopped_the_component_again() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, DEFINITION).await?;
    in_time("the stop", core.stop_component("big-orders")).await?;
    let mut start = std::pin::pin!(core.start_component("big-orders"));
    assert!(futures::poll!(start.as_mut()).is_pending());
    wait_status(&core, "big-orders", LifecycleState::Running).await;
    removes_orders(&core).await?;
    settle(&core).await?;
    let answer = in_time("the start", start).await?;
    assert!(says_that_it_waits(&answer), "{answer:?}");
    waits_for_orders(&core, "the start").await?;
    ends(&core).await
}

/// The same with a new object.
#[tokio::test(start_paused = true)]
async fn p9_a_start_is_answered_when_a_change_gave_the_component_another_object(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, DEFINITION).await?;
    in_time("the stop", core.stop_component("big-orders")).await?;
    let mut start = std::pin::pin!(core.start_component("big-orders"));
    assert!(futures::poll!(start.as_mut()).is_pending());
    wait_status(&core, "big-orders", LifecycleState::Running).await;
    let other = yaml(&with("setting: 2"))?;
    in_time("the change", core.apply(other).into_future()).await?;
    settle(&core).await?;
    let answer = in_time("the start", start).await?;
    assert_eq!(answer, Started::Running);
    ends(&core).await
}

/// What is stopped after the start of `big-orders` was asked for.
#[derive(Clone, Copy, Debug, PartialEq)]
enum StopOf {
    TheComponent,
    TheInstance,
}

impl StopOf {
    const BOTH: [Self; 2] = [Self::TheComponent, Self::TheInstance];

    fn asks(self, core: &DrasiLib) -> JoinHandle<drasi_lib::Result<()>> {
        let core = core.clone();
        tokio::spawn(async move {
            match self {
                Self::TheComponent => core.stop_component("big-orders").await,
                Self::TheInstance => core.stop().await,
            }
        })
    }

    /// The answer of the start says that this stop came before the start had come to its end.
    fn took_it_back(self, answer: &drasi_lib::Result<Started>) -> bool {
        match (self, answer) {
            (
                Self::TheComponent,
                Err(DrasiError::OperationFailed {
                    operation, reason, ..
                }),
            ) => operation == "start" && reason == "a later request stopped the component",
            (Self::TheInstance, Ok(Started::InstanceNotRunning)) => true,
            _ => false,
        }
    }
}

/// `big-orders` is at rest: a person stopped it, or its first `start` panicked.
async fn rests(scripts: &Scripts, is_damaged: bool) -> anyhow::Result<DrasiLib> {
    if is_damaged {
        scripts.script("big-orders").panic_next(Hook::Start);
    }
    let core = builder(scripts, DEFINITION).build().await?;
    assert_eq!(core.start().await.is_err(), is_damaged);
    settle(&core).await?;
    if !is_damaged {
        in_time("the stop", core.stop_component("big-orders")).await?;
    }
    Ok(core)
}

/// A stop comes when the hook `start` of `big-orders` has begun, or after it. The answer of the
/// start, and of the stop.
async fn stops_at_the_hook(
    core: &DrasiLib,
    model: &Script,
    stop: StopOf,
    has_ended: bool,
) -> anyhow::Result<(drasi_lib::Result<Started>, drasi_lib::Result<()>)> {
    let gate = model.hold(Hook::Start);
    let mut start = std::pin::pin!(core.start_component("big-orders"));
    tokio::select! {
        begun = entered(&gate) => begun?,
        answer = &mut start => anyhow::bail!("the start waits: {answer:?}"),
    }
    if has_ended {
        gate.release();
        wait_status(core, "big-orders", LifecycleState::Running).await;
    }
    let stopped = in_time("the stop", stop.asks(core)).await?;
    Ok((in_time("the start", start).await, stopped))
}

/// The start has succeeded, and the stop comes before the one who asked for it hears of it.
#[tokio::test(start_paused = true)]
async fn p9_a_start_is_answered_when_a_person_stopped_the_component_again() -> anyhow::Result<()> {
    for is_damaged in [false, true] {
        for stop in StopOf::BOTH {
            let scripts = Scripts::new();
            let core = rests(&scripts, is_damaged).await?;
            let model = scripts.script("big-orders");
            let (answer, stopped) = stops_at_the_hook(&core, &model, stop, true).await?;
            let says = match stop {
                StopOf::TheComponent => Started::Running,
                StopOf::TheInstance => Started::InstanceNotRunning,
            };
            assert_eq!(answer?, says, "{is_damaged} {stop:?}");
            stopped?;
            assert_eq!(state(&core, "big-orders").await?, LifecycleState::Stopped);
            ends(&core).await?;
        }
    }
    Ok(())
}

/// The stop comes while the hook `start` runs, and cuts it. What becomes of the stop is no matter
/// of the start.
#[tokio::test(start_paused = true)]
async fn p9_a_stop_takes_back_a_start_whose_hook_runs() -> anyhow::Result<()> {
    for is_damaged in [false, true] {
        for stop_fails in [false, true] {
            for stop in StopOf::BOTH {
                let what = format!("{is_damaged} {stop_fails} {stop:?}");
                let scripts = Scripts::new();
                let core = rests(&scripts, is_damaged).await?;
                let model = scripts.script("big-orders");
                if stop_fails {
                    model.fail_next(Hook::Stop, Error::permanent("it is in use"));
                }
                let (answer, stopped) = stops_at_the_hook(&core, &model, stop, false).await?;
                assert!(stop.took_it_back(&answer), "{what}: {answer:?}");
                assert_eq!(stopped.is_err(), stop_fails, "{what}");
                let _ = in_time("the shutdown", core.shutdown()).await;
            }
        }
    }
    Ok(())
}

/// What `big-orders` is when a start of a person waits.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Before {
    Stopped,
    Failed,
    /// Its object panicked, so the start needs another one.
    Damaged,
    /// The same, after that object had run.
    DamagedLater,
}

impl Before {
    const EACH: [Self; 4] = [Self::Stopped, Self::Failed, Self::Damaged, Self::DamagedLater];
}

/// `orders` leaves, and its `hook` waits at the gate. `big-orders` is as `before` says.
async fn leaves_at(
    scripts: &Scripts,
    before: Before,
    hook: Hook,
) -> anyhow::Result<(DrasiLib, Gate)> {
    let [orders, model] = ["orders", "big-orders"].map(|name| scripts.script(name));
    match before {
        Before::Stopped => {}
        Before::Failed => model.fail_next(Hook::Start, Error::permanent("no")),
        Before::Damaged => model.panic_next(Hook::Start),
        Before::DamagedLater => model.panic_next(Hook::Step),
    }
    let core = builder(scripts, DEFINITION).build().await?;
    let fails = matches!(before, Before::Failed | Before::Damaged);
    assert_eq!(core.start().await.is_err(), fails);
    settle(&core).await?;
    match before {
        Before::Stopped => {
            in_time("the stop", core.stop_component("big-orders")).await?;
        }
        Before::DamagedLater => {
            push(&orders, 1).await?;
            wait_status(&core, "big-orders", LifecycleState::Failed).await;
        }
        Before::Failed | Before::Damaged => {}
    }
    let gate = orders.hold(hook);
    removes_orders(&core).await?;
    entered(&gate).await?;
    Ok((core, gate))
}

/// The start waits for the end of the removal of `orders`, and the stop does not wait for that.
#[tokio::test(start_paused = true)]
async fn p5_p9_a_stop_takes_back_a_start_that_waits_for_a_removal() -> anyhow::Result<()> {
    for before in Before::EACH {
        for hook in [Hook::Stop, Hook::Dispose] {
            for stop in StopOf::BOTH {
                let what = format!("{before:?} {hook:?} {stop:?}");
                let scripts = Scripts::new();
                let (core, gate) = leaves_at(&scripts, before, hook).await?;
                let model = scripts.script("big-orders");
                let answer = starts(&core);
                a_moment().await;
                assert!(!answer.is_finished(), "{what}: it waits");
                let stopped = stop.asks(&core);
                let answer = in_time("the start", answer).await?;
                assert!(stop.took_it_back(&answer), "{what}: {answer:?}");
                gate.release();
                in_time("the stop", stopped).await??;
                if stop == StopOf::TheComponent {
                    settle(&core).await?;
                    // It is not to run, so `orders` can come back.
                    let back = core.apply(Request::merge(yaml(ONLY_ORDERS)?)).into_future();
                    in_time("the change", back).await?;
                    settle(&core).await?;
                    let now = state(&core, "big-orders").await?;
                    assert_eq!(now, LifecycleState::Stopped, "{what}");
                }
                assert_eq!(model.count(Hook::Start), 1, "{what}");
                ends(&core).await?;
            }
        }
    }
    Ok(())
}

/// A person sends several requests for `big-orders` while `orders` leaves. They count in the order
/// in which they came, so each stop takes back the start before it, and the last one wins.
#[tokio::test(start_paused = true)]
async fn p9_the_last_of_several_requests_that_wait_wins() -> anyhow::Result<()> {
    for before in Before::EACH {
        for hook in [Hook::Stop, Hook::Dispose] {
            for ends_with_a_stop in [false, true] {
                let what = format!("{before:?} {hook:?} {ends_with_a_stop}");
                let scripts = Scripts::new();
                let (core, gate) = leaves_at(&scripts, before, hook).await?;
                let model = scripts.script("big-orders");
                let begun = model.count(Hook::Start);
                let stop = StopOf::TheComponent;
                let first = starts(&core);
                a_moment().await;
                let stopped = stop.asks(&core);
                a_moment().await;
                let second = starts(&core);
                a_moment().await;
                let last = ends_with_a_stop.then(|| stop.asks(&core));
                a_moment().await;
                let first = in_time("the first start", first).await?;
                assert!(stop.took_it_back(&first), "{what}: {first:?}");
                gate.release();
                in_time("the stop", stopped).await??;
                let second = in_time("the second start", second).await?;
                if let Some(last) = last {
                    assert!(stop.took_it_back(&second), "{what}: {second:?}");
                    in_time("the last stop", last).await??;
                } else {
                    assert!(says_that_it_waits(&second?), "{what}");
                }
                settle(&core).await?;
                let back = core.apply(Request::merge(yaml(ONLY_ORDERS)?)).into_future();
                in_time("the change", back).await?;
                settle(&core).await?;
                let now = state(&core, "big-orders").await?;
                let expected = match ends_with_a_stop {
                    true => LifecycleState::Stopped,
                    false => LifecycleState::Running,
                };
                assert_eq!(now, expected, "{what}");
                assert!(model.count(Hook::Start) >= begun, "{what}");
                ends(&core).await?;
            }
        }
    }
    Ok(())
}

/// The start has its answer when `big-orders` is Blocked, and the stop comes before the one who
/// asked for it hears that.
#[tokio::test(start_paused = true)]
async fn p5_p9_a_later_stop_leaves_the_answer_of_a_start_that_waits() -> anyhow::Result<()> {
    for stop in StopOf::BOTH {
        let scripts = Scripts::new();
        let core = started(&scripts, DEFINITION).await?;
        in_time("the stop", core.stop_component("big-orders")).await?;
        removes_orders(&core).await?;
        settle(&core).await?;
        let mut start = std::pin::pin!(core.start_component("big-orders"));
        assert!(futures::poll!(start.as_mut()).is_pending());
        a_moment().await;
        in_time("the stop", stop.asks(&core)).await??;
        let answer = in_time("the start", start).await?;
        assert!(says_that_it_waits(&answer), "{stop:?}: {answer:?}");
        ends(&core).await?;
    }
    Ok(())
}

/// The start needs an object that is built first: the one after a damaged object, or the first
/// one. The stop comes during that build.
#[tokio::test(start_paused = true)]
async fn p9_a_stop_takes_back_a_start_whose_object_is_built() -> anyhow::Result<()> {
    for is_damaged in [true, false] {
        for stop in StopOf::BOTH {
            let what = format!("{is_damaged} {stop:?}");
            let scripts = Scripts::new();
            let model = scripts.script("big-orders");
            let builds = if is_damaged {
                model.panic_next(Hook::Start);
                let core = builder(&scripts, DEFINITION).build().await?;
                assert!(core.start().await.is_err());
                settle(&core).await?;
                (core, model.hold(Hook::Initialize))
            } else {
                let core = started(&scripts, ONLY_ORDERS).await?;
                let builds = model.hold(Hook::Initialize);
                let all = core.apply(yaml(DEFINITION)?).into_future();
                in_time("the change", all).await?;
                (core, builds)
            };
            let (core, builds) = builds;
            let begun = model.count(Hook::Start);
            let answer = starts(&core);
            entered(&builds).await?;
            a_moment().await;
            let stopped = stop.asks(&core);
            a_moment().await;
            builds.release();
            let answer = in_time("the start", answer).await?;
            assert!(stop.took_it_back(&answer), "{what}: {answer:?}");
            in_time("the stop", stopped).await??;
            settle(&core).await?;
            let now = state(&core, "big-orders").await?;
            assert_eq!(now, LifecycleState::Stopped, "{what}");
            assert_eq!(model.count(Hook::Start), begun, "{what}");
            ends(&core).await?;
        }
    }
    Ok(())
}

/// The object after a damaged one cannot be built. The start says so, and the component is to
/// run from here on, so a retry builds the object and starts it.
#[tokio::test(start_paused = true)]
async fn p9_a_start_says_that_the_object_after_a_damaged_one_is_not_built() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = rests(&scripts, true).await?;
    let model = scripts.script("big-orders");
    for _ in 0..2 {
        model.fail_next(Hook::Initialize, Error::permanent("no room"));
    }
    // It asks for another object too, and says that the component is not to run.
    let stopped = in_time("the stop", core.stop_component("big-orders")).await;
    assert!(stopped.is_err());
    settle(&core).await?;
    let answer = in_time("the start", starts(&core)).await?;
    let says_why = |error: &DrasiError| format!("{error:?}").contains("no room");
    assert!(answer.as_ref().is_err_and(says_why), "{answer:?}");
    settle(&core).await?;
    in_time("the retry", core.retry_component("big-orders")).await?;
    settle(&core).await?;
    let now = state(&core, "big-orders").await?;
    assert_eq!(now, LifecycleState::Running);
    ends(&core).await
}

/// The instance does not run when a person starts a component whose object is damaged.
#[tokio::test(start_paused = true)]
async fn p9_a_start_of_a_damaged_component_says_that_the_instance_does_not_run(
) -> anyhow::Result<()> {
    for is_built in [true, false] {
        let scripts = Scripts::new();
        let core = rests(&scripts, true).await?;
        in_time("the stop", core.stop()).await?;
        let model = scripts.script("big-orders");
        if !is_built {
            model.fail_next(Hook::Initialize, Error::permanent("no room"));
        }
        let answer = in_time("the start", starts(&core)).await?;
        assert_eq!(answer?, Started::InstanceNotRunning, "{is_built}");
        assert_eq!(model.count(Hook::Start), 1, "{is_built}");
        ends(&core).await?;
    }
    Ok(())
}

/// `big-orders` is to run. Of two stops and a start that wait, the second stop has nothing to
/// stop, and the start that came after it counts.
#[tokio::test(start_paused = true)]
async fn p9_a_second_stop_that_waits_succeeds_and_leaves_a_later_start() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, DEFINITION).await?;
    let gate = scripts.script("orders").hold(Hook::Stop);
    removes_orders(&core).await?;
    entered(&gate).await?;
    let stop = StopOf::TheComponent;
    let first = stop.asks(&core);
    a_moment().await;
    let second = stop.asks(&core);
    a_moment().await;
    let start = starts(&core);
    a_moment().await;
    gate.release();
    in_time("the first stop", first).await??;
    in_time("the second stop", second).await??;
    let answer = in_time("the start", start).await??;
    assert!(says_that_it_waits(&answer), "{answer:?}");
    settle(&core).await?;
    waits_for_orders(&core, "at the end").await?;
    ends(&core).await
}

/// A retry that a stop takes back has failed, at the hook `start` and while it waits for the end
/// of the removal of `orders`.
#[tokio::test(start_paused = true)]
async fn p5_p9_a_stop_takes_back_a_retry() -> anyhow::Result<()> {
    for waits in [false, true] {
        let scripts = Scripts::new();
        let [orders, model] = ["orders", "big-orders"].map(|name| scripts.script(name));
        model.fail_next(Hook::Start, Error::permanent("no"));
        let core = builder(&scripts, DEFINITION).build().await?;
        assert!(core.start().await.is_err());
        settle(&core).await?;
        let gate = if waits {
            let gate = orders.hold(Hook::Stop);
            removes_orders(&core).await?;
            entered(&gate).await?;
            gate
        } else {
            model.hold(Hook::Start)
        };
        let asks = core.clone();
        let retry = tokio::spawn(async move { asks.retry_component("big-orders").await });
        if !waits {
            entered(&gate).await?;
        }
        a_moment().await;
        assert!(!retry.is_finished(), "{waits}: it waits");
        let stopped = StopOf::TheComponent.asks(&core);
        let answer = in_time("the retry", retry).await?;
        assert!(answer.is_err(), "{waits}");
        gate.release();
        let _ = in_time("the stop", stopped).await?;
        ends(&core).await?;
    }
    Ok(())
}

/// A shutdown ends the instance for good, so the answer does not name its next start.
#[tokio::test(start_paused = true)]
async fn p9_a_shutdown_takes_back_a_start_whose_hook_runs() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = rests(&scripts, false).await?;
    let gate = scripts.script("big-orders").hold(Hook::Start);
    let answer = starts(&core);
    entered(&gate).await?;
    let _ = in_time("the shutdown", core.shutdown()).await;
    let answer = in_time("the start", answer).await?;
    assert!(matches!(answer, Err(DrasiError::ShutDown)), "{answer:?}");
    Ok(())
}

/// [`DEFINITION`] with this setting of `big-orders`.
pub(super) fn with(setting: &str) -> String {
    let setting = format!("bootstrap: none, config: {{ {setting} }}");
    DEFINITION.replacen("bootstrap: none", &setting, 1)
}

/// `big-orders` has failed, and the object that it needs for a live setting could not be built.
async fn waits_for_a_retry(scripts: &Scripts, instance: &str) -> anyhow::Result<DrasiLib> {
    let model = scripts.script("big-orders");
    model.fail_next(Hook::Start, Error::permanent("no"));
    let definition = with("liveSetting: 1") + instance;
    let core = builder(scripts, &definition).build().await?;
    assert!(core.start().await.is_err());
    settle(&core).await?;
    model.fail_next(Hook::Initialize, Error::permanent("no room"));
    let change = Request::merge(yaml(&with("liveSetting: 2"))?);
    in_time("the change", core.apply(change).into_future()).await?;
    settle(&core).await?;
    let causes = core.needs_fixing().await?;
    let is_not_built = |it: &Cause| matches!(it.problem, Problem::UpdateNotBuilt { .. });
    assert!(causes.iter().any(is_not_built), "{causes:?}");
    Ok(core)
}

/// How a `stop` does not end well.
#[derive(Clone, Copy, Debug, PartialEq)]
enum StopFails {
    ForGood,
    /// It is cut at its time limit.
    AtItsLimit,
}

impl StopFails {
    /// The next `stop` fails like this. A held one ends when the gate is released.
    fn is_next(self, script: &Script) -> Option<Gate> {
        match self {
            Self::ForGood => {
                script.fail_next(Hook::Stop, Error::permanent("it is in use"));
                None
            }
            Self::AtItsLimit => Some(script.hold(Hook::Stop)),
        }
    }
}

/// The calls since this number of them, each with the place of its object.
fn since(script: &Script, before: usize) -> Vec<(Hook, usize)> {
    let objects = script.objects();
    let place = |object| {
        objects
            .iter()
            .position(|it| *it == object)
            .unwrap_or_default()
    };
    let calls = script.hooks().into_iter().skip(before);
    calls.map(|(hook, object)| (hook, place(object))).collect()
}

/// The new object panics at its `start`, and the `stop` after that fails.
#[tokio::test(start_paused = true)]
async fn p8_p12_a_retry_is_answered_when_the_new_object_cannot_be_stopped() -> anyhow::Result<()> {
    for fails in [StopFails::ForGood, StopFails::AtItsLimit] {
        let what = format!("{fails:?}");
        let scripts = Scripts::new();
        let limit = "instance: { cleanupTimeoutMs: 500 }\n";
        let core = waits_for_a_retry(&scripts, limit).await?;
        let model = scripts.script("big-orders");
        let before = model.hooks().len();
        model.panic_next(Hook::Start);
        let held = fails.is_next(&model);
        let retried = in_time("the retry", core.retry_component("big-orders")).await;
        assert!(retried.is_err(), "{what}");
        settle(&core).await?;
        assert_eq!(core.status().await?.change, ChangeStatus::Settled, "{what}");
        let causes = core.needs_fixing().await?;
        assert!(
            is_a_clean_up_of("big-orders", &causes),
            "{what}: {causes:?}"
        );

        // The next retry calls the `stop` again, and waits until the old object is gone.
        held.iter().for_each(Gate::release);
        model.fail_next(Hook::Dispose, Error::permanent("it is open"));
        let retried = in_time("the retry", core.retry_component("big-orders")).await;
        let error = retried.expect_err("the old object is not gone").to_string();
        assert!(error.contains("it is open"), "{what}: {error}");
        in_time("the retry", core.retry_component("big-orders")).await?;
        let (first, second, third) = (0, 2, 3);
        assert_eq!(
            since(&model, before),
            [
                (Hook::Build, second),
                (Hook::Initialize, second),
                (Hook::Start, second),
                (Hook::Stop, second),
                (Hook::Stop, second),
                (Hook::Dispose, first),
                (Hook::Dispose, first),
            ],
            "{what}"
        );
        // The panic damaged the new object, so there is one more.
        in_time("the retry", core.retry_component("big-orders")).await?;
        settle(&core).await?;
        let now = state(&core, "big-orders").await?;
        assert_eq!(now, LifecycleState::Running, "{what}");
        assert_eq!(core.needs_fixing().await?, [], "{what}");
        let started = since(&model, before);
        assert!(
            started.contains(&(Hook::Start, third)),
            "{what}: {started:?}"
        );
        ends(&core).await?;
    }
    Ok(())
}

/// The start of the new object fails for good, and its `stop` succeeds.
#[tokio::test(start_paused = true)]
async fn p9_a_retry_says_that_the_new_object_has_failed() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = waits_for_a_retry(&scripts, "").await?;
    let model = scripts.script("big-orders");
    model.fail_next(Hook::Start, Error::permanent("no again"));
    let retried = in_time("the retry", core.retry_component("big-orders")).await;
    let error = retried.expect_err("its start failed").to_string();
    assert!(error.contains("no again"), "{error}");
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Failed);
    ends(&core).await
}

/// [`DEFINITION`] with a setting of `big-orders` that needs another object.
fn with_kept_setting() -> anyhow::Result<GraphDefinition> {
    yaml(&with("keptSetting: 2"))
}

/// A person stopped `big-orders`, so a retry builds its new object and does not start it.
#[tokio::test(start_paused = true)]
async fn p9_a_retry_of_a_component_that_is_not_to_run_is_answered() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, DEFINITION).await?;
    let model = scripts.script("big-orders");
    in_time("the stop", core.stop_component("big-orders")).await?;
    model.fail_next(Hook::Initialize, Error::permanent("no room"));
    in_time("the change", core.apply(with_kept_setting()?).into_future()).await?;
    settle(&core).await?;
    model.fail_next(Hook::Initialize, Error::permanent("no room yet"));
    let retried = in_time("the retry", core.retry_component("big-orders")).await;
    let error = retried.expect_err("it is not built").to_string();
    assert!(error.contains("no room yet"), "{error}");
    in_time("the retry", core.retry_component("big-orders")).await?;
    settle(&core).await?;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Stopped);
    assert_eq!(core.needs_fixing().await?, []);
    assert_eq!(model.count(Hook::Start), 1);
    ends(&core).await
}

/// The `stop` for the exchange fails for good when the new object is ready.
#[tokio::test(start_paused = true)]
async fn p8_p12_a_retry_is_answered_when_the_old_object_cannot_be_stopped() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, DEFINITION).await?;
    let model = scripts.script("big-orders");
    model.fail_next(Hook::Initialize, Error::permanent("no room"));
    let change = core.apply(Request::merge(with_kept_setting()?));
    in_time("the change", change.into_future()).await?;
    settle(&core).await?;
    // The first retry builds the new object, and the others call the `stop` again.
    for _ in 0..3 {
        model.fail_next(Hook::Stop, Error::permanent("it is in use"));
        let retried = in_time("the retry", core.retry_component("big-orders")).await;
        let error = retried.expect_err("it is not stopped").to_string();
        assert!(error.contains("it is in use"), "{error}");
        settle(&core).await?;
        assert_eq!(core.status().await?.change, ChangeStatus::Settled);
        let causes = core.needs_fixing().await?;
        assert!(is_a_clean_up_of("big-orders", &causes), "{causes:?}");
    }
    model.fail_next(Hook::Start, Error::permanent("no"));
    let retried = in_time("the retry", core.retry_component("big-orders")).await;
    assert!(retried.is_err(), "the new object has failed");
    in_time("the retry", core.retry_component("big-orders")).await?;
    let now = state(&core, "big-orders").await?;
    assert_eq!(now, LifecycleState::Running);
    ends(&core).await
}

/// A panic damaged the object, and the first start of the next one fails.
#[tokio::test(start_paused = true)]
async fn p9_a_start_says_that_the_object_after_a_damaged_one_has_failed() -> anyhow::Result<()> {
    for retries in [false, true] {
        let scripts = Scripts::new();
        let model = scripts.script("big-orders");
        model.panic_next(Hook::Start);
        let core = builder(&scripts, DEFINITION).build().await?;
        assert!(core.start().await.is_err());
        settle(&core).await?;
        model.fail_next(Hook::Start, Error::permanent("no again"));
        let failed = if retries {
            in_time("the retry", core.retry_component("big-orders"))
                .await
                .err()
        } else {
            in_time("the start", starts(&core)).await?.err()
        };
        let error = failed.expect("the start failed").to_string();
        assert!(error.contains("no again"), "{error}");
        // The request has started it once.
        assert_eq!(model.count(Hook::Start), 2);
        ends(&core).await?;
    }
    Ok(())
}

/// `big-orders` lost its place at `orders` while it was stopped.
async fn lost_its_place(scripts: &Scripts) -> anyhow::Result<DrasiLib> {
    let small = DEFINITION.replacen("orders: { kind", SMALL_BUFFER, 1);
    let core = started(scripts, &small).await?;
    in_time("the stop", core.stop_component("big-orders")).await?;
    for number in 1..=4 {
        push(&scripts.script("orders"), number).await?;
    }
    Ok(core)
}

/// The component has begun, and its failure is the answer.
fn says_too_slow(error: &DrasiError) -> bool {
    matches!(error, DrasiError::OperationFailed { reason, .. } if reason.contains("too slow"))
}

/// The first start ends in that error, and the second one begins again (G9).
async fn two_starts_after_a_lost_place() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = lost_its_place(&scripts).await?;
    let first = in_time("the start", starts(&core)).await?;
    let error = first.expect_err("it lost its place");
    assert!(says_too_slow(&error), "{error}");
    settle(&core).await?;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Failed);
    let second = in_time("the start", starts(&core)).await??;
    assert_eq!(second, Started::Running);
    settle(&core).await?;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
    ends(&core).await
}

#[tokio::test(start_paused = true)]
async fn g9_a_start_that_ends_in_the_error_of_a_lost_place_says_so() -> anyhow::Result<()> {
    two_starts_after_a_lost_place().await
}

/// The same while the tasks run side by side.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn g9_a_start_says_so_on_four_threads() -> anyhow::Result<()> {
    for _ in 0..20 {
        two_starts_after_a_lost_place().await?;
    }
    Ok(())
}

/// `big-orders` has failed, and it lost its place at `orders` after that. With `gets_an_object` it
/// waits for another object too, which keeps the data.
#[tokio::test(start_paused = true)]
async fn g9_a_retry_that_ends_in_the_error_of_a_lost_place_says_so() -> anyhow::Result<()> {
    for gets_an_object in [false, true] {
        let what = format!("{gets_an_object}");
        let scripts = Scripts::new();
        let small = |setting| with(setting).replacen("orders: { kind", SMALL_BUFFER, 1);
        let core = started(&scripts, &small("liveSetting: 1")).await?;
        let [orders, model] = ["orders", "big-orders"].map(|name| scripts.script(name));
        model.fail_next(Hook::Step, Error::permanent("no"));
        push(&orders, 1).await?;
        wait_status(&core, "big-orders", LifecycleState::Failed).await;
        for number in 2..=5 {
            push(&orders, number).await?;
        }
        if gets_an_object {
            model.fail_next(Hook::Initialize, Error::permanent("no room"));
            let change = Request::merge(yaml(&small("liveSetting: 2"))?);
            in_time("the change", core.apply(change).into_future()).await?;
        }
        settle(&core).await?;
        let retried = in_time("the retry", core.retry_component("big-orders")).await;
        let error = retried.expect_err("it lost its place").to_string();
        assert!(error.contains("too slow"), "{what}: {error}");
        settle(&core).await?;
        let now = state(&core, "big-orders").await?;
        assert_eq!(now, LifecycleState::Failed, "{what}");
        in_time("the retry", core.retry_component("big-orders")).await?;
        settle(&core).await?;
        let now = state(&core, "big-orders").await?;
        assert_eq!(now, LifecycleState::Running, "{what}");
        ends(&core).await?;
    }
    Ok(())
}

/// `orders` and `big-orders` leave together, and `email` reads `big-orders`.
#[tokio::test(start_paused = true)]
async fn p5_a_reader_is_blocked_when_everything_before_it_leaves() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, DEFINITION).await?;
    let removal = core.apply(Request::removal("orders").remove("big-orders"));
    in_time("the removal", removal.into_future()).await?;
    settle(&core).await?;
    assert_eq!(state(&core, "email").await?, LifecycleState::Blocked);
    in_time("the change", core.apply(yaml(DEFINITION)?).into_future()).await?;
    settle(&core).await?;
    assert_eq!(state(&core, "email").await?, LifecycleState::Running);
    ends(&core).await
}

/// `orders` comes back while the new object of `big-orders` is built, and that build fails at its
/// time limit. So `big-orders` goes on with the object that it has (`canAutoStart`).
#[tokio::test(start_paused = true)]
async fn p13_a_reader_goes_on_with_its_object_when_the_next_one_is_not_built() -> anyhow::Result<()>
{
    let scripts = Scripts::new();
    let limited = DEFINITION.to_owned() + "instance: { constructionTimeoutMs: 500 }\n";
    let core = started(&scripts, &limited).await?;
    let model = scripts.script("big-orders");
    model.fail_next(Hook::Initialize, Error::permanent("no room"));
    let mut kept = with_kept_setting()?;
    kept.sources.clear();
    let change = core.apply(Request::merge(kept).remove("orders"));
    in_time("the change", change.into_future()).await?;
    settle(&core).await?;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Blocked);
    let builds = model.hold(Hook::Initialize);
    let retry = tokio::spawn({
        let core = core.clone();
        async move { core.retry_component("big-orders").await }
    });
    entered(&builds).await?;
    let back = core.apply(Request::merge(yaml(ONLY_ORDERS)?)).into_future();
    in_time("the change", back).await?;
    wait_status(&core, "orders", LifecycleState::Running).await;
    assert!(in_time("the retry", retry).await?.is_err());
    settle(&core).await?;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
    let causes = core.needs_fixing().await?;
    assert!(
        matches!(&causes[..], [it] if matches!(it.problem, Problem::UpdateNotBuilt { .. })),
        "{causes:?}"
    );
    ends(&core).await
}

/// The `stop` of `orders` does not end well, and the graph calls it again by itself.
#[derive(Clone, Copy, Debug)]
pub(super) enum StopsLater {
    ItIsBusy,
    AtItsLimit,
}

/// `orders` is removed, and the first call of its `stop` has failed. The next one can be held by
/// this gate.
pub(super) async fn cannot_leave_yet(
    core: &DrasiLib,
    orders: &Script,
    how: StopsLater,
) -> anyhow::Result<Option<Gate>> {
    let gate = match how {
        StopsLater::ItIsBusy => {
            orders.fail_next(Hook::Stop, Error::retryable("busy"));
            None
        }
        StopsLater::AtItsLimit => Some(orders.hold(Hook::Stop)),
    };
    removes_orders(core).await?;
    wait_status(core, "big-orders", LifecycleState::Blocked).await;
    called(orders, Hook::Stop, 1).await?;
    let id = core.component("orders").await?.id;
    let mut observed = core.graph_control()?.subscribe_observed();
    let failed = observed.wait_for(|graph| graph.components[&id].failure.is_some());
    in_time("the failure", failed).await?;
    Ok(gate)
}

/// A snapshot gives `orders` back under its ID before it could leave.
#[tokio::test(start_paused = true)]
async fn p5_p12_a_reader_starts_again_when_the_removal_of_its_sender_is_undone(
) -> anyhow::Result<()> {
    for how in [StopsLater::ItIsBusy, StopsLater::AtItsLimit] {
        for limit in [None, Some(Duration::from_secs(3600))] {
            let what = format!("{how:?} {limit:?}");
            let scripts = Scripts::new();
            let limited = DEFINITION.to_owned() + "instance: { cleanupTimeoutMs: 500 }\n";
            let core = started(&scripts, &limited).await?;
            core.save_snapshot("before").await?;
            let orders = scripts.script("orders");
            let gate = cannot_leave_yet(&core, &orders, how).await?;
            let change = core.apply_snapshot("before");
            let change = match limit {
                Some(limit) => change.all_or_nothing(limit),
                None => change,
            };
            in_time("the change", change.into_future()).await?;
            gate.iter().for_each(Gate::release);
            settle(&core).await?;
            for name in ["orders", "big-orders", "email"] {
                let now = state(&core, name).await?;
                assert_eq!(now, LifecycleState::Running, "{what}: {name}");
            }
            assert_eq!(core.status().await?.change, ChangeStatus::Settled, "{what}");
            assert_eq!(core.needs_fixing().await?, [], "{what}");
            ends(&core).await?;
        }
    }
    Ok(())
}

/// The graph had given the clean-up up when the snapshot came. Only `orders` waits for a retry
/// then.
#[tokio::test(start_paused = true)]
async fn p5_a_reader_starts_again_when_a_removal_that_was_given_up_is_undone() -> anyhow::Result<()>
{
    for limit in [None, Some(Duration::from_secs(3600))] {
        let what = format!("{limit:?}");
        let scripts = Scripts::new();
        let core = started(&scripts, DEFINITION).await?;
        core.save_snapshot("before").await?;
        let orders = scripts.script("orders");
        orders.fail_next(Hook::Stop, Error::permanent("no"));
        removes_orders(&core).await?;
        settle(&core).await?;
        let now = state(&core, "big-orders").await?;
        assert_eq!(now, LifecycleState::Blocked, "{what}");
        let change = core.apply_snapshot("before");
        let change = match limit {
            Some(limit) => change.all_or_nothing(limit),
            None => change,
        };
        in_time("the change", change.into_future()).await?;
        settle(&core).await?;
        let now = state(&core, "big-orders").await?;
        assert_eq!(now, LifecycleState::Running, "{what}");
        in_time("the retry", core.retry_component("orders")).await?;
        settle(&core).await?;
        assert_eq!(
            state(&core, "orders").await?,
            LifecycleState::Running,
            "{what}"
        );
        assert_eq!(core.needs_fixing().await?, [], "{what}");
        // The graph tries `orders` again by itself, as each component that it has.
        in_time("the stop", core.stop_component("orders")).await?;
        orders.fail_next(Hook::Start, Error::retryable("busy"));
        let answer = in_time("the start", core.start_component("orders")).await;
        assert!(answer.is_err(), "{what}: {answer:?}");
        settle(&core).await?;
        assert_eq!(
            state(&core, "orders").await?,
            LifecycleState::Running,
            "{what}"
        );
        ends(&core).await?;
    }
    Ok(())
}

#[derive(Settings)]
pub(super) struct NoSettings {}

/// A source of another kind than `orders`. It sends one order.
pub(super) struct OneOrder;

impl Component for OneOrder {
    type Settings = NoSettings;
    const KIND: &'static str = "test.source/one-order";
    fn ports(_: &NoSettings, ports: &mut Ports) -> Result<()> {
        ports.output("out").schema(Schema::node("Order"));
        Ok(())
    }
    fn build(_: NoSettings, _: &Build) -> Result<Self> {
        Ok(Self)
    }
    fn into_object(self) -> drasi_contracts::contract::ComponentObject {
        drasi_contracts::contract::ComponentObject::Source(Box::new(self))
    }
}

impl Source for OneOrder {
    async fn run(&self, out: &Outputs) -> Result<()> {
        let order = Change::insert(Node::new("Order", "1"));
        out.push("out", order).await?;
        std::future::pending().await
    }
}

/// Who starts `big-orders`, which has never run, while its sender is replaced.
#[derive(Clone, Copy, Debug, PartialEq)]
enum StartOf {
    /// A person, when its first start has failed.
    APerson,
    /// The graph, when the object of `email` is built (rule 15).
    TheGraph,
    /// The graph, and its hook `start` runs when the change comes.
    BeforeTheChange,
}

/// `orders` gets another kind, so it leaves and another component comes under its name.
#[tokio::test(start_paused = true)]
async fn p5_a_reader_that_never_ran_begins_at_the_new_sender_of_that_name() -> anyhow::Result<()> {
    for by in [StartOf::APerson, StartOf::TheGraph, StartOf::BeforeTheChange] {
        for hook in [Hook::Stop, Hook::Dispose] {
            let what = format!("{by:?} {hook:?}");
            let scripts = Scripts::new();
            let [orders, model, email] =
                ["orders", "big-orders", "email"].map(|name| scripts.script(name));
            let first = match by {
                StartOf::APerson => DEFINITION,
                _ => ONLY_ORDERS,
            };
            if by == StartOf::APerson {
                model.fail_next(Hook::Start, Error::permanent("no"));
            }
            let core = builder(&scripts, first).with_component::<OneOrder>();
            let core = core.build().await?;
            assert_eq!(core.start().await.is_err(), by == StartOf::APerson);
            settle(&core).await?;
            let held = match by {
                StartOf::APerson => None,
                StartOf::TheGraph => Some(email.hold(Hook::Initialize)),
                StartOf::BeforeTheChange => Some(model.hold(Hook::Start)),
            };
            if let Some(held) = &held {
                in_time("the change", core.apply(yaml(DEFINITION)?).into_future()).await?;
                entered(held).await?;
                a_moment().await;
            }
            let begun = model.count(Hook::Start);
            let leaves = orders.hold(hook);
            let other = yaml(&DEFINITION.replacen("test.source/scripted", OneOrder::KIND, 1))?;
            in_time("the change", core.apply(other).into_future()).await?;
            a_moment().await;
            if by == StartOf::BeforeTheChange {
                // `orders` leaves when this one has stopped again.
                held.iter().for_each(Gate::release);
            }
            entered(&leaves).await?;
            let answer = (by == StartOf::APerson).then(|| starts(&core));
            held.iter().for_each(Gate::release);
            a_moment().await;
            assert_eq!(model.count(Hook::Start), begun, "{what}: at the old one");
            leaves.release();
            if let Some(answer) = answer {
                let answer = in_time("the start", answer).await??;
                assert_eq!(answer, Started::Running, "{what}");
            }
            settle(&core).await?;
            let now = state(&core, "big-orders").await?;
            assert_eq!(now, LifecycleState::Running, "{what}");
            assert_eq!(core.needs_fixing().await?, [], "{what}");
            in_time("the order", model.wait_records(1))
                .await
                .map_err(anyhow::Error::msg)?;
            ends(&core).await?;
        }
    }
    Ok(())
}

/// A change adds `orders` again, as another component, while the clean-up of the old one has
/// failed. That one is called again and fails again, and the graph tries it once more or gives up.
#[tokio::test(start_paused = true)]
async fn p5_p13_a_reader_waits_for_the_clean_up_of_a_sender_whose_name_comes_back(
) -> anyhow::Result<()> {
    for gives_up in [false, true] {
        for asks in [false, true] {
            let what = format!("{gives_up} {asks}");
            let scripts = Scripts::new();
            let limit = if gives_up { 1 } else { 2 };
            let limited = format!("{DEFINITION}instance: {{ retryLimit: {limit} }}\n");
            let core = started(&scripts, &limited).await?;
            let [orders, model] = ["orders", "big-orders"].map(|name| scripts.script(name));
            let old = core.component("orders").await?.id;
            cannot_leave_yet(&core, &orders, StopsLater::ItIsBusy).await?;
            orders.fail_next(Hook::Stop, Error::retryable("busy still"));
            let back = core.apply(Request::merge(yaml(ONLY_ORDERS)?)).into_future();
            in_time("the change", back).await?;
            called(&orders, Hook::Stop, 2).await?;
            a_moment().await;
            let now = state(&core, "big-orders").await?;
            assert_eq!(now, LifecycleState::Blocked, "{what}");
            let (change, causes) = (core.status().await?.change, core.needs_fixing().await?);
            if gives_up {
                assert_eq!(change, ChangeStatus::Settled, "{what}");
                assert!(is_a_clean_up_of("orders", &causes), "{what}: {causes:?}");
                let held = &causes[0].holds_back;
                assert!(held.iter().any(|it| it == "big-orders"), "{what}: {held:?}");
            } else {
                assert_eq!(change, ChangeStatus::Changing, "{what}");
                assert_eq!(causes, [], "{what}");
            }
            if asks {
                let answer = in_time("the start", starts(&core)).await??;
                assert_eq!(answer, Started::Waiting(causes), "{what}");
            }
            assert_eq!(model.count(Hook::Start), 1, "{what}");
            if gives_up {
                in_time("the retry", core.retry_component("orders")).await?;
            }
            settle(&core).await?;
            assert_ne!(core.component("orders").await?.id, old, "{what}");
            let now = state(&core, "big-orders").await?;
            assert_eq!(now, LifecycleState::Running, "{what}");
            assert_eq!(core.needs_fixing().await?, [], "{what}");
            ends(&core).await?;
        }
    }
    Ok(())
}

/// An all-or-nothing change of `email` comes while the clean-up of `orders` has failed.
#[tokio::test(start_paused = true)]
async fn p5_a_reader_stays_blocked_when_another_change_comes_during_the_removal(
) -> anyhow::Result<()> {
    for limit in [None, Some(Duration::from_secs(3600))] {
        let what = format!("{limit:?}");
        let scripts = Scripts::new();
        let core = started(&scripts, DEFINITION).await?;
        let [orders, model] = ["orders", "big-orders"].map(|name| scripts.script(name));
        cannot_leave_yet(&core, &orders, StopsLater::ItIsBusy).await?;
        let since = core.graph_control()?.inspector().snapshot().sequence;
        let email = DEFINITION.replacen(
            "bootstrap: none, inputs: [big-orders]",
            "bootstrap: none, inputs: [big-orders], config: { keptSetting: 2 }",
            1,
        );
        let mut email = yaml(&email)?;
        email.sources.clear();
        let change = core.apply(Request::merge(email));
        let change = match limit {
            Some(limit) => change.all_or_nothing(limit),
            None => change,
        };
        in_time("the change", change.into_future()).await?;
        settle(&core).await?;
        assert_eq!(
            states(&core, since).await?,
            [LifecycleState::Blocked],
            "{what}"
        );
        assert_eq!(model.count(Hook::Start), 1, "{what}");
        waits_for_orders(&core, &what).await?;
        ends(&core).await?;
    }
    Ok(())
}

/// `big-orders` is not to run. It is Blocked while `orders` leaves, and Stopped when that has
/// ended: `orders` came back, or another one has its name.
#[tokio::test(start_paused = true)]
async fn p5_a_reader_that_is_not_to_run_is_stopped_again_after_the_removal() -> anyhow::Result<()> {
    for comes_back in [true, false] {
        for has_run in [true, false] {
            let what = format!("{comes_back} {has_run}");
            let scripts = Scripts::new();
            let definition = if has_run {
                DEFINITION.to_owned()
            } else {
                DEFINITION.replacen("inputs: [orders]", "inputs: [orders], autoStart: false", 1)
            };
            let core = builder(&scripts, &definition).with_component::<OneOrder>();
            let core = core.build().await?;
            core.start().await?;
            settle(&core).await?;
            core.save_snapshot("before").await?;
            if has_run {
                in_time("the stop", core.stop_component("big-orders")).await?;
            }
            let orders = scripts.script("orders");
            if comes_back {
                cannot_leave_yet(&core, &orders, StopsLater::ItIsBusy).await?;
                in_time("the change", core.apply_snapshot("before").into_future()).await?;
            } else {
                let gate = orders.hold(Hook::Stop);
                let other = definition.replacen("test.source/scripted", OneOrder::KIND, 1);
                in_time("the change", core.apply(yaml(&other)?).into_future()).await?;
                entered(&gate).await?;
                a_moment().await;
                let now = state(&core, "big-orders").await?;
                assert_eq!(now, LifecycleState::Blocked, "{what}");
                gate.release();
            }
            settle(&core).await?;
            let now = state(&core, "big-orders").await?;
            assert_eq!(now, LifecycleState::Stopped, "{what}");
            ends(&core).await?;
        }
    }
    Ok(())
}

/// The `stop` of `orders` has failed for good before a change gives its name to another one, so
/// its removal waits from the begin.
#[tokio::test(start_paused = true)]
async fn p5_a_reader_is_blocked_when_the_removal_of_its_sender_waits_from_the_begin(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = builder(&scripts, DEFINITION).with_component::<OneOrder>();
    let core = core.build().await?;
    core.start().await?;
    settle(&core).await?;
    in_time("the stop", core.stop_component("big-orders")).await?;
    let orders = scripts.script("orders");
    orders.fail_next(Hook::Stop, Error::permanent("no"));
    let stopped = in_time("the stop", core.stop_component("orders")).await;
    assert!(stopped.is_err());
    let other = yaml(&DEFINITION.replacen("test.source/scripted", OneOrder::KIND, 1))?;
    in_time("the change", core.apply(other).into_future()).await?;
    settle(&core).await?;
    let now = state(&core, "big-orders").await?;
    assert_eq!(now, LifecycleState::Blocked);
    let causes = core.needs_fixing().await?;
    assert!(is_a_clean_up_of("orders", &causes), "{causes:?}");
    let answer = in_time("the start", starts(&core)).await??;
    assert_eq!(answer, Started::Waiting(causes));
    in_time("the retry", core.retry_component("orders")).await?;
    settle(&core).await?;
    let now = state(&core, "big-orders").await?;
    assert_eq!(now, LifecycleState::Running);
    ends(&core).await
}

/// Another `email` waits for the name of one that cannot leave. The same change removes `orders`,
/// and that leaves at once. So a start of its reader waits for it, and not for the name.
#[tokio::test(start_paused = true)]
async fn p5_a_start_waits_for_a_sender_that_left_while_a_name_is_taken() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, DEFINITION).await?;
    in_time("the stop", core.stop_component("big-orders")).await?;
    let [orders, email] = ["orders", "email"].map(|name| scripts.script(name));
    email.fail_next(Hook::Stop, Error::permanent("no"));
    let removal = core.apply(Request::removal("email")).into_future();
    in_time("the removal", removal).await?;
    settle(&core).await?;
    let mut without_orders = yaml(DEFINITION)?;
    without_orders.sources.clear();
    in_time("the change", core.apply(without_orders).into_future()).await?;
    settle(&core).await?;
    assert_eq!(disposed_with(&orders), [Data::Erase]);
    let answer = in_time("the start", starts(&core)).await??;
    assert!(says_that_it_waits(&answer), "{answer:?}");
    in_time("the retry", core.retry_component("email")).await?;
    settle(&core).await?;
    waits_for_orders(&core, "at the end").await?;
    ends(&core).await
}

/// A snapshot, as an all-or-nothing change, gives `orders` back and `big-orders` another setting.
/// It is not applied before `big-orders` has started with that, and is put back when it cannot.
#[tokio::test(start_paused = true)]
async fn p5_u5_a_change_that_brings_the_sender_back_waits_for_the_start_of_its_reader(
) -> anyhow::Result<()> {
    for given_up in [false, true] {
        for can_start in [true, false] {
            let what = format!("{given_up} {can_start}");
            let scripts = Scripts::new();
            let core = started(&scripts, &with("keptSetting: 1")).await?;
            core.save_snapshot("before").await?;
            let later = Request::merge(yaml(&with("keptSetting: 2"))?);
            in_time("the change", core.apply(later).into_future()).await?;
            settle(&core).await?;
            let [orders, model] = ["orders", "big-orders"].map(|name| scripts.script(name));
            if given_up {
                orders.fail_next(Hook::Stop, Error::permanent("no"));
                removes_orders(&core).await?;
                settle(&core).await?;
            } else {
                cannot_leave_yet(&core, &orders, StopsLater::ItIsBusy).await?;
            }
            if !can_start {
                model.fail_next(Hook::Start, Error::permanent("no"));
            }
            let change = core.apply_snapshot("before");
            let change = change.all_or_nothing(Duration::from_secs(3600));
            let revision = in_time("the change", change.into_future()).await?.revision;
            let settled = in_time("the end of the change", core.settled(revision)).await?;
            settle(&core).await?;
            if can_start {
                assert_eq!(settled.ended, ChangeEnd::Applied, "{what}");
                let now = state(&core, "big-orders").await?;
                assert_eq!(now, LifecycleState::Running, "{what}");
                ends(&core).await?;
                continue;
            }
            let ended = settled.ended;
            let is_put_back = matches!(
                &ended,
                ChangeEnd::PutBack { reason: PutBackReason::Failed { component, .. }, .. }
                    if component == "big-orders"
            );
            assert!(is_put_back, "{what}: {ended:?}");
            // The object from before does not start at the `orders` that leaves again.
            assert_eq!(model.count(Hook::Start), 3, "{what}");
            let now = state(&core, "big-orders").await?;
            assert_eq!(now, LifecycleState::Blocked, "{what}");
            if given_up {
                let causes = core.needs_fixing().await?;
                assert!(is_a_clean_up_of("orders", &causes), "{what}: {causes:?}");
                in_time("the retry", core.retry_component("orders")).await?;
                settle(&core).await?;
            }
            waits_for_orders(&core, &what).await?;
            ends(&core).await?;
        }
    }
    Ok(())
}

/// An all-or-nothing change is applied while the clean-up of `orders` has failed: the `start` of
/// the new `email` takes long, and the graph calls the `stop` of `orders` again meanwhile.
#[tokio::test(start_paused = true)]
async fn p5_a_removal_stays_one_while_another_change_is_applied() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, DEFINITION).await?;
    let [orders, email] = ["orders", "email"].map(|name| scripts.script(name));
    cannot_leave_yet(&core, &orders, StopsLater::ItIsBusy).await?;
    let since = core.graph_control()?.inspector().snapshot().sequence;
    let gate = email.hold(Hook::Start);
    let next = DEFINITION.replacen(
        "bootstrap: none, inputs: [big-orders]",
        "bootstrap: none, inputs: [big-orders], config: { keptSetting: 2 }",
        1,
    );
    let mut next = yaml(&next)?;
    next.sources.clear();
    let change = core.apply(Request::merge(next));
    let change = change.all_or_nothing(Duration::from_secs(3600));
    in_time("the change", change.into_future()).await?;
    entered(&gate).await?;
    called(&orders, Hook::Stop, 2).await?;
    wait_status(&core, "orders", LifecycleState::Stopped).await;
    // Nobody starts it any more, a person neither.
    let asks = core.clone();
    let start = tokio::spawn(async move { asks.start_component("orders").await });
    a_moment().await;
    assert_eq!(state(&core, "orders").await?, LifecycleState::Stopped);
    gate.release();
    let answer = in_time("the start", start).await?;
    assert!(answer.is_err(), "{answer:?}");
    assert!(!StopOf::TheComponent.took_it_back(&answer), "{answer:?}");
    settle(&core).await?;
    assert_eq!(orders.count(Hook::Start), 1);
    assert_eq!(states(&core, since).await?, [LifecycleState::Blocked]);
    waits_for_orders(&core, "at the end").await?;
    ends(&core).await
}
