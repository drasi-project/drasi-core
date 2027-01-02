// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `big-orders` and `audit` read `orders`. It leaves and another one comes, and the `stop` of
//! `audit` has failed for good meanwhile. `audit` has its place at the one that left until that
//! `stop` returns, and goes on with the one that is there then (G5, G7).

use super::*;
use crate::status::Fix;

const AUDIT: &str = "version: 1
reactions: { audit: { kind: test.reaction/scripted, inputs: [orders], bootstrap: none } }";
const ORDERS: &str = "version: 1\nsources: { orders: { kind: test.source/scripted } }";
const RETURNS: &str = "version: 1\nsources: { returns: { kind: test.source/scripted } }";

impl Shop {
    /// A shop with `audit`, in which `orders` has left and the `stop` of `audit` has failed.
    async fn cannot_stop_audit(has_a_log: bool) -> (Self, DrasiLib) {
        let mut shop = Self::new(KIND);
        if !has_a_log {
            shop.text = components(KIND);
        }
        let core = shop.starts().await;
        applied(&core, AUDIT).await;
        wait_state(&core, "audit", LifecycleState::Running).await;
        in_time(core.idle()).await.unwrap();
        let audit = shop.scripts.script("audit");
        audit.fail_next(Hook::Stop, Error::permanent("it is in use"));
        let leaves = Request::merge(yaml("version: 1")).remove("orders");
        let change = core.apply(leaves).await.unwrap();
        in_time(core.settled(change.revision)).await.unwrap();
        (shop, core)
    }

    /// `audit` reads the `orders` that is there now, with the object that it had.
    async fn audits_an_order(&self, core: &DrasiLib) {
        for name in ["orders", "big-orders", "audit"] {
            wait_state(core, name, LifecycleState::Running).await;
        }
        assert_eq!(core.needs_fixing().await.unwrap(), []);
        push(&self.scripts, "first").await;
        for name in ["big-orders", "audit"] {
            let reader = self.scripts.script(name);
            in_time(reader.wait_records(1)).await.unwrap();
            assert_eq!(reader.count(Hook::Build), 1, "{name}");
        }
    }
}

/// The one cause is the `stop` of `audit`, and a person can retry it (P13).
async fn only_the_stop_has_failed(core: &DrasiLib) {
    let causes = core.needs_fixing().await.unwrap();
    let [cause] = &causes[..] else {
        panic!("{causes:?}");
    };
    assert_eq!((&*cause.component, &cause.fix), ("audit", &Fix::Retry));
    let is_clean_up = matches!(cause.problem, Problem::CleanUpFailed { .. });
    assert!(is_clean_up, "{cause:?}");
    wait_state(core, "audit", LifecycleState::Stopping).await;
}

/// The line is full when the connections of the new `orders` come, so they are made later.
#[tokio::test(start_paused = true)]
async fn g7_p13_a_reader_whose_stop_failed_goes_on_with_another_sender() {
    for has_a_log in [false, true] {
        let (shop, core) = Shop::cannot_stop_audit(has_a_log).await;
        applied(&core, ORDERS).await;
        in_time(core.idle()).await.unwrap();
        only_the_stop_has_failed(&core).await;

        in_time(core.retry_component("audit")).await.unwrap();
        shop.audits_an_order(&core).await;
        shut_down(core).await;
    }
}

/// A person stops `audit`, which is the next call of its `stop`, and the store goes on meanwhile.
#[tokio::test(start_paused = true)]
async fn g7_a_reader_that_stops_while_the_store_goes_on_keeps_its_way() {
    let (shop, core) = Shop::cannot_stop_audit(true).await;
    let change = Request::merge(yaml(ORDERS)).remove("email");
    let (change, answer) = shop.changes_at_a_full_line(&core, "email", change).await;
    let stop = shop.scripts.script("audit").hold(Hook::Stop);
    let (stopped, ()) = tokio::join!(core.stop_component("audit").into_future(), async {
        in_time(stop.entered()).await.unwrap();
        answer.release();
        wait_state(&core, "big-orders", LifecycleState::Running).await;
        wait_state(&core, "audit", LifecycleState::Stopping).await;
        assert_eq!(core.needs_fixing().await.unwrap(), []);
        stop.release();
    });
    stopped.unwrap();
    in_time(core.settled(change.revision)).await.unwrap();
    in_time(core.start_component("audit").into_future())
        .await
        .unwrap();
    shop.audits_an_order(&core).await;
    shut_down(core).await;
}

/// A person stops `audit`, and a change comes that has nothing to do with it.
#[tokio::test(start_paused = true)]
async fn g7_a_reader_that_stops_during_a_change_keeps_its_way() {
    for has_a_log in [false, true] {
        let (shop, core) = Shop::cannot_stop_audit(has_a_log).await;
        applied(&core, ORDERS).await;
        in_time(core.idle()).await.unwrap();
        let stop = shop.scripts.script("audit").hold(Hook::Stop);
        let (stopped, ()) = tokio::join!(core.stop_component("audit").into_future(), async {
            in_time(stop.entered()).await.unwrap();
            let change = Request::merge(yaml(RETURNS));
            let change = core.apply(change).await.unwrap();
            wait_state(&core, "returns", LifecycleState::Running).await;
            wait_state(&core, "audit", LifecycleState::Stopping).await;
            assert_eq!(core.needs_fixing().await.unwrap(), []);
            stop.release();
            in_time(core.settled(change.revision)).await.unwrap();
        });
        stopped.unwrap();
        in_time(core.start_component("audit").into_future())
            .await
            .unwrap();
        shop.audits_an_order(&core).await;
        shut_down(core).await;
    }
}
