// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Whether a component is to run. Its definition, a request and a start of the instance say
//! it. A failure, a wait, a new object and a stop of the instance do not.
//!
//! `orders` is a source, `big-orders` reads it and `email` reads `big-orders`.

use std::future::IntoFuture as _;

use drasi_contracts::contract::prelude::Error;
use drasi_lib::{
    definition::{GraphDefinition, GraphDefinitionExt as _},
    graph::LifecycleState,
    management::Request,
    status::{Cause, ChangeStatus, Problem},
    DrasiError, DrasiLib,
};
use drasi_scripted_components::{Hook, Outcome, Script, Scripts};

use super::new_data_path::{in_time, push, running, settle, ALL, DEFINITION};
use crate::support::{
    declared_id,
    scripted_instance::{builder, called, entered, started, starts_without},
    wait_status, HostAccess as _,
};

/// The components that are to run.
fn to_run(core: &DrasiLib) -> anyhow::Result<Vec<&'static str>> {
    let observed = core.graph_control()?.observed();
    let mut names = Vec::new();
    for name in ALL {
        let id = declared_id(core, name)?;
        if observed.components[&id].to_run {
            names.push(name);
        }
    }
    Ok(names)
}

fn merge(yaml: &str) -> anyhow::Result<Request> {
    Ok(Request::merge(GraphDefinition::from_yaml(yaml)?))
}

/// `email`, with an entry that says whether it starts by itself.
fn email_starts(auto_start: bool) -> anyhow::Result<Request> {
    merge(&format!(
        "version: 1
reactions:
  email:
    kind: test.reaction/scripted
    bootstrap: none
    autoStart: {auto_start}
    inputs: [big-orders]"
    ))
}

async fn changes(core: &DrasiLib, request: Request) -> anyhow::Result<()> {
    let change = in_time("the change", core.apply(request).into_future()).await?;
    in_time("the graph", core.settled(change.revision)).await?;
    Ok(())
}

async fn is_in(core: &DrasiLib, name: &str, state: LifecycleState) -> anyhow::Result<()> {
    assert_eq!(core.component(name).await?.state, state, "{name}");
    Ok(())
}

async fn ends(core: &DrasiLib) -> anyhow::Result<()> {
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn u1_a_start_of_the_instance_starts_what_a_request_stopped() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    in_time("the stop of email", core.stop_component("email")).await?;
    assert_eq!(to_run(&core)?, ["orders", "big-orders"]);
    in_time("the stop", core.stop()).await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    for name in ALL {
        is_in(&core, name, LifecycleState::Running).await?;
    }
    assert_eq!(to_run(&core)?, ALL);
    ends(&core).await
}

#[tokio::test]
async fn u1_a_stop_of_the_instance_keeps_what_is_to_run() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    in_time("the stop of email", core.stop_component("email")).await?;
    in_time("the stop", core.stop()).await?;
    for name in ALL {
        is_in(&core, name, LifecycleState::Stopped).await?;
    }
    assert_eq!(to_run(&core)?, ["orders", "big-orders"]);
    assert_eq!(core.needs_fixing().await?, []);
    // What is to run waits for the start of the instance, also with a new object.
    changes(
        &core,
        merge("version: 1\nsources:\n  orders: { kind: test.source/scripted, config: { keptSetting: 1 } }")?,
    )
    .await?;
    is_in(&core, "orders", LifecycleState::Stopped).await?;
    assert_eq!(to_run(&core)?, ["orders", "big-orders"]);
    ends(&core).await
}

#[tokio::test]
async fn p9_a_retry_does_not_start_what_the_user_stopped() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let email = scripts.script("email");
    // Its last step fails while a stop drains it: it is not to run from the stop on, and its
    // failure stays.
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
        async move { core.stop_component("email").await }
    });
    wait_status(&core, "email", LifecycleState::Stopping).await;
    gate.release();
    let stopped = in_time("the stop of email", stops).await?;
    assert!(stopped.is_err(), "{stopped:?}");
    settle(&core).await?;
    assert_eq!(to_run(&core)?, ["orders", "big-orders"]);
    is_in(&core, "email", LifecycleState::Failed).await?;
    let starts = email.count(Hook::Start);

    in_time("the retry", core.retry_component("email")).await?;
    settle(&core).await?;
    is_in(&core, "email", LifecycleState::Stopped).await?;
    assert_eq!(email.count(Hook::Start), starts);
    ends(&core).await
}

/// The same for a component whose creation failed, and that is not to run by its definition.
#[tokio::test]
async fn p9_a_retry_of_a_creation_starts_only_what_is_to_run() -> anyhow::Result<()> {
    for auto_start in [false, true] {
        let scripts = Scripts::new();
        let core = running(&scripts).await?;
        changes(&core, Request::removal("email")).await?;
        let email = scripts.script("email");
        let starts = email.count(Hook::Start);
        email.fail_next(Hook::Initialize, Error::permanent("no mail server"));
        changes(&core, email_starts(auto_start)?).await?;
        is_in(&core, "email", LifecycleState::CreationFailed).await?;

        in_time("the retry", core.retry_component("email")).await?;
        settle(&core).await?;
        let (state, more) = match auto_start {
            true => (LifecycleState::Running, 1),
            false => (LifecycleState::Stopped, 0),
        };
        is_in(&core, "email", state).await?;
        assert_eq!(email.count(Hook::Start), starts + more);
        ends(&core).await?;
    }
    Ok(())
}

#[tokio::test]
async fn p9_a_request_for_a_component_that_waits_is_kept() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    changes(&core, Request::removal("big-orders")).await?;
    is_in(&core, "email", LifecycleState::Blocked).await?;
    in_time("the stop of email", core.stop_component("email")).await?;
    is_in(&core, "email", LifecycleState::Blocked).await?;
    changes(&core, merge(DEFINITION)?).await?;
    is_in(&core, "big-orders", LifecycleState::Running).await?;
    is_in(&core, "email", LifecycleState::Stopped).await?;
    assert_eq!(to_run(&core)?, ["orders", "big-orders"]);
    ends(&core).await
}

// ---------------------------------------------------------------------
// The instance beside a failed component: `orders`, and `email` reads it.
// ---------------------------------------------------------------------

const TWO: &str = "
version: 1
sources:
  orders: { kind: test.source/scripted }
reactions:
  email: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }
";

/// [`TWO`], and the graph tries a component again by itself this many times.
fn two_with_retries(limit: u32) -> String {
    let instance = format!("version: 1\ninstance: {{ retryLimit: {limit} }}\n");
    TWO.replace("version: 1\n", &instance)
}

fn no_mail_server() -> Error {
    Error::permanent("no mail server")
}

/// The next record makes `email` fail with `error`, and it is on the way to Failed.
async fn fails_at_a_record(scripts: &Scripts, error: Error) -> anyhow::Result<Script> {
    let email = scripts.script("email");
    email.fail_step(1, error);
    push(&scripts.script("orders"), 1).await?;
    Ok(email)
}

/// `email` is Failed for want of a mail server, and nothing else needs fixing.
async fn has_failed(core: &DrasiLib) -> anyhow::Result<()> {
    is_in(core, "email", LifecycleState::Failed).await?;
    let causes = core.needs_fixing().await?;
    assert!(
        matches!(&causes[..], [Cause { component, problem: Problem::Failed { cause }, .. }]
            if component == "email" && cause.contains("no mail server")),
        "{causes:?}"
    );
    Ok(())
}

/// The new object of `email` could not be built, and nothing else needs fixing.
async fn is_not_built(core: &DrasiLib) -> anyhow::Result<()> {
    let causes = core.needs_fixing().await?;
    assert!(
        matches!(&causes[..], [Cause { component, problem: Problem::UpdateNotBuilt { failure }, .. }]
            if component == "email" && failure.contains("no mail server")),
        "{causes:?}"
    );
    Ok(())
}

/// D1, `stop`: only a Running component becomes Stopped.
#[tokio::test]
async fn u1_a_stop_of_the_instance_leaves_a_failed_component_failed() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, TWO).await?;
    fails_at_a_record(&scripts, no_mail_server()).await?;
    wait_status(&core, "email", LifecycleState::Failed).await;
    let id = declared_id(&core, "email")?;
    let before = core.graph_control()?.observed().components[&id].clone();
    in_time("the stop", core.stop()).await?;
    settle(&core).await?;
    has_failed(&core).await?;
    is_in(&core, "orders", LifecycleState::Stopped).await?;
    let now = core.graph_control()?.observed().components[&id].clone();
    assert_eq!(now.failure, before.failure);
    assert!(before.to_run && now.to_run);
    ends(&core).await
}

/// `stop`: the same for a failure whose `stop` hook still runs, and the answer does not name it.
#[tokio::test]
async fn u1_a_stop_during_a_failure_leaves_it_on_record() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, TWO).await?;
    let stop = scripts.script("email").hold(Hook::Stop);
    let email = fails_at_a_record(&scripts, no_mail_server()).await?;
    entered(&stop).await?;
    let (stopped, released) = tokio::join!(in_time("the stop", core.stop()), async {
        // The graph has the request when `orders` has stopped for it.
        wait_status(&core, "orders", LifecycleState::Stopped).await;
        is_in(&core, "email", LifecycleState::Stopping).await?;
        stop.release();
        anyhow::Ok(())
    });
    released?;
    stopped?;
    settle(&core).await?;
    has_failed(&core).await?;
    assert_eq!(email.count(Hook::Stop), 1);
    ends(&core).await
}

/// `requestStop`: a stop request for the one component ends its error.
#[tokio::test]
async fn p9_a_stop_of_one_component_still_ends_its_error() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, TWO).await?;
    fails_at_a_record(&scripts, no_mail_server()).await?;
    wait_status(&core, "email", LifecycleState::Failed).await;
    in_time("the stop of email", core.stop_component("email")).await?;
    settle(&core).await?;
    is_in(&core, "email", LifecycleState::Stopped).await?;
    assert_eq!(core.needs_fixing().await?, []);
    ends(&core).await
}

/// D2, `aStopKeepsTheObjects`: the old object works before the stop and after the next start.
#[tokio::test]
async fn u1_a_stop_of_the_instance_keeps_an_update_that_was_not_built() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, TWO).await?;
    let email = scripts.script("email");
    email.fail_next(Hook::Initialize, no_mail_server());
    let setting = "bootstrap: none, config: { keptSetting: 1 }";
    changes(&core, merge(&TWO.replace("bootstrap: none", setting))?).await?;
    is_not_built(&core).await?;
    let builds = email.count(Hook::Build);

    in_time("the stop", core.stop()).await?;
    settle(&core).await?;
    is_in(&core, "email", LifecycleState::Stopped).await?;
    is_not_built(&core).await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    is_in(&core, "email", LifecycleState::Running).await?;
    is_not_built(&core).await?;
    assert_eq!(email.count(Hook::Build), builds);
    let calls = email.hooks().into_iter();
    let starts = calls.filter(|(hook, _)| *hook == Hook::Start);
    let starts: Vec<_> = starts.map(|(_, object)| object).collect();
    let first = email.objects()[0];
    assert_eq!(starts, [first, first]);
    ends(&core).await
}

/// D6, `runsOnlyInARunningInstance`.
#[tokio::test]
async fn u1_what_is_added_after_the_stop_of_an_empty_instance_does_not_start() -> anyhow::Result<()>
{
    let scripts = Scripts::new();
    let core = started(&scripts, "version: 1").await?;
    in_time("the stop", core.stop()).await?;
    changes(&core, merge(TWO)?).await?;
    let email = scripts.script("email");
    is_in(&core, "email", LifecycleState::Stopped).await?;
    assert_eq!(email.count(Hook::Start), 0);
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    is_in(&core, "email", LifecycleState::Running).await?;
    ends(&core).await
}

/// D5, `start` and unit rule 4: the start does all of its work and then names what is failed.
#[tokio::test]
async fn u1_a_start_that_fails_still_tries_a_failed_creation_again() -> anyhow::Result<()> {
    for fails_again in [false, true] {
        let scripts = Scripts::new();
        let [orders, email] = ["orders", "email"].map(|name| scripts.script(name));
        orders.fail_next(Hook::Start, Error::permanent("no database"));
        for _ in 0..=usize::from(fails_again) {
            email.fail_next(Hook::Initialize, Error::retryable("no mail server"));
        }
        let core = builder(&scripts, &two_with_retries(0)).build().await?;
        settle(&core).await?;
        is_in(&core, "email", LifecycleState::CreationFailed).await?;

        let (failed, state): (&[&str], _) = match fails_again {
            false => (&["orders"], LifecycleState::Running),
            true => (&["email", "orders"], LifecycleState::CreationFailed),
        };
        let answer = in_time("the start", core.start()).await;
        let Err(DrasiError::PartialStart {
            failed: mut names, ..
        }) = answer
        else {
            panic!("the start is not complete: {answer:?}");
        };
        // They come in the order of their random IDs.
        names.sort();
        assert_eq!(names, failed);
        // The pruning has begun.
        assert_eq!(core.status().await?.orphan_cleanup.run, 1);
        settle(&core).await?;
        is_in(&core, "orders", LifecycleState::Failed).await?;
        is_in(&core, "email", state).await?;
        assert_eq!(email.objects().len(), 2);
        ends(&core).await?;
    }
    Ok(())
}

/// `start`, G9: only a request for the one component ends its error.
#[tokio::test]
async fn u1_a_start_of_the_instance_leaves_a_failed_component_failed() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, TWO).await?;
    let email = fails_at_a_record(&scripts, no_mail_server()).await?;
    wait_status(&core, "email", LifecycleState::Failed).await;
    in_time("the stop", core.stop()).await?;
    in_time("the start", starts_without(&core, &["email"])).await;
    settle(&core).await?;
    has_failed(&core).await?;
    is_in(&core, "orders", LifecycleState::Running).await?;
    assert_eq!(email.count(Hook::Start), 1);

    in_time("the start of email", core.start_component("email")).await?;
    settle(&core).await?;
    is_in(&core, "email", LifecycleState::Running).await?;
    assert_eq!(email.objects().len(), 1);
    ends(&core).await
}

/// [`TWO`] without a retry of the graph, and `email` starts only when a person asks for it.
fn two_where_email_rests() -> String {
    let rests = "bootstrap: none, autoStart: false";
    two_with_retries(0).replace("bootstrap: none", rests)
}

/// `start` tries each failed creation again. `email` is not to run, so it is built and rests.
#[tokio::test]
async fn u1_a_start_tries_the_creation_again_of_a_component_that_is_not_to_run(
) -> anyhow::Result<()> {
    for fails_again in [false, true] {
        let scripts = Scripts::new();
        let email = scripts.script("email");
        for _ in 0..=usize::from(fails_again) {
            email.fail_next(Hook::Initialize, Error::retryable("no mail server"));
        }
        let core = builder(&scripts, &two_where_email_rests()).build().await?;
        settle(&core).await?;
        is_in(&core, "email", LifecycleState::CreationFailed).await?;

        let state = if fails_again {
            in_time("the start", starts_without(&core, &["email"])).await;
            LifecycleState::CreationFailed
        } else {
            in_time("the start", core.start()).await?;
            assert_eq!(core.needs_fixing().await?, []);
            LifecycleState::Stopped
        };
        settle(&core).await?;
        is_in(&core, "email", state).await?;
        is_in(&core, "orders", LifecycleState::Running).await?;
        assert_eq!(email.objects().len(), 2);
        assert_eq!(email.count(Hook::Start), 0);
        ends(&core).await?;
    }
    Ok(())
}

/// Unit rule 4: a start names each component that it leaves Failed, also one that is not to run.
/// A component that only waits is no error.
#[tokio::test]
async fn u4_a_start_names_a_failed_component_that_is_not_to_run() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, &two_where_email_rests()).await?;
    let email = scripts.script("email");
    email.fail_next(Hook::Start, no_mail_server());
    let answer = in_time("the start of email", core.start_component("email")).await;
    assert!(answer.is_err(), "{answer:?}");
    in_time("the stop", core.stop()).await?;
    in_time("the start", starts_without(&core, &["email"])).await;
    settle(&core).await?;
    has_failed(&core).await?;
    is_in(&core, "orders", LifecycleState::Running).await?;
    assert_eq!(email.count(Hook::Start), 1);

    in_time("the start of email", core.start_component("email")).await?;
    settle(&core).await?;
    is_in(&core, "email", LifecycleState::Running).await?;
    changes(&core, Request::removal("orders")).await?;
    is_in(&core, "email", LifecycleState::Blocked).await?;
    in_time("the stop", core.stop()).await?;
    in_time("the start", core.start()).await?;
    ends(&core).await
}

/// P8 with `wantsRun`: the graph tries nothing again there. The next start tries it at once, and
/// names it when it fails again.
#[tokio::test]
async fn u1_no_retry_of_the_graph_in_an_instance_that_does_not_run() -> anyhow::Result<()> {
    for fails_again in [false, true] {
        let scripts = Scripts::new();
        let core = started(&scripts, &two_with_retries(2)).await?;
        let stop = scripts.script("email").hold(Hook::Stop);
        let can_pass = || Error::retryable("no mail server");
        let email = fails_at_a_record(&scripts, can_pass()).await?;
        entered(&stop).await?;
        let (stopped, ()) = tokio::join!(in_time("the stop", core.stop()), async {
            wait_status(&core, "orders", LifecycleState::Stopped).await;
            stop.release();
        });
        stopped?;
        settle(&core).await?;
        assert_eq!(core.status().await?.change, ChangeStatus::Settled);
        has_failed(&core).await?;
        assert_eq!((email.count(Hook::Start), email.count(Hook::Stop)), (1, 1));

        if fails_again {
            email.fail_next(Hook::Start, can_pass());
            in_time("the start", starts_without(&core, &["email"])).await;
            called(&email, Hook::Start, 3).await?;
        } else {
            in_time("the start", core.start()).await?;
        }
        settle(&core).await?;
        is_in(&core, "email", LifecycleState::Running).await?;
        assert_eq!(core.needs_fixing().await?, []);
        assert_eq!(email.objects().len(), 1);
        ends(&core).await?;
    }
    Ok(())
}
