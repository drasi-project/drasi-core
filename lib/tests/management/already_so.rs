// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! P9 of `lib/spec/rules/computation-graph.md`: a request for what is already so succeeds. No
//! function of a component is called for it, and a host hears nothing of it. Through the public
//! API of DrasiLib only.

use std::{future::IntoFuture as _, pin::pin, time::Duration};

use drasi_contracts::contract::prelude::*;
use drasi_lib::{
    graph::LifecycleState,
    management::Request,
    status::{LogSelector, Started},
    DrasiError, DrasiLib,
};
use drasi_scripted_components::{Gate, Hook, Scripts};
use futures::Stream;
use tokio::task::JoinHandle;

use super::answers::{a_moment, ends, removes_orders};
use crate::support::scripted_instance::{
    builder, entered, in_time, settle, started, state, yaml, DEFINITION,
};

const ONLY_ORDERS: &str = "
version: 1
sources: { orders: { kind: test.source/scripted } }
";

/// What a person asks for one component.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Asks {
    Start,
    Stop,
}

impl Asks {
    /// The answer. A start says that the component runs.
    async fn of(self, core: &DrasiLib, name: &str) -> drasi_lib::Result<()> {
        match self {
            Self::Start => assert_eq!(core.start_component(name).await?, Started::Running),
            Self::Stop => core.stop_component(name).await?,
        }
        Ok(())
    }
}

fn starts(core: &DrasiLib, name: &'static str) -> JoinHandle<drasi_lib::Result<Started>> {
    let core = core.clone();
    tokio::spawn(async move { core.start_component(name).await })
}

/// What is so already when a person asks for it.
#[derive(Clone, Copy, Debug)]
enum So {
    Runs,
    IsStopped,
    /// It waits for its sender, and is not to run.
    IsBlocked,
    /// It waits for a secret store, and is not to run.
    IsNotBuilt,
    /// Its object is built now, and it is not to run.
    IsBeingBuilt,
}

impl So {
    const EACH: [Self; 5] = [
        Self::Runs,
        Self::IsStopped,
        Self::IsBlocked,
        Self::IsNotBuilt,
        Self::IsBeingBuilt,
    ];

    fn asks(self) -> Asks {
        match self {
            Self::Runs => Asks::Start,
            _ => Asks::Stop,
        }
    }

    fn state(self) -> LifecycleState {
        match self {
            Self::Runs => LifecycleState::Running,
            Self::IsStopped => LifecycleState::Stopped,
            Self::IsBlocked => LifecycleState::Blocked,
            Self::IsNotBuilt => LifecycleState::Pending,
            Self::IsBeingBuilt => LifecycleState::Creating,
        }
    }

    /// An instance in which it is so for `big-orders`, and what holds its build.
    async fn instance(self, scripts: &Scripts) -> anyhow::Result<(DrasiLib, Option<Gate>)> {
        let mut builds = None;
        let core = match self {
            Self::IsBeingBuilt => {
                let core = started(scripts, ONLY_ORDERS).await?;
                let build = scripts.script("big-orders").hold(Hook::Initialize);
                in_time("the change", core.apply(yaml(DEFINITION)?).into_future()).await?;
                entered(&build).await?;
                builds = Some(build);
                core
            }
            Self::IsNotBuilt => {
                let secret =
                    "continuous-model/scripted, config: { password: '${secret:vault/key}' }";
                let text = DEFINITION.replace("continuous-model/scripted", secret);
                started(scripts, &text).await?
            }
            Self::Runs | Self::IsStopped | Self::IsBlocked => started(scripts, DEFINITION).await?,
        };
        if matches!(self, Self::IsBlocked) {
            removes_orders(&core).await?;
            settle(&core).await?;
        }
        if self.asks() == Asks::Stop {
            in_time("the first stop", core.stop_component("big-orders")).await?;
        }
        a_moment().await;
        assert_eq!(state(&core, "big-orders").await?, self.state());
        Ok((core, builds))
    }
}

/// Nothing more comes, and each task has done what it can: the clock is paused.
async fn is_quiet(stream: &mut (impl Stream + Unpin)) -> bool {
    let next = tokio::time::timeout(Duration::from_millis(1), stream.next());
    next.await.is_err()
}

/// Each request comes twice. The component stays as it is.
#[tokio::test(start_paused = true)]
async fn p9_nobody_hears_of_a_request_for_what_is_already_so() -> anyhow::Result<()> {
    for so in So::EACH {
        let scripts = Scripts::new();
        let (core, builds) = so.instance(&scripts).await?;
        let reads = async || {
            let info = serde_json::to_value(core.component("big-orders").await?)?;
            anyhow::Ok((info, core.configuration()?.revision))
        };
        let mut status = pin!(core.watch());
        while !is_quiet(&mut status).await {}
        let its_log = LogSelector::Component("big-orders".to_owned());
        let mut log = pin!(core.logs(its_log).await?);
        while !is_quiet(&mut log).await {}
        let (before, mark) = (reads().await?, scripts.mark());

        for _ in 0..2 {
            in_time("the request", so.asks().of(&core, "big-orders")).await?;
        }
        assert!(is_quiet(&mut status).await, "{so:?}: a status");
        assert!(is_quiet(&mut log).await, "{so:?}: a log line");
        assert_eq!(scripts.calls_since(mark), [], "{so:?}");
        assert_eq!(reads().await?, before, "{so:?}");

        builds.iter().for_each(Gate::release);
        settle(&core).await?;
        ends(&core).await?;
    }
    Ok(())
}

/// Who began the start that goes on.
#[derive(Clone, Copy, Debug)]
enum Began {
    ThePerson,
    TheInstance,
}

/// `start` of `orders` goes on. A person asks for a start once more, and both come to the same:
/// it succeeds, or it ends at its time limit.
#[tokio::test(start_paused = true)]
async fn p9_a_start_during_a_start_comes_to_the_same() -> anyhow::Result<()> {
    let text = format!("{DEFINITION}instance: {{ activationTimeoutMs: 1000, retryLimit: 0 }}\n");
    for began in [Began::ThePerson, Began::TheInstance] {
        for fails in [false, true] {
            let what = format!("{began:?} {fails}");
            let scripts = Scripts::new();
            let orders = scripts.script("orders");
            let core = builder(&scripts, &text).build().await?;
            if matches!(began, Began::ThePerson) {
                in_time("the start", core.start()).await?;
                settle(&core).await?;
                in_time("the stop", core.stop_component("orders")).await?;
            }
            let before = orders.count(Hook::Start);
            let hook = orders.hold(Hook::Start);
            let instance = core.clone();
            let first = match began {
                Began::ThePerson => starts(&core, "orders"),
                Began::TheInstance => {
                    tokio::spawn(async move { instance.start().await.map(|()| Started::Running) })
                }
            };
            entered(&hook).await?;
            let second = starts(&core, "orders");
            a_moment().await;
            assert!(!second.is_finished(), "{what}: `start` goes on");
            if !fails {
                hook.release();
            }
            let second = in_time("the second start", second).await?;
            let first = in_time("the first start", first).await?;
            if fails {
                let said = second.expect_err("it has failed").to_string();
                assert!(said.contains("timeout"), "{what}: {said}");
                let of_the_first = first.expect_err("it has failed").to_string();
                if matches!(began, Began::ThePerson) {
                    assert_eq!(of_the_first, said, "{what}");
                }
            } else {
                let both = (first?, second?);
                assert_eq!(both, (Started::Running, Started::Running), "{what}");
            }
            settle(&core).await?;
            assert_eq!(orders.count(Hook::Start), before + 1, "{what}");
            ends(&core).await?;
        }
    }
    Ok(())
}

/// A stop comes while `start` goes on. It takes back both requests.
#[tokio::test(start_paused = true)]
async fn p9_a_stop_takes_back_a_start_that_had_joined_another() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, DEFINITION).await?;
    in_time("the stop", core.stop_component("orders")).await?;
    let hook = scripts.script("orders").hold(Hook::Start);
    let first = starts(&core, "orders");
    entered(&hook).await?;
    let second = starts(&core, "orders");
    a_moment().await;
    in_time("the stop", core.stop_component("orders")).await?;
    for start in [first, second] {
        let answer = in_time("a start", start).await?;
        let reason = match &answer {
            Err(DrasiError::OperationFailed { reason, .. }) => reason.as_str(),
            _ => "",
        };
        let says = "a later request stopped the component";
        assert_eq!(reason, says, "{answer:?}");
    }
    assert_eq!(state(&core, "orders").await?, LifecycleState::Stopped);
    ends(&core).await
}

/// The instance does not run. A start records that `orders` is to run, and a stop that it is not.
#[tokio::test(start_paused = true)]
async fn p9_each_request_twice_while_the_instance_does_not_run() -> anyhow::Result<()> {
    for has_run in [false, true] {
        let scripts = Scripts::new();
        let core = builder(&scripts, DEFINITION).build().await?;
        if has_run {
            in_time("the start", core.start()).await?;
            settle(&core).await?;
            in_time("the stop", core.stop()).await?;
        }
        let mark = scripts.mark();
        for asks in [Asks::Stop, Asks::Start, Asks::Stop] {
            for _ in 0..2 {
                match asks {
                    Asks::Start => {
                        let answer = in_time("the start", core.start_component("orders")).await?;
                        assert_eq!(answer, Started::InstanceNotRunning, "{has_run}");
                    }
                    Asks::Stop => in_time("the stop", core.stop_component("orders")).await?,
                }
            }
        }
        assert_eq!(scripts.calls_since(mark), [], "{has_run}");
        ends(&core).await?;
    }
    Ok(())
}

fn is_not_found<T: std::fmt::Debug>(answer: &drasi_lib::Result<T>, of: &str) -> bool {
    matches!(answer, Err(DrasiError::NotFound { name }) if name == of)
}

/// `orders` is being removed, and leaves when `big-orders` has finished. It will not run again, so
/// a start of it is no request for what is already so, also while it is paused until then. A
/// request that waits for that finds `orders` no more.
#[tokio::test(start_paused = true)]
async fn p9_a_request_for_a_component_that_leaves_finds_it_no_more() -> anyhow::Result<()> {
    for asks in [Asks::Start, Asks::Stop] {
        for is_stopped in [true, false] {
            let what = format!("{asks:?} {is_stopped}");
            let scripts = Scripts::new();
            let core = started(&scripts, DEFINITION).await?;
            if is_stopped {
                in_time("the stop", core.stop_component("orders")).await?;
            }
            let finishes = scripts.script("big-orders").hold(Hook::Stop);
            removes_orders(&core).await?;
            entered(&finishes).await?;
            a_moment().await;
            let asked = core.clone();
            let answer = tokio::spawn(async move { asks.of(&asked, "orders").await });
            a_moment().await;
            let waits = !answer.is_finished();
            finishes.release();
            let answer = in_time("the request", answer).await?;
            match (asks, is_stopped) {
                (Asks::Stop, true) => answer?,
                (Asks::Start, false) => {
                    let is_refused = matches!(
                        &answer,
                        Err(DrasiError::RequestRefused {
                            state: LifecycleState::Quiesced,
                            ..
                        })
                    );
                    assert!(is_refused, "{what}: {answer:?}");
                }
                (Asks::Start, true) | (Asks::Stop, false) => {
                    assert!(waits, "{what}: {answer:?}");
                    assert!(is_not_found(&answer, "orders"), "{what}: {answer:?}");
                }
            }
            settle(&core).await?;
            ends(&core).await?;
        }
    }
    Ok(())
}

/// A panic damaged `big-orders`, so its start builds another object first. A change removes it
/// during that build.
#[tokio::test(start_paused = true)]
async fn p9_a_start_finds_a_component_no_more_that_left_during_its_build() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let model = scripts.script("big-orders");
    model.panic_next(Hook::Start);
    let core = builder(&scripts, DEFINITION).build().await?;
    assert!(core.start().await.is_err());
    settle(&core).await?;
    let builds = model.hold(Hook::Initialize);
    let answer = starts(&core, "big-orders");
    entered(&builds).await?;
    let removal = core.apply(Request::removal("big-orders")).into_future();
    in_time("the removal", removal).await?;
    a_moment().await;
    builds.release();
    let answer = in_time("the start", answer).await?;
    assert!(is_not_found(&answer, "big-orders"), "{answer:?}");
    settle(&core).await?;
    ends(&core).await
}
