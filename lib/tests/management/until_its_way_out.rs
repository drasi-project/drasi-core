// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A failure stays until its own way out, and a component runs only while the instance runs.
//!
//! `orders` is a source, `big-orders` reads it and `email` reads `big-orders`.

use std::{future::IntoFuture as _, pin::pin, sync::Arc, time::Duration};

use drasi_contracts::contract::prelude::{Data, Error};
use drasi_lib::{
    definition::{GraphDefinition, GraphDefinitionExt as _},
    graph::LifecycleState,
    management::Request,
    status::{Cause, ChangeEnd, ChangeStatus, Problem, PutBackReason, Settled, Started},
    Bootstrap, DrasiLib, Entry,
};
use drasi_scripted_components::{Hook, Outcome, Script, ScriptedStateStore, Scripts, With};
use futures::poll;

use super::{
    answers::{a_moment, is_a_clean_up_of},
    new_data_path::{builder, in_time, push, running, settle, ALL, DEFINITION},
    removal_that_waits::{built_with, HOUR},
};
use crate::support::{
    kept_store::KeptStore,
    scripted_instance::{called, entered},
    wait_status,
};

fn merge(yaml: &str) -> anyhow::Result<Request> {
    let yaml = format!("version: 1\n{yaml}");
    Ok(Request::merge(GraphDefinition::from_yaml(&yaml)?))
}

/// The change, when the graph has settled on it.
async fn changes(core: &DrasiLib, request: Request) -> anyhow::Result<Settled> {
    let change = in_time("the change", core.apply(request).into_future()).await?;
    Ok(in_time("the graph", core.settled(change.revision)).await?)
}

async fn is_in(core: &DrasiLib, name: &str, state: LifecycleState) -> anyhow::Result<()> {
    assert_eq!(core.component(name).await?.state, state, "{name}");
    Ok(())
}

async fn ends(core: &DrasiLib) -> anyhow::Result<()> {
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

fn is_clean_up(cause: &Cause, of: &str) -> bool {
    cause.component == of && matches!(cause.problem, Problem::CleanUpFailed { .. })
}

/// One change removes `big-orders` and `email`, and `email` cannot be disposed for a second. The
/// pauses between the tries grow, so there is a try left after that second, and nobody has to ask.
#[tokio::test(start_paused = true)]
async fn p8_two_removals_outlast_a_failure_of_one_of_them() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let email = scripts.script("email");
    for _ in 0..20 {
        email.fail_next(Hook::Dispose, Error::retryable("no answer"));
    }
    let change = core.apply(merge("")?.remove("big-orders").remove("email"));
    let change = in_time("the change", change.into_future()).await?;
    tokio::time::sleep(Duration::from_secs(1)).await;
    email.clear(Hook::Dispose);

    let settled = in_time("the graph", core.settled(change.revision)).await?;
    assert_eq!(settled.needs_fixing, []);
    for name in ["big-orders", "email"] {
        assert!(core.component(name).await.is_err(), "{name}");
    }
    ends(&core).await
}

#[tokio::test]
async fn t3_a_removal_calls_no_clean_up_that_failed_for_good() -> anyhow::Result<()> {
    for (name, hook) in
        [("email", Hook::Stop), ("big-orders", Hook::Stop), ("email", Hook::Dispose)]
    {
        let scripts = Scripts::new();
        let core = running(&scripts).await?;
        let script = scripts.script(name);
        script.fail_next(hook, Error::permanent("no answer"));
        // The rest of the change is done: `audit` is there.
        let audit = merge("sources:\n  audit: { kind: test.source/scripted }")?;
        let settled = changes(&core, audit.remove(name)).await?;
        assert_eq!(settled.ended, ChangeEnd::Applied);
        let of_it = |settled: &Settled| {
            let mut causes = settled.needs_fixing.iter();
            causes.any(|cause| is_clean_up(cause, name))
        };
        assert!(of_it(&settled), "{settled:?}");
        is_in(&core, "audit", LifecycleState::Running).await?;
        assert_eq!(script.count(hook), 1);

        // A reader of it is Blocked with the object that it has (P5).
        assert_eq!(scripts.script("email").objects().len(), 1);

        // Another change calls it no more.
        let more = merge("sources:\n  returns: { kind: test.source/scripted }")?;
        let settled = changes(&core, more).await?;
        assert!(of_it(&settled), "{settled:?}");
        is_in(&core, "returns", LifecycleState::Running).await?;
        assert_eq!(script.count(hook), 1);

        // A retry that fails keeps it, and one that passes ends the removal.
        script.fail_next(hook, Error::permanent("no answer yet"));
        let failed = in_time("the retry", core.retry_component(name)).await;
        assert!(failed.is_err());
        settle(&core).await?;
        assert_eq!(script.count(hook), 2);
        assert!(core.component(name).await.is_ok());
        in_time("the retry", core.retry_component(name)).await?;
        settle(&core).await?;
        assert_eq!(script.count(hook), 3);
        assert!(core.component(name).await.is_err());
        assert!(!core
            .needs_fixing()
            .await?
            .iter()
            .any(|it| is_clean_up(it, name)));
        // The name is free again.
        changes(
            &core,
            merge(DEFINITION.trim_start().trim_start_matches("version: 1"))?,
        )
        .await?;
        is_in(&core, name, LifecycleState::Running).await?;
        ends(&core).await?;
    }
    Ok(())
}

/// A new component waits for the name of one that cannot leave.
#[tokio::test]
async fn t3_a_name_is_free_when_the_component_has_left() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let email = scripts.script("email");
    email.fail_next(Hook::Stop, Error::permanent("no answer"));
    // The new `email` is a continuous model.
    let (before, _) = DEFINITION.split_once("reactions:").expect("the sections");
    let big_orders =
        "big-orders: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [orders] }";
    let other = before.replace(
        big_orders,
        &format!(
            "{big_orders}\n  {}",
            big_orders.replace("big-orders", "email")
        ),
    );
    let whole = Request::replace(GraphDefinition::from_yaml(&other)?);
    let settled = changes(&core, whole).await?;
    assert!(settled
        .needs_fixing
        .iter()
        .any(|it| is_clean_up(it, "email")));
    assert_eq!((email.objects().len(), email.count(Hook::Stop)), (1, 1));
    in_time("the retry", core.retry_component("email")).await?;
    settle(&core).await?;
    is_in(&core, "email", LifecycleState::Running).await?;
    assert_eq!(email.objects().len(), 2);
    ends(&core).await
}

/// The removal of `email` is kept, and a later request adds another `email`. It is accepted, and
/// waits for the name.
#[tokio::test]
async fn t3_an_added_component_waits_for_the_name_of_a_kept_removal() -> anyhow::Result<()> {
    for by_a_definition in [false, true] {
        let scripts = Scripts::new();
        let core = running(&scripts).await?;
        let email = scripts.script("email");
        email.fail_next(Hook::Stop, Error::permanent("no answer"));
        let settled = changes(&core, Request::removal("email")).await?;
        let is_kept = |causes: &[Cause]| causes.iter().any(|it| is_clean_up(it, "email"));
        assert!(is_kept(&settled.needs_fixing), "{settled:?}");
        let old = core.component("email").await?.id;

        let added = if by_a_definition {
            let whole = Request::replace(GraphDefinition::from_yaml(DEFINITION)?);
            in_time("the change", core.apply(whole).into_future()).await?
        } else {
            let entry = Entry::kind("test.reaction/scripted")
                .input("big-orders")
                .bootstrap(Bootstrap::None);
            let added = core.add_reaction("email", entry);
            in_time("the addition", added.into_future()).await?
        };
        let settled = in_time("the graph", core.settled(added.revision)).await?;
        assert!(is_kept(&settled.needs_fixing), "{settled:?}");
        // The graph has the old one still, and it calls nothing of it again.
        assert_eq!(core.component("email").await?.id, old);
        assert_eq!((email.objects().len(), email.count(Hook::Stop)), (1, 1));
        let status = core.status().await?;
        assert_eq!(status.accepted_revision, added.revision);
        assert_eq!(status.applied_revision, None);
        assert_eq!(status.error, None);

        in_time("the retry", core.retry_component("email")).await?;
        settle(&core).await?;
        is_in(&core, "email", LifecycleState::Running).await?;
        assert_ne!(core.component("email").await?.id, old);
        assert_eq!((email.objects().len(), email.count(Hook::Stop)), (2, 2));
        assert_eq!(core.needs_fixing().await?, []);
        let status = core.status().await?;
        assert_eq!(status.applied_revision, Some(added.revision));
        push(&scripts.script("orders"), 1).await?;
        let order = in_time("the order", email.wait_records(1)).await;
        order.map_err(anyhow::Error::msg)?;
        ends(&core).await?;
    }
    Ok(())
}

/// Only the new `email` waits for the name. Another component gets its new settings at once, and
/// then the graph has nothing to do (P12).
#[tokio::test]
async fn u4_a_change_goes_on_while_a_new_component_waits_for_its_name() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let [model, email] = ["big-orders", "email"].map(|name| scripts.script(name));
    email.fail_next(Hook::Stop, Error::permanent("no answer"));
    changes(&core, Request::removal("email")).await?;
    let both = merge(
        "continuousModels:
  big-orders:
    kind: test.continuous-model/scripted
    bootstrap: none
    inputs: [orders]
    config: { setting: 2 }
reactions:
  email: { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }",
    )?;
    let settled = changes(&core, both).await?;
    let mut causes = settled.needs_fixing.iter();
    assert!(causes.any(|it| is_clean_up(it, "email")), "{settled:?}");
    let status = core.status().await?;
    assert_eq!(status.change, ChangeStatus::Settled);
    assert_eq!(status.applied_revision, None);
    assert_eq!((model.objects().len(), email.objects().len()), (2, 1));
    is_in(&core, "big-orders", LifecycleState::Running).await?;
    assert_eq!(core.configuration()?.pending_updates, []);

    in_time("the retry", core.retry_component("email")).await?;
    settle(&core).await?;
    for name in ALL {
        is_in(&core, name, LifecycleState::Running).await?;
    }
    assert_eq!((model.objects().len(), email.objects().len()), (2, 2));
    let status = core.status().await?;
    assert_eq!(status.applied_revision, Some(status.accepted_revision));
    ends(&core).await
}

/// The `stop` of a reader that stays holds the removal of its sender no more than another.
#[tokio::test]
async fn p5_a_sender_leaves_a_reader_whose_stop_failed() -> anyhow::Result<()> {
    for by_a_stop in [false, true] {
        let scripts = Scripts::new();
        let core = running(&scripts).await?;
        let email = scripts.script("email");
        email.fail_next(Hook::Stop, Error::permanent("no answer"));
        let settled = changes(&core, Request::removal("big-orders")).await?;
        assert!(settled
            .needs_fixing
            .iter()
            .any(|it| is_clean_up(it, "email")));
        assert!(core.component("big-orders").await.is_err());
        is_in(&core, "email", LifecycleState::Stopping).await?;
        if by_a_stop {
            in_time("the stop", core.stop_component("email")).await?;
        } else {
            in_time("the retry", core.retry_component("email")).await?;
        }
        settle(&core).await?;
        is_in(&core, "email", LifecycleState::Blocked).await?;
        // It starts when the sender is there again.
        changes(
            &core,
            merge(DEFINITION.trim_start().trim_start_matches("version: 1"))?,
        )
        .await?;
        let ends_as = match by_a_stop {
            true => LifecycleState::Stopped,
            false => LifecycleState::Running,
        };
        is_in(&core, "email", ends_as).await?;
        ends(&core).await?;
    }
    Ok(())
}

#[tokio::test]
async fn p12_a_removal_whose_stop_can_pass_is_changing() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let orders = scripts.script("orders");
    orders.fail_next(Hook::Stop, Error::retryable("not yet"));
    let again = orders.hold(Hook::Stop);
    let change = in_time(
        "the change",
        core.apply(Request::removal("orders")).into_future(),
    )
    .await?;
    again.entered().await.map_err(anyhow::Error::msg)?;
    assert_eq!(core.status().await?.change, ChangeStatus::Changing);
    assert!(!core
        .needs_fixing()
        .await?
        .iter()
        .any(|it| is_clean_up(it, "orders")));
    again.release();
    in_time("the graph", core.settled(change.revision)).await?;
    assert!(core.component("orders").await.is_err());
    is_in(&core, "big-orders", LifecycleState::Blocked).await?;
    ends(&core).await
}

/// The start that a request or the graph makes after a failure.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn p9_a_start_after_a_failure_has_no_rest_between() -> anyhow::Result<()> {
    for by_the_graph in [false, true] {
        let scripts = Scripts::new();
        let core = running(&scripts).await?;
        let email = scripts.script("email");
        let error = match by_the_graph {
            true => Error::retryable("no mail server"),
            false => Error::permanent("no mail server"),
        };
        email.fail_next(Hook::Step, error);
        let start = email.hold(Hook::Start);
        push(&scripts.script("orders"), 1).await?;
        let started = if by_the_graph {
            None
        } else {
            wait_status(&core, "email", LifecycleState::Failed).await;
            settle(&core).await?;
            let core = core.clone();
            Some(tokio::spawn(
                async move { core.start_component("email").await },
            ))
        };
        match by_the_graph {
            true => email.wait_count(Hook::Stop, 1).await,
            false => start.entered().await,
        }
        .map_err(anyhow::Error::msg)?;
        let revision = core.configuration()?.revision;
        let settled = core.settled(revision);
        tokio::pin!(settled);
        let early = tokio::time::timeout(Duration::from_millis(50), &mut settled).await;
        assert!(early.is_err(), "{early:?}");
        start.entered().await.map_err(anyhow::Error::msg)?;
        start.release();
        in_time("the graph", settled).await?;
        if let Some(started) = started {
            assert_eq!(in_time("the start", started).await??, Started::Running);
        }
        is_in(&core, "email", LifecycleState::Running).await?;
        ends(&core).await?;
    }
    Ok(())
}

#[tokio::test]
async fn u1_a_start_of_a_component_waits_for_the_instance() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = builder(&scripts, DEFINITION).build().await?;
    settle(&core).await?;
    let mut starts = Vec::new();
    for again in [false, true] {
        for name in ALL {
            let answer = in_time("the start", core.start_component(name)).await?;
            assert_eq!(answer, Started::InstanceNotRunning, "{name}");
        }
        settle(&core).await?;
        assert_eq!(core.needs_fixing().await?, []);
        let now = ALL.map(|name| scripts.script(name).count(Hook::Start));
        assert_eq!(now, [usize::from(again); 3]);
        for name in ALL {
            is_in(&core, name, LifecycleState::Stopped).await?;
        }
        in_time("the start", core.start()).await?;
        settle(&core).await?;
        for name in ALL {
            is_in(&core, name, LifecycleState::Running).await?;
        }
        starts.push(ALL.map(|name| scripts.script(name).count(Hook::Start)));
        in_time("the stop", core.stop()).await?;
    }
    assert_eq!(starts, [[1; 3], [2; 3]]);
    ends(&core).await
}

/// A start and a retry of a failed component end its failure and start nothing there.
#[tokio::test]
async fn u1_a_failure_ends_in_a_stopped_instance_and_nothing_starts() -> anyhow::Result<()> {
    for by_a_retry in [false, true] {
        let scripts = Scripts::new();
        let core = running(&scripts).await?;
        let email = scripts.script("email");
        // The stop of the instance drains `email`, and its step fails then.
        let gate = email.hold(Hook::Step);
        let error = Error::permanent("no mail server");
        email.nth(Hook::Step, 2, Outcome::Fail(error));
        let orders = scripts.script("orders");
        push(&orders, 1).await?;
        gate.entered().await.map_err(anyhow::Error::msg)?;
        push(&orders, 2).await?;
        settle(&core).await?;
        let stops = tokio::spawn({
            let core = core.clone();
            async move { core.stop().await }
        });
        wait_status(&core, "email", LifecycleState::Stopping).await;
        gate.release();
        assert!(in_time("the stop", stops).await?.is_err());
        is_in(&core, "email", LifecycleState::Failed).await?;
        let starts = email.count(Hook::Start);
        if by_a_retry {
            in_time("the retry", core.retry_component("email")).await?;
        } else {
            let answer = in_time("the start", core.start_component("email")).await?;
            assert_eq!(answer, Started::InstanceNotRunning);
        }
        settle(&core).await?;
        is_in(&core, "email", LifecycleState::Stopped).await?;
        assert_eq!(email.count(Hook::Start), starts);
        assert_eq!(core.needs_fixing().await?, []);
        ends(&core).await?;
    }
    Ok(())
}

#[tokio::test]
async fn p9_a_change_does_not_start_what_the_user_stopped() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let big_orders = scripts.script("big-orders");
    in_time("the stop", core.stop_component("big-orders")).await?;
    let starts = big_orders.count(Hook::Start);
    let entry = "continuousModels:\n  big-orders: { kind: test.continuous-model/scripted, \
                 bootstrap: none, \
                 config: { inputs: [orders, returns] }, inputs: [{ from: orders, toPort: orders }, \
                 { from: returns, toPort: returns }] }";
    // The part is not there yet, and then it comes.
    changes(&core, merge(entry)?).await?;
    is_in(&core, "big-orders", LifecycleState::Blocked).await?;
    changes(
        &core,
        merge("sources:\n  returns: { kind: test.source/scripted }")?,
    )
    .await?;
    is_in(&core, "returns", LifecycleState::Running).await?;
    is_in(&core, "big-orders", LifecycleState::Stopped).await?;
    assert_eq!(big_orders.count(Hook::Start), starts);
    ends(&core).await
}

#[tokio::test]
async fn u1_a_new_auto_start_counts_at_the_next_start_of_the_instance() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let email = scripts.script("email");
    let starts_by_itself = |auto_start: bool| {
        merge(&format!(
            "reactions:\n  email: {{ kind: test.reaction/scripted, bootstrap: none, \
             inputs: [big-orders], autoStart: {auto_start} }}"
        ))
    };
    let count = || (email.count(Hook::Start), email.count(Hook::Stop));
    let before = count();
    changes(&core, starts_by_itself(false)?).await?;
    is_in(&core, "email", LifecycleState::Running).await?;
    assert_eq!(count(), before);
    in_time("the stop", core.stop()).await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    is_in(&core, "email", LifecycleState::Stopped).await?;
    let before = count();
    changes(&core, starts_by_itself(true)?).await?;
    is_in(&core, "email", LifecycleState::Stopped).await?;
    assert_eq!(count(), before);
    in_time("the stop", core.stop()).await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    is_in(&core, "email", LifecycleState::Running).await?;
    ends(&core).await
}

#[tokio::test]
async fn u5_the_last_retry_of_a_stop_is_waited_for() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let definition = DEFINITION.replace("version: 1", "version: 1\ninstance: { retryLimit: 2 }");
    let core = builder(&scripts, &definition).build().await?;
    core.start().await?;
    settle(&core).await?;
    let big_orders = scripts.script("big-orders");
    for call in 1..=2 {
        let error = Error::retryable("not yet");
        big_orders.nth(Hook::Stop, call, Outcome::Fail(error));
    }
    let last = big_orders.hold(Hook::Stop);
    let entry = "continuousModels:\n  big-orders: { kind: test.continuous-model/scripted, \
                 bootstrap: none, inputs: [orders], config: { keptSetting: 1 } }";
    let change = core
        .apply(merge(entry)?)
        .all_or_nothing(Duration::from_secs(60));
    let change = in_time("the change", change.into_future()).await?;
    last.entered().await.map_err(anyhow::Error::msg)?;
    assert_eq!(core.status().await?.change, ChangeStatus::Changing);
    assert!(!core
        .needs_fixing()
        .await?
        .iter()
        .any(|it| is_clean_up(it, "big-orders")));
    last.release();
    let settled = in_time("the graph", core.settled(change.revision)).await?;
    assert_eq!(settled.ended, ChangeEnd::Applied);
    assert_eq!(settled.needs_fixing, []);
    assert_eq!(big_orders.objects().len(), 2);
    is_in(&core, "big-orders", LifecycleState::Running).await?;
    ends(&core).await
}

#[tokio::test]
async fn p9_a_stop_that_panicked_has_a_way_out() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let orders = scripts.script("orders");
    orders.panic_next(Hook::Stop);
    assert!(in_time("the stop", core.stop_component("orders"))
        .await
        .is_err());
    settle(&core).await?;
    is_in(&core, "orders", LifecycleState::Stopping).await?;
    in_time("the retry", core.retry_component("orders")).await?;
    settle(&core).await?;
    // The panic damaged the object, so a start takes another one.
    is_in(&core, "orders", LifecycleState::Failed).await?;
    let started = in_time("the start", core.start_component("orders")).await?;
    assert_eq!(started, Started::Running);
    assert_eq!(orders.objects().len(), 2);
    is_in(&core, "orders", LifecycleState::Running).await?;
    ends(&core).await
}

/// A removal comes after the hook that goes on (`requestRemove` in `spec/unit_change.qnt`).
#[tokio::test]
async fn t3_a_removal_waits_for_a_start_that_goes_on() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    in_time("the stop", core.stop_component("orders")).await?;
    let orders = scripts.script("orders");
    let start = orders.hold(Hook::Start);
    let mut started = pin!(core.start_component("orders"));
    assert!(poll!(started.as_mut()).is_pending());
    entered(&start).await?;
    let removal = Request::merge(GraphDefinition::default()).remove("orders");
    let change = in_time("the change", core.apply(removal).into_future()).await?;
    is_in(&core, "orders", LifecycleState::Starting).await?;
    start.release();
    // The removal can take the start back before it has its answer.
    let _ = in_time("the start", started).await;
    let settled = in_time("the graph", core.settled(change.revision)).await?;
    assert_eq!(settled.ended, ChangeEnd::Applied);
    assert!(core.component("orders").await.is_err());
    assert_eq!(
        (orders.count(Hook::Start), orders.count(Hook::Stop)),
        (2, 2)
    );
    is_in(&core, "big-orders", LifecycleState::Blocked).await?;
    ends(&core).await
}

/// The new object of `big-orders` is built beside the old one, whose sender leaves in the
/// same change. The reader stops for its sender whether or not the build succeeds (P5).
#[tokio::test]
async fn p5_a_reader_built_beside_starts_when_its_sender_is_back() -> anyhow::Result<()> {
    for is_built in [true, false] {
        let scripts = Scripts::new();
        let core = running(&scripts).await?;
        let model = scripts.script("big-orders");
        if !is_built {
            model.fail_next(Hook::Initialize, Error::permanent("no"));
        }
        let kept = merge(
            "continuousModels:
  big-orders:
    kind: test.continuous-model/scripted
    bootstrap: none
    inputs: [orders]
    config: { keptSetting: 2 }",
        )?;
        let settled = changes(&core, kept.remove("orders")).await?;
        assert_eq!(settled.ended, ChangeEnd::Applied);
        is_in(&core, "big-orders", LifecycleState::Blocked).await?;
        assert_eq!(model.count(Hook::Stop), 1);
        let back = merge("sources:\n  orders: { kind: test.source/scripted }")?;
        changes(&core, back).await?;
        is_in(&core, "big-orders", LifecycleState::Running).await?;
        push(&scripts.script("orders"), 1).await?;
        let order = in_time("the order", model.wait_records(1)).await;
        order.map_err(anyhow::Error::msg)?;
        ends(&core).await?;
    }
    Ok(())
}

/// A stop of the instance that meets the exchange of an object is for the new one too (P9).
#[tokio::test]
async fn p9_a_stop_of_the_instance_during_an_exchange_is_carried_out() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let model = scripts.script("big-orders");
    let stop = model.hold(Hook::Stop);
    let other = merge(
        "continuousModels:
  big-orders:
    kind: test.continuous-model/scripted
    bootstrap: none
    inputs: [orders]
    config: { setting: 2 }",
    )?;
    let change = in_time("the change", core.apply(other).into_future()).await?;
    entered(&stop).await?;
    let mut stopped = pin!(core.stop());
    assert!(poll!(stopped.as_mut()).is_pending());
    in_time("a read", core.status()).await?;
    assert!(poll!(stopped.as_mut()).is_pending());
    stop.release();
    in_time("the stop of the instance", stopped).await?;
    in_time("the graph", core.settled(change.revision)).await?;
    for name in ALL {
        is_in(&core, name, LifecycleState::Stopped).await?;
        assert_eq!(scripts.script(name).count(Hook::Start), 1, "{name}");
    }
    assert_eq!(model.objects().len(), 2);
    ends(&core).await
}

/// The `stop` for an exchange panicked, so it has failed for good. A removal waits for
/// nothing then, and is kept with its cause (P12).
#[tokio::test]
async fn t3_a_removal_after_a_stop_that_panicked_in_a_switch() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let orders = scripts.script("orders");
    orders.panic_next(Hook::Stop);
    let other =
        merge("sources:\n  orders: { kind: test.source/scripted, config: { setting: 2 } }")?;
    changes(&core, other).await?;
    tokio::time::pause();
    let began = tokio::time::Instant::now();
    let removal = Request::merge(GraphDefinition::default()).remove("orders");
    let settled = changes(&core, removal).await?;
    assert!(began.elapsed() < Duration::from_secs(1), "a limit was met");
    tokio::time::resume();
    assert_eq!(settled.ended, ChangeEnd::Applied);
    let mut causes = settled.needs_fixing.iter();
    assert!(
        causes.any(|cause| is_clean_up(cause, "orders")),
        "{settled:?}"
    );
    assert_eq!(orders.count(Hook::Stop), 1);
    is_in(&core, "big-orders", LifecycleState::Blocked).await?;
    in_time("the retry", core.retry_component("orders")).await?;
    settle(&core).await?;
    assert!(core.component("orders").await.is_err());
    ends(&core).await
}

/// The object of the reader is damaged by its `stop`, and its sender left meanwhile.
#[tokio::test]
async fn p3_a_damaged_reader_starts_when_its_sender_is_back() -> anyhow::Result<()> {
    for sender_first in [false, true] {
        let scripts = Scripts::new();
        let core = running(&scripts).await?;
        let email = scripts.script("email");
        email.panic_next(Hook::Stop);
        changes(&core, Request::removal("big-orders")).await?;
        is_in(&core, "email", LifecycleState::Stopping).await?;
        let all = || merge(DEFINITION.trim_start().trim_start_matches("version: 1"));
        if sender_first {
            changes(&core, all()?).await?;
            is_in(&core, "email", LifecycleState::Stopping).await?;
        }
        in_time("the retry", core.retry_component("email")).await?;
        settle(&core).await?;
        is_in(&core, "email", LifecycleState::Failed).await?;
        if !sender_first {
            changes(&core, all()?).await?;
            is_in(&core, "email", LifecycleState::Failed).await?;
        }
        in_time("the retry", core.retry_component("email")).await?;
        settle(&core).await?;
        is_in(&core, "email", LifecycleState::Running).await?;
        assert_eq!(email.objects().len(), 2);
        ends(&core).await?;
    }
    Ok(())
}

/// The next object of a damaged reader waits for the sender that left.
#[tokio::test]
async fn p5_a_new_object_waits_for_the_sender_that_left() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let email = scripts.script("email");
    email.panic_next(Hook::Stop);
    changes(&core, Request::removal("big-orders")).await?;
    in_time("the retry", core.retry_component("email")).await?;
    settle(&core).await?;
    in_time("the retry", core.retry_component("email")).await?;
    settle(&core).await?;
    is_in(&core, "email", LifecycleState::Blocked).await?;
    changes(
        &core,
        merge(DEFINITION.trim_start().trim_start_matches("version: 1"))?,
    )
    .await?;
    is_in(&core, "email", LifecycleState::Running).await?;
    ends(&core).await
}

/// A new object waits for the `stop` of the old one, and the graph has nothing to do then.
#[tokio::test]
async fn p12_a_new_object_waits_for_a_stop_that_failed() -> anyhow::Result<()> {
    for sender_leaves in [true, false] {
        let scripts = Scripts::new();
        let core = running(&scripts).await?;
        let email = scripts.script("email");
        email.fail_next(Hook::Stop, Error::permanent("no answer"));
        let entry = |setting: u32| {
            format!(
                "reactions:\n  email: {{ kind: test.reaction/scripted, bootstrap: none, \
                 inputs: [big-orders], config: {{ keptSetting: {setting} }} }}"
            )
        };
        let mut next = merge(&entry(2))?;
        if sender_leaves {
            changes(&core, Request::removal("big-orders")).await?;
            let all = DEFINITION.trim_start().trim_start_matches("version: 1");
            let (all, _) = all.split_once("reactions:").expect("the sections");
            next = merge(&format!("{all}{}", entry(2)))?;
        } else {
            changes(&core, merge(&entry(1))?).await?;
        }
        is_in(&core, "email", LifecycleState::Stopping).await?;
        let settled = changes(&core, next).await?;
        assert!(settled
            .needs_fixing
            .iter()
            .any(|it| is_clean_up(it, "email")));
        is_in(&core, "email", LifecycleState::Stopping).await?;
        assert_eq!(email.count(Hook::Stop), 1);
        // Its sender can leave and come back meanwhile.
        changes(&core, Request::removal("big-orders")).await?;
        assert!(core.component("big-orders").await.is_err());
        let models = "continuousModels:\n  big-orders: { kind: test.continuous-model/scripted, \
                      bootstrap: none, inputs: [orders] }";
        changes(&core, merge(models)?).await?;
        is_in(&core, "email", LifecycleState::Stopping).await?;
        assert_eq!(email.count(Hook::Stop), 1);
        in_time("the retry", core.retry_component("email")).await?;
        settle(&core).await?;
        is_in(&core, "email", LifecycleState::Running).await?;
        assert_eq!(core.needs_fixing().await?, []);
        ends(&core).await?;
    }
    Ok(())
}

/// A start of a component whose object is damaged says that it is to run, also when the
/// first build of the next object fails.
#[tokio::test]
async fn p9_a_start_of_a_damaged_component_outlives_a_build_that_failed() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let orders = scripts.script("orders");
    orders.panic_next(Hook::Stop);
    assert!(in_time("the stop", core.stop_component("orders"))
        .await
        .is_err());
    in_time("the retry", core.retry_component("orders")).await?;
    orders.fail_next(Hook::Initialize, Error::permanent("no database"));
    assert!(in_time("the start", core.start_component("orders"))
        .await
        .is_err());
    settle(&core).await?;
    in_time("the retry", core.retry_component("orders")).await?;
    settle(&core).await?;
    is_in(&core, "orders", LifecycleState::Running).await?;
    ends(&core).await
}

/// The step of `big-orders` does not end, so a removal cuts it at the limit, and the component has
/// still to take its update. Its `stop` fails for good, and a snapshot brings it back before it has
/// left. It has the accepted setting when it runs again: on the object that it has, or on a new one.
#[tokio::test(start_paused = true)]
async fn t3_a_component_that_is_back_before_it_left_has_the_accepted_settings() -> anyhow::Result<()>
{
    let limit = format!("{DEFINITION}instance: {{ cleanupTimeoutMs: 500 }}\n");
    for setting in ["liveSetting", "keptSetting"] {
        let scripts = Scripts::new();
        let core = builder(&scripts, &limit).build().await?;
        in_time("the start", core.start()).await?;
        settle(&core).await?;
        let script = scripts.script("big-orders");
        let step = script.hold_step();
        push(&scripts.script("orders"), 1).await?;
        entered(&step).await?;
        let change = core.update_component("big-orders", move |entry| entry.setting(setting, 1));
        in_time("the change", change.into_future()).await?;
        core.save_snapshot("before-sale").await?;
        script.fail_next(Hook::Stop, Error::permanent("no answer"));
        let removal = core.remove_component("big-orders").into_future();
        let removal = in_time("the removal", removal).await?;
        let settled = in_time("the graph", core.settled(removal.revision)).await?;
        let causes = settled.needs_fixing;
        assert!(
            causes.iter().any(|it| is_clean_up(it, "big-orders")),
            "{causes:?}"
        );

        let back = in_time(
            "the change",
            core.apply_snapshot("before-sale").into_future(),
        )
        .await?;
        in_time("the graph", core.settled(back.revision)).await?;
        in_time("the retry", core.retry_component("big-orders")).await?;
        settle(&core).await?;
        in_time("the data", core.idle()).await?;
        is_in(&core, "big-orders", LifecycleState::Running).await?;
        let calls = script.calls();
        let running = calls.iter().rfind(|call| call.hook == Hook::Start);
        let running = running.map(|call| call.object);
        let of_it = calls
            .iter()
            .rev()
            .filter(|call| Some(call.object) == running);
        let mut settings = of_it.filter_map(|call| match &call.with {
            With::Build { settings, .. } | With::Settings(settings) => Some(settings),
            _ => None,
        });
        let has = settings
            .next()
            .map(|it| (&it.live_setting, &it.kept_setting));
        let given = Some(1.into());
        match setting {
            "liveSetting" => assert_eq!(has, Some((&given, &None))),
            _ => assert_eq!(has, Some((&None, &given))),
        }
        ends(&core).await?;
    }
    Ok(())
}

const LOGGED: &str = "stateStores: { disk: { kind: drasi.state-store/application } }
graph: { kind: logged, stateStore: disk }
";

/// The `stop` of `big-orders` fails for good while it is removed, or panics, and a snapshot brings
/// it back with other settings. So it gets another object beside the one that it has, in a logged
/// graph too, and doing what the graph names is the way out (P13).
#[tokio::test(start_paused = true)]
async fn p13_a_component_that_is_back_with_other_settings_gets_its_object() -> anyhow::Result<()> {
    let ways = ["setting", "keptSetting"].map(|it| [(it, false), (it, true)]);
    for graph in ["", LOGGED] {
        for (setting, panics) in ways.into_iter().flatten() {
            let what = format!("{graph}{setting}, {panics}");
            let scripts = Scripts::new();
            let disk = Scripts::new().script("disk");
            let core = builder(&scripts, &format!("{DEFINITION}{graph}"))
                .with_state_store("disk", Arc::new(ScriptedStateStore::new(&disk)))
                .with_configuration_store(Arc::new(KeptStore::default()))
                .build()
                .await?;
            in_time("the start", core.start()).await?;
            settle(&core).await?;
            core.save_snapshot("before-sale").await?;
            let change = core.update_component("big-orders", move |it| it.setting(setting, 1));
            in_time("the change", change.into_future()).await?;
            settle(&core).await?;
            let script = scripts.script("big-orders");
            match panics {
                true => script.nth(Hook::Stop, 1, Outcome::Panic),
                false => script.fail_next(Hook::Stop, Error::permanent("stuck")),
            }
            let causes = changes(&core, merge("")?.remove("big-orders")).await?;
            let causes = causes.needs_fixing;
            let waits = causes.iter().any(|it| is_clean_up(it, "big-orders"));
            assert!(waits, "{what}: {causes:?}");

            let back = core.apply_snapshot("before-sale").into_future();
            in_time("the snapshot", back).await?;
            settle(&core).await?;
            // A damaged object is stopped with the first retry, and another one is built with the next.
            for _ in 0..2 {
                if !core.needs_fixing().await?.is_empty() {
                    in_time("the retry", core.retry_component("big-orders")).await?;
                    settle(&core).await?;
                }
            }
            assert_eq!(core.needs_fixing().await?, [], "{what}");
            is_in(&core, "big-orders", LifecycleState::Running).await?;
            push(&scripts.script("orders"), 1).await?;
            in_time("the data", core.idle()).await?;
            assert_eq!(scripts.script("email").received().len(), 1, "{what}");
            let last = script.objects().last().copied();
            let started = script
                .hooks()
                .into_iter()
                .rfind(|(it, _)| *it == Hook::Start);
            assert_eq!(started.map(|(_, object)| object), last, "{what}");
            assert_eq!(built_with(&script).last(), Some(&None), "{what}");
            ends(&core).await?;
        }
    }
    Ok(())
}

/// How the first `dispose` of a removal ends, and what comes before the next one.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Begun {
    FailsForGood,
    FailsForNow,
    Panics,
    /// It fails for good, and a person asks for a new object before the retry.
    BeforeAReplace,
}

/// `orders` was saved with the setting 1 and removed with the setting `has`. Its `dispose` has
/// begun then, and has not ended.
async fn has_begun_to_leave(scripts: &Scripts, begun: Begun, has: i64) -> anyhow::Result<DrasiLib> {
    let core = running(scripts).await?;
    let orders = scripts.script("orders");
    for setting in 1..=has {
        let change =
            core.update_component("orders", move |entry| entry.setting("keptSetting", setting));
        in_time("the change", change.into_future()).await?;
        settle(&core).await?;
        if setting == 1 {
            core.save_snapshot("before").await?;
        }
    }
    let replaced = orders.count(Hook::Dispose);
    match begun {
        Begun::FailsForGood | Begun::BeforeAReplace => {
            orders.fail_next(Hook::Dispose, Error::permanent("no answer"));
        }
        // The change that brings it back tries too.
        Begun::FailsForNow => {
            for _ in 0..2 {
                orders.fail_next(Hook::Dispose, Error::retryable("busy"));
            }
        }
        Begun::Panics => orders.panic_next(Hook::Dispose),
    }
    in_time("the removal", core.remove_component("orders").into_future()).await?;
    called(&orders, Hook::Dispose, replaced + 1).await?;
    a_moment().await;
    is_in(&core, "orders", LifecycleState::Disposing).await?;
    Ok(core)
}

/// What each `dispose` of the object told it.
fn told(script: &Script, object: u64) -> Vec<Data> {
    let calls = script.calls().into_iter();
    let calls = calls.filter(|call| call.object == object);
    let told = calls.filter_map(|call| match call.with {
        With::Dispose(data) => Some(data),
        _ => None,
    });
    told.collect()
}

/// A snapshot brings `orders` back when its `dispose` has begun. No action of
/// `component_state.qnt` takes a removal back then, so `orders` is Disposing until a later call
/// returns, which tells the object the same (P8). Then it has left, and comes as a new one with
/// the accepted setting (P13).
#[tokio::test(start_paused = true)]
async fn p8_p13_a_component_whose_dispose_has_begun_leaves_before_it_is_back() -> anyhow::Result<()>
{
    use Begun::{BeforeAReplace, FailsForGood, FailsForNow, Panics};
    let all = [FailsForGood, FailsForNow, Panics, BeforeAReplace];
    for (begun, has) in all.into_iter().flat_map(|begun| [(begun, 1), (begun, 2)]) {
        let what = format!("{begun:?} {has}");
        let scripts = Scripts::new();
        let core = has_begun_to_leave(&scripts, begun, has).await?;
        let [orders, email] = ["orders", "email"].map(|name| scripts.script(name));
        let (built, leaves) = (
            built_with(&orders),
            orders.objects().pop().expect("an object"),
        );
        let back = core.apply_snapshot("before").into_future();
        in_time("the snapshot", back).await?;
        if begun == BeforeAReplace {
            let again = core
                .update_component("orders", |entry| entry)
                .replace("orders");
            in_time("the change", again.into_future()).await?;
        }
        if begun != FailsForNow {
            settle(&core).await?;
            is_in(&core, "orders", LifecycleState::Disposing).await?;
            let causes = core.needs_fixing().await?;
            assert!(is_a_clean_up_of("orders", &causes), "{what}: {causes:?}");
            let held = &causes[0].holds_back;
            assert!(held.iter().any(|it| it == "big-orders"), "{what}: {held:?}");
            let status = core.status().await?;
            assert_eq!(
                (status.applied_revision, status.error),
                (None, None),
                "{what}"
            );
            assert_eq!(
                (built_with(&orders), told(&orders, leaves).len()),
                (built.clone(), 1),
                "{what}"
            );
            in_time("the retry", core.retry_component("orders")).await?;
        }
        settle(&core).await?;
        for name in ALL {
            is_in(&core, name, LifecycleState::Running).await?;
        }
        let calls = if begun == FailsForNow { 3 } else { 2 };
        assert_eq!(told(&orders, leaves), vec![Data::Erase; calls], "{what}");
        assert_eq!(
            built_with(&orders),
            [built, vec![Some(1)]].concat(),
            "{what}"
        );
        assert_eq!(core.needs_fixing().await?, [], "{what}");
        let status = core.status().await?;
        let accepted = Some(status.accepted_revision);
        assert_eq!(
            (status.applied_revision, status.error),
            (accepted, None),
            "{what}"
        );
        let left = core.configuration()?;
        assert_eq!(
            (left.pending_updates, left.pending_directives),
            (vec![], vec![]),
            "{what}"
        );
        push(&orders, 1).await?;
        in_time("the data", core.idle()).await?;
        assert_eq!(email.received().len(), 1, "{what}");
        ends(&core).await?;
    }
    Ok(())
}

/// The same, and an all-or-nothing change brings `orders` back, or gives it another setting when it
/// is accepted already. Nothing of the change reaches the graph before `orders` has left (the rules
/// 19 and 33 of the unit). A withdrawal ends the wait. A change that only `email` is in does not
/// wait (`beginApplyDue`).
#[tokio::test(start_paused = true)]
async fn p8_u5_a_change_waits_for_a_component_whose_dispose_has_begun() -> anyhow::Result<()> {
    let all = [(1, false), (2, false), (2, true)];
    for ((has, is_accepted), is_withdrawn) in
        all.into_iter().flat_map(|of| [(of, false), (of, true)])
    {
        let what = format!("{has} {is_accepted} {is_withdrawn}");
        let scripts = Scripts::new();
        let core = has_begun_to_leave(&scripts, Begun::FailsForGood, has).await?;
        let [orders, model] = ["orders", "big-orders"].map(|name| scripts.script(name));
        let (built, leaves) = (
            built_with(&orders),
            orders.objects().pop().expect("an object"),
        );
        let change = if is_accepted {
            let back = core.apply_snapshot("before").into_future();
            in_time("the snapshot", back).await?;
            core.update_component("orders", |entry| entry.setting("keptSetting", 3))
        } else {
            let other =
                core.update_component("big-orders", |entry| entry.setting("keptSetting", 2));
            in_time("the change", other.into_future()).await?;
            core.apply_snapshot("before")
        };
        settle(&core).await?;
        let change = change.all_or_nothing(HOUR).into_future();
        let revision = in_time("the change", change).await?.revision;
        a_moment().await;
        is_in(&core, "orders", LifecycleState::Disposing).await?;
        let causes = core.needs_fixing().await?;
        assert!(is_a_clean_up_of("orders", &causes), "{what}: {causes:?}");
        assert_eq!(
            core.status().await?.change,
            ChangeStatus::Changing,
            "{what}"
        );
        let model_had = built_with(&model);
        assert_eq!(
            model_had.last(),
            Some(&(!is_accepted).then_some(2)),
            "{what}"
        );
        if is_withdrawn {
            in_time("the withdrawal", core.withdraw(revision)).await?;
            let ended = in_time("the change", core.settled(revision)).await?.ended;
            let reason = PutBackReason::Withdrawn;
            let says = matches!(&ended, ChangeEnd::PutBack { reason: it, .. } if *it == reason);
            assert!(says, "{what}: {ended:?}");
            settle(&core).await?;
            is_in(&core, "orders", LifecycleState::Disposing).await?;
        }
        in_time("the retry", core.retry_component("orders")).await?;
        settle(&core).await?;
        assert_eq!(told(&orders, leaves), [Data::Erase; 2], "{what}");
        if !is_withdrawn {
            let ended = in_time("the change", core.settled(revision)).await?.ended;
            assert_eq!(ended, ChangeEnd::Applied, "{what}");
        }
        let comes = match (is_accepted, is_withdrawn) {
            (false, true) => None,
            (false, false) | (true, true) => Some(Some(1)),
            (true, false) => Some(Some(3)),
        };
        assert_eq!(
            built_with(&orders),
            [built, Vec::from_iter(comes)].concat(),
            "{what}"
        );
        if comes.is_some() {
            for name in ALL {
                is_in(&core, name, LifecycleState::Running).await?;
            }
            assert_eq!(core.needs_fixing().await?, [], "{what}");
        } else {
            assert!(core.component("orders").await.is_err(), "{what}");
            is_in(&core, "big-orders", LifecycleState::Blocked).await?;
        }
        let model_has = if is_accepted || is_withdrawn {
            vec![]
        } else {
            vec![None]
        };
        assert_eq!(
            built_with(&model),
            [model_had, model_has].concat(),
            "{what}"
        );
        ends(&core).await?;
    }

    let scripts = Scripts::new();
    let core = has_begun_to_leave(&scripts, Begun::FailsForGood, 2).await?;
    let [orders, email] = ["orders", "email"].map(|name| scripts.script(name));
    let (built, leaves) = (
        built_with(&orders),
        orders.objects().pop().expect("an object"),
    );
    let back = core.apply_snapshot("before").into_future();
    in_time("the snapshot", back).await?;
    settle(&core).await?;
    let change = core.update_component("email", |entry| entry.setting("keptSetting", 4));
    let change = change.all_or_nothing(HOUR).into_future();
    let revision = in_time("the change", change).await?.revision;
    let ended = in_time("its end", core.settled(revision)).await?.ended;
    assert_eq!(ended, ChangeEnd::Applied);
    assert_eq!(built_with(&email).last(), Some(&Some(4)));
    is_in(&core, "orders", LifecycleState::Disposing).await?;
    assert!(is_a_clean_up_of("orders", &core.needs_fixing().await?));
    in_time("the retry", core.retry_component("orders")).await?;
    settle(&core).await?;
    assert_eq!(told(&orders, leaves), [Data::Erase; 2]);
    assert_eq!(built_with(&orders), [built, vec![Some(1)]].concat());
    for name in ALL {
        is_in(&core, name, LifecycleState::Running).await?;
    }
    assert_eq!(core.needs_fixing().await?, []);
    ends(&core).await
}
