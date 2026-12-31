// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The life of one object, on one thread and on two: which hooks the graph calls on the
//! source `orders`, and in which order, through the public API of DrasiLib.

use crate::support::HostAccess as _;
use std::{future::Future, time::Duration};

use drasi_contracts::contract::{prelude::*, Data};
use drasi_lib::graph::{FailurePhase, LifecycleState};
use drasi_lib::{
    status::{Fix, Problem},
    DrasiError, DrasiLib,
};
use drasi_scripted_components::{Hook, Script, Scripts};

use crate::support::scripted_instance::{
    builder, called, disposed_with, entered, hooks, in_time, settle, started, state, yaml, ALL,
    DEFINITION, ONLY_ORDERS, STARTED,
};
use crate::support::wait_status;

fn both_runtimes<F: Future<Output = anyhow::Result<()>>>(test: impl Fn() -> F) {
    for multithreaded in [false, true] {
        let runtime = if multithreaded {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("a runtime")
        } else {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a runtime")
        };
        runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(30), test())
                .await
                .expect("the test ends")
                .expect("the test passes")
        });
    }
}

/// An instance that runs, with `orders` built and not started.
async fn with_orders(scripts: &Scripts) -> anyhow::Result<(DrasiLib, Script)> {
    let core = started(scripts, ONLY_ORDERS).await?;
    Ok((core, scripts.script("orders")))
}

/// The hooks after the build. Every one was called on the one object.
fn events(script: &Script) -> Vec<Hook> {
    assert_eq!(script.objects().len(), 1);
    let hooks = hooks(script);
    assert_eq!(hooks[0], Hook::Build);
    hooks[1..].to_vec()
}

/// The start is refused in this state, and it calls no hook.
async fn start_is_refused(core: &DrasiLib, script: &Script) -> anyhow::Result<()> {
    let before = script.hooks();
    assert!(core.start_component(script.component()).await.is_err());
    assert_eq!(script.hooks(), before);
    Ok(())
}

#[test]
fn initialized_once_across_restart_and_temporary_pause() {
    both_runtimes(|| async {
        let scripts = Scripts::new();
        let (core, orders) = with_orders(&scripts).await?;
        core.start_component("orders").await?;
        start_is_refused(&core, &orders).await?;
        core.stop_component("orders").await?;
        // It is Stopped already, and the request is refused there (P9).
        assert!(core.stop_component("orders").await.is_err());
        core.start_component("orders").await?;
        let live = ONLY_ORDERS.replace(" }", ", config: { liveSetting: 2 } }");
        core.apply(yaml(&live)?).await?;
        settle(&core).await?;
        assert_eq!(state(&core, "orders").await?, LifecycleState::Running);
        core.stop_component("orders").await?;
        core.shutdown().await.result?;
        assert_eq!(
            events(&orders),
            [
                Hook::Initialize,
                Hook::Start,
                Hook::Stop,
                Hook::Start,
                Hook::SettingsChanged,
                Hook::Stop,
                Hook::Dispose
            ]
        );
        Ok(())
    });
}

#[test]
fn initialized_but_never_started_is_disposed() {
    both_runtimes(|| async {
        let scripts = Scripts::new();
        let (core, orders) = with_orders(&scripts).await?;
        assert_eq!(state(&core, "orders").await?, LifecycleState::Stopped);
        core.shutdown().await.result?;
        assert_eq!(events(&orders), [Hook::Initialize, Hook::Dispose]);
        Ok(())
    });
}

#[test]
fn failed_initialization_disposes_partial_resources_without_start_or_stop() {
    both_runtimes(|| async {
        let scripts = Scripts::new();
        let orders = scripts.script("orders");
        orders.fail_next(Hook::Initialize, Error::permanent("initialization failed"));
        let core = builder(&scripts, ONLY_ORDERS).build().await?;
        // `orders` is not to run, and an object that cannot be built is no error of a
        // start of the others.
        core.start().await?;
        settle(&core).await?;
        let info = core.component("orders").await?;
        assert_eq!(info.state, LifecycleState::CreationFailed);
        let failure = info.failure.expect("the failure is on record");
        assert!(failure.cause.contains("initialization failed"));
        assert_eq!(events(&orders), [Hook::Initialize, Hook::Dispose]);
        assert_eq!(disposed_with(&orders), [Data::Keep]);
        // A start is refused there: `start_and_stop_requests_are_refused_after_a_failed_creation`
        // of the program `reconciliation` (finding 5).
        core.shutdown().await.result?;
        assert_eq!(events(&orders), [Hook::Initialize, Hook::Dispose]);
        Ok(())
    });
}

#[test]
fn failed_start_is_stopped_and_reuses_the_initialized_object() {
    both_runtimes(|| async {
        let scripts = Scripts::new();
        let (core, orders) = with_orders(&scripts).await?;
        orders.fail_next(Hook::Start, Error::permanent("start failed"));
        assert!(core.start_component("orders").await.is_err());
        core.stop_component("orders").await?;
        core.start_component("orders").await?;
        core.stop_component("orders").await?;
        core.shutdown().await.result?;
        assert_eq!(
            events(&orders),
            [
                Hook::Initialize,
                Hook::Start,
                Hook::Stop,
                Hook::Start,
                Hook::Stop,
                Hook::Dispose
            ]
        );
        Ok(())
    });
}

/// P8: the graph itself calls a `dispose` again whose failure can pass. No request is needed.
#[test]
fn a_disposal_that_can_pass_is_tried_again_by_the_graph() {
    both_runtimes(|| async {
        let scripts = Scripts::new();
        let (core, orders) = with_orders(&scripts).await?;
        orders.fail_next(Hook::Dispose, Error::retryable("disposal failed"));
        core.remove_component("orders").await?;
        let gone = async {
            while core.component("orders").await.is_ok() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        in_time("the removal", gone).await;
        core.shutdown().await.result?;
        assert_eq!(
            events(&orders),
            [Hook::Initialize, Hook::Dispose, Hook::Dispose]
        );
        assert_eq!(disposed_with(&orders), [Data::Erase, Data::Erase]);
        Ok(())
    });
}

#[test]
fn failed_disposal_retains_owner_and_blocks_activation_until_removal_retries() {
    both_runtimes(|| async {
        let scripts = Scripts::new();
        let (core, orders) = with_orders(&scripts).await?;
        orders.fail_next(Hook::Dispose, Error::permanent("disposal failed"));
        core.remove_component("orders").await?;
        wait_status(&core, "orders", LifecycleState::Disposing).await;
        // The clean-up is no error of the change: the component names it (P12, P13).
        let change = core.settled(core.configuration()?.revision);
        let settled = in_time("the change", change).await?;
        let [cause] = &settled.needs_fixing[..] else {
            anyhow::bail!("one clean-up failed: {settled:?}");
        };
        assert!(
            matches!(&cause.problem, Problem::CleanUpFailed { cause }
                if cause.contains("disposal failed")),
            "{cause:?}"
        );
        let info = core.component("orders").await?;
        assert_eq!(info.state, LifecycleState::Disposing);
        assert!(info.failure.is_some());
        in_time("the start", start_is_refused(&core, &orders)).await?;
        // The request there is a retry of the clean-up (P8, P9).
        core.retry_component("orders").await?;
        settle(&core).await?;
        assert!(matches!(
            core.start_component("orders").await,
            Err(DrasiError::NotFound { .. })
        ));
        core.shutdown().await.result?;
        assert_eq!(
            events(&orders),
            [Hook::Initialize, Hook::Dispose, Hook::Dispose]
        );
        assert_eq!(disposed_with(&orders), [Data::Erase, Data::Erase]);
        Ok(())
    });
}

#[test]
fn initialization_timeout_disposes_the_retained_object_and_fences_start() {
    both_runtimes(|| async {
        let scripts = Scripts::new();
        let orders = scripts.script("orders");
        let _never = orders.hold(Hook::Initialize);
        let limited = ONLY_ORDERS.replace(
            "version: 1\n",
            "version: 1\ninstance: {constructionTimeoutMs: 20}\n",
        );
        let core = builder(&scripts, &limited).build().await?;
        core.start().await?;
        wait_status(&core, "orders", LifecycleState::CreationFailed).await;
        // The `dispose` can begin after that: finding 16.
        called(&orders, Hook::Dispose, 1).await?;
        assert_eq!(events(&orders), [Hook::Initialize, Hook::Dispose]);
        // A start is refused there: `start_and_stop_requests_are_refused_after_a_failed_creation`
        // of the program `reconciliation` (finding 5).
        core.shutdown().await.result?;
        assert_eq!(events(&orders), [Hook::Initialize, Hook::Dispose]);
        Ok(())
    });
}

/// `spec/component_state.qnt`: a component is CreationFailed only after the `dispose` of the
/// object that was not initialized in time has returned.
#[test]
fn a_creation_that_ran_out_of_time_has_failed_after_the_dispose() {
    both_runtimes(|| async {
        let scripts = Scripts::new();
        let orders = scripts.script("orders");
        let _never = orders.hold(Hook::Initialize);
        let dispose = orders.hold(Hook::Dispose);
        let limited = ONLY_ORDERS.replace(
            "version: 1\n",
            "version: 1\ninstance: {constructionTimeoutMs: 20}\n",
        );
        let core = builder(&scripts, &limited).build().await?;
        core.start().await?;
        entered(&dispose).await?;
        let shown = state(&core, "orders").await?;
        dispose.release();
        settle(&core).await?;
        let settled = state(&core, "orders").await?;
        core.shutdown().await.result?;
        assert_eq!(settled, LifecycleState::CreationFailed);
        assert_eq!(shown, LifecycleState::Creating);
        Ok(())
    });
}

/// A `stop` that fails stays in Stopping, with the failure on record
/// (`spec/component_state.qnt`), and the next stop request calls the hook again.
async fn failed_stop(start_there: bool) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (core, orders) = with_orders(&scripts).await?;
    core.start_component("orders").await?;
    orders.fail_next(Hook::Stop, Error::permanent("stop failed"));
    assert!(core.stop_component("orders").await.is_err());
    let stopping = async |context: &str| -> anyhow::Result<()> {
        let info = core.component("orders").await?;
        assert_eq!(info.state, LifecycleState::Stopping, "{context}");
        assert_eq!(
            info.failure.map(|failure| failure.phase),
            Some(FailurePhase::Stop),
            "{context}"
        );
        Ok(())
    };
    stopping("after the stop that failed").await?;
    if start_there {
        start_is_refused(&core, &orders).await?;
        stopping("after the start that was refused").await?;
    }
    assert_eq!(events(&orders), [Hook::Initialize, Hook::Start, Hook::Stop]);
    core.stop_component("orders").await?;
    let info = core.component("orders").await?;
    assert_eq!(info.state, LifecycleState::Stopped);
    assert!(info.failure.is_none());
    core.start_component("orders").await?;
    core.stop_component("orders").await?;
    core.shutdown().await.result?;
    assert_eq!(
        events(&orders),
        [
            Hook::Initialize,
            Hook::Start,
            Hook::Stop,
            Hook::Stop,
            Hook::Start,
            Hook::Stop,
            Hook::Dispose
        ]
    );
    Ok(())
}

#[test]
fn a_failed_stop_keeps_its_owner_and_is_called_again() {
    both_runtimes(|| failed_stop(false));
}

/// A start is refused there.
#[test]
fn failed_stop_cannot_reactivate_or_release_its_owner_before_retry() {
    both_runtimes(|| failed_stop(true));
}

/// P9: a stop request for a component that is stopped is not valid.
#[test]
fn a_stop_of_a_stopped_component_is_refused() {
    both_runtimes(|| async {
        let scripts = Scripts::new();
        let (core, orders) = with_orders(&scripts).await?;
        for start_first in [false, true] {
            if start_first {
                core.start_component("orders").await?;
                core.stop_component("orders").await?;
            }
            let before = events(&orders);
            let answer = core.stop_component("orders").await;
            assert!(
                matches!(
                    &answer,
                    Err(DrasiError::RequestRefused {
                        component,
                        state: LifecycleState::Stopped,
                        fix: Fix::NotNeeded,
                    }) if component == "orders"
                ),
                "{answer:?}"
            );
            assert_eq!(events(&orders), before);
        }
        core.shutdown().await.result?;
        Ok(())
    });
}

/// P9: a start request for a component whose `stop` goes on is not valid. The `stop` is not
/// called again, and the component is Stopped after it.
#[test]
fn a_start_while_the_component_stops_is_refused() {
    both_runtimes(|| async {
        let scripts = Scripts::new();
        let (core, orders) = with_orders(&scripts).await?;
        core.start_component("orders").await?;
        let stop = orders.hold(Hook::Stop);
        let (stopped, looked) = tokio::join!(core.stop_component("orders"), async {
            entered(&stop).await?;
            let answer = in_time("the start", async {
                anyhow::Ok(core.start_component("orders").await)
            })
            .await?;
            stop.release();
            anyhow::ensure!(
                matches!(
                    &answer,
                    Err(DrasiError::RequestRefused {
                        state: LifecycleState::Stopping,
                        fix: Fix::NotNeeded,
                        ..
                    })
                ),
                "{answer:?}"
            );
            anyhow::Ok(())
        });
        looked?;
        stopped?;
        settle(&core).await?;
        assert_eq!(state(&core, "orders").await?, LifecycleState::Stopped);
        assert_eq!(events(&orders), [Hook::Initialize, Hook::Start, Hook::Stop]);
        core.shutdown().await.result?;
        Ok(())
    });
}

/// The failures on record. A shutdown during a build cancels the build, which is a failed
/// creation and says nothing of a start.
fn failures_after_the_build(core: &DrasiLib) -> anyhow::Result<Vec<String>> {
    let observed = core.graph_control()?.observed();
    let failed = observed.components.values();
    let failed = failed.filter_map(|component| component.failure.as_ref());
    let failed = failed.filter(|failure| failure.phase != FailurePhase::Creation);
    Ok(failed.map(|failure| format!("{failure:?}")).collect())
}

/// How a test ends the work of the instance.
#[derive(Clone, Copy, Debug)]
enum Ends {
    Stop,
    Shutdown,
}

async fn end(core: &DrasiLib, ends: Ends) -> anyhow::Result<()> {
    match ends {
        Ends::Stop => in_time("the stop", core.stop()).await?,
        Ends::Shutdown => in_time("the shutdown", core.shutdown()).await.result?,
    }
    Ok(())
}

/// A stop and a shutdown during a `start` wait for the hook, and take the start back (P9).
/// That is no failure of the component, and none of the stop.
#[tokio::test]
async fn a_start_that_a_stop_or_a_shutdown_takes_back_is_no_failure() -> anyhow::Result<()> {
    for ends in [Ends::Stop, Ends::Shutdown] {
        let scripts = Scripts::new();
        let orders = scripts.script("orders");
        let start = orders.hold(Hook::Start);
        let core = builder(&scripts, DEFINITION).build().await?;
        settle(&core).await?;
        let starts = tokio::spawn({
            let core = core.clone();
            async move { core.start().await }
        });
        entered(&start).await?;
        let (ended, ()) = tokio::join!(end(&core, ends), async {
            in_time("the answer to the request", async {
                while core
                    .component("orders")
                    .await
                    .is_ok_and(|orders| orders.state == LifecycleState::Starting)
                {
                    tokio::task::yield_now().await;
                }
            })
            .await;
            start.release();
        });
        ended?;
        in_time("the start", starts).await?.ok();
        assert_eq!(failures_after_the_build(&core)?, [""; 0], "{ends:?}");
        let mut called = STARTED.to_vec();
        called.push(Hook::Stop);
        if matches!(ends, Ends::Shutdown) {
            called.push(Hook::Dispose);
        } else {
            assert_eq!(state(&core, "orders").await?, LifecycleState::Stopped);
        }
        assert_eq!(hooks(&orders), called, "{ends:?}");
        in_time("the shutdown", core.shutdown()).await.result?;
    }
    Ok(())
}

/// The same for the start of a component that a change adds, at every step on its way to
/// the hook: with one thread, the number of times that the test gives way says how far the
/// start has come. A component whose `start` was not called gets no `stop`.
#[test]
fn a_start_is_taken_back_at_each_step_on_its_way() -> anyhow::Result<()> {
    // One task runs each time that the test gives way.
    tokio::runtime::Builder::new_current_thread()
        .event_interval(1)
        .enable_all()
        .build()?
        .block_on(taken_back_at_each_step())
}

async fn taken_back_at_each_step() -> anyhow::Result<()> {
    const ORDERS: &str = "
version: 1
sources:
  orders: { kind: test.source/scripted }
";
    for ends in [Ends::Stop, Ends::Shutdown] {
        let (mut with_start, mut without) = (0, 0);
        for steps in 0..100 {
            let scripts = Scripts::new();
            let core = started(&scripts, ORDERS).await?;
            let built = scripts.script("big-orders").hold(Hook::Initialize);
            let change = yaml(DEFINITION)?;
            let applies = tokio::spawn({
                let core = core.clone();
                async move { core.apply(change).await }
            });
            entered(&built).await?;
            built.release();
            for _ in 0..steps {
                tokio::task::yield_now().await;
            }
            let ended = end(&core, ends).await;
            ended.map_err(|error| error.context(format!("{ends:?} after {steps} steps")))?;
            assert_eq!(
                failures_after_the_build(&core)?,
                [""; 0],
                "{ends:?}, {steps} steps"
            );
            for name in ALL {
                let script = scripts.script(name);
                let started = script.count(Hook::Start);
                *(if started == 0 {
                    &mut without
                } else {
                    &mut with_start
                }) += 1;
                assert_eq!(script.count(Hook::Stop), started, "{name}, {steps} steps");
            }
            in_time("the change", applies).await?.ok();
            in_time("the shutdown", core.shutdown()).await.result?;
        }
        assert!(
            with_start > 0 && without > 0,
            "{ends:?}: {with_start}, {without}"
        );
    }
    Ok(())
}
