// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Only the component whose name is taken waits (T3, P8, P12, and the rule 19 of the unit).
//!
//! A change removes a component, and its `stop` fails for good. So the removal waits for a retry
//! of a person, and until then the component is in the graph and has its name. Another
//! component of that name waits, and everything else of each change is carried out.

use std::{
    future::IntoFuture as _,
    sync::{atomic::Ordering, Arc},
    time::Duration,
};

use drasi_contracts::contract::prelude::*;
use drasi_lib::{
    definition::{ExportOptions, GraphDefinition},
    graph::LifecycleState,
    management::{ApplyOptions, ChangeStop, Request},
    status::{Cause, ChangeEnd, ChangeStatus, Fix, Problem, PutBackReason},
    DrasiLib,
};
use drasi_scripted_components::{Hook, ScriptedBootstrapProvider, Scripts};

use super::{
    an_earlier_change::{corp_of, uses_corp, with_corp, CORP_KIND},
    answers::{a_moment, ends, is_a_clean_up_of, OneOrder},
    removal_that_waits::{
        built_with, comes_to_its_end, is_put_back_for, with_email, with_model, AUDIT, HOUR,
    },
};
use crate::support::{
    kept_store::KeptStore,
    scripted_instance::{
        builder, called, disposed_with, entered, in_time, push, settle, started, state,
        stopped_with, yaml, DEFINITION,
    },
    HostAccess as _,
};

const RETURNS: &str = "sources:\n  returns: { kind: test.source/scripted }\n";

/// The entries of `definition` beside what is there already.
fn merge(definition: &str) -> anyhow::Result<Request> {
    let whole = match definition.contains("version") {
        true => definition.to_owned(),
        false => format!("version: 1\n{definition}"),
    };
    Ok(Request::merge(yaml(&whole)?))
}

/// The change is accepted, and the graph rests. Nothing of it is an error.
async fn changes(core: &DrasiLib, request: impl Into<Request>, what: &str) -> anyhow::Result<u64> {
    let change = core.apply(request.into()).into_future();
    let revision = in_time("the change", change).await?.revision;
    settle(core).await?;
    assert_eq!(core.status().await?.error, None, "{what}");
    Ok(revision)
}

/// The `stop` of the component fails for good, and a change removes it.
async fn is_kept(core: &DrasiLib, scripts: &Scripts, name: &str) -> anyhow::Result<()> {
    let no = Error::permanent("no");
    scripts.script(name).fail_next(Hook::Stop, no);
    changes(core, Request::removal(name), "the removal").await?;
    assert_eq!(state(core, name).await?, LifecycleState::Stopping, "{name}");
    Ok(())
}

/// The names of the components whose removal waits for a retry.
async fn kept(core: &DrasiLib) -> anyhow::Result<Vec<String>> {
    let causes = core.needs_fixing().await?.into_iter();
    let causes = causes
        .filter(|it| matches!(it.problem, Problem::CleanUpFailed { .. }) && it.fix == Fix::Retry);
    let mut names: Vec<_> = causes.map(|it| it.component).collect();
    names.sort();
    Ok(names)
}

/// The graph rests, and a component of the accepted configuration is not in it (P12).
async fn waits(core: &DrasiLib, what: &str) -> anyhow::Result<Vec<Cause>> {
    let status = core.status().await?;
    assert_eq!(status.change, ChangeStatus::Settled, "{what}");
    assert_eq!(status.applied_revision, None, "{what}");
    assert_eq!(status.error, None, "{what}");
    Ok(core.needs_fixing().await?)
}

/// All of the accepted configuration is in the graph and runs.
async fn all_run(core: &DrasiLib, names: &[&str], what: &str) -> anyhow::Result<()> {
    settle(core).await?;
    for name in names {
        let now = state(core, name).await?;
        assert_eq!(now, LifecycleState::Running, "{what}: {name}");
    }
    let status = core.status().await?;
    assert_eq!(
        status.applied_revision,
        Some(status.accepted_revision),
        "{what}"
    );
    assert_eq!(status.error, None, "{what}");
    assert_eq!(core.needs_fixing().await?, [], "{what}");
    Ok(())
}

async fn retries(core: &DrasiLib, name: &str) -> anyhow::Result<()> {
    in_time("the retry", core.retry_component(name)).await?;
    settle(core).await?;
    Ok(())
}

const SHOP: [&str; 3] = ["orders", "big-orders", "email"];

/// Changes of other components while another `email` waits: new settings, an addition and a
/// removal. Each of them is carried out.
#[tokio::test(start_paused = true)]
async fn t3_later_changes_go_on_while_a_name_is_taken() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, DEFINITION).await?;
    let [model, email, returns] =
        ["big-orders", "email", "returns"].map(|name| scripts.script(name));
    is_kept(&core, &scripts, "email").await?;
    changes(&core, merge(DEFINITION)?, "another email").await?;
    assert!(is_a_clean_up_of(
        "email",
        &waits(&core, "another email").await?
    ));
    changes(&core, merge(&with_model(2, DEFINITION))?, "a setting").await?;
    assert_eq!(built_with(&model), [None, Some(2)]);
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
    assert!(is_a_clean_up_of("email", &waits(&core, "a setting").await?));
    changes(&core, merge(RETURNS)?, "an addition").await?;
    assert_eq!(state(&core, "returns").await?, LifecycleState::Running);
    assert!(is_a_clean_up_of(
        "email",
        &waits(&core, "an addition").await?
    ));
    changes(&core, Request::removal("returns"), "a removal").await?;
    assert_eq!(disposed_with(&returns), [Data::Erase]);
    assert!(core.component("returns").await.is_err());
    assert!(is_a_clean_up_of("email", &waits(&core, "a removal").await?));
    assert_eq!((email.objects().len(), email.count(Hook::Stop)), (1, 1));
    retries(&core, "email").await?;
    all_run(&core, &SHOP, "the end").await?;
    assert_eq!((email.objects().len(), email.count(Hook::Stop)), (2, 2));
    ends(&core).await
}

/// The component that waits for its name gets other settings, leaves again, or both.
#[tokio::test(start_paused = true)]
async fn t3_a_component_that_waits_for_its_name_comes_as_it_is_accepted_last() -> anyhow::Result<()>
{
    for (setting, leaves) in [(Some(3), false), (None, true), (Some(3), true)] {
        let what = format!("{setting:?} {leaves}");
        let scripts = Scripts::new();
        let core = started(&scripts, DEFINITION).await?;
        let email = scripts.script("email");
        is_kept(&core, &scripts, "email").await?;
        changes(&core, merge(&with_email(2))?, &what).await?;
        if let Some(setting) = setting {
            changes(&core, merge(&with_email(setting))?, &what).await?;
        }
        if leaves {
            changes(&core, Request::removal("email"), &what).await?;
            // The old one still waits for the retry, and nothing waits for it.
            assert!(
                is_a_clean_up_of("email", &core.needs_fixing().await?),
                "{what}"
            );
            let status = core.status().await?;
            assert_eq!(
                status.applied_revision,
                Some(status.accepted_revision),
                "{what}"
            );
        } else {
            assert!(
                is_a_clean_up_of("email", &waits(&core, &what).await?),
                "{what}"
            );
        }
        assert_eq!(core.configuration()?.pending_directives.len(), 1, "{what}");
        retries(&core, "email").await?;
        if leaves {
            assert!(core.component("email").await.is_err(), "{what}");
            all_run(&core, &["orders", "big-orders"], &what).await?;
            assert_eq!(built_with(&email), [None], "{what}");
        } else {
            all_run(&core, &SHOP, &what).await?;
            assert_eq!(built_with(&email), [None, Some(3)], "{what}");
        }
        assert_eq!(disposed_with(&email), [Data::Erase], "{what}");
        let committed = core.configuration()?;
        assert_eq!(committed.pending_updates, [], "{what}");
        assert_eq!(committed.pending_directives, [], "{what}");
        ends(&core).await?;
    }
    Ok(())
}

/// Another `big-orders` waits for its name, and `email` reads it. For `email` it is not in the
/// graph, so `email` is Blocked, and the cause is the clean-up of the old one (P5, P13).
#[tokio::test(start_paused = true)]
async fn p5_a_reader_waits_for_a_sender_that_waits_for_its_name() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, DEFINITION).await?;
    let [orders, model, email] = SHOP.map(|name| scripts.script(name));
    is_kept(&core, &scripts, "big-orders").await?;
    changes(&core, merge(DEFINITION)?, "another one").await?;
    assert_eq!(state(&core, "email").await?, LifecycleState::Blocked);
    let causes = waits(&core, "another one").await?;
    assert!(is_a_clean_up_of("big-orders", &causes), "{causes:?}");
    assert_eq!(causes[0].holds_back, ["big-orders", "email"]);
    push(&orders, 1).await?;
    a_moment().await;
    assert_eq!(email.received().len(), 0);
    retries(&core, "big-orders").await?;
    all_run(&core, &SHOP, "the end").await?;
    push(&orders, 2).await?;
    a_moment().await;
    assert_eq!(email.received().len(), 1);
    assert_eq!((model.objects().len(), email.objects().len()), (2, 1));
    ends(&core).await
}

const TWO_SENDERS: &str = "
version: 1
sources:
  orders: { kind: test.source/scripted }
  returns: { kind: test.source/scripted }
continuousModels:
  big-orders: { kind: test.continuous-model/scripted, bootstrap: none, config: { inputs: [orders, returns] }, inputs: [{ from: orders, toPort: orders }, { from: returns, toPort: returns }] }
reactions:
  email: { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }
";

/// The name of one sender of `big-orders` is taken, and the other sender is away for a while.
/// `big-orders` reads the same two names all the time, so it has the same object in the end, and
/// reads both (P5, K2, T4).
async fn the_other_sender_is_away(
    [taken, other]: [&str; 2],
    leaves_first: bool,
    is_back_last: bool,
) -> anyhow::Result<()> {
    let what = format!("{taken}, leaves first: {leaves_first}, is back last: {is_back_last}");
    let scripts = Scripts::new();
    let core = started(&scripts, TWO_SENDERS).await?;
    let [model, email] = ["big-orders", "email"].map(|name| scripts.script(name));
    let sends = async |number: usize| -> anyhow::Result<()> {
        for name in [taken, other] {
            push(&scripts.script(name), number).await?;
        }
        a_moment().await;
        Ok(())
    };
    sends(1).await?;
    // The entry of each sender alone.
    let entry = |name: &str| {
        merge(&format!(
            "sources:\n  {name}: {{ kind: test.source/scripted }}\n"
        ))
    };

    if leaves_first {
        changes(&core, Request::removal(other), &what).await?;
    }
    is_kept(&core, &scripts, taken).await?;
    changes(&core, entry(taken)?, &what).await?;
    if !leaves_first {
        changes(&core, Request::removal(other), &what).await?;
    }
    let blocked = || async {
        let now = state(&core, "big-orders").await?;
        assert_eq!(now, LifecycleState::Blocked, "{what}");
        anyhow::Ok(())
    };
    blocked().await?;
    assert_eq!(kept(&core).await?, [taken], "{what}");
    if is_back_last {
        retries(&core, taken).await?;
        blocked().await?;
        changes(&core, entry(other)?, &what).await?;
    } else {
        changes(&core, entry(other)?, &what).await?;
        blocked().await?;
        assert!(
            is_a_clean_up_of(taken, &waits(&core, &what).await?),
            "{what}"
        );
        retries(&core, taken).await?;
    }
    all_run(&core, &["orders", "returns", "big-orders", "email"], &what).await?;
    sends(2).await?;
    assert_eq!(email.received().len(), 4, "{what}");
    assert_eq!(model.objects().len(), 1, "{what}: {:?}", model.hooks());
    ends(&core).await
}

#[tokio::test(start_paused = true)]
async fn p5_k2_a_sender_is_away_while_the_name_of_another_one_is_taken() -> anyhow::Result<()> {
    for senders in [["orders", "returns"], ["returns", "orders"]] {
        for leaves_first in [false, true] {
            for is_back_last in [false, true] {
                the_other_sender_is_away(senders, leaves_first, is_back_last).await?;
            }
        }
    }
    Ok(())
}

/// One definition gives the name `big-orders` to another kind, which has one more OUT port.
/// `email` runs then. It finishes what it had got and is Blocked until the name is free, and
/// then it begins again with another object, because the other ports are another sender (K2).
#[tokio::test(start_paused = true)]
async fn p5_g5_a_reader_drains_when_another_kind_waits_for_the_name_of_its_sender(
) -> anyhow::Result<()> {
    // `email` names the port, so its entry is the same for both.
    let first = DEFINITION.replacen("[big-orders]", "[{ from: big-orders, port: out }]", 1);
    let other = "  big-orders: { kind: test.source/scripted, config: { outputs: [out, more] } }\n";
    let mut next = yaml(&first.replacen("sources:\n", &format!("sources:\n{other}"), 1))?;
    next.continuous_models.clear();
    let scripts = Scripts::new();
    let core = started(&scripts, &first).await?;
    let [orders, model, email] = SHOP.map(|name| scripts.script(name));
    let step = email.hold(Hook::Step);
    push(&orders, 1).await?;
    step.entered().await.map_err(anyhow::Error::msg)?;
    push(&orders, 2).await?;
    a_moment().await;
    model.fail_next(Hook::Stop, Error::permanent("no"));
    let change = core.apply(next).into_future();
    in_time("the change", change).await?;
    a_moment().await;
    step.release();
    settle(&core).await?;
    assert_eq!(state(&core, "email").await?, LifecycleState::Blocked);
    assert_eq!(stopped_with(&email), [StopMode::Drain]);
    assert_eq!(email.received().len(), 2);
    let causes = waits(&core, "the change").await?;
    assert!(is_a_clean_up_of("big-orders", &causes), "{causes:?}");
    assert_eq!(causes[0].holds_back, ["big-orders", "email"]);
    push(&orders, 3).await?;
    a_moment().await;
    assert_eq!(email.received().len(), 2);
    let before = email.objects()[0];
    retries(&core, "big-orders").await?;
    all_run(&core, &SHOP, "the end").await?;
    let starts = email.hooks().into_iter();
    let starts = starts.filter(|call| *call == (Hook::Start, before)).count();
    assert_eq!(starts, 1, "{:?}", email.hooks());
    assert_eq!(email.objects().len(), 2);
    push(&model, 4).await?;
    a_moment().await;
    assert_eq!(email.received().len(), 3);
    ends(&core).await
}

/// Another `email` waits for its name. `big-orders` has its new setting, and the store does not
/// say yet that this is complete. So the change goes on (P12).
#[tokio::test(start_paused = true)]
async fn p12_a_change_goes_on_until_the_store_has_the_updates_of_the_others() -> anyhow::Result<()>
{
    let (scripts, store) = (Scripts::new(), KeptStore::default());
    let core = builder(&scripts, DEFINITION).with_configuration_store(Arc::new(store.clone()));
    let core = core.build().await?;
    core.start().await?;
    settle(&core).await?;
    let model = scripts.script("big-orders");
    is_kept(&core, &scripts, "email").await?;
    changes(&core, merge(DEFINITION)?, "another email").await?;
    let held = store.hold_completions().await;
    let change = core.apply(merge(&with_model(2, DEFINITION))?).into_future();
    in_time("the change", change).await?;
    called(&model, Hook::Start, 2).await?;
    a_moment().await;
    assert_eq!(core.status().await?.change, ChangeStatus::Changing);
    drop(held);
    settle(&core).await?;
    assert!(is_a_clean_up_of("email", &waits(&core, "the end").await?));
    assert_eq!(core.configuration()?.pending_updates, []);
    ends(&core).await
}

/// Two names are taken, by components of one removal or of two, and one is free before the
/// other. Each of the new components comes with its own name.
#[tokio::test(start_paused = true)]
async fn p8_t3_two_names_are_freed_one_after_the_other() -> anyhow::Result<()> {
    for first in ["audit", "email"] {
        let what = format!("{first} first");
        let second = if first == "audit" { "email" } else { "audit" };
        let whole = DEFINITION.to_owned() + AUDIT;
        let scripts = Scripts::new();
        let core = started(&scripts, &whole).await?;
        is_kept(&core, &scripts, "email").await?;
        is_kept(&core, &scripts, "audit").await?;
        changes(&core, merge(&whole)?, &what).await?;
        assert_eq!(waits(&core, &what).await?.len(), 2, "{what}");
        retries(&core, first).await?;
        assert_eq!(
            state(&core, first).await?,
            LifecycleState::Running,
            "{what}"
        );
        assert_eq!(scripts.script(first).objects().len(), 2, "{what}");
        assert_eq!(scripts.script(second).objects().len(), 1, "{what}");
        assert!(
            is_a_clean_up_of(second, &waits(&core, &what).await?),
            "{what}"
        );
        retries(&core, second).await?;
        all_run(&core, &["orders", "big-orders", "email", "audit"], &what).await?;
        ends(&core).await?;
    }
    Ok(())
}

/// One change removes two components. The `stop` of one fails for good, and the `stop` of the
/// other panics. A retry of each calls that `stop` again and nothing of the other, also when a
/// later change wants both names.
#[tokio::test(start_paused = true)]
async fn p8_each_of_two_kept_removals_is_retried_by_itself() -> anyhow::Result<()> {
    for are_wanted_again in [false, true] {
        for order in [["orders", "email"], ["email", "orders"]] {
            let what = format!("{are_wanted_again} {order:?}");
            let scripts = Scripts::new();
            let core = started(&scripts, DEFINITION).await?;
            let [orders, email] = ["orders", "email"].map(|name| scripts.script(name));
            orders.fail_next(Hook::Stop, Error::permanent("no"));
            email.panic_next(Hook::Stop);
            let both = Request::removal("orders").remove("email");
            changes(&core, both, &what).await?;
            if are_wanted_again {
                changes(&core, merge(DEFINITION)?, &what).await?;
            }
            let stops = |name: &str| scripts.script(name).count(Hook::Stop);
            assert_eq!(kept(&core).await?, ["email", "orders"], "{what}");
            assert_eq!(order.map(stops), [1, 1], "{what}");
            retries(&core, order[0]).await?;
            assert_eq!(kept(&core).await?, [order[1]], "{what}");
            assert_eq!(order.map(stops), [2, 1], "{what}");
            retries(&core, order[1]).await?;
            assert_eq!(kept(&core).await?, [""; 0], "{what}");
            assert_eq!(order.map(stops), [2, 2], "{what}");
            for name in order {
                let gone = disposed_with(&scripts.script(name));
                assert_eq!(gone, [Data::Erase], "{what}: {name}");
                assert_eq!(
                    core.component(name).await.is_ok(),
                    are_wanted_again,
                    "{what}: {name}"
                );
            }
            if are_wanted_again {
                all_run(&core, &SHOP, &what).await?;
            }
            ends(&core).await?;
        }
    }
    Ok(())
}

/// A removal that fails for good is in the change that gives its name to another component. The
/// other removals of that change go on: one is disposed already, and the `stop` of another one
/// can pass (P8, P12).
#[tokio::test(start_paused = true)]
async fn p8_p12_the_other_removals_of_the_change_go_on() -> anyhow::Result<()> {
    let without_email = |definition: GraphDefinition| {
        let mut definition = definition;
        definition.reactions.clear();
        definition
    };
    let another = DEFINITION.replacen("test.source/scripted", OneOrder::KIND, 1);
    for can_pass in [false, true] {
        let what = format!("{can_pass}");
        let scripts = Scripts::new();
        let core = builder(&scripts, DEFINITION).with_component::<OneOrder>();
        let core = core.build().await?;
        core.start().await?;
        settle(&core).await?;
        let [orders, email] = ["orders", "email"].map(|name| scripts.script(name));
        let (kept, name) = match can_pass {
            false => (&orders, "orders"),
            true => (&email, "email"),
        };
        kept.fail_next(Hook::Stop, Error::permanent("no"));
        let mut next = without_email(yaml(&another)?);
        if can_pass {
            orders.fail_next(Hook::Stop, Error::retryable("not yet"));
            // Another kind has the name `email` too.
            let model = next.continuous_models["big-orders"].clone();
            next.continuous_models.insert("email".to_owned(), model);
        }
        changes(&core, next, &what).await?;
        assert!(
            is_a_clean_up_of(name, &waits(&core, &what).await?),
            "{what}"
        );
        assert_eq!(kept.count(Hook::Stop), 1, "{what}");
        if can_pass {
            // `orders` has left, and the other one is there.
            assert_eq!(orders.count(Hook::Stop), 2, "{what}");
            assert_eq!(disposed_with(&orders), [Data::Erase], "{what}");
            assert_eq!(state(&core, "orders").await?, LifecycleState::Running);
            assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
        } else {
            assert_eq!(disposed_with(&email), [Data::Erase], "{what}");
            assert!(core.component("email").await.is_err(), "{what}");
            assert_eq!(state(&core, "big-orders").await?, LifecycleState::Blocked);
        }
        retries(&core, name).await?;
        let all: &[&str] = if can_pass { &SHOP } else { &SHOP[..2] };
        all_run(&core, all, &what).await?;
        ends(&core).await?;
    }
    Ok(())
}

/// While a change waits for the name `email`, a person retries another component: a removal
/// that waits for that too, and one that could not be built (P8, P9).
#[tokio::test(start_paused = true)]
async fn p8_p9_another_component_is_retried_while_a_name_is_taken() -> anyhow::Result<()> {
    for could_not_be_built in [false, true] {
        let what = format!("{could_not_be_built}");
        let scripts = Scripts::new();
        let core = started(&scripts, DEFINITION).await?;
        let orders = scripts.script("orders");
        if could_not_be_built {
            changes(&core, Request::removal("orders"), &what).await?;
            orders.fail_next(Hook::Initialize, Error::permanent("no"));
            changes(&core, merge(DEFINITION)?, &what).await?;
            let now = state(&core, "orders").await?;
            assert_eq!(now, LifecycleState::CreationFailed);
        } else {
            is_kept(&core, &scripts, "orders").await?;
        }
        is_kept(&core, &scripts, "email").await?;
        let (_, email) = DEFINITION.split_once("reactions:").expect("the sections");
        changes(&core, merge(&format!("reactions:{email}"))?, &what).await?;
        let (stops, builds) = (orders.count(Hook::Stop), orders.count(Hook::Build));
        retries(&core, "orders").await?;
        if could_not_be_built {
            assert_eq!(orders.count(Hook::Build), builds + 1, "{what}");
            assert_eq!(state(&core, "orders").await?, LifecycleState::Running);
        } else {
            assert_eq!(orders.count(Hook::Stop), stops + 1, "{what}");
            assert!(core.component("orders").await.is_err(), "{what}");
        }
        assert_eq!(scripts.script("email").count(Hook::Stop), 1, "{what}");
        retries(&core, "email").await?;
        if !could_not_be_built {
            changes(&core, merge(DEFINITION)?, &what).await?;
        }
        all_run(&core, &SHOP, &what).await?;
        ends(&core).await?;
    }
    Ok(())
}

/// Another `email` waits for its name. `orders` fails, and that can pass, so the graph starts it
/// again by itself as it does at any other time.
#[tokio::test(start_paused = true)]
async fn p8_p12_a_failure_that_can_pass_is_tried_again_while_a_name_is_taken() -> anyhow::Result<()>
{
    let scripts = Scripts::new();
    let core = started(&scripts, DEFINITION).await?;
    is_kept(&core, &scripts, "email").await?;
    changes(&core, merge(DEFINITION)?, "another email").await?;
    let orders = scripts.script("orders");
    orders.fail_next(Hook::Run, Error::retryable("not yet"));
    called(&orders, Hook::Start, 2).await?;
    settle(&core).await?;
    assert_eq!(state(&core, "orders").await?, LifecycleState::Running);
    assert!(is_a_clean_up_of(
        "email",
        &waits(&core, "the failure").await?
    ));
    retries(&core, "email").await?;
    all_run(&core, &SHOP, "the end").await?;
    ends(&core).await
}

/// Another `big-orders` waits for its name. A later change adds `returns`, and the next one
/// removes it again. A snapshot takes the other `big-orders` away, and brings the old one back.
#[tokio::test(start_paused = true)]
async fn t3_u25_what_came_while_a_name_is_taken_can_leave() -> anyhow::Result<()> {
    for by_a_snapshot in [false, true] {
        let what = format!("{by_a_snapshot}");
        let scripts = Scripts::new();
        let core = started(&scripts, DEFINITION).await?;
        core.save_snapshot("before-sale").await?;
        let model = scripts.script("big-orders");
        model.fail_next(Hook::Stop, Error::permanent("no"));
        // The graph does not rest between these.
        let removal = core.apply(Request::removal("big-orders")).into_future();
        in_time("the change", removal).await?;
        in_time("the change", core.apply(merge(DEFINITION)?).into_future()).await?;
        if by_a_snapshot {
            let back = core.apply_snapshot("before-sale").into_future();
            in_time("the snapshot", back).await?;
        } else {
            in_time("the change", core.apply(merge(RETURNS)?).into_future()).await?;
            let removal = core.apply(Request::removal("returns")).into_future();
            in_time("the change", removal).await?;
        }
        settle(&core).await?;
        assert_eq!(core.status().await?.error, None, "{what}");
        retries(&core, "big-orders").await?;
        all_run(&core, &SHOP, &what).await?;
        let erased = disposed_with(&model);
        if by_a_snapshot {
            assert_eq!(erased, [], "{what}");
        } else {
            assert_eq!(erased, [Data::Erase], "{what}");
            assert_eq!(core.configuration()?.pending_directives, [], "{what}");
        }
        ends(&core).await?;
    }
    Ok(())
}

/// `email` and the identity provider `corp` leave together, and the removal of `email` waits. So
/// `corp` is there as well, for its object. Then a change adds another `corp` and another `email`,
/// and gives `big-orders` a setting. Only the two wait.
#[tokio::test(start_paused = true)]
async fn p6_t3_the_provider_of_a_kept_removal_stays_as_it_was() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let first = uses_corp(DEFINITION, "email");
    let (core, corp) = with_corp(&scripts, &first).await?;
    let count = || [&corp.made, &corp.closed].map(|it| it.load(Ordering::SeqCst));
    let [model, email] = ["big-orders", "email"].map(|name| scripts.script(name));
    email.fail_next(Hook::Stop, Error::permanent("no"));
    let mut without = yaml(DEFINITION)?;
    without.reactions.clear();
    changes(&core, without, "the removal").await?;
    assert!(is_a_clean_up_of("email", &core.needs_fixing().await?));
    assert_eq!(count(), [1, 0]);
    let other = first.replacen("/corp }", "/corp, config: { realm: shop } }", 1);
    assert_ne!(other, first);
    changes(&core, yaml(&with_model(2, &other))?, "another corp").await?;
    assert_eq!(built_with(&model), [None, Some(2)]);
    assert!(is_a_clean_up_of(
        "email",
        &waits(&core, "another corp").await?
    ));
    assert_eq!(count(), [1, 0]);
    retries(&core, "email").await?;
    all_run(&core, &SHOP, "the end").await?;
    assert_eq!(count(), [2, 1]);
    assert_eq!(core.graph_control()?.desired_snapshot().resources.len(), 1);
    ends(&core).await
}

/// The removal of `email` waits, and its object has the identity provider `corp`. A later change
/// gives `corp` a setting, and `big-orders` uses it too: that waits, and no entry of its own says
/// so. When `email` has left, it stops for the new `corp` in the way that the change said.
#[tokio::test(start_paused = true)]
async fn p6_p5_one_that_waits_for_a_resource_stops_as_its_change_said() -> anyhow::Result<()> {
    for (change_stop, told) in [
        (ChangeStop::DrainThenStop, StopMode::Drain),
        (ChangeStop::StopAtOnce, StopMode::Abort),
    ] {
        let scripts = Scripts::new();
        let uses = "big-orders: { identity: corp, config: { needs: [identity] }, kind";
        let both = uses_corp(DEFINITION, "email").replacen("big-orders: { kind", uses, 1);
        let (core, corp) = with_corp(&scripts, &both).await?;
        let model = scripts.script("big-orders");
        is_kept(&core, &scripts, "email").await?;
        let other = both.replacen("/corp }", "/corp, config: { realm: shop } }", 1);
        let mut other = yaml(&other)?;
        other.reactions.clear();
        let change = core.apply(other).options(ApplyOptions {
            change_stop: Some(change_stop),
            ..ApplyOptions::default()
        });
        in_time("the change", change.into_future()).await?;
        settle(&core).await?;
        let causes = waits(&core, "another corp").await?;
        assert!(is_a_clean_up_of("email", &causes), "{causes:?}");
        assert_eq!(stopped_with(&model), []);
        retries(&core, "email").await?;
        all_run(&core, &["orders", "big-orders"], "the end").await?;
        assert_eq!(stopped_with(&model), [told]);
        assert_eq!(corp.made.load(Ordering::SeqCst), 2);
        ends(&core).await?;
    }
    Ok(())
}

/// The removal of `email` waits, and its object has the identity provider `corp`. A later change
/// has another `corp` for `audit`, and a setting for `big-orders`. `audit` waits for `corp`: it
/// is not there yet, or it is as it was.
#[tokio::test(start_paused = true)]
async fn p6_another_user_of_a_resource_waits_for_the_removal_that_has_it() -> anyhow::Result<()> {
    for is_new in [false, true] {
        for is_wanted_again in [false, true] {
            let what = format!("{is_new} {is_wanted_again}");
            let scripts = Scripts::new();
            let both = DEFINITION.to_owned() + AUDIT;
            let first = if is_new { DEFINITION } else { &both };
            let (core, corp) = with_corp(&scripts, &uses_corp(first, "email")).await?;
            let count = || [&corp.made, &corp.closed].map(|it| it.load(Ordering::SeqCst));
            let [model, email, audit] =
                ["big-orders", "email", "audit"].map(|name| scripts.script(name));
            let without_email = |definition: &str| -> anyhow::Result<GraphDefinition> {
                let mut definition = yaml(definition)?;
                let reactions = &mut definition.reactions;
                reactions.retain(|name, _| *name != "email");
                Ok(definition)
            };
            email.fail_next(Hook::Stop, Error::permanent("no"));
            changes(&core, without_email(first)?, &what).await?;
            assert!(
                is_a_clean_up_of("email", &core.needs_fixing().await?),
                "{what}"
            );
            let next = uses_corp(&with_model(2, &both), "audit");
            let other = next.replacen("/corp }", "/corp, config: { realm: shop } }", 1);
            assert_ne!(other, next);
            let next = match is_wanted_again {
                true => yaml(&other)?,
                false => without_email(&other)?,
            };
            let revision = changes(&core, next, &what).await?;
            in_time("the end of the change", core.settled(revision)).await?;
            let causes = waits(&core, &what).await?;
            assert!(is_a_clean_up_of("email", &causes), "{what}: {causes:?}");
            let held: &[&str] = if is_new {
                &["audit", "email"]
            } else {
                &["email"]
            };
            assert_eq!(causes[0].holds_back, held, "{what}");
            assert_eq!(built_with(&model), [None, Some(2)], "{what}");
            assert_eq!(count(), [1, 0], "{what}");
            assert_eq!(audit.objects().len(), usize::from(!is_new), "{what}");
            let runs = matches!(state(&core, "audit").await, Ok(LifecycleState::Running));
            assert_eq!(runs, !is_new, "{what}");
            retries(&core, "email").await?;
            all_run(&core, &["orders", "big-orders", "audit"], &what).await?;
            assert_eq!(
                core.component("email").await.is_ok(),
                is_wanted_again,
                "{what}"
            );
            assert_eq!(count(), [2, 1], "{what}");
            assert_eq!(audit.objects().len(), 1 + usize::from(!is_new), "{what}");
            assert_eq!(core.configuration()?.pending_updates, [], "{what}");
            ends(&core).await?;
        }
    }
    Ok(())
}

/// The removal of `email` has `corp`, so the source `returns` and the bootstrap provider `history`
/// wait for another `corp`. What reads the one, or starts from the other, waits for the same
/// clean-up: both are accepted already, so there is nothing to add.
#[tokio::test(start_paused = true)]
async fn p13_what_reads_a_component_that_waits_has_the_same_cause() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let first = uses_corp(DEFINITION, "email");
    let core = builder(&scripts, &first).with_component::<ScriptedBootstrapProvider>();
    let core = core
        .with_plugins(&corp_of(&Arc::default())?)
        .build()
        .await?;
    core.start().await?;
    settle(&core).await?;
    is_kept(&core, &scripts, "email").await?;
    let corp = "identity: corp, config: { needs: [identity] }";
    let next = format!(
        "sources:
  returns: {{ kind: test.source/scripted, {corp} }}
bootstrapProviders:
  history: {{ kind: test.bootstrap-provider/scripted, {corp} }}
reactions:
  audit: {{ kind: test.reaction/scripted, bootstrap: none, inputs: [returns] }}
  letters: {{ kind: test.reaction/scripted, bootstrap: {{ provider: history }}, inputs: [big-orders] }}
identityProviders: {{ corp: {{ kind: {CORP_KIND}, config: {{ realm: shop }} }} }}\n"
    );
    changes(&core, merge(&next)?, "another corp").await?;
    let causes = waits(&core, "another corp").await?;
    assert!(is_a_clean_up_of("email", &causes), "{causes:?}");
    let held = ["audit", "email", "history", "letters", "returns"];
    assert_eq!(causes[0].holds_back, held);
    for name in ["audit", "letters"] {
        let now = state(&core, name).await?;
        assert_eq!(now, LifecycleState::Blocked, "{name}");
    }
    retries(&core, "email").await?;
    let names = ["orders", "big-orders", "returns", "audit", "letters"];
    all_run(&core, &names, "the end").await?;
    ends(&core).await
}

/// Another bootstrap provider `history` waits for its name. `big-orders` names it, and waits for
/// it as it does without one (P5).
#[tokio::test(start_paused = true)]
async fn t3_another_bootstrap_provider_waits_for_its_name() -> anyhow::Result<()> {
    let provider = "bootstrapProviders: { history: { kind: test.bootstrap-provider/scripted } }\n";
    let whole = DEFINITION.replacen("bootstrap: none", "bootstrap: { provider: history }", 1);
    let whole = whole + provider;
    let scripts = Scripts::new();
    let core = builder(&scripts, &whole).with_component::<ScriptedBootstrapProvider>();
    let core = core.build().await?;
    core.start().await?;
    settle(&core).await?;
    let [history, model] = ["history", "big-orders"].map(|name| scripts.script(name));
    history.fail_next(Hook::Stop, Error::permanent("no"));
    changes(&core, Request::removal("history"), "the removal").await?;
    let now = state(&core, "big-orders").await?;
    assert_eq!(now, LifecycleState::Blocked);
    for what in ["another history", "the same again"] {
        changes(&core, merge(&whole)?, what).await?;
        waits(&core, what).await?;
        let now = state(&core, "big-orders").await?;
        assert_eq!(now, LifecycleState::Blocked, "{what}");
        assert_eq!(history.objects().len(), 1, "{what}");
    }
    assert_eq!(model.count(Hook::Start), 1);
    // No request reaches a bootstrap provider, so the first one stays until the end.
    ends(&core).await
}

/// Another `email` waits for its name. An all-or-nothing change of `big-orders` is withdrawn then,
/// and after that the graph takes that `email` for one that can have data.
async fn another_email_can_have_data(scripts: &Scripts) -> anyhow::Result<DrasiLib> {
    let whole = DEFINITION.to_owned() + AUDIT;
    let core = started(scripts, &whole).await?;
    is_kept(&core, scripts, "email").await?;
    changes(&core, merge(&whole)?, "another email").await?;
    let builds = scripts.script("big-orders").hold(Hook::Initialize);
    let change = core.apply(merge(&with_model(2, &whole))?);
    let change = change.all_or_nothing(HOUR).into_future();
    let revision = in_time("the change", change).await?.revision;
    entered(&builds).await?;
    comes_to_its_end(&core, revision, true, &builds).await?;
    Ok(core)
}

/// One definition takes that `email` out and gives its name to `audit`, which runs, with a new
/// setting or without one. `audit` works on as it is until the name is free.
#[tokio::test(start_paused = true)]
async fn p10_t3_a_component_works_on_until_its_new_name_is_free() -> anyhow::Result<()> {
    for setting in [None, Some(2)] {
        let what = format!("{setting:?}");
        let scripts = Scripts::new();
        let core = another_email_can_have_data(&scripts).await?;
        let [orders, audit] = ["orders", "audit"].map(|name| scripts.script(name));
        let id = core.component("audit").await?.id;
        let mut next = core.export_definition(ExportOptions::exact()).await?;
        let mut entry = next.reactions.remove("audit").expect("audit");
        let settings = setting.map(|setting: i64| ("keptSetting".to_owned(), setting.into()));
        entry.config.get_or_insert_default().extend(settings);
        next.reactions.insert("email".to_owned(), entry);
        changes(&core, next, &what).await?;
        assert_eq!(disposed_with(&audit), [], "{what}");
        let now = core.component("audit").await?;
        assert_eq!(
            (&now.id, now.state),
            (&id, LifecycleState::Running),
            "{what}"
        );
        let causes = waits(&core, &what).await?;
        assert!(is_a_clean_up_of("email", &causes), "{what}: {causes:?}");
        push(&orders, 1).await?;
        a_moment().await;
        assert_eq!(audit.received().len(), 1, "{what}");

        retries(&core, "email").await?;
        all_run(&core, &SHOP, &what).await?;
        assert_eq!(core.component("email").await?.id, id, "{what}");
        assert!(core.component("audit").await.is_err(), "{what}");
        // A new object has the script of the new name.
        let built = built_with(&scripts.script("email"));
        assert_eq!(built.last(), Some(&setting), "{what}");
        let kept = vec![Data::Keep; setting.iter().count()];
        assert_eq!(disposed_with(&audit), kept, "{what}");
        assert_eq!(core.configuration()?.pending_updates, [], "{what}");
        assert_eq!(core.configuration()?.pending_directives, [], "{what}");
        ends(&core).await?;
    }
    Ok(())
}

/// The last definition puts another kind under that name. This third `email` is not in the graph
/// before the name is free, so the revision is not applied before.
#[tokio::test(start_paused = true)]
async fn p12_t3_a_third_component_of_a_taken_name_is_not_applied() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = another_email_can_have_data(&scripts).await?;
    let third = "  email: { kind: test.continuous-model/scripted, bootstrap: none, \
                 inputs: [big-orders] }\n";
    let models = format!("continuousModels:\n{third}");
    let next = (DEFINITION.to_owned() + AUDIT).replacen("continuousModels:\n", &models, 1);
    let mut next = yaml(&next)?;
    next.reactions.retain(|name, _| *name != "email");
    changes(&core, next, "a third email").await?;
    assert!(is_a_clean_up_of(
        "email",
        &waits(&core, "a third email").await?
    ));
    retries(&core, "email").await?;
    all_run(
        &core,
        &["orders", "big-orders", "email", "audit"],
        "the end",
    )
    .await?;
    let now = core.component("email").await?.kind;
    assert_eq!(now.as_deref(), Some("test.continuous-model/scripted"));
    ends(&core).await
}

/// `big-orders` could not be built, and the removal of `email` waits. A change gives the name
/// `email` to `big-orders`, and a setting with which it begins again. It waits, and the update
/// with it: what the stores have of its data goes only when it is built (G6).
#[tokio::test(start_paused = true)]
async fn g6_an_update_waits_with_a_component_that_has_no_object() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let whole = DEFINITION.replacen("inputs: [big-orders]", "inputs: [orders]", 1);
    let core = started(&scripts, &whole).await?;
    let model = scripts.script("big-orders");
    changes(&core, Request::removal("big-orders"), "the removal").await?;
    model.fail_next(Hook::Initialize, Error::permanent("no"));
    changes(&core, yaml(&whole)?, "another big-orders").await?;
    let id = core.component("big-orders").await?.id;
    is_kept(&core, &scripts, "email").await?;
    let mut next = core.export_definition(ExportOptions::exact()).await?;
    let models = &mut next.continuous_models;
    let mut entry = models.remove("big-orders").expect("big-orders");
    let setting = ("setting".to_owned(), 1.into());
    entry.config.get_or_insert_default().extend([setting]);
    models.insert("email".to_owned(), entry);
    changes(&core, next, "the new name").await?;
    waits(&core, "the new name").await?;
    let now = state(&core, "big-orders").await?;
    assert_eq!(now, LifecycleState::CreationFailed);
    let updates = || anyhow::Ok(core.configuration()?.pending_updates.into_iter());
    let open: Vec<_> = updates()?
        .map(|it| (it.component_id, it.plan.loses))
        .collect();
    assert_eq!(open, [(id.clone(), Loss::Data)]);

    retries(&core, "email").await?;
    all_run(&core, &["orders", "email"], "the end").await?;
    assert_eq!(core.component("email").await?.id, id);
    assert_eq!(updates()?.count(), 0);
    ends(&core).await
}

/// The removal of `email` waits. A change gives its name to `audit`, which runs, and a sender that
/// is not there. `audit` works on as it is, and nothing of that change is done for it before it
/// has the name. Then it waits for that sender (P5).
#[tokio::test(start_paused = true)]
async fn p5_t3_a_component_waits_for_its_sender_when_it_has_its_new_name() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, &(DEFINITION.to_owned() + AUDIT)).await?;
    let [orders, audit] = ["orders", "audit"].map(|name| scripts.script(name));
    let id = core.component("audit").await?.id;
    is_kept(&core, &scripts, "email").await?;
    let next = DEFINITION.replacen("email: { kind", &format!("email: {{ id: {id}, kind"), 1);
    let next = next.replacen("inputs: [big-orders]", "inputs: [rush-orders]", 1);
    changes(&core, yaml(&next)?, "the new name").await?;
    waits(&core, "the new name").await?;
    assert_eq!(state(&core, "audit").await?, LifecycleState::Running);
    assert_eq!((audit.count(Hook::Stop), audit.count(Hook::Start)), (0, 1));
    push(&orders, 1).await?;
    a_moment().await;
    assert_eq!(audit.received().len(), 1);

    retries(&core, "email").await?;
    assert_eq!(core.component("email").await?.id, id);
    assert_eq!(state(&core, "email").await?, LifecycleState::Blocked);
    assert_eq!(core.configuration()?.pending_directives, []);
    ends(&core).await
}

/// A definition that gives the name `email` to `audit`, which has this ID, and the rest of it.
fn audit_named_email(id: &ComponentId, its: &str) -> String {
    let email = format!("email: {{ id: {id}, {its}kind");
    DEFINITION.replacen("email: { kind", &email, 1)
}

/// `audit` waits for the name `email`, and a panic has damaged its object. A person starts it, so it
/// gets another object as it is, and later changes go on.
#[tokio::test(start_paused = true)]
async fn p8_p12_a_damaged_component_that_waits_for_a_name_is_started() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, &(DEFINITION.to_owned() + AUDIT)).await?;
    let [orders, model, audit] = ["orders", "big-orders", "audit"].map(|name| scripts.script(name));
    let id = core.component("audit").await?.id;
    is_kept(&core, &scripts, "email").await?;
    let next = audit_named_email(&id, "");
    changes(&core, yaml(&next)?, "the new name").await?;
    audit.panic_next(Hook::Step);
    push(&orders, 1).await?;
    a_moment().await;
    assert_eq!(state(&core, "audit").await?, LifecycleState::Failed);
    in_time("the start", core.start_component("audit")).await?;
    settle(&core).await?;
    assert_eq!(state(&core, "audit").await?, LifecycleState::Running);
    assert_eq!(audit.objects().len(), 2);
    changes(&core, yaml(&with_model(2, &next))?, "a setting").await?;
    assert_eq!(built_with(&model), [None, Some(2)]);

    retries(&core, "email").await?;
    all_run(&core, &SHOP, "the end").await?;
    assert_eq!(core.component("email").await?.id, id);
    ends(&core).await
}

/// `audit` waits for the name `email`, and keeps its `corp` until then. The same change gives `corp`
/// another realm and adds `returns`, which uses it. So `returns` waits for the other `corp`.
#[tokio::test(start_paused = true)]
async fn p6_t3_a_component_that_waits_for_a_name_holds_its_provider() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let first = uses_corp(&(DEFINITION.to_owned() + AUDIT), "audit");
    let (core, corp) = with_corp(&scripts, &first).await?;
    let count = || [&corp.made, &corp.closed].map(|it| it.load(Ordering::SeqCst));
    let id = core.component("audit").await?.id;
    is_kept(&core, &scripts, "email").await?;
    let next = audit_named_email(&id, "identity: corp, config: { needs: [identity] }, ");
    let returns = "sources:\n  returns: { kind: test.source/scripted }\n";
    let next = uses_corp(&next.replacen("sources:\n", returns, 1), "returns");
    let next = next.replacen("/corp }", "/corp, config: { realm: shop } }", 1);
    changes(&core, yaml(&next)?, "another corp").await?;
    // `returns` waits for `audit`, and that one works on, so the cause is what it waits for.
    let causes = waits(&core, "another corp").await?;
    assert!(is_a_clean_up_of("email", &causes), "{causes:?}");
    assert_eq!(causes[0].holds_back, ["email", "returns"]);
    assert_eq!(state(&core, "audit").await?, LifecycleState::Running);
    assert!(core.component("returns").await.is_err());
    assert_eq!(count(), [1, 0]);

    retries(&core, "email").await?;
    all_run(
        &core,
        &["orders", "returns", "big-orders", "email"],
        "the end",
    )
    .await?;
    assert_eq!(core.component("email").await?.id, id);
    assert_eq!(count(), [2, 1]);
    ends(&core).await
}

/// How long a whole change waits for a name.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Until {
    /// A person has this hook of the removal called again.
    ARetry(Hook),
    /// The `stop` of the removal can pass, so the graph calls it again by itself.
    ItsNextTry,
    /// A retry here too, and the new component cannot be built.
    ARetryForNothing,
    ItsTimeIsOver,
    AWithdrawal,
}

/// The removal of a component waits. An all-or-nothing change adds another one of that name, and
/// gives a setting to one that works. A name that is not free is a part that is absent: the change
/// waits for it, and fails for nobody (rule 33 of the unit). Until then nothing of it is applied.
/// When its time is over or it is withdrawn, it says that, and the next one waits again.
#[tokio::test(start_paused = true)]
async fn u33_t3_a_whole_change_waits_for_a_name() -> anyhow::Result<()> {
    let ways = [
        Until::ARetry(Hook::Stop),
        Until::ARetry(Hook::Dispose),
        Until::ItsNextTry,
        Until::ARetryForNothing,
        Until::ItsTimeIsOver,
        Until::AWithdrawal,
    ];
    for (name, until) in SHOP.into_iter().flat_map(|name| ways.map(|it| (name, it))) {
        let what = format!("{name} {until:?}");
        let scripts = Scripts::new();
        let core = started(&scripts, DEFINITION).await?;
        let first = core.component(name).await?.id;
        let why = match until {
            Until::ItsNextTry => Error::retryable("busy"),
            _ => Error::permanent("no"),
        };
        let hook = match until {
            Until::ARetry(hook) => hook,
            _ => Hook::Stop,
        };
        scripts.script(name).fail_next(hook, why);
        let removal = core.remove_component(name).into_future();
        in_time("the removal", removal).await?;
        called(&scripts.script(name), hook, 1).await?;
        a_moment().await;
        let (next, works) = match name {
            "email" => (with_model(2, DEFINITION), "big-orders"),
            _ => (with_email(2), "email"),
        };
        let works = scripts.script(works);
        let limit = Duration::from_secs(600);
        let sends = || {
            core.apply(yaml(&next).expect("a definition"))
                .all_or_nothing(limit)
        };
        let mut revision = in_time("the change", sends().into_future()).await?.revision;
        a_moment().await;
        let is_waiting = || {
            let is_open = core
                .configuration()
                .is_ok_and(|it| it.open_change().is_some());
            is_open && built_with(&works) == [None]
        };
        assert!(is_waiting(), "{what}: {:?}", core.settled(revision).await?);
        assert_eq!(core.component(name).await?.id, first, "{what}");
        if until != Until::ItsNextTry {
            assert_eq!(kept(&core).await?, [name], "{what}");
        }
        if matches!(until, Until::ItsTimeIsOver | Until::AWithdrawal) {
            let why = match until {
                Until::AWithdrawal => {
                    in_time("the withdrawal", core.withdraw(revision)).await?;
                    PutBackReason::Withdrawn
                }
                _ => {
                    tokio::time::sleep(limit).await;
                    PutBackReason::TimeLimit
                }
            };
            let ended = in_time("its end", core.settled(revision)).await?.ended;
            let says = matches!(&ended, ChangeEnd::PutBack { reason, .. } if *reason == why);
            assert!(says, "{what}: {ended:?}");
            assert_eq!(kept(&core).await?, [name], "{what}");
            revision = in_time("the next change", sends().into_future())
                .await?
                .revision;
            a_moment().await;
            assert!(is_waiting(), "{what}: {:?}", core.settled(revision).await?);
        }
        if until == Until::ARetryForNothing {
            let no = Error::permanent("no");
            scripts.script(name).fail_next(Hook::Initialize, no);
        }
        if until != Until::ItsNextTry {
            in_time("the retry", core.retry_component(name)).await?;
        }
        let ended = in_time("its end", core.settled(revision)).await?.ended;
        if until == Until::ARetryForNothing {
            assert!(is_put_back_for(&ended, name), "{what}: {ended:?}");
            assert_eq!(works.count(Hook::Start), 1, "{what}");
            assert!(core.component(name).await.is_err(), "{what}");
            ends(&core).await?;
            continue;
        }
        assert_eq!(ended, ChangeEnd::Applied, "{what}");
        all_run(&core, &SHOP, &what).await?;
        assert_ne!(core.component(name).await?.id, first, "{what}");
        assert_eq!(scripts.script(name).objects().len(), 2, "{what}");
        assert_eq!(built_with(&works), [None, Some(2)], "{what}");
        ends(&core).await?;
    }
    Ok(())
}

/// The removal of `email` waits. An all-or-nothing change gives its name to `audit`, which runs. It
/// has its own name until the other one is free, and keeps its object.
#[tokio::test(start_paused = true)]
async fn u33_t3_a_whole_change_gives_a_component_a_taken_name() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, &(DEFINITION.to_owned() + AUDIT)).await?;
    let id = core.component("audit").await?.id;
    is_kept(&core, &scripts, "email").await?;
    let next = DEFINITION.replacen("email: { kind", &format!("email: {{ id: {id}, kind"), 1);
    let change = core.apply(yaml(&next)?).all_or_nothing(HOUR).into_future();
    let revision = in_time("the change", change).await?.revision;
    a_moment().await;
    assert!(core.configuration()?.open_change().is_some());
    assert_eq!(state(&core, "audit").await?, LifecycleState::Running);
    in_time("the retry", core.retry_component("email")).await?;
    let ended = in_time("its end", core.settled(revision)).await?.ended;
    assert_eq!(ended, ChangeEnd::Applied);
    all_run(&core, &SHOP, "the end").await?;
    assert_eq!(core.component("email").await?.id, id);
    assert_eq!(scripts.script("audit").count(Hook::Start), 1);
    ends(&core).await
}

/// The removal of `email` waits, and another `email` is accepted already and waits for the name. An
/// all-or-nothing change gives that one a setting. It is built with that when the name is free. When
/// it does not start, the change is put back, and it comes as it was accepted before.
#[tokio::test(start_paused = true)]
async fn u33_t3_a_whole_change_changes_one_that_waits_for_its_name() -> anyhow::Result<()> {
    for can_start in [true, false] {
        let scripts = Scripts::new();
        let core = started(&scripts, DEFINITION).await?;
        let email = scripts.script("email");
        is_kept(&core, &scripts, "email").await?;
        changes(&core, yaml(DEFINITION)?, "another email").await?;
        let id = core.configuration()?.desired.topology.components;
        let id = id.iter().find(|it| it.name.as_str() == "email");
        let id = id.expect("another email").descriptor.id().clone();
        if !can_start {
            email.fail_next(Hook::Start, Error::permanent("no"));
        }
        let change = core.apply(yaml(&with_email(2))?).all_or_nothing(HOUR);
        let revision = in_time("the change", change.into_future()).await?.revision;
        a_moment().await;
        assert!(core.configuration()?.open_change().is_some());
        in_time("the retry", core.retry_component("email")).await?;
        let ended = in_time("its end", core.settled(revision)).await?.ended;
        let was_built = match can_start {
            true => {
                assert_eq!(ended, ChangeEnd::Applied);
                vec![None, Some(2)]
            }
            false => {
                assert!(is_put_back_for(&ended, "email"), "{ended:?}");
                vec![None, Some(2), None]
            }
        };
        all_run(&core, &SHOP, &format!("{can_start}")).await?;
        assert_eq!(core.component("email").await?.id, id, "{can_start}");
        assert_eq!(built_with(&email), was_built, "{can_start}");
        assert_eq!(core.configuration()?.pending_updates, [], "{can_start}");
        ends(&core).await?;
    }
    Ok(())
}
