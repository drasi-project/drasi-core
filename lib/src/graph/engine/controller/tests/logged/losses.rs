// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Data that a change has lost never comes back (G6, LG3), wherever a crash falls. The log has a
//! record with the data of each component, which says whose data it is, and an object gets the
//! data only when the record fits the configuration of now.
//!
//! `big-orders` counts the orders, so each order says whether its data is still there.

use std::future::IntoFuture;

use super::{room::RETURNS, *};
use crate::management::ApplyOutcome;

pub(super) const VAULT: &str =
    "secretStores: { vault: { kind: drasi.secret-store/application } }\n";
/// The row of a component with its record.
const MADE_WITH: u8 = 5;
/// The rows of a component with its state.
pub(super) const STATE: u8 = 0;

/// The end of a process, by the writes that come from now on.
#[derive(Clone, Copy, Debug)]
pub(super) enum Crash {
    /// The store does not have this one.
    At(u64),
    /// The store has it, and nobody heard so.
    After(u64),
}

/// How many steps the store may be behind, and where a process ends. What the store has after a
/// write it has at the next one too, so one end for each number is enough.
pub(super) const ENDS: [(usize, fn(u64) -> Crash); 2] = [(0, Crash::At), (2, Crash::After)];

pub(super) fn counting(config: &str) -> String {
    components(&format!("{KIND}, config: {{ {config} }}"))
}

pub(super) async fn has_an_open_change(core: &DrasiLib) -> bool {
    let status = core.management().unwrap().status().await.unwrap();
    status.open_change.is_some()
}

/// The rows of this kind that the log has of the component.
pub(super) async fn rows_of(log: &dyn GraphLog, kind: u8, id: &ComponentId) -> Rows {
    let part = LogPart::Component(id.clone());
    log.scan(&part, &[kind], None, 100).await.unwrap()
}

impl Shop {
    /// `big-orders` counts, and the store may be so many steps behind.
    fn that_counts_behind(steps_behind: usize) -> Self {
        let mut shop = Self::that_counts();
        shop.text = components(KIND) + DISK + &logged(steps_behind);
        shop
    }

    /// `orders` sends an order, and this is the count that `email` gets.
    pub(super) async fn counts_another(&self, name: &str) -> i64 {
        let email = self.scripts.script("email");
        let records = email.records().len() + 1;
        push(&self.scripts, name).await;
        email.wait_records(records).await.unwrap();
        assert_eq!(email.records().len(), records, "{name}");
        *self.counts().last().unwrap()
    }

    /// A process that counts two orders.
    pub(super) async fn has_counted_two(&self) -> DrasiLib {
        let core = self.starts().await;
        all_are(&core, LifecycleState::Running).await;
        assert_eq!(self.counts_another("first").await, 1);
        assert_eq!(self.counts_another("second").await, 2);
        in_time(core.idle()).await.unwrap();
        core
    }

    /// Makes this change, and waits until it is done or the process has ended at `crash`. Returns
    /// whether it has. Without a crash its end comes after the change.
    pub(super) async fn ends_in(
        &self,
        core: &DrasiLib,
        change: impl IntoFuture<Output = crate::Result<ApplyOutcome>>,
        crash: impl Into<Option<Crash>>,
    ) -> bool {
        let changes = async {
            let change = change.into_future().await.unwrap();
            let _ = core.settled(change.revision).await;
        };
        if let Some(crash) = crash.into() {
            return self.ends_while(core, changes, crash).await;
        }
        in_time(changes).await;
        in_time(core.idle()).await.unwrap();
        true
    }

    async fn ends_while(
        &self,
        core: &DrasiLib,
        changes: impl Future<Output = ()>,
        crash: Crash,
    ) -> bool {
        match crash {
            Crash::At(write) => self.disk.crash_at_write(write),
            Crash::After(write) => self.disk.crash_after_write(write),
        }
        let changes = async {
            changes.await;
            let _ = core.idle().await;
            // The graph has nothing more to do.
            tokio::time::sleep(Duration::from_secs(5)).await;
        };
        let ends = async {
            while !self.disk.crashed() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        tokio::select! {
            biased;
            () = ends => true,
            () = Box::pin(changes) => self.disk.crashed(),
        }
    }

    /// The next process.
    pub(super) async fn starts_again(&self) -> DrasiLib {
        let core = self.starts().await;
        all_are(&core, LifecycleState::Running).await;
        in_time(core.idle()).await.unwrap();
        core
    }
}

/// A change with `stop_at_once` gives `big-orders` a new object, and its step on the third order
/// never ends. The step that is cut leaves nothing in the store, so that order is counted once.
#[tokio::test(start_paused = true)]
async fn uf2_p5_a_step_that_a_change_cuts_comes_again_from_the_log() {
    for steps_behind in [0, 3] {
        let shop = Shop::that_counts_behind(steps_behind);
        let core = shop.has_counted_two().await;
        let [big_orders, email] = ["big-orders", "email"].map(|name| shop.scripts.script(name));
        let step = big_orders.hold_step();
        push(&shop.scripts, "third").await;
        step.entered().await.unwrap();
        let began = tokio::time::Instant::now();
        let change = core.apply(Request::merge(yaml(&counting("keptSetting: 2"))));
        let change = change.stop_at_once().await.unwrap();
        in_time(core.settled(change.revision)).await.unwrap();
        email.wait_records(3).await.unwrap();
        // That is the limit of a drain.
        assert!(began.elapsed() < Duration::from_secs(5), "{steps_behind}");
        assert_eq!(shop.counts(), [1, 2, 3], "{steps_behind}");
        assert_eq!(shop.counts_another("fourth").await, 4, "{steps_behind}");
        assert_eq!(big_orders.count(Hook::Stop), 1, "{steps_behind}");
        shut_down(core).await;
    }
}

/// `big-orders` has counted two orders. The process ends at each write of a change, and after each.
/// The next one counts from 1 when the change lost the data, and the one after it goes on.
#[tokio::test(start_paused = true)]
async fn lg3_a_loss_holds_over_a_crash_at_each_write() {
    let changes = [
        (Some("setting: 2"), 1),
        (Some("keptSetting: 2"), 3),
        // The word `begin_again` for `orders`. Its readers begin again with it.
        (None, 1),
    ];
    for (steps_behind, ends) in ENDS {
        for (config, next) in changes {
            let mut ended = 0;
            // A crash that no write has reached stays in the script, so nothing comes after the
            // change that has no such write.
            for crash in (1..50).map(ends) {
                let what = format!("{config:?}, {steps_behind} behind, {crash:?}");
                let shop = Shop::that_counts_behind(steps_behind);
                let core = shop.has_counted_two().await;
                let change = match config {
                    Some(config) => core.apply(Request::merge(yaml(&counting(config)))),
                    None => core
                        .apply(Request::merge(yaml("version: 1")))
                        .begin_again("orders"),
                };
                let has_ended = shop.ends_in(&core, change, crash).await;
                shop.crashes(core).await;
                if !has_ended {
                    break;
                }
                ended += 1;

                let core = shop.starts_again().await;
                assert_eq!(shop.counts_another("third").await, next, "{what}");
                in_time(core.idle()).await.unwrap();
                shop.crashes(core).await;
                let core = shop.starts_again().await;
                assert_eq!(shop.counts_another("fourth").await, next + 1, "{what}");
                shut_down(core).await;
            }
            assert!(ended > 2, "{config:?}: {ended}");
        }
    }
}

/// The change is done, and the process ends before the store has anything of it.
#[tokio::test(start_paused = true)]
async fn lg3_a_loss_holds_when_the_store_has_nothing_of_it() {
    for is_whole in [false, true] {
        let shop = Shop::that_counts_behind(50);
        let core = shop.has_counted_two().await;
        let _answer = shop.disk.hold_stored();
        let change = core.apply(Request::merge(yaml(&counting("setting: 2"))));
        let change = match is_whole {
            false => change,
            true => change.all_or_nothing(Duration::from_secs(60)),
        };
        let change = in_time(change.into_future()).await.unwrap();
        in_time(core.settled(change.revision)).await.unwrap();
        assert!(!has_an_open_change(&core).await);
        shop.crashes(core).await;

        let core = shop.starts_again().await;
        assert_eq!(shop.counts_another("third").await, 1, "{is_whole}");
        shut_down(core).await;
    }
}

/// `vault` is away, so `big-orders` has no object when the change comes that loses its data.
#[tokio::test(start_paused = true)]
async fn lg3_a_loss_without_an_object_holds_over_a_crash() {
    let secret = "password: '${secret:vault/key}'";
    let entry = |config: &str| counting(&format!("{secret}{config}"));
    let mut shop = Shop::that_counts();
    shop.text = entry("") + VAULT + DISK + &logged(0);
    let host =
        |shop: &Shop| builder(&shop.scripts, shop.store.clone(), &shop.text).with_plugins(&Host);
    let core = shop.starts_as(host(&shop)).await;
    all_are(&core, LifecycleState::Running).await;
    assert_eq!(shop.counts_another("first").await, 1);
    let replaced = async |core: &DrasiLib, text: String| {
        let change = core.apply(Request::replace(yaml(&text))).await.unwrap();
        in_time(core.settled(change.revision)).await.unwrap();
    };
    replaced(&core, entry("") + DISK + &logged(0)).await;
    wait_state(&core, "big-orders", LifecycleState::Pending).await;
    applied(&core, &entry(", setting: 2")).await;
    applied(&core, &entry(", setting: 2, keptSetting: 1")).await;
    wait_state(&core, "big-orders", LifecycleState::Pending).await;
    shop.crashes(core).await;

    let core = shop.starts_as(host(&shop)).await;
    wait_state(&core, "big-orders", LifecycleState::Pending).await;
    applied(&core, &format!("version: 1\n{VAULT}")).await;
    all_are(&core, LifecycleState::Running).await;
    assert_eq!(shop.counts_another("second").await, 1);
    shut_down(core).await;
}

/// The change comes while the log of the graph does not open. Nothing crashes.
#[tokio::test(start_paused = true)]
async fn lg3_a_loss_while_the_store_is_away_holds() {
    for (config, next) in [("setting: 2", 1), ("keptSetting: 2", 3)] {
        let mut shop = Shop::that_counts();
        shop.text += "instance: { resourceConstructionTimeoutMs: 300 }\n";
        shut_down(shop.has_counted_two().await).await;
        let store = Arc::new(OpensBadly {
            store: shop.store.clone(),
            bad: Mutex::new(Some(Opening::Never)),
            open_calls: AtomicUsize::default(),
        });
        let core = builder(&shop.scripts, store.clone(), &shop.text);
        let core = shop.starts_as(core).await;
        all_are(&core, LifecycleState::Pending).await;
        let change = core.apply(Request::merge(yaml(&counting(config))));
        in_time(change.into_future()).await.unwrap();
        all_are(&core, LifecycleState::Pending).await;

        *store.bad.lock_recover() = None;
        all_are(&core, LifecycleState::Running).await;
        assert_eq!(shop.counts_another("third").await, next, "{config}");
        shut_down(core).await;
    }
}

/// `big-orders` gets settings that keep its data. The log has them with the first order that it
/// processes after that, and no write is added for them.
#[tokio::test(start_paused = true)]
async fn lg2_new_settings_are_on_disk_with_what_they_made() {
    for setting in ["liveSetting", "keptSetting"] {
        let shop = Shop::that_counts();
        let core = shop.has_counted_two().await;
        let [_, id, _] = ids(&core);
        let has = async || {
            let log = shop.log().await;
            let record = rows_of(&*log, MADE_WITH, &id).await;
            let [(_, record)] = &record[..] else {
                panic!("{setting}: {record:?}");
            };
            String::from_utf8_lossy(record).contains(setting)
        };
        applied(&core, &counting(&format!("{setting}: 2"))).await;
        all_are(&core, LifecycleState::Running).await;
        in_time(core.idle()).await.unwrap();
        shop.crashes(core).await;
        assert!(!has().await, "{setting}");

        let core = shop.starts_again().await;
        let writes = shop.disk.writes();
        assert_eq!(shop.counts_another("third").await, 3, "{setting}");
        in_time(core.idle()).await.unwrap();
        // One of each component.
        assert_eq!(shop.disk.writes(), writes + 3, "{setting}");
        shop.crashes(core).await;
        assert!(has().await, "{setting}");
    }
}

/// `orders` leaves and comes back, so the same object of `big-orders` has begun again, with
/// another sender. The process ends when it has counted an order, or when the log has the order and
/// not its step.
#[tokio::test(start_paused = true)]
async fn lg2_a_reader_whose_sender_came_back_goes_on() {
    for has_counted in [true, false] {
        let shop = Shop::that_counts();
        let core = shop.has_counted_two().await;
        let leaves = Request::merge(yaml("version: 1")).remove("orders");
        let change = core.apply(leaves).await.unwrap();
        in_time(core.settled(change.revision)).await.unwrap();
        wait_state(&core, "big-orders", LifecycleState::Blocked).await;
        applied(
            &core,
            "version: 1\nsources: { orders: { kind: test.source/scripted } }",
        )
        .await;
        all_are(&core, LifecycleState::Running).await;
        assert_eq!(shop.scripts.script("big-orders").objects().len(), 1);
        in_time(core.idle()).await.unwrap();
        match has_counted {
            true => {
                assert_eq!(shop.counts_another("third").await, 1);
                in_time(core.idle()).await.unwrap();
            }
            false => {
                // The first write is the order.
                shop.disk.crash_at_write(2);
                push(&shop.scripts, "third").await;
                shop.disk.wait_crash().await.unwrap();
            }
        }
        shop.crashes(core).await;

        let core = shop.starts_again().await;
        assert_eq!(shop.counts(), [1, 2, 1], "{has_counted}");
        assert_eq!(shop.counts_another("fourth").await, 2, "{has_counted}");
        shut_down(core).await;
    }
}

/// `big-orders` is removed and comes again, and `email` cannot send the next mail. The mail waits in
/// the log, and goes out in the next process.
#[tokio::test(start_paused = true)]
async fn lg2_what_waits_for_a_reader_at_a_new_sender_stays() {
    let shop = Shop::that_counts();
    let core = shop.has_counted_two().await;
    let leaves = Request::merge(yaml("version: 1")).remove("big-orders");
    let change = core.apply(leaves).await.unwrap();
    in_time(core.settled(change.revision)).await.unwrap();
    wait_state(&core, "email", LifecycleState::Blocked).await;
    applied(&core, &components(KIND)).await;
    all_are(&core, LifecycleState::Running).await;
    in_time(core.idle()).await.unwrap();
    let email = shop.scripts.script("email");
    email.fail_step(1, Error::permanent("the mail server is down"));
    push(&shop.scripts, "third").await;
    wait_state(&core, "email", LifecycleState::Failed).await;
    shut_down(core).await;
    assert_eq!(shop.counts(), [1, 2]);

    let core = shop.starts_again().await;
    assert_eq!(shop.counts(), [1, 2, 1]);
    shut_down(core).await;
}

/// A newer plugin of `big-orders` refuses the size that the data was made with, and the definition
/// gets another one, which keeps the data.
#[tokio::test(start_paused = true)]
async fn g6_a_setting_that_the_type_refuses_now_loses_nothing() {
    let sized = |size: u8| components(&format!("{COUNTED}, config: {{ size: {size} }}"));
    let mut shop = Shop::new(COUNTED);
    shop.text = sized(0) + DISK + &logged(0);
    let [_, id, _] = shop.counts_the_first().await;
    let picky = async || {
        let builder = shop.without_types();
        let builder = builder
            .with_component::<ScriptedSource>()
            .with_component::<Picky>()
            .with_component::<ScriptedReaction>();
        let core = shop.builds(builder).await;
        let _ = in_time(core.start()).await;
        core
    };
    let core = picky().await;
    wait_state(&core, "orders", LifecycleState::Running).await;
    let preview = core.preview(Request::merge(yaml(&sized(1))));
    let preview = in_time(preview.into_future()).await.unwrap();
    assert!(
        preview.loses.iter().all(|it| it.loss != Loss::Data),
        "{:?}",
        preview.loses
    );
    applied(&core, &sized(1)).await;
    shut_down(core).await;
    assert_eq!(shop.kept(&id).await.2, 1);

    let core = picky().await;
    all_are(&core, LifecycleState::Running).await;
    in_time(core.idle()).await.unwrap();
    shut_down(core).await;
    assert_eq!(shop.kept(&id).await.2, 1);
}

/// `big-orders` has no object, and the log has its data.
#[tokio::test(start_paused = true)]
async fn g6_a_preview_tells_the_loss_without_an_object() {
    let secret = "password: '${secret:vault/key}'";
    let entry = |config: &str| counting(&format!("{secret}{config}"));
    let mut shop = Shop::that_counts();
    shop.text = entry("") + VAULT + DISK + &logged(0);
    let host = builder(&shop.scripts, shop.store.clone(), &shop.text).with_plugins(&Host);
    let core = shop.starts_as(host).await;
    all_are(&core, LifecycleState::Running).await;
    assert_eq!(shop.counts_another("first").await, 1);
    let without = Request::replace(yaml(&(entry("") + DISK + &logged(0))));
    let change = core.apply(without).await.unwrap();
    in_time(core.settled(change.revision)).await.unwrap();
    wait_state(&core, "big-orders", LifecycleState::Pending).await;
    for (config, is_lost) in [(", setting: 2", true), (", keptSetting: 2", false)] {
        let preview = core.preview(Request::merge(yaml(&entry(config))));
        let preview = in_time(preview.into_future()).await.unwrap();
        let mut loses = preview.loses.iter();
        let its = loses.any(|it| it.component == "big-orders" && it.loss == Loss::Data);
        assert_eq!(its, is_lost, "{config}: {:?}", preview.loses);
    }
    shut_down(core).await;
}

/// The same crashes in an all-or-nothing change, and an end of the process after the change. A
/// change that has not ended is put back, and the next process goes on only when the store has
/// nothing of the loss.
#[tokio::test(start_paused = true)]
async fn u56_a_loss_in_an_all_or_nothing_change_holds_over_a_crash() {
    for (steps_behind, ends) in ENDS {
        // Whether the change is put back then, and whether the store has the data from before it.
        // None when the change has no such write.
        let is_so_after = async |crash: Option<Crash>| {
            let what = format!("{steps_behind} behind, {crash:?}");
            let shop = Shop::that_counts_behind(steps_behind);
            let core = shop.has_counted_two().await;
            let [_, id, _] = ids(&core);
            let change = core.apply(Request::merge(yaml(&counting("setting: 2"))));
            let change = change.all_or_nothing(Duration::from_secs(60));
            let has_ended = shop.ends_in(&core, change, crash).await;
            shop.crashes(core).await;
            if !has_ended {
                return None;
            }
            let log = shop.log().await;
            let has_the_data = !rows_of(&*log, STATE, &id).await.is_empty();
            drop(log);

            let core = shop.starts_again().await;
            let is_put_back = {
                let desired = core.configuration().unwrap().desired;
                let specification = serde_json::to_string(&desired.topology).unwrap();
                !specification.contains("setting")
            };
            let next = match is_put_back && has_the_data {
                true => 3,
                false => 1,
            };
            assert_eq!(shop.counts_another("third").await, next, "{what}");
            shut_down(core).await;
            Some((is_put_back, has_the_data))
        };
        let mut seen = std::collections::BTreeSet::from_iter(is_so_after(None).await);
        for crash in (1..50).map(ends) {
            let Some(so) = is_so_after(Some(crash)).await else {
                break;
            };
            seen.insert(so);
        }
        for it in [(true, true), (true, false), (false, false)] {
            assert!(seen.contains(&it), "{steps_behind}: {seen:?}");
        }
    }
}

/// An all-or-nothing change is open, because `returns`, which it adds, does not start. `big-orders`
/// has the setting of the change, and has counted an order with it. That count is not of the
/// settings from before the change, so it goes with the put-back, also when the process ends before
/// that or at a write of it.
#[tokio::test(start_paused = true)]
async fn u56_what_an_open_change_has_made_goes_with_its_put_back() {
    let mut ended = 0;
    for write in 0..50 {
        let shop = Shop::that_counts();
        let core = shop.has_counted_two().await;
        let starts = shop.scripts.script("returns").hold(Hook::Start);
        let change = counting("setting: 2").replacen("sources: {", RETURNS, 1);
        let change = core.apply(Request::merge(yaml(&change)));
        let change = change.all_or_nothing(Duration::from_secs(600));
        let change = in_time(change.into_future()).await.unwrap();
        let big_orders = shop.scripts.script("big-orders");
        big_orders.wait_count(Hook::Start, 2).await.unwrap();
        assert_eq!(shop.counts_another("third").await, 1);
        let flow = core
            .graph_control()
            .unwrap()
            .registry_snapshot()
            .flow
            .clone();
        in_time(flow.idle()).await.unwrap();
        assert!(has_an_open_change(&core).await);
        if write > 0 {
            let goes_back = async {
                core.withdraw(change.revision).await.unwrap();
                starts.release();
                let _ = core.settled(change.revision).await;
            };
            if !shop.ends_while(&core, goes_back, Crash::At(write)).await {
                shop.crashes(core).await;
                break;
            }
            ended += 1;
        }
        shop.crashes(core).await;

        let core = shop.starts_again().await;
        assert_eq!(shop.counts_another("fourth").await, 1, "{write}");
        shut_down(core).await;
    }
    assert!(ended > 2, "{ended}");
}

/// The new object of `big-orders` has its place when the one of `orders` does not start, so the
/// change is put back. `big-orders` begins again, with its old settings, when the change lost its
/// data, and goes on otherwise. `email`, which the change was to remove, keeps its place then.
#[tokio::test(start_paused = true)]
async fn u61_a_put_back_after_a_loss_begins_again() {
    for (setting, next) in [("setting", 1), ("keptSetting", 3)] {
        for crashes in [false, true] {
            let what = format!("{setting}, crashes: {crashes}");
            let shop = Shop::that_counts();
            let core = shop.has_counted_two().await;
            let orders = shop.scripts.script("orders");
            orders.fail_next(Hook::Start, Error::permanent("no paper"));
            let change = counting(&format!("{setting}: 2")).replacen(
                "kind: test.source/scripted",
                "kind: test.source/scripted, config: { keptSetting: 2 }",
                1,
            );
            let without_email: Vec<_> = { change.lines() }
                .filter(|line| !line.starts_with("reactions:"))
                .collect();
            let change = Request::merge(yaml(&without_email.join("\n"))).remove("email");
            let change = core
                .apply(change)
                .all_or_nothing(Duration::from_secs(60))
                .await
                .unwrap();
            let _ = in_time(core.settled(change.revision)).await;
            all_are(&core, LifecycleState::Running).await;
            in_time(core.idle()).await.unwrap();
            // The first one, the one of the change, and the first one again.
            assert_eq!(orders.count(Hook::Start), 3, "{what}");
            let core = match crashes {
                false => core,
                true => {
                    shop.crashes(core).await;
                    shop.starts_again().await
                }
            };
            assert_eq!(shop.counts_another("third").await, next, "{what}");
            if next == 3 {
                // No record came to it twice, and none is missing.
                shop.epoch_of("email");
            }
            shut_down(core).await;
        }
    }
}

/// `big-orders` is removed, and the store has not answered for that when a snapshot brings it back
/// with its ID. Then the process goes on, or ends, and the store has nothing of the removal.
#[tokio::test(start_paused = true)]
async fn lg3_an_id_that_comes_back_begins_again() {
    for crashes in [false, true] {
        let shop = Shop::that_counts();
        let core = shop.has_counted_two().await;
        let [_, id, _] = ids(&core);
        core.save_snapshot("before").await.unwrap();
        let leaves = Request::merge(yaml("version: 1")).remove("big-orders");
        let (_, answer) = shop
            .changes_at_a_full_line(&core, "big-orders", leaves)
            .await;
        core.apply_snapshot("before").await.unwrap();
        shop.has_no_room(&core).await;
        let core = match crashes {
            false => {
                answer.release();
                core
            }
            true => {
                shop.crashes(core).await;
                shop.starts_again().await
            }
        };
        all_are(&core, LifecycleState::Running).await;
        in_time(core.idle()).await.unwrap();
        assert_eq!(ids(&core)[1], id);
        assert_eq!(shop.counts_another("third").await, 1, "{crashes}");
        shut_down(core).await;
    }
}

/// `big-orders` is removed, and a snapshot brings it back while its `stop` or its `dispose` is still to
/// be tried again. Before its `dispose` it stays with its data (P5), also when the user has stopped it
/// and nothing starts it again. After that it leaves first, and a new one counts from 1. The next
/// process finds the data of the one that is there.
#[tokio::test(start_paused = true)]
async fn lg3_what_comes_back_in_its_removal_keeps_its_data() {
    let (stop, dispose) = (Hook::Stop, Hook::Dispose);
    for (hook, is_to_rest, is_whole, counts, crashes) in [
        (stop, false, false, false, false),
        (stop, false, false, true, true),
        (stop, false, true, false, true),
        (stop, false, true, true, false),
        (stop, true, false, false, false),
        (stop, true, true, false, true),
        (dispose, false, false, true, false),
        (dispose, false, true, true, true),
    ] {
        let what = format!("{hook:?} {is_to_rest} {is_whole} {counts} {crashes}");
        let shop = Shop::that_counts();
        let core = shop.has_counted_two().await;
        core.save_snapshot("before").await.unwrap();
        let big_orders = shop.scripts.script("big-orders");
        big_orders.fail_next(hook, Error::retryable("not yet"));
        if is_to_rest {
            big_orders.fail_next(hook, Error::retryable("not yet"));
            in_time(core.stop_component("big-orders"))
                .await
                .unwrap_err();
        }
        core.apply(Request::removal("big-orders")).await.unwrap();
        let tries = if is_to_rest { 2 } else { 1 };
        big_orders.wait_count(hook, tries).await.unwrap();
        let back = core.apply_snapshot("before");
        let back = match is_whole {
            true => back.all_or_nothing(Duration::from_secs(3600)).await,
            false => back.await,
        };
        in_time(core.settled(back.unwrap().revision)).await.unwrap();
        let state = match is_to_rest {
            true => LifecycleState::Stopped,
            false => LifecycleState::Running,
        };
        wait_state(&core, "big-orders", state).await;
        let stays = hook == Hook::Stop;
        let objects = big_orders.objects().len();
        assert_eq!(objects, if stays { 1 } else { 2 }, "{what}");
        let mut count = if stays { 2 } else { 0 };
        if counts {
            count += 1;
            assert_eq!(shop.counts_another("third").await, count, "{what}");
        }
        in_time(core.idle()).await.unwrap();
        match crashes {
            true => shop.crashes(core).await,
            false => shut_down(core).await,
        }

        let core = shop.starts().await;
        in_time(core.start_component("big-orders")).await.unwrap();
        all_are(&core, LifecycleState::Running).await;
        in_time(core.idle()).await.unwrap();
        assert_eq!(shop.counts_another("next").await, count + 1, "{what}");
        shut_down(core).await;
    }
}

/// `big-orders` has no object, because `vault` is away. Nothing crashes, but the log does not know of
/// the removal yet when `big-orders` is back.
#[tokio::test(start_paused = true)]
async fn lg3_an_id_that_is_back_at_a_full_line_begins_again() {
    let entry = counting("password: '${secret:vault/key}'");
    let mut shop = Shop::that_counts();
    shop.text = entry.clone() + VAULT + DISK + &logged(0);
    let host = builder(&shop.scripts, shop.store.clone(), &shop.text).with_plugins(&Host);
    let core = shop.starts_as(host).await;
    all_are(&core, LifecycleState::Running).await;
    assert_eq!(shop.counts_another("first").await, 1);
    let without = Request::replace(yaml(&(entry + DISK + &logged(0))));
    let change = core.apply(without).await.unwrap();
    in_time(core.settled(change.revision)).await.unwrap();
    wait_state(&core, "big-orders", LifecycleState::Pending).await;
    core.save_snapshot("before").await.unwrap();
    in_time(core.idle()).await.unwrap();

    let answer = shop.an_order_is_written(&core, "orders").await;
    let leaves = Request::merge(yaml("version: 1")).remove("big-orders");
    core.apply(leaves).await.unwrap();
    shop.has_no_room(&core).await;
    core.apply_snapshot("before").await.unwrap();
    shop.has_no_room(&core).await;
    answer.release();
    applied(&core, &format!("version: 1\n{VAULT}")).await;
    all_are(&core, LifecycleState::Running).await;
    in_time(core.idle()).await.unwrap();
    // The order that the first `big-orders` did not get is none of this one.
    assert_eq!(shop.counts_another("second").await, 1);
    shut_down(core).await;
}
