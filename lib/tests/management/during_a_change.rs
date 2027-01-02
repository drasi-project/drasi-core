// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a host gets while DrasiLib carries out a change, through its public API only: a
//! read is answered at once, and a request that changes the configuration takes its turn.
//!
//! The running example is the source `orders`, the continuous model `big-orders` that reads
//! it, and the reaction `email` that reads the model. The change gives `email` a new setting
//! and another way to start, so the old object goes before the new one is built. The `stop`
//! of the old one waits at a gate, so the change is under way for as long as the test wants.

use std::{future::IntoFuture as _, pin::pin, sync::Arc, time::Duration};

use anyhow::Context as _;
use drasi_contracts::contract::prelude::*;
use drasi_lib::{
    definition::{ExportOptions, GraphDefinition, GraphDefinitionExt as _},
    graph::LifecycleState,
    management::{ApplyOutcome, Request},
    status::{ChangeEnd, ChangeStatus, ComponentFilter, Fix, Flow, Problem, Started},
    DrasiError, DrasiLib, DrasiLibBuilder,
};
use drasi_scripted_components::{Gate, Hook, Scripts};
use futures::poll;

use super::{
    answers::a_moment,
    new_data_path::{
        builder, disposed_with, hooks, ids, in_time, numbers, push, settle, DEFINITION,
    },
    stores,
};
use crate::support::{kept_store::KeptStore, wait_status};

fn merge(yaml: &str) -> Request {
    Request::merge(GraphDefinition::from_yaml(yaml).expect("a definition"))
}

/// Another setting of `email`, and another user of its identity provider. The object that has
/// the provider goes before the next one is built (P6), so the change is under way until then.
fn email_with(setting: u32) -> Request {
    merge(&format!(
        "version: 1
identityProviders:
  corp: {{ kind: drasi.identity-provider/test, config: {{ username: user-{setting} }} }}
reactions:
  email:
    kind: test.reaction/scripted
    bootstrap: none
    inputs: [big-orders]
    identity: corp
    config: {{ needs: [identity], keptSetting: {setting} }}"
    ))
}

/// Another setting of `email` alone. Its new object is built beside the one that it has.
fn email_beside_with(setting: u32) -> Request {
    merge(&format!(
        "version: 1
reactions:
  email:
    kind: test.reaction/scripted
    bootstrap: none
    inputs: [big-orders]
    identity: corp
    config: {{ needs: [identity], keptSetting: {setting} }}"
    ))
}

fn orders_with(setting: u32) -> Request {
    merge(&format!(
        "version: 1
sources:
  orders: {{ kind: test.source/scripted, config: {{ keptSetting: {setting} }} }}"
    ))
}

/// `audit` reads `orders`.
fn audit() -> Request {
    merge(
        "version: 1
reactions:
  audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }",
    )
}

/// The running example at revision 1, with the snapshot `before`. The time limits are longer
/// than a test waits.
async fn started(scripts: &Scripts) -> anyhow::Result<DrasiLib> {
    started_with(scripts, |builder| builder).await
}

async fn started_with(
    scripts: &Scripts,
    with: impl FnOnce(DrasiLibBuilder) -> DrasiLibBuilder,
) -> anyhow::Result<DrasiLib> {
    let limits = "instance: { cleanupTimeoutMs: 120000, shutdownTimeoutMs: 120000 }";
    let inputs = "bootstrap: none, inputs: [big-orders]";
    let definition = DEFINITION.replace(
        inputs,
        &format!("{inputs}, identity: corp, config: {{ needs: [identity] }}"),
    );
    let corp = "identityProviders: { corp: { kind: drasi.identity-provider/test, config: { username: user-0 } } }";
    let core = builder(scripts, &format!("{definition}{corp}\n{limits}\n"))
        .with_plugins(&stores::with_identities()?);
    let core = with(core).build().await?;
    core.start().await?;
    settle(&core).await?;
    core.save_snapshot("before").await?;
    Ok(core)
}

/// The change to revision 2 is accepted, and it waits at the `stop` of `email`.
async fn changing(core: &DrasiLib, scripts: &Scripts) -> anyhow::Result<(ApplyOutcome, Gate)> {
    changing_to(core, scripts, email_with(1)).await
}

async fn changing_to(
    core: &DrasiLib,
    scripts: &Scripts,
    request: Request,
) -> anyhow::Result<(ApplyOutcome, Gate)> {
    let gate = scripts.script("email").hold(Hook::Stop);
    let change = in_time("the change", core.apply(request).into_future()).await?;
    assert_eq!(change.revision, 2);
    gate.entered().await.map_err(anyhow::Error::msg)?;
    Ok((change, gate))
}

async fn settled(core: &DrasiLib, revision: u64) -> anyhow::Result<()> {
    let settled = in_time("the graph", core.settled(revision)).await?;
    assert_eq!(settled.ended, ChangeEnd::Applied);
    assert_eq!(settled.needs_fixing, []);
    Ok(())
}

async fn ended(core: &DrasiLib) -> anyhow::Result<()> {
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The setting of `email` in a definition.
fn setting_of_email(definition: &GraphDefinition) -> Option<serde_json::Value> {
    let entry = serde_json::to_value(definition).expect("JSON");
    let setting = entry.pointer("/reactions/email/config/keptSetting");
    setting.cloned()
}

// ---------------------------------------------------------------------
// Reads.
// ---------------------------------------------------------------------

async fn reads_are_answered() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts).await?;
    let (change, gate) = changing_to(&core, &scripts, email_beside_with(1)).await?;

    in_time("the reads", async {
        // The definition that was accepted.
        assert_eq!(core.configuration()?.revision, 2);
        let export = core.export_definition(ExportOptions::default()).await?;
        assert_eq!(setting_of_email(&export), Some(1.into()));
        let (_, entry) = core.component_entry("email")?;
        let entry = serde_json::to_value(entry)?;
        assert_eq!(entry.pointer("/config/keptSetting"), Some(&1.into()));

        // The graph as it is now.
        let status = core.status().await?;
        assert_eq!(status.accepted_revision, 2);
        assert_eq!(status.change, ChangeStatus::Changing);
        assert_eq!(core.needs_fixing().await?, []);
        assert_eq!(core.graph().await?.components.len(), 3);
        assert_eq!(core.components(ComponentFilter::default()).await?.len(), 3);
        let email = core.component("email").await?;
        assert_eq!(email.state, LifecycleState::Stopping);

        // The receipts, the journal and the snapshots.
        let receipt = core.receipt(change.request_id()).await?;
        assert_eq!(receipt.map(|receipt| receipt.revision), Some(2));
        assert!(core.receipt("nobody-sent-it").await?.is_none());
        let changes = core.configuration_changes(1).await?;
        let revisions: Vec<_> = changes.iter().map(|change| change.revision).collect();
        assert_eq!(revisions, [2]);
        assert_eq!(core.snapshots().await?.len(), 1);
        assert_eq!(core.snapshot("before").await?.revision, 1);
        let options = ExportOptions::default();
        let export = core.export_snapshot("before", options).await?;
        assert_eq!(setting_of_email(&export), None);
        anyhow::Ok(())
    })
    .await?;

    // A preview is made against the definition that was accepted.
    let preview = |request| core.preview(request).request_id("preview").into_future();
    let during = in_time("the previews", async {
        let same = preview(email_beside_with(1)).await?;
        assert_eq!(same.change.operations, []);
        let added = preview(audit()).await?;
        assert_eq!((added.change.from_revision, added.change.revision), (2, 3));
        let conflict = core.preview(audit()).expected_revision(1).await;
        assert!(
            matches!(
                conflict,
                Err(DrasiError::RevisionConflict {
                    expected: 1,
                    actual: 2,
                    ..
                })
            ),
            "{conflict:?}"
        );
        let refused = preview(merge(
            "version: 1
reactions:
  audit: { kind: test.reaction/scripted, inputs: [orders], config: { outputz: 5 } }",
        ))
        .await;
        assert!(
            matches!(refused, Err(DrasiError::Refused(_))),
            "{refused:?}"
        );
        anyhow::Ok(preview(orders_with(2)).await?)
    })
    .await?;
    assert_eq!(core.status().await?.change, ChangeStatus::Changing);

    // It is the answer that the same call gives when no change is under way.
    gate.release();
    settled(&core, 2).await?;
    let after = in_time("the preview", preview(orders_with(2))).await?;
    assert_eq!(during.change, after.change);
    ended(&core).await
}

#[tokio::test]
async fn a_read_is_answered_while_a_change_is_carried_out() -> anyhow::Result<()> {
    reads_are_answered().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_read_is_answered_while_a_change_is_carried_out_on_two_threads() -> anyhow::Result<()> {
    reads_are_answered().await
}

/// Unit rule 6: a command is no change, so the change that goes on does not hold it back.
#[tokio::test]
async fn g3_a_switch_is_set_while_a_change_is_carried_out() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts).await?;
    let (_, gate) = changing(&core, &scripts).await?;
    for name in ["orders", "email"] {
        in_time("the command", core.set_flow(name, Flow::Off)).await?;
        assert_eq!(core.component(name).await?.flow, Flow::Off, "{name}");
    }
    gate.release();
    settled(&core, 2).await?;
    assert_eq!(core.component("email").await?.flow, Flow::Off);
    ended(&core).await
}

/// What a new setting of `email` does depends on the object that the change makes, so the
/// preview waits for it. It holds no other read.
#[tokio::test]
async fn a_preview_of_a_component_that_is_being_changed_takes_its_turn() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts).await?;
    let (_, gate) = changing(&core, &scripts).await?;
    let preview = || core.preview(email_with(2)).request_id("preview");
    let mut during = pin!(preview().into_future());
    assert!(poll!(during.as_mut()).is_pending());
    for _ in 0..2 {
        in_time("a read", core.snapshots()).await?;
        assert!(poll!(during.as_mut()).is_pending());
    }
    gate.release();
    let during = in_time("the preview", during).await?;
    settled(&core, 2).await?;
    let after = in_time("the preview", preview().into_future()).await?;
    assert_eq!(during.change, after.change);
    ended(&core).await
}

/// The store is slow with one answer. The other reads do not wait for it, and the store is
/// closed after it.
#[tokio::test]
async fn a_slow_read_holds_no_other_read_and_is_answered_before_the_close() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let store = KeptStore::default();
    let core = started_with(&scripts, |it| {
        it.with_configuration_store(Arc::new(store.clone()))
    })
    .await?;
    let core = Arc::new(core);
    let (change, gate) = changing(&core, &scripts).await?;
    let held = store.hold_receipts().await;
    let mut slow = pin!(core.receipt(change.request_id()));
    assert!(poll!(slow.as_mut()).is_pending());
    in_time("a read", core.configuration_changes(0)).await?;
    assert!(poll!(slow.as_mut()).is_pending());

    gate.release();
    settled(&core, 2).await?;
    let shutdown = tokio::spawn({
        let core = core.clone();
        async move { core.shutdown().await }
    });
    let orders = scripts.script("orders");
    let work = async {
        while orders.count(Hook::Dispose) == 0 {
            tokio::task::yield_now().await;
        }
    };
    in_time("the end of the graph", work).await;
    // Turns enough for a close that would not wait.
    for _ in 0..1000 {
        tokio::task::yield_now().await;
    }
    assert!(!shutdown.is_finished());
    drop(held);
    let receipt = in_time("the slow read", slow).await?;
    assert_eq!(receipt.map(|receipt| receipt.revision), Some(2));
    in_time("the shutdown", shutdown).await?.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// Requests that change the configuration.
// ---------------------------------------------------------------------

async fn definitions_take_their_turn() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts).await?;
    let (_, gate) = changing(&core, &scripts).await?;
    let mut second = pin!(core.apply(orders_with(2)).into_future());
    assert!(poll!(second.as_mut()).is_pending());
    let mut third = pin!(core.apply(audit()).into_future());
    assert!(poll!(third.as_mut()).is_pending());
    // The driver has both when it answers this one, which came after them.
    in_time("a read", core.snapshots()).await?;
    assert!(poll!(third.as_mut()).is_pending());
    assert!(poll!(second.as_mut()).is_pending());
    assert_eq!(core.configuration()?.revision, 2);

    gate.release();
    assert_eq!(in_time("the second", second).await?.revision, 3);
    let email = scripts.script("email");
    assert_eq!(email.count(Hook::Dispose), 1, "the first is carried out");
    assert_eq!(in_time("the third", third).await?.revision, 4);
    settled(&core, 4).await?;

    let changes = core.configuration_changes(0).await?;
    let revisions = changes.iter().map(|it| (it.from_revision, it.revision));
    let revisions: Vec<_> = revisions.collect();
    assert_eq!(revisions, [(0, 1), (1, 2), (2, 3), (3, 4)]);
    for (name, objects) in [("orders", 2), ("big-orders", 1), ("email", 2), ("audit", 1)] {
        wait_status(&core, name, LifecycleState::Running).await;
        assert_eq!(scripts.script(name).objects().len(), objects, "{name}");
    }
    push(&scripts.script("orders"), 1).await?;
    for name in ["email", "audit"] {
        let script = scripts.script(name);
        script.wait_records(1).await.map_err(anyhow::Error::msg)?;
        assert_eq!(ids(&script), numbers(1..=1), "{name}");
    }
    ended(&core).await
}

#[tokio::test]
async fn a_second_definition_takes_its_turn_after_the_first() -> anyhow::Result<()> {
    definitions_take_their_turn().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_definition_takes_its_turn_after_the_first_on_two_threads() -> anyhow::Result<()> {
    definitions_take_their_turn().await
}

#[tokio::test]
async fn a_removal_during_a_change_takes_its_turn() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts).await?;
    let (_, gate) = changing(&core, &scripts).await?;
    let mut removal = pin!(core.remove_component("email").into_future());
    assert!(poll!(removal.as_mut()).is_pending());
    in_time("a read", core.snapshots()).await?;
    assert!(poll!(removal.as_mut()).is_pending());
    core.component("email").await?;

    gate.release();
    assert_eq!(in_time("the removal", removal).await?.revision, 3);
    settled(&core, 3).await?;
    let gone = core.component("email").await;
    assert!(matches!(gone, Err(DrasiError::NotFound { .. })), "{gone:?}");
    // The change replaced the object, and the removal erased the data.
    let email = disposed_with(&scripts.script("email"));
    assert_eq!(email, [Data::Keep, Data::Erase]);
    ended(&core).await
}

/// The shutdown waits for the change, and a definition that has not had its turn is refused.
#[tokio::test]
async fn a_shutdown_during_a_change_ends_as_before() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts).await?;
    let (_, gate) = changing(&core, &scripts).await?;
    let mut second = pin!(core.apply(orders_with(2)).into_future());
    assert!(poll!(second.as_mut()).is_pending());
    let mut shutdown = pin!(core.shutdown());
    assert!(poll!(shutdown.as_mut()).is_pending());
    let refused = core.configuration();
    assert!(matches!(refused, Err(DrasiError::ShutDown)), "{refused:?}");
    assert!(poll!(second.as_mut()).is_pending());

    gate.release();
    in_time("the shutdown", shutdown).await.result?;
    let second = in_time("the second", second).await;
    assert!(matches!(second, Err(DrasiError::ShutDown)), "{second:?}");
    for name in ["orders", "big-orders"] {
        let expected = [Hook::Build, Hook::Initialize, Hook::Start, Hook::Stop, Hook::Dispose];
        assert_eq!(hooks(&scripts.script(name)), expected, "{name}");
    }
    let email = scripts.script("email");
    assert_eq!(hooks(&email).last(), Some(&Hook::Dispose));
    assert_eq!(email.count(Hook::Dispose), email.count(Hook::Build));
    Ok(())
}

/// A start and a stop go to the graph and not to the driver. A component that the change
/// does not touch follows them during the change; `email` is stopping already.
#[tokio::test]
async fn a_start_and_a_stop_of_a_component_during_a_change() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts).await?;
    let (_, gate) = changing(&core, &scripts).await?;
    in_time("the stop", core.stop_component("orders")).await?;
    wait_status(&core, "orders", LifecycleState::Stopped).await;
    let started = in_time("the start", core.start_component("orders")).await?;
    assert!(matches!(started, Started::Running), "{started:?}");
    let refused = in_time("the start", core.start_component("email")).await;
    assert!(
        matches!(
            refused,
            Err(DrasiError::RequestRefused {
                state: LifecycleState::Stopping,
                fix: Fix::Start,
                ..
            })
        ),
        "{refused:?}"
    );
    let mut stop = pin!(core.stop_component("email"));
    assert!(poll!(stop.as_mut()).is_pending());
    in_time("a read", core.status()).await?;
    assert!(poll!(stop.as_mut()).is_pending());

    gate.release();
    // The stop is for `email`, whatever object it has then (P9).
    in_time("the stop of email", stop).await?;
    settled(&core, 2).await?;
    assert_eq!(
        core.component("email").await?.state,
        LifecycleState::Stopped
    );
    assert_eq!(scripts.script("email").count(Hook::Stop), 1);
    ended(&core).await
}

#[tokio::test]
async fn a_change_that_fails_leaves_the_loop_serving() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts).await?;
    let (_, gate) = changing(&core, &scripts).await?;
    let email = scripts.script("email");
    email.fail_next(Hook::Start, Error::permanent("no mail server"));
    let mut second = pin!(core.apply(audit()).into_future());
    assert!(poll!(second.as_mut()).is_pending());

    gate.release();
    assert_eq!(in_time("the second", second).await?.revision, 3);
    let at_three = in_time("the graph", core.settled(3)).await?;
    assert_eq!(at_three.ended, ChangeEnd::Applied);
    let [cause] = &at_three.needs_fixing[..] else {
        panic!("one cause: {:?}", at_three.needs_fixing);
    };
    assert_eq!(cause.component, "email");
    assert!(
        matches!(&cause.problem, Problem::Failed { cause } if cause.contains("no mail server")),
        "{cause:?}"
    );
    wait_status(&core, "audit", LifecycleState::Running).await;
    // The next one repairs it.
    let repair = in_time("the repair", core.apply(email_with(3)).into_future()).await?;
    assert_eq!(repair.revision, 4);
    settled(&core, 4).await?;
    wait_status(&core, "email", LifecycleState::Running).await;
    ended(&core).await
}

/// The time of an all-or-nothing change is over, and the store has still to take its put-back when
/// the next request is sent. That names no revision, so it is for what is there in its turn (T1,
/// and the rules 11 and 53 of the unit). One that names the revision that its host has read is
/// refused.
#[tokio::test(start_paused = true)]
async fn t1_u53_a_request_is_for_what_is_there_in_its_turn() -> anyhow::Result<()> {
    let words = [(false, false), (false, true), (true, false), (true, true)];
    for (is_a_snapshot, (is_whole, names_one)) in [true, false]
        .into_iter()
        .flat_map(|it| words.map(|words| (it, words)))
    {
        let what = format!("{is_a_snapshot} {is_whole} {names_one}");
        let (scripts, store) = (Scripts::new(), KeptStore::default());
        let kept = Arc::new(store.clone());
        let core = started_with(&scripts, |it| it.with_configuration_store(kept)).await?;
        in_time("the change", core.apply(audit()).into_future()).await?;
        settle(&core).await?;
        let builds = scripts.script("orders").hold(Hook::Initialize);
        // Shorter than the limit of a build.
        let limit = Duration::from_secs(5);
        let open = core.apply(orders_with(1)).all_or_nothing(limit);
        let open = in_time("the change", open.into_future()).await?.revision;
        builds.entered().await.map_err(anyhow::Error::msg)?;
        let put_back = store.hold_receipts().await;
        tokio::time::sleep(limit).await;
        a_moment().await;

        let host = core.clone();
        let sent = tokio::spawn(async move {
            let request = match is_a_snapshot {
                true => host.apply_snapshot("before"),
                false => host.apply(orders_with(2)),
            };
            let request = match is_whole {
                true => request.all_or_nothing(Duration::from_secs(60)),
                false => request,
            };
            match names_one {
                true => request.expected_revision(open).await,
                false => request.await,
            }
        });
        a_moment().await;
        drop(put_back);
        let answer = in_time("the answer", sent).await?;
        builds.release();
        if names_one {
            let says = matches!(answer, Err(DrasiError::RevisionConflict { expected, actual })
                if (expected, actual) == (open, open + 1));
            assert!(says, "{what}: {answer:?}");
        } else {
            let revision = answer.with_context(|| what.clone())?.revision;
            assert_eq!(revision, open + 2, "{what}");
            settled(&core, revision).await?;
        }
        ended(&core).await?;
    }
    Ok(())
}
