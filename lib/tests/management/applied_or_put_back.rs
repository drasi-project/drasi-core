// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What an all-or-nothing change says is true (the rules 20, 21, 33, 52, 55 and 58 of
//! `lib/spec/rules/drasilib-as-a-unit.md`, with decision 110). It is applied when each object has
//! its settings. When it is put back nothing of it stays, and it ends also when only a person can
//! go on (P8, P12). Through the public API of DrasiLib only.
//!
//! The running example is the source `orders`, the continuous model `big-orders` and the
//! reaction `email`.

use std::{future::IntoFuture as _, sync::Arc, time::Duration};

use drasi_contracts::contract::{prelude::*, Data};
use drasi_lib::{
    definition::{GraphDefinition, ResourceRole},
    graph::LifecycleState,
    management::Request,
    status::{ChangeEnd, ChangeStatus, Fix, PutBackReason, Settled},
    DrasiLib,
};
use drasi_scripted_components::{Gate, Hook, Outcome, Script, Scripts, With};

use super::{
    answers::{a_moment, ends, is_a_clean_up_of},
    stores,
    unit_change::{settled, withdraw, HOUR},
};
use crate::support::{
    definition::host_resources,
    query::Plugins,
    scripted_instance::{
        builder, called, disposed_with, entered, in_time, push, settle, started, starts_without,
        state, yaml, DEFINITION,
    },
};

/// A hook has 500 ms, so that no test waits long for one that is held.
const LIMITS: &str = "instance: { constructionTimeoutMs: 500, cleanupTimeoutMs: 500 }\n";
const AUDIT: &str =
    "  audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }\n";
/// `audit` with a secret that nobody has, so that its change stays open.
const WAITS: &str = "  audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders], \
                     config: { password: '${secret:vault/key}' } }\n";

/// [`DEFINITION`] where `big-orders` has these settings, and with `more` reactions.
fn shop(settings: &str, more: &str) -> anyhow::Result<GraphDefinition> {
    let inputs = "inputs: [orders]";
    let model = format!("{inputs}, config: {{ {settings} }}");
    yaml(&format!(
        "{}{more}{LIMITS}",
        DEFINITION.replacen(inputs, &model, 1)
    ))
}

async fn starts(scripts: &Scripts, settings: &str) -> anyhow::Result<DrasiLib> {
    let empty = format!("version: 1\n{LIMITS}");
    let core = started(scripts, &empty).await?;
    core.apply(shop(settings, "")?).await?;
    settle(&core).await?;
    Ok(core)
}

/// Sends an all-or-nothing change, and gives its revision.
async fn sends(core: &DrasiLib, to: GraphDefinition, limit: Duration) -> anyhow::Result<u64> {
    let change = core.apply(to).all_or_nothing(limit).into_future();
    Ok(in_time("the request", change).await?.revision)
}

/// `big-orders` works on its first order while an all-or-nothing change gives it the live
/// setting 1. The graph has stopped waiting for its answer when this returns.
async fn works_on(scripts: &Scripts, limit: Duration) -> anyhow::Result<(DrasiLib, u64, Gate)> {
    let core = starts(scripts, "liveSetting: 0").await?;
    let step = scripts.script("big-orders").hold_step();
    push(&scripts.script("orders"), 1).await?;
    entered(&step).await?;
    let revision = sends(&core, shop("liveSetting: 1", "")?, limit).await?;
    tokio::time::sleep(Duration::from_secs(5)).await;
    Ok((core, revision, step))
}

/// The live settings that the objects of the component were given.
fn given(script: &Script) -> Vec<Option<i64>> {
    let calls = script.calls().into_iter();
    let given = calls.filter_map(|call| match call.with {
        With::Settings(settings) => Some(settings.live_setting.and_then(|it| it.as_i64())),
        _ => None,
    });
    given.collect()
}

/// `setting` and `liveSetting` of each object that was built.
fn built(script: &Script) -> Vec<[Option<i64>; 2]> {
    let calls = script.calls().into_iter();
    let built = calls.filter_map(|call| match call.with {
        With::Build { settings, .. } => {
            let its = [settings.setting, settings.live_setting];
            Some(its.map(|it| it.and_then(|it| it.as_i64())))
        }
        _ => None,
    });
    built.collect()
}

/// The objects that were built with this `setting`.
fn objects_with(script: &Script, setting: i64) -> Vec<u64> {
    let calls = script.calls().into_iter();
    let built = calls.filter_map(|call| match call.with {
        With::Build { settings, .. } => {
            let its = settings.setting.and_then(|it| it.as_i64());
            (its == Some(setting)).then_some(call.object)
        }
        _ => None,
    });
    built.collect()
}

/// The object that was started last was built with this `setting`.
fn runs_with(script: &Script, setting: i64) -> bool {
    let mut hooks = script.hooks().into_iter();
    let last = hooks.rfind(|(hook, _)| *hook == Hook::Start);
    last.is_some_and(|(_, object)| objects_with(script, setting).contains(&object))
}

fn is_open(core: &DrasiLib) -> anyhow::Result<bool> {
    Ok(core.configuration()?.open_change().is_some())
}

/// The change was put back because `component` failed with `why`.
fn has_failed(told: &Settled, component: &str, why: &str) -> bool {
    matches!(&told.ended, ChangeEnd::PutBack {
        reason: PutBackReason::Failed { component: its, cause },
        ..
    } if its == component && cause.contains(why))
}

/// `applied` of `unit_change.qnt`: the change is open until the object has its setting, however
/// long it works before that.
#[tokio::test(start_paused = true)]
async fn u5_a_change_is_applied_only_when_each_object_has_its_setting() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let model = scripts.script("big-orders");
    let (core, revision, step) = works_on(&scripts, HOUR).await?;
    assert_eq!(given(&model), []);
    assert!(is_open(&core)?, "it says applied too early");
    assert_eq!(core.status().await?.applied_revision, None);
    step.release();
    assert_eq!(settled(&core, revision).await?.ended, ChangeEnd::Applied);
    assert_eq!(given(&model), [Some(1)]);
    ends(&core).await
}

/// Rules 33 and 52: its time limit comes first. The object keeps the setting from before.
#[tokio::test(start_paused = true)]
async fn u5_a_change_that_an_object_has_not_taken_ends_at_its_limit() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let model = scripts.script("big-orders");
    let (core, revision, step) = works_on(&scripts, Duration::from_secs(10)).await?;
    assert!(is_open(&core)?, "it says applied too early");
    tokio::time::sleep(Duration::from_secs(10)).await;
    // What the object still gets is of the put-back.
    assert_ne!(core.status().await?.change, ChangeStatus::Settled);
    step.release();
    let told = settled(&core, revision).await?;
    let reason = PutBackReason::TimeLimit;
    let back = revision + 1;
    assert_eq!(
        told.ended,
        ChangeEnd::PutBack {
            revision: back,
            reason
        }
    );
    assert_eq!(told.needs_fixing, []);
    assert_ne!(given(&model).last(), Some(&Some(1)));
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
    assert_eq!(model.objects().len(), 1);
    ends(&core).await
}

/// Rules 20 and 55: the object refuses the setting after the graph has stopped waiting for its
/// answer. That puts the change back at once, and the object works on as it was.
#[tokio::test(start_paused = true)]
async fn u5_a_refusal_that_comes_late_puts_the_change_back_at_once() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let model = scripts.script("big-orders");
    let (core, revision, step) = works_on(&scripts, HOUR).await?;
    model.fail_next(Hook::SettingsChanged, Error::permanent("not this one"));
    let released = tokio::time::Instant::now();
    step.release();
    let told = settled(&core, revision).await?;
    assert!(has_failed(&told, "big-orders", "not this one"), "{told:?}");
    assert!(released.elapsed() < Duration::from_secs(60));
    assert_eq!(told.needs_fixing, []);
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
    assert_eq!(model.objects().len(), 1);
    ends(&core).await
}

/// `updateDue`: a stop cuts the call that gives the setting, so the object does not have it. The
/// graph gives it again, and the change is applied then.
#[tokio::test(start_paused = true)]
async fn u5_a_setting_whose_call_was_cut_is_given_again() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let model = scripts.script("big-orders");
    let core = starts(&scripts, "liveSetting: 0").await?;
    let takes = model.hold(Hook::SettingsChanged);
    let revision = sends(&core, shop("liveSetting: 1", "")?, HOUR).await?;
    entered(&takes).await?;
    let stopped = in_time("the stop", core.stop_component("big-orders")).await;
    assert!(stopped.is_err(), "it was cut");
    let told = settled(&core, revision).await?;
    assert_eq!(told.ended, ChangeEnd::Applied, "{told:?}");
    assert_eq!(given(&model), [Some(1); 2]);
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Stopped);
    ends(&core).await
}

/// `big-orders` has refused the live setting 2 of a best-effort change, so it is Failed.
async fn has_refused_a_setting(scripts: &Scripts) -> anyhow::Result<DrasiLib> {
    let core = starts(scripts, "liveSetting: 0").await?;
    let no = Error::permanent("not this one");
    scripts
        .script("big-orders")
        .fail_next(Hook::SettingsChanged, no);
    core.apply(shop("liveSetting: 2", "")?).await?;
    settle(&core).await?;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Failed);
    Ok(core)
}

/// `needsNew`: an object that has refused its settings is not used again. So a put-back gives the
/// component another one, with the settings from before the change, which starts when it is to
/// run. The change was not applied yet, or its object had taken the place already.
#[tokio::test(start_paused = true)]
async fn u5_a_put_back_replaces_an_object_that_refused_its_settings() -> anyhow::Result<()> {
    let ways = [false, true].into_iter();
    for (is_applied, runs) in ways.flat_map(|it| [(it, true), (it, false)]) {
        let what = format!("{is_applied} {runs}");
        let scripts = Scripts::new();
        let [model, audit] = ["big-orders", "audit"].map(|name| scripts.script(name));
        let core = has_refused_a_setting(&scripts).await?;
        if !runs {
            in_time("the stop", core.stop_component("big-orders")).await?;
        }
        let next = "liveSetting: 2, setting: 3";
        let revision = if is_applied {
            audit.fail_next(Hook::Start, Error::permanent("no"));
            let revision = sends(&core, shop(next, AUDIT)?, HOUR).await?;
            let told = settled(&core, revision).await?;
            assert!(has_failed(&told, "audit", "no"), "{what}: {told:?}");
            revision
        } else {
            let revision = sends(&core, shop(next, WAITS)?, HOUR).await?;
            a_moment().await;
            withdraw(&core, revision).await?;
            revision
        };
        let told = settled(&core, revision).await?;
        assert_eq!(told.needs_fixing, [], "{what}");
        let expected = match runs {
            true => LifecycleState::Running,
            false => LifecycleState::Stopped,
        };
        assert_eq!(state(&core, "big-orders").await?, expected, "{what}");
        assert_eq!(built(&model).last(), Some(&[None, Some(2)]), "{what}");
        let gone = vec![Data::Keep; model.objects().len() - 1];
        assert_eq!(disposed_with(&model), gone, "{what}");
        let first = model.objects()[0];
        let starts = model.hooks().into_iter();
        let starts = starts.filter(|it| *it == (Hook::Start, first)).count();
        assert_eq!(
            starts, 1,
            "{what}: the object that refused is started again"
        );
        assert_eq!(core.status().await?.change, ChangeStatus::Settled, "{what}");
        ends(&core).await?;
    }
    Ok(())
}

/// The program starts without `big-orders`, which could not be built.
async fn starts_without_the_model(scripts: &Scripts) -> anyhow::Result<DrasiLib> {
    let no_room = Error::permanent("no room");
    scripts.script("big-orders").fail_next(Hook::Build, no_room);
    let text = DEFINITION.to_owned() + LIMITS;
    let core = builder(scripts, &text).build().await?;
    starts_without(&core, &["big-orders"]).await;
    settle(&core).await?;
    Ok(core)
}

/// Decision 110, `aPutBackBuildsAFailedCreationAgain`: the change had built `big-orders`, which
/// ran, or could not be built with its settings either. The put-back builds it with the settings
/// from before. When that fails once more a retry is the way out, and nothing of the change is
/// left at work.
#[tokio::test(start_paused = true)]
async fn u5_a_put_back_builds_again_what_the_change_had_built() -> anyhow::Result<()> {
    for (fails_in_the_change, fails_again) in [(false, false), (false, true), (true, false)] {
        let what = format!("{fails_in_the_change} {fails_again}");
        let scripts = Scripts::new();
        let model = scripts.script("big-orders");
        let core = starts_without_the_model(&scripts).await?;
        let no_room = || Outcome::Fail(Error::permanent("no room"));
        if fails_in_the_change {
            model.nth(Hook::Build, 1, no_room());
        } else {
            scripts
                .script("audit")
                .fail_next(Hook::Start, Error::permanent("no"));
        }
        if fails_again {
            model.nth(Hook::Build, 2, no_room());
        }
        let revision = sends(&core, shop("setting: 2", AUDIT)?, HOUR).await?;
        let told = settled(&core, revision).await?;
        let fails = if fails_in_the_change {
            "big-orders"
        } else {
            "audit"
        };
        assert!(has_failed(&told, fails, "no"), "{what}: {told:?}");
        assert_eq!(
            built(&model),
            [[None; 2], [Some(2), None], [None; 2]],
            "{what}"
        );
        let expected = match fails_again {
            true => LifecycleState::CreationFailed,
            false => LifecycleState::Running,
        };
        assert_eq!(state(&core, "big-orders").await?, expected, "{what}");
        if fails_again {
            assert_eq!(disposed_with(&model), [Data::Keep], "{what}");
            let fixes: Vec<_> = told.needs_fixing.iter().map(|it| &it.fix).collect();
            assert_eq!(fixes, [&Fix::Retry], "{what}");
            in_time("the retry", core.retry_component("big-orders")).await?;
            settle(&core).await?;
            assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
            assert_eq!(built(&model).last(), Some(&[None; 2]), "{what}");
        }
        ends(&core).await?;
    }
    Ok(())
}

/// `aPutBackBeforeTheApplyLeavesAFailedCreation`: nothing was done to `big-orders` yet.
#[tokio::test(start_paused = true)]
async fn u5_a_put_back_leaves_a_failed_creation_that_it_had_not_reached() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let model = scripts.script("big-orders");
    let core = starts_without_the_model(&scripts).await?;
    let revision = sends(&core, shop("setting: 2", WAITS)?, HOUR).await?;
    a_moment().await;
    withdraw(&core, revision).await?;
    settled(&core, revision).await?;
    let now = state(&core, "big-orders").await?;
    assert_eq!(
        (now, built(&model).len()),
        (LifecycleState::CreationFailed, 1)
    );
    in_time("the retry", core.retry_component("big-orders")).await?;
    settle(&core).await?;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
    assert_eq!(built(&model), [[None; 2]; 2]);
    ends(&core).await
}

/// What `big-orders` is before the change.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Before {
    Runs,
    /// Its object is damaged.
    Damaged,
    /// It could not be built. The change builds it, and then `audit` fails the change.
    NotBuilt,
    /// Its object has refused a setting, and could not be stopped after that.
    HasRefused,
    /// Its object has refused a setting, and it is Failed.
    HasFailed,
}

/// What the accepted configuration gets before the retry of `big-orders`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Meanwhile {
    Nothing,
    /// Another live setting of `email`.
    OfEmail,
    /// Other settings of `big-orders` itself.
    OfTheModel,
    /// The same, all-or-nothing. It is put back, because the object cannot be stopped.
    WholeOfTheModel,
}

/// Each `stop` of `big-orders` from the call `first` on fails for good, or is cut at its limit
/// until the tries of the graph are used up.
fn cannot_be_stopped(model: &Script, first: u64, is_cut: bool) {
    let gate = Scripts::new().script("held").hold(Hook::Stop);
    let tries = if is_cut { 7 } else { 1 };
    for call in first..first + tries {
        let ends = match is_cut {
            true => Outcome::Hold(gate.clone()),
            false => Outcome::Fail(Error::permanent("it is in use")),
        };
        model.nth(Hook::Stop, call, ends);
    }
}

/// `email` gets the live setting 5, and `big-orders` keeps these settings.
async fn email_gets_a_setting(
    core: &DrasiLib,
    scripts: &Scripts,
    settings: &str,
) -> anyhow::Result<()> {
    let live = "inputs: [big-orders], config: { liveSetting: 5 }";
    let text = DEFINITION.replacen("inputs: [big-orders]", live, 1);
    let mut next = shop(settings, "")?;
    next.reactions.append(&mut yaml(&text)?.reactions);
    let next = core.apply(next).into_future();
    let revision = in_time("the change", next).await?.revision;
    assert_eq!(settled(core, revision).await?.ended, ChangeEnd::Applied);
    assert_eq!(given(&scripts.script("email")), [Some(5)]);
    Ok(())
}

/// An object of `big-orders` cannot be stopped, and only a person can go on then. So the put-back
/// ends, the graph is Settled, and every other change goes on (P8, P12). After the retry the
/// object from before the change is there again. Where that one is not used again, or there was
/// none, another one with the settings from before is.
#[tokio::test(start_paused = true)]
async fn u5_p12_a_put_back_ends_when_its_object_cannot_be_stopped() -> anyhow::Result<()> {
    let ways = [
        (Before::Runs, Meanwhile::Nothing),
        (Before::Runs, Meanwhile::OfEmail),
        (Before::Damaged, Meanwhile::OfTheModel),
        (Before::Runs, Meanwhile::WholeOfTheModel),
        (Before::NotBuilt, Meanwhile::OfEmail),
        (Before::HasRefused, Meanwhile::OfEmail),
        (Before::HasFailed, Meanwhile::OfEmail),
    ];
    let ways = ways.into_iter().flat_map(|it| [(it, false), (it, true)]);
    for ((before, meanwhile), is_cut) in ways {
        let what = format!("{before:?} {meanwhile:?} {is_cut}");
        let scripts = Scripts::new();
        let [model, email] = ["big-orders", "email"].map(|name| scripts.script(name));
        let no = || Error::permanent("no");
        let core = match before {
            Before::Runs | Before::Damaged => starts(&scripts, "setting: 1").await?,
            Before::NotBuilt => starts_without_the_model(&scripts).await?,
            Before::HasRefused | Before::HasFailed => starts(&scripts, "liveSetting: 0").await?,
        };
        let (settings, next) = match before {
            Before::Runs => {
                model.fail_next(Hook::Start, no());
                // The first is the one of the object from before.
                cannot_be_stopped(&model, 2, is_cut);
                ("setting: 1", shop("setting: 2", "")?)
            }
            Before::Damaged => {
                model.panic_next(Hook::Step);
                push(&scripts.script("orders"), 1).await?;
                in_time("the graph", core.idle()).await?;
                assert_eq!(state(&core, "big-orders").await?, LifecycleState::Failed);
                model.fail_next(Hook::Start, no());
                cannot_be_stopped(&model, 1, is_cut);
                ("setting: 1", shop("setting: 2", "")?)
            }
            Before::NotBuilt => {
                scripts.script("audit").fail_next(Hook::Start, no());
                cannot_be_stopped(&model, 1, is_cut);
                let reads_it = AUDIT.replace("[orders]", "[big-orders]");
                ("", shop("setting: 2", &reads_it)?)
            }
            Before::HasRefused | Before::HasFailed => {
                model.fail_next(Hook::SettingsChanged, no());
                if before == Before::HasRefused {
                    cannot_be_stopped(&model, 1, is_cut);
                }
                core.apply(shop("liveSetting: 2", "")?).await?;
                settle(&core).await?;
                let now = state(&core, "big-orders").await?;
                if before == Before::HasFailed {
                    assert_eq!(now, LifecycleState::Failed, "{what}");
                    model.fail_next(Hook::Start, no());
                    cannot_be_stopped(&model, 1, is_cut);
                } else {
                    assert_eq!(now, LifecycleState::Stopping, "{what}");
                }
                ("liveSetting: 2", shop("liveSetting: 2, setting: 2", "")?)
            }
        };
        let (fails, why) = match before {
            Before::Runs | Before::Damaged | Before::HasFailed => ("big-orders", "no"),
            Before::NotBuilt => ("audit", "no"),
            Before::HasRefused if is_cut => ("big-orders", ""),
            Before::HasRefused => ("big-orders", "it is in use"),
        };
        let revision = sends(&core, next, HOUR).await?;
        let told = settled(&core, revision).await?;
        assert!(has_failed(&told, fails, why), "{what}: {told:?}");
        assert!(
            is_a_clean_up_of("big-orders", &told.needs_fixing),
            "{what}: {told:?}"
        );
        assert!(!is_open(&core)?, "{what}");
        assert_eq!(core.status().await?.change, ChangeStatus::Settled, "{what}");

        match meanwhile {
            Meanwhile::Nothing => {}
            Meanwhile::OfEmail => email_gets_a_setting(&core, &scripts, settings).await?,
            Meanwhile::OfTheModel => {
                let next = core.apply(shop("setting: 3", "")?).into_future();
                in_time("the change", next).await?;
            }
            Meanwhile::WholeOfTheModel => {
                let revision = sends(&core, shop("setting: 3", "")?, HOUR).await?;
                let told = settled(&core, revision).await?;
                assert!(
                    has_failed(&told, "big-orders", "in use") || is_cut,
                    "{what}: {told:?}"
                );
                assert!(!is_open(&core)?, "{what}");
            }
        }
        model.clear(Hook::Stop);
        in_time("the retry", core.retry_component("big-orders")).await?;
        settle(&core).await?;
        assert_eq!(
            state(&core, "big-orders").await?,
            LifecycleState::Running,
            "{what}"
        );
        let all = built(&model);
        match (before, meanwhile) {
            // The change that was put back last had its place, so it is built anew.
            (Before::Runs, Meanwhile::WholeOfTheModel) => {
                assert_eq!(all.last(), Some(&[Some(1), None]), "{what}");
            }
            (Before::Runs, _) => assert_eq!(all, [[Some(1), None], [Some(2), None]], "{what}"),
            (Before::Damaged, _) => assert_eq!(all.last(), Some(&[Some(3), None]), "{what}"),
            (Before::NotBuilt, _) => assert_eq!(all.last(), Some(&[None; 2]), "{what}"),
            (Before::HasRefused | Before::HasFailed, _) => {
                assert_eq!(all.last(), Some(&[None, Some(2)]), "{what}");
            }
        }
        let of_the_change = objects_with(&model, 2);
        let starts = model.hooks().into_iter();
        let starts = starts.filter(|(hook, it)| *hook == Hook::Start && of_the_change.contains(it));
        assert!(starts.count() <= 1, "{what}: {:?}", model.hooks());
        assert_eq!(core.needs_fixing().await?, [], "{what}");
        assert_eq!(core.status().await?.change, ChangeStatus::Settled, "{what}");
        push(&scripts.script("orders"), 1).await?;
        in_time("the graph", core.idle()).await?;
        assert_eq!(email.received().len(), 1, "{what}");
        ends(&core).await?;
    }
    Ok(())
}

/// After such a put-back `big-orders` is removed, leaves with the retry, and comes back with its
/// ID. What the put-back was to bring it is no more, so a later one ends too.
#[tokio::test(start_paused = true)]
async fn u5_p12_a_later_put_back_ends_when_the_component_had_left() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let model = scripts.script("big-orders");
    let core = starts(&scripts, "setting: 1").await?;
    core.save_snapshot("before").await?;
    model.fail_next(Hook::Start, Error::permanent("no"));
    cannot_be_stopped(&model, 2, false);
    let revision = sends(&core, shop("setting: 2", "")?, HOUR).await?;
    settled(&core, revision).await?;
    core.apply(Request::removal("big-orders")).await?;
    in_time("the retry", core.retry_component("big-orders")).await?;
    settle(&core).await?;
    assert!(core.component("big-orders").await.is_err());
    in_time("the snapshot", core.apply_snapshot("before").into_future()).await?;
    settle(&core).await?;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
    let revision = sends(&core, shop("setting: 5", WAITS)?, HOUR).await?;
    a_moment().await;
    withdraw(&core, revision).await?;
    let told = settled(&core, revision).await?;
    assert_eq!(told.needs_fixing, []);
    assert_eq!(core.status().await?.change, ChangeStatus::Settled);
    assert!(runs_with(&model, 1), "{:?}", model.hooks());
    ends(&core).await
}

/// `big-orders` runs with the setting 1. The text is of a change that brings `corp` for it, with
/// `more` reactions.
async fn to_bring_corp(scripts: &Scripts, more: &str) -> anyhow::Result<(DrasiLib, String)> {
    let kind = "drasi.identity-provider/test";
    let kinds = stores::provider_kind(ResourceRole::IdentityProvider, kind)?;
    let host = Plugins::new(Arc::new(host_resources())).providers(kinds);
    let empty = format!("version: 1\n{LIMITS}");
    let core = builder(scripts, &empty).with_plugins(&host).build().await?;
    core.start().await?;
    core.apply(shop("setting: 1", "")?).await?;
    settle(&core).await?;
    let inputs = "inputs: [orders]";
    let with = format!("{inputs}, identity: corp, config: {{ setting: 2, needs: [identity] }}");
    let corp = format!("identityProviders: {{ corp: {{ kind: {kind} }} }}\n");
    let with = DEFINITION.replacen(inputs, &with, 1) + more + LIMITS + &corp;
    Ok((core, with))
}

/// The same when the change had brought `corp`, which the object that cannot be stopped has.
#[tokio::test(start_paused = true)]
async fn u5_p12_a_put_back_ends_when_its_object_has_a_resource_of_the_change() -> anyhow::Result<()>
{
    its_object_has_a_resource(&["no"]).await
}

/// The change is sent again before the retry, and is put back at once.
#[tokio::test(start_paused = true)]
async fn u5_p12_a_change_is_sent_again_while_its_object_has_a_resource() -> anyhow::Result<()> {
    its_object_has_a_resource(&["no", "it is in use"]).await
}

/// The change is put back for each of these reasons, one after the other.
async fn its_object_has_a_resource(reasons: &[&str]) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let model = scripts.script("big-orders");
    let (core, with) = to_bring_corp(&scripts, "").await?;
    model.fail_next(Hook::Start, Error::permanent("no"));
    cannot_be_stopped(&model, 2, false);
    for why in reasons {
        let revision = sends(&core, yaml(&with)?, HOUR).await?;
        let told = settled(&core, revision).await?;
        assert!(has_failed(&told, "big-orders", why), "{why}: {told:?}");
        assert!(
            is_a_clean_up_of("big-orders", &told.needs_fixing),
            "{why}: {told:?}"
        );
        assert_eq!(core.status().await?.change, ChangeStatus::Settled, "{why}");
    }
    email_gets_a_setting(&core, &scripts, "setting: 1").await?;
    in_time("the retry", core.retry_component("big-orders")).await?;
    settle(&core).await?;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
    assert!(runs_with(&model, 1), "{:?}", model.hooks());
    assert_eq!(core.needs_fixing().await?, []);
    ends(&core).await
}

/// The `dispose` of the object of the change fails for good, and nobody calls it again before the
/// retry (P8). That object was only prepared, or it had started, and it has `corp` still, while
/// the one from before works. Or there was none before, and the retry builds one.
#[tokio::test(start_paused = true)]
async fn u5_p8_a_put_back_ends_when_its_object_cannot_be_disposed() -> anyhow::Result<()> {
    for (could_be_built, has_started) in [(true, false), (true, true), (false, true)] {
        let what = format!("{could_be_built} {has_started}");
        let scripts = Scripts::new();
        let [model, audit] = ["big-orders", "audit"].map(|name| scripts.script(name));
        let reads_it = AUDIT.replace("[orders]", "[big-orders]");
        let more = if has_started { &reads_it } else { WAITS };
        let (core, next, settings) = if could_be_built {
            let (core, with) = to_bring_corp(&scripts, more).await?;
            (core, yaml(&with)?, "setting: 1")
        } else {
            let core = starts_without_the_model(&scripts).await?;
            (core, shop("setting: 2", more)?, "")
        };
        let _gate = audit.hold(Hook::Start);
        model.fail_next(Hook::Dispose, Error::permanent("it is in use"));
        let revision = sends(&core, next, HOUR).await?;
        if has_started {
            called(&model, Hook::Start, 1 + usize::from(could_be_built)).await?;
        }
        a_moment().await;
        assert_eq!(objects_with(&model, 2).len(), 1, "{what}");
        withdraw(&core, revision).await?;
        let told = settled(&core, revision).await?;
        assert!(
            is_a_clean_up_of("big-orders", &told.needs_fixing),
            "{what}: {told:?}"
        );
        assert_eq!(core.status().await?.change, ChangeStatus::Settled, "{what}");
        email_gets_a_setting(&core, &scripts, settings).await?;
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(model.count(Hook::Dispose), 1, "{what}");
        in_time("the retry", core.retry_component("big-orders")).await?;
        settle(&core).await?;
        assert_eq!(core.needs_fixing().await?, [], "{what}");
        assert_eq!(model.count(Hook::Dispose), 2, "{what}");
        assert_eq!(
            state(&core, "big-orders").await?,
            LifecycleState::Running,
            "{what}"
        );
        match could_be_built {
            true => assert!(runs_with(&model, 1), "{what}: {:?}", model.hooks()),
            false => assert_eq!(built(&model).last(), Some(&[None; 2]), "{what}"),
        }
        ends(&core).await?;
    }
    Ok(())
}

/// A new object hangs in its `start`: the one of a component that the change switches, or that it
/// adds. That object goes at a put-back, so its `start` is cut as by any other stop, and nothing
/// waits for the limit of a start.
#[tokio::test(start_paused = true)]
async fn u5_p9_a_put_back_cuts_the_start_of_a_new_object() -> anyhow::Result<()> {
    for name in ["big-orders", "audit"] {
        let scripts = Scripts::new();
        let [model, its] = ["big-orders", name].map(|name| scripts.script(name));
        let core = starts(&scripts, "setting: 1").await?;
        let gate = its.hold(Hook::Start);
        let next = match name {
            "audit" => shop("setting: 1", AUDIT)?,
            _ => shop("setting: 2", "")?,
        };
        let revision = sends(&core, next, HOUR).await?;
        entered(&gate).await?;
        let asked = tokio::time::Instant::now();
        withdraw(&core, revision).await?;
        let told = settled(&core, revision).await?;
        assert_eq!(told.needs_fixing, [], "{name}");
        assert!(asked.elapsed() < Duration::from_secs(5), "{name}");
        assert_eq!(
            state(&core, "big-orders").await?,
            LifecycleState::Running,
            "{name}"
        );
        let setting = |settings: &[Option<i64>; 2]| settings[0];
        assert_eq!(built(&model).first().and_then(setting), Some(1), "{name}");
        assert!(core.component("audit").await.is_err(), "{name}");
        let (_, object) = *its
            .hooks()
            .iter()
            .rfind(|(hook, _)| *hook == Hook::Dispose)
            .expect("it goes");
        assert!(its.hooks().contains(&(Hook::Stop, object)), "{name}");
        ends(&core).await?;
    }
    Ok(())
}

/// An earlier change gave `big-orders` an object that could not be built. The put-back ends before
/// the retry here too, and after that the graph tries the earlier change again.
#[tokio::test(start_paused = true)]
async fn u5_p12_an_earlier_change_goes_on_after_the_put_back() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let model = scripts.script("big-orders");
    let core = starts(&scripts, "setting: 1").await?;
    model.fail_next(Hook::Build, Error::permanent("no room"));
    core.apply(shop("setting: 4", "")?).await?;
    settle(&core).await?;
    assert_eq!(core.needs_fixing().await?.len(), 1);
    model.fail_next(Hook::Start, Error::permanent("no"));
    model.nth(
        Hook::Stop,
        2,
        Outcome::Fail(Error::permanent("it is in use")),
    );
    let revision = sends(&core, shop("setting: 2", "")?, HOUR).await?;
    let told = settled(&core, revision).await?;
    assert!(has_failed(&told, "big-orders", "no"), "{told:?}");
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Stopping);
    in_time("the retry", core.retry_component("big-orders")).await?;
    settle(&core).await?;
    assert_eq!(core.needs_fixing().await?, []);
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
    assert_eq!(built(&model).last(), Some(&[Some(4), None]));
    ends(&core).await
}

/// An earlier change gave `big-orders` an object that could not be built, so it works with the one
/// that it has. An all-or-nothing change builds another one beside that, and is withdrawn while it
/// is in its `initialize`, or when it is ready. It goes with its change (P10).
#[tokio::test(start_paused = true)]
async fn u5_p10_a_put_back_leaves_no_object_beside_an_update_that_failed() -> anyhow::Result<()> {
    for is_ready in [false, true] {
        let scripts = Scripts::new();
        let model = scripts.script("big-orders");
        let core = starts(&scripts, "setting: 1").await?;
        model.fail_next(Hook::Build, Error::permanent("no room"));
        core.apply(shop("setting: 4", "")?).await?;
        settle(&core).await?;
        let builds = model.hold(Hook::Initialize);
        let revision = sends(&core, shop("setting: 2", WAITS)?, HOUR).await?;
        entered(&builds).await?;
        if is_ready {
            builds.release();
            a_moment().await;
        }
        withdraw(&core, revision).await?;
        builds.release();
        settle(&core).await?;
        assert_eq!(disposed_with(&model), [Data::Keep], "{is_ready}");
        let now = state(&core, "big-orders").await?;
        assert_eq!(now, LifecycleState::Running, "{is_ready}");
        assert!(runs_with(&model, 1), "{is_ready}");
        ends(&core).await?;
    }
    Ok(())
}

/// Decision 111: a component whose removal was accepted is told to erase its data at a shutdown
/// too, whichever part of its clean-up has failed before. One that an open change removes stays
/// until that has ended, so it keeps its data.
#[tokio::test(start_paused = true)]
async fn p10_p14_a_shutdown_erases_what_was_removed() -> anyhow::Result<()> {
    for hook in [Hook::Stop, Hook::Dispose] {
        let what = format!("{hook:?}");
        let scripts = Scripts::new();
        let model = scripts.script("big-orders");
        let core = starts(&scripts, "setting: 1").await?;
        model.fail_next(hook, Error::permanent("it is in use"));
        core.apply(Request::removal("big-orders")).await?;
        settle(&core).await?;
        assert!(
            is_a_clean_up_of("big-orders", &core.needs_fixing().await?),
            "{what}"
        );
        ends(&core).await?;
        assert_eq!(disposed_with(&model).last(), Some(&Data::Erase), "{what}");
    }
    let scripts = Scripts::new();
    let core = starts(&scripts, "setting: 1").await?;
    let mut next = shop("setting: 1", WAITS)?;
    next.reactions.remove("email").expect("the reaction");
    sends(&core, next, HOUR).await?;
    a_moment().await;
    assert!(is_open(&core)?);
    ends(&core).await?;
    assert_eq!(disposed_with(&scripts.script("email")), [Data::Keep]);
    Ok(())
}

/// T1: a live setting gets the first reference to the environment that the graph has, and the
/// last one goes again. The object takes both while it works.
#[tokio::test(start_paused = true)]
async fn t1_uf4_a_live_setting_can_get_the_first_reference_of_the_graph() -> anyhow::Result<()> {
    std::env::set_var("LIMIT_OF_BIG_ORDERS", "150");
    for is_whole in [false, true] {
        let what = format!("{is_whole}");
        let scripts = Scripts::new();
        let model = scripts.script("big-orders");
        let core = starts(&scripts, "liveSetting: 1").await?;
        for settings in ["liveSetting: '${env:LIMIT_OF_BIG_ORDERS}'", "liveSetting: 2"] {
            let change = core.apply(shop(settings, "")?);
            let change = match is_whole {
                true => change.all_or_nothing(HOUR),
                false => change,
            };
            let revision = in_time("the change", change.into_future()).await?.revision;
            assert_eq!(
                settled(&core, revision).await?.ended,
                ChangeEnd::Applied,
                "{what}"
            );
        }
        assert_eq!(
            (given(&model).len(), model.objects().len()),
            (2, 1),
            "{what}"
        );
        assert_eq!(given(&model).last(), Some(&Some(2)), "{what}");
        assert_eq!(model.count(Hook::Stop), 0, "{what}");
        ends(&core).await?;
    }
    Ok(())
}
