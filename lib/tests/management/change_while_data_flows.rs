// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A best-effort change of a host while orders flow (UF1 to UF5 of
//! `lib/spec/rules/computation-graph.md`, `lib/spec/unit_flow.qnt`), through the public API
//! of DrasiLib only.
//!
//! The graph is the shop of [`crate::support::flowing`]. Orders come before, during and after
//! each change, and a test says every record that each reader got, with its epoch and its
//! number.

use std::{future::IntoFuture as _, time::Duration};

use drasi_contracts::contract::prelude::*;
use drasi_lib::{
    graph::LifecycleState,
    management::Request,
    status::{ChangeEnd, Problem},
};
use drasi_scripted_components::{Hook, Keep, Scripts};

use crate::support::{
    flowing::{
        counting, counts, live, orders, sent, starting_data, steps_of, Expected, Flowing, ALL,
        DEFINITION, FIRST, SECOND, SMALL_BUFFER, THIRD,
    },
    scripted_instance::{entered, hooks, in_time, push, settle, state, yaml, STARTED},
    wait_status,
};

// ---------------------------------------------------------------------
// The flow follows the states (UF1).
// ---------------------------------------------------------------------

/// `stopReturnsOnlyAfterTheDrain`, `noDrainIsStuck`: `big-orders` works on order 2 while 3
/// and 4 wait, and the old object does them all. Orders 5 and 6 come after the drain was asked
/// for, so they are for the new object.
#[tokio::test]
async fn uf1_a_switch_drains_first() -> anyhow::Result<()> {
    let shop = Flowing::open(Scripts::new(), DEFINITION).await?;
    let model = shop.script("big-orders");
    shop.flow(1..=1).await?;
    let step = model.hold_step();
    shop.come(2..=4).await?;
    entered(&step).await?;
    shop.change("big-orders", "keptSetting").await?;
    wait_status(&shop.core, "big-orders", LifecycleState::Stopping).await;
    shop.come(5..=6).await?;
    assert_eq!(model.count(Hook::Stop), 0, "the drain goes on");
    step.release();
    shop.at_rest().await?;
    shop.flow(7..=7).await?;

    let [old, new] = shop.both_objects("big-orders");
    assert_eq!(steps_of(&model, old), orders(1..=4));
    assert_eq!(steps_of(&model, new), orders(5..=7));
    let of_old = model.calls().into_iter().filter(|call| call.object == old);
    let after_the_stop = of_old.skip_while(|call| call.hook != Hook::Stop);
    let after_the_stop: Vec<_> = after_the_stop.map(|call| call.hook).collect();
    assert_eq!(after_the_stop, [Hook::Stop, Hook::Dispose]);
    shop.only_has_a_new_object("big-orders");
    shop.ends_with(Expected {
        big: sent(FIRST, 1, orders(1..=7)),
        rush: sent(FIRST, 1, orders(1..=7)),
        audit: sent(FIRST, 1, orders(1..=7)),
        again: vec![],
    })
    .await
}

/// S1, S2, P4: while `big-orders` stops, its reader `all-orders` waits, and so does `email`.
/// They stay Running, and `all-orders` takes nothing from `rush-orders` either. `audit` does
/// not read `big-orders`, and gets every order at once.
#[tokio::test]
async fn uf1_s1_readers_wait_during_a_switch() -> anyhow::Result<()> {
    let shop = Flowing::open(Scripts::new(), DEFINITION).await?;
    shop.flow(1..=2).await?;
    let stop = shop
        .change_up_to("big-orders", "keptSetting", Hook::Stop)
        .await?;
    shop.come(3..=4).await?;
    shop.waits("rush-orders", "all-orders").await?;
    shop.waits("all-orders", "email").await?;
    let others = ["orders", "rush-orders", "all-orders", "email", "audit"];
    shop.all_run(&others).await?;
    shop.got_no_hook(&others);
    assert_eq!(live(&shop.script("audit"), "in").len(), 4);
    stop.release();
    shop.at_rest().await?;
    shop.flow(5..=5).await?;

    // Orders 3 and 4 came to the two readers only after the new object was started.
    let [_, new] = shop.both_objects("big-orders");
    let calls = shop.scripts.calls();
    let started = calls
        .iter()
        .take_while(|call| (call.hook, call.object) != (Hook::Start, new));
    let steps: Vec<_> = started.filter(|call| call.hook == Hook::Step).collect();
    for (name, orders) in [("all-orders", 4), ("email", 4), ("audit", 4)] {
        let its = steps.iter().filter(|call| call.component == name);
        assert_eq!(its.count(), orders, "{name}");
    }
    shop.only_has_a_new_object("big-orders");
    shop.ends_with(Expected {
        big: sent(FIRST, 1, orders(1..=5)),
        rush: sent(FIRST, 1, orders(1..=5)),
        audit: sent(FIRST, 1, orders(1..=5)),
        again: vec![],
    })
    .await
}

// ---------------------------------------------------------------------
// A switch goes on with the data, or begins again (UF2).
// ---------------------------------------------------------------------

/// `aComponentThatKeepsItsDataGoesOn`: an order comes while the new object is built, one while
/// the old one stops, and one while the new one starts. The count goes on over all of them.
#[tokio::test]
async fn uf2_a_component_that_keeps_its_data_goes_on() -> anyhow::Result<()> {
    let shop = counting(DEFINITION).await?;
    let model = shop.script("big-orders");
    shop.flow(1..=2).await?;
    // The object that runs has had its own `start`.
    let [stop, start] = [Hook::Stop, Hook::Start].map(|hook| model.hold(hook));
    let build = shop
        .change_up_to("big-orders", "keptSetting", Hook::Initialize)
        .await?;
    for (order, gate) in [(3, &build), (4, &stop), (5, &start)] {
        entered(gate).await?;
        shop.come(order..=order).await?;
        if order == 3 {
            shop.reach(&shop.script("email"), 6).await?;
        }
        gate.release();
    }
    shop.at_rest().await?;
    shop.flow(6..=6).await?;

    let [old, new] = shop.both_objects("big-orders");
    assert_eq!(steps_of(&model, old), orders(1..=3));
    assert_eq!(steps_of(&model, new), orders(4..=6));
    shop.only_has_a_new_object("big-orders");
    shop.ends_with(Expected {
        big: sent(FIRST, 1, counts(1..=6)),
        rush: sent(FIRST, 1, orders(1..=6)),
        audit: sent(FIRST, 1, orders(1..=6)),
        again: vec![],
    })
    .await
}

/// `aNewObjectBeginsAgain`, `onlyANewObjectBeginsAgain`: `big-orders` loses its data, and
/// order 4 comes while it stops.
///
/// Order 4 is lost to it, and that is right: with `bootstrap: none` a component that begins
/// again takes its place at the end of its inputs (B1, B6, A6). `all-orders` begins again
/// behind it (B7) and has `bootstrap: none` too. It waited when order 4 came (S1), so it does
/// not get that order from `rush-orders` either.
#[tokio::test]
async fn uf2_b7_a_component_that_loses_its_data_begins_again() -> anyhow::Result<()> {
    let shop = counting(DEFINITION).await?;
    let model = shop.script("big-orders");
    shop.flow(1..=3).await?;
    let stop = shop
        .change_up_to("big-orders", "setting", Hook::Stop)
        .await?;
    shop.come(4..=4).await?;
    stop.release();
    shop.at_rest().await?;
    shop.flow(5..=6).await?;

    let [old, new] = shop.both_objects("big-orders");
    assert_eq!(steps_of(&model, old), orders(1..=3));
    assert_eq!(steps_of(&model, new), orders(5..=6));
    shop.only_has_a_new_object("big-orders");
    shop.ends_with(Expected {
        big: [sent(FIRST, 1, counts(1..=3)), sent(SECOND, 1, counts(1..=2))].concat(),
        rush: [sent(FIRST, 1, orders(1..=3)), sent(FIRST, 5, orders(5..=6))].concat(),
        audit: sent(FIRST, 1, orders(1..=6)),
        again: vec![(6, SECOND)],
    })
    .await
}

/// B1, B2: the same, but `big-orders` starts from the present state of `orders`. Order 4 is in
/// it, so the new object has that order, and nobody after it gets a live record of it: a load
/// sends nothing. `all-orders` has `bootstrap: none`, and misses order 4 as before.
#[tokio::test]
async fn uf2_b1_what_came_during_the_switch_is_starting_data() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    scripts.script("orders").keep(Keep::Last);
    let loads = "big-orders: { kind: test.continuous-model/scripted, inputs";
    let empty = "big-orders: { kind: test.continuous-model/scripted, bootstrap: none, inputs";
    let shop = Flowing::open(scripts, &DEFINITION.replace(empty, loads)).await?;
    let model = shop.script("big-orders");
    shop.flow(1..=3).await?;
    assert_eq!(starting_data(&model), [""; 0], "there was no order yet");
    let stop = shop
        .change_up_to("big-orders", "setting", Hook::Stop)
        .await?;
    shop.come(4..=4).await?;
    stop.release();
    shop.at_rest().await?;
    shop.flow(5..=5).await?;

    assert_eq!(starting_data(&model), orders(1..=4));
    let of_orders = [sent(FIRST, 1, orders(1..=3)), sent(FIRST, 5, orders(5..=5))].concat();
    assert_eq!(live(&model, "in"), of_orders);
    shop.only_has_a_new_object("big-orders");
    shop.ends_with(Expected {
        big: [sent(FIRST, 1, orders(1..=3)), sent(SECOND, 1, orders(5..=5))].concat(),
        rush: of_orders,
        audit: sent(FIRST, 1, orders(1..=5)),
        again: vec![(6, SECOND)],
    })
    .await
}

/// G6, B7: `big-orders` gets `returns` as another input. The old object works until the switch,
/// and order 4 comes during it. Then it is as with lost data.
///
/// The flow takes the old place of `big-orders` away and then gives it a new one, and counts
/// an epoch for each. No record has the one between, and `all-orders` restarts once.
#[tokio::test]
async fn uf2_a_component_with_another_input_begins_again_under_flow() -> anyhow::Result<()> {
    // The IN port for `returns` is there before the change, so that only the input is new.
    let one = "{ from: orders, toPort: in }";
    let before = DEFINITION
        .replacen(
            "sources:\n",
            "sources:\n  returns: { kind: test.source/scripted }\n",
            1,
        )
        .replacen(
            "bootstrap: none, inputs: [orders]",
            &format!("config: {{ inputs: [in, back] }}, bootstrap: none, inputs: [{one}]"),
            1,
        );
    let shop = counting(&before).await?;
    let model = shop.script("big-orders");
    shop.flow(1..=2).await?;
    let [build, stop] = [Hook::Initialize, Hook::Stop].map(|hook| model.hold(hook));
    let after = before.replacen(one, &format!("{one}, {{ from: returns, toPort: back }}"), 1);
    let change = shop.core.apply(yaml(&after)?);
    in_time("the request", change.into_future()).await?;
    entered(&build).await?;
    shop.come(3..=3).await?;
    shop.reach(&shop.script("email"), 6).await?;
    build.release();
    entered(&stop).await?;
    shop.come(4..=4).await?;
    stop.release();
    shop.at_rest().await?;
    shop.flow(5..=5).await?;
    shop.flow_from("returns", 100..=100).await?;

    let [old, new] = shop.both_objects("big-orders");
    assert_eq!(steps_of(&model, old), orders(1..=3));
    assert_eq!(steps_of(&model, new), ["5", "100"]);
    shop.only_has_a_new_object("big-orders");
    shop.got_no_hook(&["returns"]);
    shop.ends_with(Expected {
        big: [sent(FIRST, 1, counts(1..=3)), sent(THIRD, 1, counts(1..=2))].concat(),
        rush: [sent(FIRST, 1, orders(1..=3)), sent(FIRST, 5, orders(5..=5))].concat(),
        audit: sent(FIRST, 1, orders(1..=5)),
        again: vec![(6, SECOND)],
    })
    .await
}

/// The source gets another object and keeps its data: its numbers go on, and nobody restarts.
/// A push while it has stopped is refused (F3), so that order is not lost: it never was in the
/// graph.
#[tokio::test]
async fn uf2_a_source_that_keeps_its_data_goes_on() -> anyhow::Result<()> {
    let shop = Flowing::open(Scripts::new(), DEFINITION).await?;
    let source = shop.script("orders");
    shop.flow(1..=2).await?;
    let stop = source.hold(Hook::Stop);
    let build = shop
        .change_up_to("orders", "keptSetting", Hook::Initialize)
        .await?;
    shop.come(3..=3).await?;
    build.release();
    entered(&stop).await?;
    assert!(push(&source, 99).await.is_err(), "it does not run");
    stop.release();
    shop.at_rest().await?;
    source.wait_run().await.map_err(anyhow::Error::msg)?;
    shop.flow(4..=5).await?;

    shop.only_has_a_new_object("orders");
    shop.ends_with(Expected {
        big: sent(FIRST, 1, orders(1..=5)),
        rush: sent(FIRST, 1, orders(1..=5)),
        audit: sent(FIRST, 1, orders(1..=5)),
        again: vec![],
    })
    .await
}

/// B7: the source begins again, and so does everything after it, each on its own object.
#[tokio::test]
async fn uf2_b7_a_source_that_loses_its_data_begins_again() -> anyhow::Result<()> {
    let shop = counting(DEFINITION).await?;
    let source = shop.script("orders");
    shop.flow(1..=2).await?;
    let build = shop
        .change_up_to("orders", "setting", Hook::Initialize)
        .await?;
    shop.come(3..=3).await?;
    shop.reach(&shop.script("email"), 6).await?;
    build.release();
    shop.at_rest().await?;
    source.wait_run().await.map_err(anyhow::Error::msg)?;
    shop.flow(4..=5).await?;

    shop.only_has_a_new_object("orders");
    let again = begun_again(&shop);
    shop.ends_with(Expected {
        big: [sent(FIRST, 1, counts(1..=3)), sent(SECOND, 1, counts(1..=2))].concat(),
        rush: [sent(FIRST, 1, orders(1..=3)), sent(SECOND, 1, orders(4..=5))].concat(),
        audit: [sent(FIRST, 1, orders(1..=3)), sent(SECOND, 1, orders(4..=5))].concat(),
        again: vec![(6, again)],
    })
    .await
}

/// The epoch of `all-orders` after both of its senders have begun again. No rule says how
/// often it restarts then, so only the direction is sure.
fn begun_again(shop: &Flowing) -> u64 {
    let got = live(&shop.script("email"), "in");
    let last = got.last().map_or(0, |(_, epoch, _)| *epoch);
    assert!(last > FIRST, "{got:?}");
    last
}

/// `noComponentThatKeepsItsDataRestartsBehindItsSender`: one change gives both a new object.
/// `big-orders` could keep its data, and begins again all the same, because its sender does.
#[tokio::test]
async fn uf2_b7_a_component_that_keeps_its_data_restarts_behind_its_sender() -> anyhow::Result<()> {
    let shop = counting(DEFINITION).await?;
    let (source, model) = (shop.script("orders"), shop.script("big-orders"));
    shop.flow(1..=2).await?;
    let both = DEFINITION
        .replace(
            "orders: { kind: test.source/scripted }",
            "orders: { kind: test.source/scripted, config: { setting: 2 } }",
        )
        .replace(
            "big-orders: { kind: test.continuous-model/scripted,",
            "big-orders: { kind: test.continuous-model/scripted, config: { keptSetting: 2 },",
        );
    let build = source.hold(Hook::Initialize);
    let change = shop.core.apply(Request::from(yaml(&both)?));
    in_time("the request", change.into_future()).await?;
    entered(&build).await?;
    shop.come(3..=3).await?;
    shop.reach(&shop.script("email"), 6).await?;
    build.release();
    shop.at_rest().await?;
    source.wait_run().await.map_err(anyhow::Error::msg)?;
    shop.flow(4..=5).await?;

    let [old, new] = shop.both_objects("big-orders");
    assert_eq!(steps_of(&model, old), orders(1..=3));
    assert_eq!(steps_of(&model, new), orders(4..=5));
    assert_eq!(source.objects().len(), 2);
    shop.got_no_hook(&["rush-orders", "all-orders", "email", "audit"]);
    let again = begun_again(&shop);
    shop.ends_with(Expected {
        big: [sent(FIRST, 1, counts(1..=3)), sent(SECOND, 1, counts(1..=2))].concat(),
        rush: [sent(FIRST, 1, orders(1..=3)), sent(SECOND, 1, orders(4..=5))].concat(),
        audit: [sent(FIRST, 1, orders(1..=3)), sent(SECOND, 1, orders(4..=5))].concat(),
        again: vec![(6, again)],
    })
    .await
}

// ---------------------------------------------------------------------
// A staged object takes no part in the flow (UF3).
// ---------------------------------------------------------------------

/// `aComponentWithoutAnObjectHoldsNoPlace`: orders go through the whole graph while
/// `initialize` of the new object waits. That object is not started and not run, gets no order
/// and is not asked for its present state.
#[tokio::test]
async fn uf3_a_staged_object_gets_no_record() -> anyhow::Result<()> {
    for name in ["big-orders", "orders"] {
        let shop = Flowing::open(Scripts::new(), DEFINITION).await?;
        let switched = shop.script(name);
        shop.flow(1..=1).await?;
        let build = shop
            .change_up_to(name, "keptSetting", Hook::Initialize)
            .await?;
        shop.come(2..=3).await?;
        shop.reach(&shop.script("email"), 6).await?;
        let [old, new] = shop.both_objects(name);
        let calls_of = |object| {
            let calls = switched.calls().into_iter();
            let calls = calls.filter(move |call| call.object == object);
            calls.map(|call| call.hook).collect::<Vec<_>>()
        };
        assert_eq!(calls_of(new), [Hook::Build, Hook::Initialize], "{name}");
        assert!(!calls_of(old).contains(&Hook::Stop), "{name}");
        shop.all_run(&ALL).await?;
        build.release();
        shop.at_rest().await?;
        if name == "orders" {
            switched.wait_run().await.map_err(anyhow::Error::msg)?;
        }
        shop.flow(4..=4).await?;

        assert_eq!(calls_of(new)[..3], STARTED, "{name}");
        shop.only_has_a_new_object(name);
        shop.ends_with(Expected {
            big: sent(FIRST, 1, orders(1..=4)),
            rush: sent(FIRST, 1, orders(1..=4)),
            audit: sent(FIRST, 1, orders(1..=4)),
            again: vec![],
        })
        .await?;
    }
    Ok(())
}

/// Rule 50 of DrasiLib as a unit: the new object cannot be built, while the old one works on
/// order 2 and orders 3 and 4 wait. The old one goes on as if nobody had changed anything.
#[tokio::test]
async fn uf3_a_staged_object_that_cannot_be_built_changes_no_record() -> anyhow::Result<()> {
    let shop = counting(DEFINITION).await?;
    let model = shop.script("big-orders");
    shop.flow(1..=1).await?;
    let step = model.hold_step();
    shop.come(2..=4).await?;
    entered(&step).await?;
    model.fail_next(Hook::Initialize, Error::permanent("no room"));
    shop.change("big-orders", "keptSetting").await?;
    settle(&shop.core).await?;
    let causes = shop.core.needs_fixing().await?;
    assert!(
        matches!(&causes[..], [cause] if cause.component == "big-orders"
            && matches!(cause.problem, Problem::UpdateNotBuilt { .. })),
        "{causes:?}"
    );
    step.release();
    shop.flow(5..=5).await?;

    shop.all_run(&ALL).await?;
    let [old, new] = shop.both_objects("big-orders");
    assert_eq!(steps_of(&model, old), orders(1..=5));
    assert_eq!(steps_of(&model, new), [""; 0]);
    assert_eq!((model.count(Hook::Start), model.count(Hook::Stop)), (1, 0));
    shop.got_no_hook(&["orders", "rush-orders", "all-orders", "email", "audit"]);
    // The way out: the same settings are built again, and the count goes on.
    in_time("the retry", shop.core.retry_component("big-orders")).await?;
    shop.at_rest().await?;
    shop.flow(6..=6).await?;
    shop.ends_with(Expected {
        big: sent(FIRST, 1, counts(1..=6)),
        rush: sent(FIRST, 1, orders(1..=6)),
        audit: sent(FIRST, 1, orders(1..=6)),
        again: vec![],
    })
    .await
}

// ---------------------------------------------------------------------
// An update on the same object (UF4).
// ---------------------------------------------------------------------

/// `noUpdateOnTheSameObjectKeepsTheFlow`: `all-orders`, in the middle of the graph, gets a
/// setting that its object takes while it runs. An order comes during that call.
#[tokio::test]
async fn uf4_an_update_on_the_same_object_keeps_the_flow() -> anyhow::Result<()> {
    let shop = Flowing::open(Scripts::new(), DEFINITION).await?;
    shop.flow(1..=2).await?;
    let changed = shop
        .change_up_to("all-orders", "liveSetting", Hook::SettingsChanged)
        .await?;
    shop.come(3..=3).await?;
    changed.release();
    shop.at_rest().await?;
    shop.flow(4..=4).await?;

    let expected = [&STARTED[..], &[Hook::SettingsChanged]].concat();
    assert_eq!(hooks(&shop.script("all-orders")), expected);
    shop.got_no_hook(&["orders", "big-orders", "rush-orders", "email", "audit"]);
    shop.ends_with(Expected {
        big: sent(FIRST, 1, orders(1..=4)),
        rush: sent(FIRST, 1, orders(1..=4)),
        audit: sent(FIRST, 1, orders(1..=4)),
        again: vec![],
    })
    .await
}

// ---------------------------------------------------------------------
// A reader in error, at a change (UF5).
// ---------------------------------------------------------------------

/// `big-orders` counts, and the buffer of `orders` holds two orders. Two orders have come, and
/// four more come while `big-orders` stops for the change of this setting.
async fn pushed_off(setting: &'static str) -> anyhow::Result<Flowing> {
    let shop = counting(&DEFINITION.replacen("orders: { kind", SMALL_BUFFER, 1)).await?;
    shop.flow(1..=2).await?;
    let stop = shop.change_up_to("big-orders", setting, Hook::Stop).await?;
    shop.come(3..=6).await?;
    stop.release();
    Ok(shop)
}

/// `aComponentThatFailedForItsErrorStaysFailed`, G9: the new object keeps the data, and with
/// it the error. Only `big-orders` is Failed: its readers stay Running and wait (S1), and
/// `audit` gets every order. A start request ends the error, and `big-orders` begins again
/// (B6), with `all-orders` behind it (B7).
#[tokio::test]
async fn uf5_a_place_lost_during_a_switch_fails_only_that_reader() -> anyhow::Result<()> {
    let shop = pushed_off("keptSetting").await?;
    let model = shop.script("big-orders");
    wait_status(&shop.core, "big-orders", LifecycleState::Failed).await;
    shop.at_rest().await?;
    shop.big_orders_lost_its_place().await?;
    shop.come(7..=7).await?;
    shop.at_rest().await?;
    let others = ["orders", "rush-orders", "all-orders", "email", "audit"];
    shop.all_run(&others).await?;
    shop.waits("rush-orders", "all-orders").await?;
    for name in ["all-orders", "email"] {
        assert_eq!(shop.script(name).records().len(), 4, "{name}");
    }
    assert_eq!(
        state(&shop.core, "big-orders").await?,
        LifecycleState::Failed
    );
    shop.big_orders_lost_its_place().await?;

    in_time("the start", shop.core.start_component("big-orders")).await?;
    shop.at_rest().await?;
    shop.flow(8..=9).await?;
    let [old, new] = shop.both_objects("big-orders");
    assert_eq!(steps_of(&model, old), orders(1..=2));
    assert_eq!(steps_of(&model, new), orders(8..=9));
    shop.only_has_a_new_object("big-orders");
    shop.ends_with(Expected {
        big: [sent(FIRST, 1, counts(1..=2)), sent(SECOND, 1, counts(1..=2))].concat(),
        rush: [sent(FIRST, 1, orders(1..=2)), sent(FIRST, 8, orders(8..=9))].concat(),
        audit: sent(FIRST, 1, orders(1..=9)),
        again: vec![(4, SECOND)],
    })
    .await
}

/// The error ends when the component begins again with a new object: nobody has to start
/// anything, and what came meanwhile is lost to it as in
/// [`uf2_b7_a_component_that_loses_its_data_begins_again`].
#[tokio::test]
async fn uf5_a_new_beginning_ends_the_error() -> anyhow::Result<()> {
    let shop = pushed_off("setting").await?;
    let model = shop.script("big-orders");
    shop.at_rest().await?;
    assert_eq!(shop.core.needs_fixing().await?, []);
    shop.all_run(&ALL).await?;
    shop.flow(7..=8).await?;

    let [old, new] = shop.both_objects("big-orders");
    assert_eq!(steps_of(&model, old), orders(1..=2));
    assert_eq!(steps_of(&model, new), orders(7..=8));
    assert_eq!((model.count(Hook::Start), model.count(Hook::Stop)), (2, 1));
    shop.only_has_a_new_object("big-orders");
    shop.ends_with(Expected {
        big: [sent(FIRST, 1, counts(1..=2)), sent(SECOND, 1, counts(1..=2))].concat(),
        rush: [sent(FIRST, 1, orders(1..=2)), sent(FIRST, 7, orders(7..=8))].concat(),
        audit: sent(FIRST, 1, orders(1..=8)),
        again: vec![(4, SECOND)],
    })
    .await
}

// ---------------------------------------------------------------------
// A change that the graph cannot take yet (P12).
// ---------------------------------------------------------------------

const FAIL: [&str; 3] = ["big-orders", "rush-orders", "audit"];

/// The readers [`FAIL`] of `orders` fail one after the other, and the `stop` of each takes nearly its
/// whole limit. So the graph waits longer for them than one look at a change may wait, which is
/// 2,100 ms. The change of `email` comes with the first failure, and the last `stop` returns after
/// 1,800 ms and `last`.
async fn a_change_comes_too_early(last: u64) -> anyhow::Result<Flowing> {
    let limits = "instance: { activationTimeoutMs: 100, constructionTimeoutMs: 100, \
                  resourceConstructionTimeoutMs: 100, cleanupTimeoutMs: 1000 }";
    let shop = Flowing::open(Scripts::new(), &format!("{DEFINITION}{limits}\n")).await?;
    let stops = FAIL.map(|name| shop.script(name).hold(Hook::Stop));
    for (at, takes) in [900, 900, last].into_iter().enumerate() {
        let reader = shop.script(FAIL[at]);
        reader.fail_step(1, Error::permanent("no"));
        push(&shop.script("orders"), at + 1).await?;
        entered(&stops[at]).await?;
        match at {
            0 => shop.change("email", "liveSetting").await?,
            _ => stops[at - 1].release(),
        }
        tokio::time::sleep(Duration::from_millis(takes)).await;
    }
    stops[2].release();
    Ok(shop)
}

/// The change is accepted, so the graph looks at it again.
#[tokio::test(start_paused = true)]
async fn p12_a_change_that_comes_too_early_is_carried_out_later() -> anyhow::Result<()> {
    let shop = a_change_comes_too_early(900).await?;
    shop.at_rest().await?;
    let email = shop.script("email");
    assert_eq!(email.count(Hook::SettingsChanged), 1);
    shop.all_run(&["orders", "all-orders", "email"]).await?;
    for name in FAIL {
        let state = state(&shop.core, name).await?;
        assert_eq!(state, LifecycleState::Failed, "{name}");
    }
    shop.shut_down().await
}

/// The first look ended after 2,100 ms, and the next one is to come 100 ms later. An all-or-nothing
/// change comes before that, and with it the look. So the change does not wait for the clock.
#[tokio::test(start_paused = true)]
async fn p12_a_whole_change_does_not_wait_for_a_look_that_has_come() -> anyhow::Result<()> {
    let shop = a_change_comes_too_early(310).await?;
    let change = shop
        .core
        .update_component("email", |entry| entry.setting("keptSetting", 3));
    let change = change
        .all_or_nothing(Duration::from_millis(50))
        .into_future();
    let revision = in_time("the request", change).await?.revision;
    let settled = in_time("the change", shop.core.settled(revision)).await?;
    assert_eq!(settled.ended, ChangeEnd::Applied);
    shop.shut_down().await
}
