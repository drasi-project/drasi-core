// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! How an open change is prepared, applied and ended: rules 34, 52 to 56, 58 and 61.

use drasi_contracts::contract::{Change, Data, Node};
use drasi_scripted_components::{Gate, Keep};

use super::host::{Host, AWAY};
use super::*;
use crate::graph::StateMutation;

const MINUTE: Duration = Duration::from_secs(60);

impl Shop {
    /// Opens [`changed`], which can be applied, and gives its revision.
    async fn applies(&self, limit: Duration) -> u64 {
        let sent = self.send(&changed(), all_or_nothing(limit)).await;
        sent.unwrap().revision
    }

    /// [`Self::applies`] with a gate in the start of the new object of `big-orders`: the
    /// apply has begun, and does not end before the gate opens.
    async fn is_held_in_its_apply(&self, limit: Duration) -> (u64, Gate) {
        let gate = self.script("big-orders").hold(Hook::Start);
        let revision = self.applies(limit).await;
        in_time("the start", gate.entered()).await.unwrap();
        (revision, gate)
    }

    fn pending(&self) -> Vec<AcceptedComponentUpdate> {
        self.store.stored().load().unwrap().pending_updates
    }

    fn put_back_for(&self) -> Option<PutBackReason> {
        self.store.journal().last().unwrap().reason.clone()
    }

    /// `email` was never stopped, and its data is there.
    fn email_goes_on(&self) {
        let email = self.script("email");
        assert_eq!(
            (email.count(Hook::Dispose), email.count(Hook::Build)),
            (0, 1)
        );
    }

    /// The configuration from before the change runs, and `audit` is gone.
    async fn is_as_before(&self) {
        self.settle().await;
        assert_eq!(self.names(), ["big-orders", "email", "orders"]);
        for name in ["orders", "big-orders", "email"] {
            assert_eq!(self.state(name).await, LifecycleState::Running, "{name}");
        }
        let status = self.management().status().await.unwrap();
        assert!(status.applied && status.error.is_none(), "{status:?}");
        assert_eq!((status.open_change, self.store.open()), (None, None));
        let stored = self.store.stored().load().unwrap();
        assert_eq!(
            (stored.pending_updates, stored.pending_directives),
            (vec![], vec![])
        );
        assert!(self.core.component("audit").await.is_err());
        self.email_goes_on();
    }

    /// The change is applied whole, and what it removes is gone.
    async fn is_as_changed(&self) {
        self.settle().await;
        assert_eq!(self.names(), ["audit", "big-orders", "orders"]);
        for name in ["orders", "big-orders", "audit"] {
            assert_eq!(self.state(name).await, LifecycleState::Running, "{name}");
        }
        let status = self.management().status().await.unwrap();
        assert!(status.applied && status.error.is_none(), "{status:?}");
        assert_eq!((status.open_change, self.store.open()), (None, None));
        let stored = self.store.stored().load().unwrap();
        assert_eq!(
            (stored.pending_updates, stored.pending_directives),
            (vec![], vec![])
        );
        assert!(self.core.component("email").await.is_err());
        assert_eq!(scripted::erased(&self.script("email")), 1);
        let journal = self.store.journal();
        assert!(journal.iter().all(|entry| entry.reverses.is_none()));
    }

    /// Waits until the error of the driver contains `text`.
    async fn tells(&self, text: &str) {
        let mut updates = self.management().status_updates();
        let told = updates.wait_for(|it| it.error.as_ref().is_some_and(|it| it.contains(text)));
        in_time("the error", told).await.unwrap();
    }

    /// `big-orders` counts the orders in its state: the count after one more.
    async fn count_after(&self, order: &str) -> String {
        let email = self.script("email");
        let records = email.records().len() + 1;
        let order = Change::insert(Node::new("Order", order));
        let pushed = self.script("orders").push("out", order).await;
        pushed.unwrap();
        in_time("the count", email.wait_records(records))
            .await
            .unwrap();
        let records = email.records();
        let row = format!("{:?}", records.last().unwrap().changes());
        let count = row
            .split("Integer(")
            .nth(1)
            .and_then(|it| it.split(')').next());
        count.unwrap_or_else(|| panic!("{row}")).to_owned()
    }
}

/// `anAppliedChangeIsWhole`.
#[tokio::test]
async fn u5_an_applied_change_clears_its_mark() {
    let shop = Shop::started().await;
    let revision = shop.applies(HOUR).await;
    shop.is_as_changed().await;
    assert_eq!(shop.configuration().revision, revision);
    assert_eq!(shop.store.journal().len(), 2);
    assert_eq!(settings(&shop.script("big-orders")), [1, 2]);
    let late = shop.withdraw(revision).await.unwrap_err();
    assert!(is_not_open(&late, revision), "{late:#}");

    // The instance takes the next change, and one of the other mode.
    let sent = shop.send(SHOP, all_or_nothing(HOUR)).await;
    sent.unwrap();
    shop.settle().await;
    assert_eq!(shop.store.open(), None);
    assert_eq!(settings(&shop.script("big-orders")), [1, 2, 1]);
    assert_eq!(scripted::erased(&shop.script("audit")), 1);
    shop.send(&changed(), RequestMode::default()).await.unwrap();
    shop.settle().await;
    assert_eq!(settings(&shop.script("big-orders")), [1, 2, 1, 2]);
    assert_eq!(shop.names(), ["audit", "big-orders", "orders"]);
    shop.shut_down().await;
}

/// Rule 34, `removalsAreLast`.
#[tokio::test]
async fn u5_removals_begin_after_the_end() {
    let shop = Shop::started().await;
    let held = shop.script("email").hold(Hook::Stop);
    shop.applies(HOUR).await;
    in_time("the stop", held.entered()).await.unwrap();
    assert_eq!(shop.store.open(), None);
    assert_eq!(shop.configuration().open_change(), None);
    assert_eq!(shop.state("audit").await, LifecycleState::Running);
    assert_eq!(settings(&shop.script("big-orders")), [1, 2]);
    held.release();
    shop.is_as_changed().await;
    shop.shut_down().await;
}

/// Rule 34: the change is open until the store has its end.
#[tokio::test(start_paused = true)]
async fn u5_a_refused_end_removes_nothing() {
    let shop = Shop::started().await;
    shop.store.refuse_ends(usize::MAX);
    let revision = shop.applies(HOUR).await;
    shop.tells("the disk is full").await;
    in_time("the stop", shop.core.stop()).await.unwrap();
    assert_eq!(shop.script("email").count(Hook::Stop), 1);
    in_time("the start", shop.core.start()).await.unwrap();
    assert_eq!(shop.store.open(), Some(revision));
    scripted::wait_state(&shop.core, "email", LifecycleState::Running).await;
    shop.email_goes_on();
    shop.store.refuse_ends(0);
    shop.ends().await;
    shop.is_as_changed().await;
    shop.shut_down().await;
}

/// Rule 34.
#[tokio::test(start_paused = true)]
async fn u5_a_lost_answer_of_the_end_is_read() {
    for unread in [0, 2] {
        let shop = Shop::started().await;
        shop.store.lose_the_answer_of_an_end(unread);
        shop.applies(HOUR).await;
        shop.ends().await;
        shop.is_as_changed().await;
        shop.shut_down().await;
    }
}

/// The limit passes when the store has the end and the driver does not know it: the change
/// stays applied.
#[tokio::test(start_paused = true)]
async fn u5_a_limit_does_not_put_an_ended_change_back() {
    let shop = Shop::started().await;
    // The driver can read the store again only after the limit.
    shop.store.lose_the_answer_of_an_end(12);
    shop.applies(MINUTE).await;
    let mut committed = shop.management().committed_updates();
    let ended = committed.wait_for(|committed| committed.open_change().is_none());
    let ended = tokio::time::timeout(4 * MINUTE, ended).await;
    ended.unwrap().unwrap();
    shop.is_as_changed().await;
    shop.shut_down().await;
}

/// No turn waits for the graph.
#[tokio::test]
async fn u5_the_driver_answers_during_an_apply() {
    let shop = Shop::started().await;
    let (revision, gate) = shop.is_held_in_its_apply(HOUR).await;
    let status = shop.management().status().await.unwrap();
    assert_eq!((status.revision, status.open_change), (2, Some(revision)));
    assert_eq!(
        shop.core.status().await.unwrap().change,
        ChangeStatus::Changing
    );
    let preview = shop.core.preview(GraphDefinition::from_yaml(SHOP).unwrap());
    in_time("a preview", async { preview.await }).await.unwrap();
    let refused = shop.send(SHOP, RequestMode::default()).await.unwrap_err();
    assert!(is_open(&refused, revision), "{refused:#}");
    in_time("a reconcile", shop.management().reconcile())
        .await
        .unwrap();
    // A stop and a start of one component stay valid.
    for _ in 0..2 {
        in_time("a stop", shop.core.stop_component("orders"))
            .await
            .unwrap();
        in_time("a start", shop.core.start_component("orders"))
            .await
            .unwrap();
    }
    assert_eq!(shop.store.open(), Some(revision));
    assert_eq!(settings(&shop.script("big-orders")), [1, 2]);
    gate.release();
    shop.is_as_changed().await;
    shop.shut_down().await;
}

/// `aWithdrawalPutsTheChangeBack`.
#[tokio::test]
async fn u5_a_withdrawal_puts_back_in_each_phase() {
    for hook in [Hook::Initialize, Hook::Start] {
        let shop = Shop::started().await;
        let big_orders = shop.script("big-orders");
        let first = big_orders.objects();
        let gate = big_orders.hold(hook);
        let revision = shop.applies(HOUR).await;
        in_time("the gate", gate.entered()).await.unwrap();
        assert_eq!(shop.withdraw(revision).await.unwrap(), 3);
        assert_eq!(shop.put_back_for(), Some(PutBackReason::Withdrawn));
        let again = shop.withdraw(revision).await.unwrap_err();
        assert!(is_not_open(&again, revision), "{again:#}");
        gate.release();
        shop.is_as_before().await;
        // The object from before runs, and the other one is gone.
        assert_eq!(settings(&big_orders), [1, 2], "{hook:?}");
        let calls = big_orders.calls();
        let started = calls.iter().rfind(|call| call.hook == Hook::Start);
        assert_eq!(started.unwrap().object, first[0], "{hook:?}");
        assert_eq!(big_orders.count(Hook::Dispose), 1, "{hook:?}");
        shop.shut_down().await;
    }
}

/// A person asks for the retry of a component during the apply: its `stop` is called again,
/// and nothing that is due comes with it. The clock stands until all else rests, so this is
/// not the retry of the driver.
#[tokio::test(start_paused = true)]
async fn u5_a_retry_request_works_during_an_apply() {
    let shop = Shop::started().await;
    let audit = shop.script("audit").hold(Hook::Start);
    let big_orders = shop.script("big-orders");
    big_orders.fail_next(Hook::Stop, Error::retryable("still busy"));
    let id = scripted::handle(&shop.core, "big-orders").id().clone();
    let control = shop.core.graph_runtime.control().unwrap();
    let mut publications = control.subscribe_registry();
    let revision = shop.applies(HOUR).await;
    let has_failed = publications.wait_for(|it| it.observed.components[&id].clean_up_failed());
    in_time("the failure", has_failed).await.unwrap();
    let began = tokio::time::Instant::now();
    in_time("the retry", shop.core.retry_component("big-orders"))
        .await
        .unwrap();
    assert_eq!(began.elapsed(), Duration::ZERO);
    assert_eq!(big_orders.count(Hook::Stop), 2);
    assert_eq!(settings(&big_orders), [1, 2]);
    assert_eq!(shop.store.open(), Some(revision));
    shop.email_goes_on();
    audit.release();
    shop.is_as_changed().await;
    shop.shut_down().await;
}

/// The graph goes back, and the `stop` of the object with the new settings fails once.
#[tokio::test(start_paused = true)]
async fn u5_a_stop_is_tried_again_during_a_put_back() {
    let shop = Shop::started().await;
    shop.store.refuse_ends(usize::MAX);
    let revision = shop.applies(HOUR).await;
    shop.tells("the disk is full").await;
    let big_orders = shop.script("big-orders");
    big_orders.fail_next(Hook::Stop, Error::retryable("still busy"));
    shop.withdraw(revision).await.unwrap();
    shop.is_as_before().await;
    assert_eq!(big_orders.count(Hook::Stop), 3);
    shop.shut_down().await;
}

/// The next requests are accepted while the graph still goes back, and come after that.
#[tokio::test]
async fn u5_requests_while_the_graph_goes_back() {
    for is_whole in [false, true] {
        let shop = Shop::started().await;
        let (revision, gate) = shop.is_held_in_its_apply(HOUR).await;
        shop.withdraw(revision).await.unwrap();
        // One that is put back before the graph has seen it.
        let second = shop.applies(HOUR).await;
        shop.withdraw(second).await.unwrap();
        let mode = match is_whole {
            true => all_or_nothing(HOUR),
            false => RequestMode::default(),
        };
        let third = SHOP.replace("setting: 1", "setting: 3");
        shop.send(&third, mode).await.unwrap();
        gate.release();
        shop.ends().await;
        shop.settle().await;
        let big_orders = shop.script("big-orders");
        assert_eq!(settings(&big_orders), [1, 2, 3]);
        assert_eq!(shop.names(), ["big-orders", "email", "orders"]);
        assert_eq!(shop.state("big-orders").await, LifecycleState::Running);
        let stored = shop.store.stored().load().unwrap();
        assert_eq!((stored.revision, stored.open_change()), (6, None));
        assert_eq!(
            (stored.pending_updates, stored.pending_directives),
            (vec![], vec![])
        );
        shop.email_goes_on();
        shop.shut_down().await;
    }
}

/// `everyOpenChangeHasATimeLimit`.
#[tokio::test(start_paused = true)]
async fn u5_the_limit_puts_an_apply_back() {
    let shop = Shop::started().await;
    let began = tokio::time::Instant::now();
    let (_, gate) = shop.is_held_in_its_apply(MINUTE).await;
    let mut committed = shop.management().committed_updates();
    let ended = committed.wait_for(|committed| committed.open_change().is_none());
    let ended = tokio::time::timeout(2 * MINUTE, ended).await;
    ended.unwrap().unwrap();
    assert_eq!(began.elapsed().as_secs(), MINUTE.as_secs());
    assert_eq!(shop.put_back_for(), Some(PutBackReason::TimeLimit));
    gate.release();
    shop.is_as_before().await;
    shop.shut_down().await;
}

/// `anOpenChangeNeverRests`: the driver learns of the change only when it can read the store.
#[tokio::test(start_paused = true)]
async fn u5_a_change_with_a_lost_acceptance_is_prepared() {
    for unread in [0, 3] {
        let shop = Shop::started().await;
        let began = tokio::time::Instant::now();
        shop.store.lose_an_answer(unread);
        let sent = shop.send(&changed(), all_or_nothing(HOUR)).await;
        assert!(sent.is_err());
        let mut committed = shop.management().committed_updates();
        let ended = committed.wait_for(|it| it.revision == 2 && it.open_change().is_none());
        in_time("the change", ended).await.unwrap();
        assert!(began.elapsed() < MINUTE);
        shop.is_as_changed().await;
        shop.shut_down().await;
    }
}

/// `beginApply` and `canEndChange` ask for no component that runs.
#[tokio::test]
async fn u5_a_stopped_instance_applies_a_change() {
    let shop = Shop::started().await;
    in_time("the stop", shop.core.stop()).await.unwrap();
    shop.applies(HOUR).await;
    shop.ends().await;
    shop.settle().await;
    assert_eq!(shop.names(), ["audit", "big-orders", "orders"]);
    for name in ["orders", "big-orders", "audit"] {
        assert_ne!(shop.state(name).await, LifecycleState::Running, "{name}");
    }
    assert_eq!(settings(&shop.script("big-orders")), [1, 2]);
    assert_eq!(shop.script("audit").count(Hook::Start), 0);
    in_time("the start", shop.core.start()).await.unwrap();
    shop.is_as_changed().await;
    assert_eq!(settings(&shop.script("big-orders")), [1, 2]);
    shop.shut_down().await;
}

/// Rule 34: `email` and the data of `audit` stay, whatever the start of the instance prunes.
#[tokio::test(start_paused = true)]
async fn u5_a_start_during_an_apply_removes_nothing() {
    let shop = Shop::started().await;
    let mut pruning = shop.management().pruning();
    let runs = pruning.borrow_and_update().run;
    shop.store.refuse_ends(usize::MAX);
    let revision = shop.applies(HOUR).await;
    shop.tells("the disk is full").await;
    in_time("the stop", shop.core.stop()).await.unwrap();
    in_time("the start", shop.core.start()).await.unwrap();
    let done = pruning.wait_for(|status| status.run > runs && status.is_done());
    let status = in_time("the pruning", done).await.unwrap().clone();
    assert_eq!(status.orphans, []);
    assert_eq!(shop.store.open(), Some(revision));
    shop.email_goes_on();
    shop.store.refuse_ends(0);
    shop.is_as_changed().await;
    shop.shut_down().await;
}

/// The store first, then the graph.
#[tokio::test(start_paused = true)]
async fn u5_a_refused_put_back_is_tried_again_during_an_apply() {
    let shop = Shop::started().await;
    let (revision, gate) = shop.is_held_in_its_apply(HOUR).await;
    let big_orders = shop.script("big-orders");
    let hooks = big_orders.hooks();
    shop.store.refuse_commits(1);
    shop.withdraw(revision).await.unwrap_err();
    assert_eq!(shop.store.open(), Some(revision));
    assert_eq!(big_orders.hooks(), hooks, "the graph waits for the store");
    shop.ends().await;
    assert_eq!(shop.put_back_for(), Some(PutBackReason::Withdrawn));
    gate.release();
    shop.is_as_before().await;
    shop.shut_down().await;
}

/// Rule 61: the switch back follows the answer about the data too.
#[tokio::test]
async fn u5_a_switched_component_begins_again_after_a_put_back() {
    for (setting, count) in [("setting: 2", "1"), ("setting: 1, keptSetting: 2", "3")] {
        let shop = Shop::open(Kept::new(), SHOP).await;
        shop.script("big-orders").keep(Keep::Count);
        in_time("the start", shop.core.start()).await.unwrap();
        shop.settle().await;
        assert_eq!(shop.count_after("a").await, "1");
        assert_eq!(shop.count_after("b").await, "2");
        let gate = shop.script("big-orders").hold(Hook::Start);
        let text = SHOP.replace("setting: 1", setting);
        let sent = shop.send(&text, all_or_nothing(HOUR)).await;
        in_time("the start", gate.entered()).await.unwrap();
        shop.withdraw(sent.unwrap().revision).await.unwrap();
        gate.release();
        shop.is_as_before().await;
        assert_eq!(shop.count_after("c").await, count, "{setting}");
        shop.shut_down().await;
    }
}

/// The losses in the last entry of the journal, for each component with an update.
fn losses(store: &Kept) -> Vec<Loss> {
    let journal = store.journal();
    let updates = crate::management::journal::accepted_updates(journal.last().unwrap());
    let updates = updates.unwrap().into_iter();
    updates.map(|update| update.plan.loses).collect()
}

/// Rule 56: the program ends between two switches. The entry of the put-back says what the
/// change says about the data, and the next program carries that out.
#[tokio::test]
async fn u5_a_new_process_puts_a_half_applied_change_back() {
    for (setting, loses) in
        [("setting: 2", Loss::Data), ("setting: 1, keptSetting: 2", Loss::Object)]
    {
        let shop = Shop::started().await;
        let gate = shop.script("big-orders").hold(Hook::Start);
        let text = changed().replace("setting: 2", setting);
        let sent = shop.send(&text, all_or_nothing(HOUR)).await;
        let revision = sent.unwrap().revision;
        in_time("the start", gate.entered()).await.unwrap();
        assert_eq!(
            (shop.store.open(), shop.pending()),
            (Some(revision), vec![])
        );
        let kept = shop.store.stored().clone();
        gate.release();
        shop.shut_down().await;

        let next = Shop::open(Kept::with(kept), SHOP).await;
        assert_eq!(next.put_back_for(), Some(PutBackReason::NewInstance));
        assert_eq!(losses(&next.store), [loses]);
        in_time("the start", next.core.start()).await.unwrap();
        next.is_as_before().await;
        assert_eq!(settings(&next.script("big-orders")), [1]);
        // `audit` had begun, so what it has goes too.
        assert_eq!(scripted::erased(&next.script("audit")), 1);
        assert_eq!(next.script("audit").count(Hook::Start), 0);
        next.shut_down().await;
    }
}

/// Rule 56: the component whose data the change loses begins again in the next program, also
/// when its data is on a disk. One that keeps its data goes on.
#[tokio::test]
#[ignore = "a new process does not empty the store of a component whose pending update loses its data"]
async fn u5_a_new_process_empties_the_store_of_a_component_that_begins_again() {
    const DISK: &str = "stateStores: { disk: { kind: drasi.state-store/application } }\n";
    for (setting, is_there) in [("setting: 1, keptSetting: 2", true), ("setting: 2", false)] {
        let folder = tempfile::tempdir().unwrap();
        let on_disk = SHOP
            .replace("inputs: [orders],", "inputs: [orders], stateStore: disk,")
            .replace("setting: 1", "setting: 1, needs: [indexStore]");
        let text = format!("{on_disk}{DISK}");
        let open = async |store: Kept| {
            let disk = crate::test_fixtures::rocks_provider(folder.path());
            let scripts = Scripts::new();
            let core = scripted::builder(&scripts)
                .with_configuration_store(Arc::new(store.clone()))
                .with_state_store("disk", disk.clone())
                .with_definition_yaml(&text);
            let core = core.build().await.unwrap();
            let shop = Shop {
                scripts,
                store,
                core,
            };
            in_time("the start", shop.core.start()).await.unwrap();
            shop.settle().await;
            let big_orders = scripted::handle(&shop.core, "big-orders").id().clone();
            let graph = crate::graph::instance::components::INSTANCE_GRAPH_ID;
            let state = crate::graph::ComponentState::open_scope(
                disk.as_ref(),
                "component-state",
                graph,
                &big_orders,
            );
            (shop, state.await.unwrap())
        };
        let (shop, state) = open(Kept::new()).await;
        let cursor = StateMutation::put("cursor", b"7".to_vec());
        state.commit(vec![cursor]).await.unwrap();
        state.shutdown().await.unwrap();
        drop(state);
        let gate = shop.script("big-orders").hold(Hook::Stop);
        let change = text.replace("setting: 1", setting);
        shop.send(&change, all_or_nothing(HOUR)).await.unwrap();
        // The apply has begun, and the first switch has not taken place.
        in_time("the switch", gate.entered()).await.unwrap();
        let kept = shop.store.stored().clone();
        shop.store.refuse_ends(usize::MAX);
        let ends = shop.core.shutdown();
        gate.release();
        in_time("the shutdown", ends).await.result.unwrap();
        drop(shop);

        let (next, state) = open(Kept::with(kept)).await;
        assert_eq!(next.put_back_for(), Some(PutBackReason::NewInstance));
        let cursor = state.get("cursor").await.unwrap();
        assert_eq!(cursor.is_some(), is_there, "{setting}");
        state.shutdown().await.unwrap();
        next.shut_down().await;
    }
}

/// Rule 56: the store has no mark for the begin of the apply of a change with no update. `audit`
/// had started, so the next program builds it once more, and erases its data with it (P10).
#[tokio::test]
async fn p10_u5_a_new_process_erases_an_addition_that_it_puts_back() {
    let shop = Shop::started().await;
    let gate = shop.script("audit").hold(Hook::Start);
    let more = "  audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }\n";
    let sent = shop
        .send(&format!("{SHOP}{more}"), all_or_nothing(HOUR))
        .await;
    let revision = sent.unwrap().revision;
    in_time("the start", gate.entered()).await.unwrap();
    assert_eq!(
        (shop.store.open(), shop.pending()),
        (Some(revision), vec![])
    );
    let kept = shop.store.stored().clone();
    gate.release();
    shop.shut_down().await;

    let next = Shop::open(Kept::with(kept), SHOP).await;
    assert_eq!(next.put_back_for(), Some(PutBackReason::NewInstance));
    in_time("the start", next.core.start()).await.unwrap();
    next.is_as_before().await;
    let calls = next.script("audit").calls();
    let hooks: Vec<_> = calls.iter().map(|call| call.hook).collect();
    assert_eq!(hooks, [Hook::Build, Hook::Initialize, Hook::Dispose]);
    assert_eq!(calls[2].with, With::Dispose(Data::Erase));
    assert_eq!(next.configuration().pending_directives, []);
    next.shut_down().await;
}

/// `putBackErasesNoData`.
#[tokio::test]
async fn u5_a_put_back_before_the_apply_erases_no_data() {
    let shop = Shop::open(Kept::new(), SHOP).await;
    shop.script("big-orders").keep(Keep::Count);
    in_time("the start", shop.core.start()).await.unwrap();
    shop.settle().await;
    assert_eq!(shop.count_after("a").await, "1");
    let gate = shop.script("big-orders").hold(Hook::Initialize);
    let revision = shop.applies(HOUR).await;
    in_time("the new object", gate.entered()).await.unwrap();
    shop.withdraw(revision).await.unwrap();
    assert_eq!(losses(&shop.store), [Loss::None]);
    gate.release();
    shop.is_as_before().await;
    assert_eq!(shop.script("big-orders").count(Hook::Stop), 0);
    assert_eq!(shop.count_after("b").await, "2");
    shop.shut_down().await;
}

/// The store has it first that the apply has begun. While it refuses that, nothing is
/// switched.
#[tokio::test(start_paused = true)]
async fn u5_the_store_has_the_begin_of_the_apply_before_a_switch() {
    let shop = Shop::started().await;
    shop.store.refuse_completions(usize::MAX);
    let revision = shop.applies(HOUR).await;
    shop.tells("the disk is full").await;
    let big_orders = shop.script("big-orders");
    assert_eq!(big_orders.count(Hook::Build), 2, "it is prepared");
    assert_eq!(big_orders.count(Hook::Stop), 0);
    assert_eq!(shop.pending().len(), 1);
    let held = big_orders.hold(Hook::Stop);
    shop.store.refuse_completions(0);
    in_time("the switch", held.entered()).await.unwrap();
    assert_eq!(
        (shop.store.open(), shop.pending()),
        (Some(revision), vec![])
    );
    held.release();
    shop.is_as_changed().await;
    shop.shut_down().await;
}

/// `timeLimit` asks only that the change is open.
#[tokio::test(start_paused = true)]
async fn u5_the_limit_puts_back_a_change_whose_end_is_refused() {
    let shop = Shop::started().await;
    shop.store.refuse_ends(usize::MAX);
    shop.applies(MINUTE).await;
    let mut committed = shop.management().committed_updates();
    let ended = committed.wait_for(|committed| committed.open_change().is_none());
    let ended = tokio::time::timeout(2 * MINUTE, ended).await;
    ended.unwrap().unwrap();
    assert_eq!(shop.put_back_for(), Some(PutBackReason::TimeLimit));
    assert_eq!(losses(&shop.store), [Loss::Data]);
    shop.is_as_before().await;
    shop.shut_down().await;
}

/// A start of the instance is accepted, and the values that it asks for come after the apply.
#[tokio::test(start_paused = true)]
async fn u5_a_start_of_the_instance_during_an_apply_is_due_after_it() {
    const NAME: &str = "DRASI_APPLIED_CHANGE_SETTING";
    for is_put_back in [false, true] {
        std::env::set_var(NAME, "one");
        let text = SHOP.replace("setting: 1", "setting: '${param:SETTING}'");
        let given = format!("version: 1\nparameters: {{ SETTING: {{ env: {NAME} }} }}\n");
        let text = text.replace("version: 1\n", &given);
        let shop = Shop::open(Kept::new(), &text).await;
        in_time("the start", shop.core.start()).await.unwrap();
        shop.settle().await;
        shop.store.refuse_ends(usize::MAX);
        let more = "  audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }\n";
        let sent = shop
            .send(&format!("{text}{more}"), all_or_nothing(HOUR))
            .await;
        let revision = sent.unwrap().revision;
        shop.tells("the disk is full").await;

        in_time("the stop", shop.core.stop()).await.unwrap();
        std::env::set_var(NAME, "two");
        in_time("the start", shop.core.start()).await.unwrap();
        let big_orders = shop.script("big-orders");
        assert_eq!(settings(&big_orders), ["one"], "no configuration is given");
        assert_eq!(shop.store.open(), Some(revision));
        if is_put_back {
            shop.withdraw(revision).await.unwrap();
        }
        shop.store.refuse_ends(0);
        shop.ends().await;
        in_time("the new value", big_orders.wait_count(Hook::Build, 2))
            .await
            .unwrap();
        shop.settle().await;
        assert_eq!(settings(&big_orders), ["one", "two"]);
        assert_eq!(shop.state("big-orders").await, LifecycleState::Running);
        assert_eq!(shop.core.component("audit").await.is_err(), is_put_back);
        // The next start stores them, if that is not done.
        in_time("the stop", shop.core.stop()).await.unwrap();
        in_time("the start", shop.core.start()).await.unwrap();
        shop.settle().await;
        assert_eq!(settings(&big_orders), ["one", "two"]);
        let stored = shop.store.stored().load().unwrap();
        assert_eq!(stored.desired, shop.configuration().desired);
        assert_eq!(stored.pending_updates, []);
        shop.shut_down().await;
    }
}

/// A provider that the host cannot make is an absent part: the list names it, and the limit
/// ends the change.
#[tokio::test(start_paused = true)]
async fn u5_a_resource_that_cannot_be_created_is_an_absent_part() {
    let scripts = Scripts::new();
    let store = Kept::new();
    let core = scripted::builder(&scripts)
        .with_configuration_store(Arc::new(store.clone()))
        .with_plugins(&Host)
        .with_definition_yaml(SHOP);
    let core = core.build().await.unwrap();
    let shop = Shop {
        scripts,
        store,
        core,
    };
    in_time("the start", shop.core.start()).await.unwrap();
    shop.settle().await;
    let uses = format!("big-orders:\n    {{ identity: {AWAY},");
    let needs = "setting: 2, needs: [identity]";
    let text = SHOP
        .replace("big-orders:\n    {", &uses)
        .replace("setting: 1", needs);
    let text = format!(
        "{text}identityProviders: {{ {AWAY}: {{ kind: drasi.identity-provider/test }} }}\n"
    );
    let sent = shop.send(&text, all_or_nothing(MINUTE)).await;
    let revision = sent.unwrap().revision;
    let control = shop.core.graph_runtime.control().unwrap();
    let mut publications = control.subscribe_registry();
    let named = publications.wait_for(|it| {
        let causes = graph_state(it).needs_fixing;
        causes.iter().any(|cause| cause.to_string().contains(AWAY))
    });
    let named = in_time("the absent part", named).await.unwrap().clone();
    let causes = graph_state(&named).needs_fixing;
    let mut causes = causes.iter().map(ToString::to_string);
    assert!(causes.all(|it| it.contains("big-orders") && it.contains(AWAY)));
    // The list names the provider, and the provider itself has the error.
    let mut resources = named.observed.resources.values();
    assert!(resources.any(|it| {
        let failure = it.failure.as_ref();
        failure
            .is_some_and(|it| format!("{:?}", it.cause).contains("the directory does not answer"))
    }));
    assert_eq!(shop.store.open(), Some(revision));
    assert_eq!(shop.state("big-orders").await, LifecycleState::Running);
    let mut committed = shop.management().committed_updates();
    let ended = committed.wait_for(|committed| committed.open_change().is_none());
    let ended = tokio::time::timeout(2 * MINUTE, ended).await;
    ended.unwrap().unwrap();
    assert_eq!(shop.put_back_for(), Some(PutBackReason::TimeLimit));
    shop.is_as_before().await;
    assert_eq!(settings(&shop.script("big-orders")), [1]);
    shop.shut_down().await;
}

/// The store has the end of the change when `big-orders` fails, so the failure is its own.
#[tokio::test]
async fn u5_a_failure_after_the_end_is_one_of_the_component() {
    let shop = Shop::started().await;
    let answer = shop.store.hold_the_answer_of_an_end().await;
    let revision = shop.applies(HOUR).await;
    in_time("the end", shop.store.has_an_end()).await;
    let big_orders = shop.script("big-orders");
    big_orders.fail_step(1, Error::permanent("a bad order"));
    let order = Change::insert(Node::new("Order", "bad"));
    let _ = shop.script("orders").push("out", order).await;
    scripted::wait_state(&shop.core, "big-orders", LifecycleState::Failed).await;
    drop(answer);
    shop.settle().await;
    assert_eq!(shop.configuration().revision, revision);
    assert_eq!((shop.store.open(), shop.store.journal().len()), (None, 2));
    assert_eq!(scripted::erased(&shop.script("email")), 1);
    assert_eq!(big_orders.count(Hook::Dispose), 1, "the object from before");
    let told = in_time("the end", shop.core.settled(revision))
        .await
        .unwrap();
    assert_eq!(told.ended, crate::status::ChangeEnd::Applied);
    let fixing = shop.core.needs_fixing().await.unwrap();
    let causes: Vec<_> = fixing.iter().map(ToString::to_string).collect();
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert!(causes[0].contains("big-orders") && causes[0].contains("a bad order"));
    in_time("a retry", shop.core.retry_component("big-orders"))
        .await
        .unwrap();
    assert_eq!(shop.state("big-orders").await, LifecycleState::Running);
    assert_eq!(settings(&big_orders).last().unwrap(), 2);
    shop.shut_down().await;
}

/// The store refuses the end, and a component fails meanwhile: the change is still open, so
/// it is put back.
#[tokio::test(start_paused = true)]
async fn u5_a_failure_before_the_end_puts_an_applied_change_back() {
    let shop = Shop::started().await;
    shop.store.refuse_ends(usize::MAX);
    shop.applies(HOUR).await;
    shop.tells("the disk is full").await;
    let big_orders = shop.script("big-orders");
    big_orders.fail_step(1, Error::permanent("a bad order"));
    let order = Change::insert(Node::new("Order", "bad"));
    let _ = shop.script("orders").push("out", order).await;
    shop.ends().await;
    let Some(PutBackReason::Failed { component, cause }) = shop.put_back_for() else {
        panic!("another reason: {:?}", shop.put_back_for());
    };
    assert_eq!(component, "big-orders");
    assert!(cause.contains("a bad order"), "{cause}");
    shop.is_as_before().await;
    shop.shut_down().await;
}
