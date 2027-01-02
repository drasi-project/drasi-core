// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! How an open change is put back: rules 22, 33, 52 and 56, and `putBackErasesNoData` of
//! `lib/spec/drasilib_unit.qnt`.

use drasi_core::graph::{StateStore, StoreInventory};

use super::*;
use crate::management::pruning::PruningPhase;

/// Rules 22 and 52: a withdrawal is answered with the revision that put the change back.
#[tokio::test]
async fn u5_a_withdrawal_puts_the_change_back() {
    let shop = Shop::started().await;
    let before = shop.configuration();
    let none = shop.withdraw(1).await.unwrap_err();
    assert!(is_not_open(&none, 1), "{none:#}");
    let revision = shop.opens(HOUR).await;
    let another = shop.withdraw(1).await.unwrap_err();
    assert!(is_not_open(&another, 1), "{another:#}");

    assert_eq!(shop.withdraw(revision).await.unwrap(), 3);
    let journal = shop.store.journal();
    let entry = journal.last().unwrap();
    assert_eq!((entry.revision, entry.reverses), (3, Some(revision)));
    assert_eq!(entry.reason, Some(PutBackReason::Withdrawn));
    assert_eq!(entry.mode, ChangeMode::BestEffort);
    let after = shop.configuration();
    assert_eq!(after.desired, before.desired);
    assert_eq!(
        (after.pending_updates, after.pending_directives),
        (vec![], vec![])
    );
    let again = shop.withdraw(revision).await.unwrap_err();
    assert!(is_not_open(&again, revision), "{again:#}");
    shop.settle().await;
    let status = shop.management().status().await.unwrap();
    assert_eq!((status.revision, status.open_change), (3, None));
    assert!(status.applied && status.error.is_none(), "{status:?}");

    // The graph takes the next definition.
    shop.send(&changed(), RequestMode::default()).await.unwrap();
    shop.settle().await;
    assert_eq!(settings(&shop.script("big-orders")), [1, 2]);
    assert_eq!(scripted::erased(&shop.script("email")), 1);
    shop.shut_down().await;
}

/// Rules 33 and 52 (`anOpenChangeDoesNotWaitWithoutEnd`): the limit counts from the
/// acceptance, whether the instance runs or not.
#[tokio::test(start_paused = true)]
async fn u5_a_change_that_waits_ends_at_its_limit() {
    let shop = Shop::started().await;
    let limit = Duration::from_secs(60);
    for (index, runs) in [true, false].into_iter().enumerate() {
        if !runs {
            in_time("the stop", shop.core.stop()).await.unwrap();
        }
        let began = tokio::time::Instant::now();
        let revision = shop.opens(limit).await;
        tokio::time::sleep(limit - Duration::from_secs(1)).await;
        assert_eq!(shop.store.open(), Some(revision));
        let mut committed = shop.management().committed_updates();
        let ended = committed.wait_for(|committed| committed.open_change().is_none());
        tokio::time::timeout(limit, ended).await.unwrap().unwrap();
        assert_eq!(began.elapsed().as_secs(), limit.as_secs());
        let journal = shop.store.journal();
        assert_eq!(journal.len(), 3 + 2 * index);
        let entry = journal.last().unwrap();
        assert_eq!(entry.reverses, Some(revision));
        assert_eq!(entry.reason, Some(PutBackReason::TimeLimit));
        assert_eq!(shop.names(), ["big-orders", "email", "orders"]);
    }
    shop.shut_down().await;
}

/// A limit that is too long for the clock is no fault.
#[tokio::test]
async fn u5_the_longest_limit_can_be_given() {
    let shop = Shop::started().await;
    let revision = shop.opens(Duration::MAX).await;
    shop.withdraw(revision).await.unwrap();
    shop.shut_down().await;
}

/// `putBackErasesNoData`: the change removes `email`, and `disk` too in the second case, and
/// the instance is started while the change is open. In the third case it is started once more
/// while the store does not take the put-back.
#[tokio::test]
async fn u5_a_put_back_keeps_the_data_of_what_was_to_be_removed() {
    const DISK: &str = "stateStores: { disk: { kind: drasi.state-store/application } }\n";
    for (removes_the_store, is_owed) in [(false, false), (true, false), (false, true)] {
        let folder = tempfile::tempdir().unwrap();
        let disk = crate::test_fixtures::rocks_provider(folder.path());
        let scripts = Scripts::new();
        let store = Kept::new();
        let core = scripted::builder(&scripts)
            .with_configuration_store(Arc::new(store.clone()))
            .with_state_store("disk", disk.clone())
            .with_definition_yaml(format!("{SHOP}{DISK}"));
        let core = core.build().await.unwrap();
        let shop = Shop {
            scripts,
            store,
            core,
        };
        let pruned = async |run| {
            let mut pruning = shop.management().pruning();
            let done = pruning.wait_for(|status| status.run == run && status.is_done());
            let status = in_time("the pruning", done).await.unwrap().clone();
            status
        };
        in_time("the start", shop.core.start()).await.unwrap();
        pruned(1).await;
        let email = scripted::handle(&shop.core, "email").id().clone();
        let instance = shop.scripts.instance().as_str();
        crate::test_fixtures::give_data(disk.as_ref(), instance, &email).await;

        let text = match removes_the_store {
            true => waiting(),
            false => format!("{}{DISK}", waiting()),
        };
        let sent = shop.send(&text, all_or_nothing(HOUR)).await;
        let revision = sent.unwrap().revision;
        in_time("the stop", shop.core.stop()).await.unwrap();
        in_time("the start", shop.core.start()).await.unwrap();
        let status = pruned(2).await;
        assert_eq!(status.phase, PruningPhase::Finished);
        assert_eq!(status.orphans, [], "{removes_the_store}");
        assert_eq!(status.stores.len(), 1, "`disk` is looked at");
        if is_owed {
            shop.store.refuse_commits(usize::MAX);
            shop.withdraw(revision).await.unwrap_err();
            in_time("the stop", shop.core.stop()).await.unwrap();
            in_time("the start", shop.core.start()).await.unwrap();
            assert_eq!(pruned(3).await.orphans, []);
            shop.store.refuse_commits(0);
            let mut committed = shop.management().committed_updates();
            let ended = committed.wait_for(|committed| committed.open_change().is_none());
            in_time("the put-back", ended).await.unwrap();
        } else {
            shop.withdraw(revision).await.unwrap();
        }
        shop.settle().await;
        let StoreInventory::Listed { owners, .. } = disk.inventory().await.unwrap() else {
            panic!("RocksDB lists its owners");
        };
        assert!(owners.iter().any(|entry| entry.owner == email));
        assert_eq!(scripted::erased(&shop.script("email")), 0);
        assert_eq!(shop.script("email").count(Hook::Build), 1);
        shop.shut_down().await;
    }
}

/// `putBackErasesNoData`: the change loses the data of `big-orders`, and its put-back does
/// not, also when the process ends between the two writes of the put-back.
#[tokio::test]
async fn u5_a_put_back_loses_no_data() {
    for is_cut in [false, true] {
        let shop = Shop::started().await;
        let revision = shop.opens(HOUR).await;
        let stored = shop.store.stored().load().unwrap();
        assert_eq!(stored.pending_updates[0].plan.loses, Loss::Data);
        if is_cut {
            // The graph tries again by itself, and the process ends before that succeeds.
            shop.store.refuse_completions(usize::MAX);
            shop.withdraw(revision).await.unwrap_err();
        } else {
            shop.withdraw(revision).await.unwrap();
        }
        let journal = shop.store.journal();
        let entry = journal.last().unwrap();
        assert_eq!(entry.reverses, Some(revision));
        let updates = crate::management::journal::accepted_updates(entry).unwrap();
        let losses: Vec<_> = updates.iter().map(|update| update.plan.loses).collect();
        assert_eq!(losses, [Loss::None]);
        let kept = shop.store.stored().clone();
        assert_eq!(
            kept.load().unwrap().pending_updates.len(),
            usize::from(is_cut)
        );
        shop.shut_down().await;

        // The next program finds what the store had at the cut.
        let next = Shop::open(Kept::with(kept), SHOP).await;
        in_time("the start", next.core.start()).await.unwrap();
        next.settle().await;
        let stored = next.store.stored().load().unwrap();
        assert_eq!((stored.revision, stored.pending_updates), (3, vec![]));
        // After the cut nobody knows whether an object of `audit` was there, and none can be
        // built that is told: a part of it is absent.
        assert_eq!(stored.pending_directives.len(), usize::from(is_cut));
        assert_eq!(next.names(), ["big-orders", "email", "orders"]);
        assert_eq!(settings(&next.script("big-orders")), [1]);
        assert!(next.script("audit").calls().is_empty());
        next.shut_down().await;
    }
}

/// `SHOP` with an update of `big-orders` (setting 3, which loses its data) that is not
/// complete, because its new object could not be built.
pub(super) async fn with_an_unfinished_update() -> (Shop, AcceptedComponentUpdate) {
    let shop = Shop::started().await;
    let no_room = Error::permanent("no room");
    shop.script("big-orders").fail_next(Hook::Build, no_room);
    let third = SHOP.replace("setting: 1", "setting: 3");
    let accepted = shop.send(&third, RequestMode::default()).await.unwrap();
    shop.settle().await;
    let updates = accepted.updates().unwrap();
    assert_eq!(updates[0].plan.loses, Loss::Data);
    assert_eq!(shop.configuration().pending_updates, updates);
    (shop, updates[0].clone())
}

/// A put-back leaves the work that there was before the change, in this process and in the
/// next one.
#[tokio::test]
async fn u5_an_unfinished_update_stays_pending_through_a_put_back() {
    for has_a_next_process in [false, true] {
        let (shop, update) = with_an_unfinished_update().await;
        let revision = shop.opens(HOUR).await;
        assert_eq!(
            shop.configuration().pending_updates,
            std::slice::from_ref(&update)
        );
        let stored = shop.store.stored().load().unwrap();
        assert_eq!(
            stored.pending_updates.len(),
            2,
            "{:?}",
            stored.pending_updates
        );
        if has_a_next_process {
            shop.shut_down().await;
            let kept = shop.store.stored().clone();
            let next = Shop::open(Kept::with(kept), SHOP).await;
            let journal = next.store.journal();
            assert_eq!(journal.last().unwrap().reverses, Some(revision));
            let receipt = next.store.stored().receipt(&journal[1].request_id);
            assert_eq!(receipt.unwrap().updates().unwrap(), [update]);
            in_time("the start", next.core.start()).await.unwrap();
            next.settle().await;
            assert_eq!(settings(&next.script("big-orders")), [3]);
            assert_eq!(next.store.stored().load().unwrap().pending_updates, []);
            next.shut_down().await;
            continue;
        }
        shop.withdraw(revision).await.unwrap();
        shop.settle().await;
        let stored = shop.store.stored().load().unwrap();
        assert_eq!(stored.pending_updates, std::slice::from_ref(&update));
        assert_eq!(shop.configuration().pending_updates, [update]);
        assert_eq!(settings(&shop.script("big-orders")), [1, 3]);
        retried(&shop).await;
        assert_eq!(settings(&shop.script("big-orders")), [1, 3, 3]);
        assert_eq!(shop.store.stored().load().unwrap().pending_updates, []);
        shop.shut_down().await;
    }
}

/// Has the graph build the new object of `big-orders` again.
pub(super) async fn retried(shop: &Shop) {
    let retry = shop.core.retry_component("big-orders");
    in_time("the retry", retry).await.unwrap();
    let mut committed = shop.management().committed_updates();
    let done = committed.wait_for(|committed| committed.pending_updates.is_empty());
    in_time("the update", done).await.unwrap();
}

/// The completion of the earlier update does not close the update of the open change.
#[tokio::test]
async fn u5_an_unfinished_update_can_finish_while_a_change_is_open() {
    let (shop, update) = with_an_unfinished_update().await;
    let revision = shop.opens(HOUR).await;
    retried(&shop).await;
    assert_eq!(settings(&shop.script("big-orders")), [1, 3, 3]);
    assert_eq!(shop.store.open(), Some(revision));
    let left = shop.store.stored().load().unwrap().pending_updates;
    assert_eq!(left.len(), 1);
    assert_ne!(left[0].operation_id, update.operation_id);
    shop.withdraw(revision).await.unwrap();
    shop.settle().await;
    assert_eq!(shop.store.stored().load().unwrap().pending_updates, []);
    assert_eq!(settings(&shop.script("big-orders")), [1, 3, 3]);
    shop.shut_down().await;
}

/// The driver loses sight of the store at the put-back, and finds then that the update of the
/// change is gone. That is no completion: the object of `big-orders` never had the settings,
/// and the graph goes on with the update from before the change.
#[tokio::test(start_paused = true)]
async fn u5_a_void_update_is_not_confirmed_as_carried_out() {
    let (shop, update) = with_an_unfinished_update().await;
    let revision = shop.opens(HOUR).await;
    shop.store.lose_an_answer(2);
    shop.withdraw(revision).await.unwrap_err();
    shop.ends().await;
    shop.settle().await;
    let status = shop.management().status().await.unwrap();
    assert!(status.error.is_none(), "{status:?}");
    assert_eq!(shop.configuration().pending_updates, [update]);
    retried(&shop).await;
    assert_eq!(settings(&shop.script("big-orders")), [1, 3, 3]);
    shop.shut_down().await;
}

/// A later best-effort request replaces an unfinished update, and the driver learns it only
/// when it can read the store again. The replaced update is not confirmed as carried out.
#[tokio::test]
async fn u5_a_replaced_update_is_not_confirmed_as_carried_out() {
    let (shop, _) = with_an_unfinished_update().await;
    shop.store.lose_an_answer(1);
    let fourth = SHOP.replace("setting: 1", "setting: 4");
    let sent = shop.send(&fourth, RequestMode::default()).await;
    sent.unwrap_err();
    let status = in_time("a reconcile", shop.management().reconcile()).await;
    let status = status.unwrap();
    assert!(status.error.is_none(), "{status:?}");
    let mut committed = shop.management().committed_updates();
    let done = committed.wait_for(|committed| committed.pending_updates.is_empty());
    in_time("the update", done).await.unwrap();
    assert_eq!(settings(&shop.script("big-orders")), [1, 3, 4]);
    shop.shut_down().await;
}

/// Rule 11: the attempts to write a put-back are one request.
#[tokio::test(start_paused = true)]
async fn u5_a_lost_answer_of_the_store_at_a_put_back() {
    let shop = Shop::started().await;
    let reversals = || {
        let journal = shop.store.journal();
        journal.iter().filter(|it| it.reverses.is_some()).count()
    };
    let revision = shop.opens(HOUR).await;
    shop.store.lose_an_answer(0);
    assert_eq!(shop.withdraw(revision).await.unwrap(), 3);
    assert_eq!((reversals(), shop.store.open()), (1, None));

    // The answer is lost and the store is away: the driver finds the put-back when it is back.
    let revision = shop.opens(HOUR).await;
    shop.store.lose_an_answer(2);
    shop.withdraw(revision).await.unwrap_err();
    shop.ends().await;
    assert_eq!((reversals(), shop.configuration().revision), (2, 5));

    // The store refuses the write once: the change stays open, and the first cause counts.
    let revision = shop.opens(HOUR).await;
    shop.store.refuse_commits(1);
    let refused = shop.withdraw(revision).await.unwrap_err();
    assert!(
        format!("{refused:#}").contains("the disk is full"),
        "{refused:#}"
    );
    assert_eq!(shop.store.open(), Some(revision));
    let other = shop.send(SHOP, RequestMode::default()).await;
    assert!(other.is_err() || shop.store.open().is_none());
    shop.ends().await;
    let journal = shop.store.journal();
    let entry = journal.last().unwrap();
    assert_eq!(entry.reason, Some(PutBackReason::Withdrawn));
    assert_eq!((reversals(), entry.revision), (3, 7));
    shop.settle().await;
    let status = shop.management().status().await.unwrap();
    assert!(status.error.is_none() && status.applied, "{status:?}");
    assert_eq!(settings(&shop.script("big-orders")), [1]);
    shop.shut_down().await;
}

/// The store refuses the put-back once and then takes it. The error is over from then on, also
/// before the reconcile that follows, which the lock of the instance holds back here.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn u5_an_error_of_the_store_ends_with_the_put_back() {
    let shop = Shop::started().await;
    let revision = shop.opens(HOUR).await;
    let held = shop
        .core
        .instance_graph
        .lifecycle
        .clone()
        .lock_owned()
        .await;
    shop.store.refuse_commits(1);
    shop.withdraw(revision).await.unwrap_err();
    shop.ends().await;
    let mut updates = shop.management().status_updates();
    let adopted = updates.wait_for(|status| status.open_change.is_none());
    in_time("the put-back", adopted).await.unwrap();
    let status = shop.management().status().await.unwrap();
    assert_eq!(status.error, None);
    assert!(status.reconciling && status.applied, "{status:?}");
    {
        let mut told = std::pin::pin!(shop.core.settled(revision));
        assert!(futures::poll!(told.as_mut()).is_pending());
        drop(held);
        let ended = in_time("the end of the change", told).await.unwrap().ended;
        let expected = crate::status::ChangeEnd::PutBack {
            revision: revision + 1,
            reason: PutBackReason::Withdrawn,
        };
        assert_eq!(ended, expected);
    }
    shop.shut_down().await;
}

/// While the put-back is owed, a definition is refused as while the change is open, a preview
/// is answered, and a withdrawal writes it at once.
#[tokio::test(start_paused = true)]
async fn u5_requests_while_a_put_back_is_owed() {
    let shop = Shop::started().await;
    let revision = shop.opens(HOUR).await;
    shop.store.refuse_commits(4);
    shop.withdraw(revision).await.unwrap_err();
    let refused = shop.send(SHOP, RequestMode::default()).await.unwrap_err();
    assert!(is_open(&refused, revision), "{refused:#}");
    let management = shop.management();
    let previewed =
        management.preview_definition(request(SHOP), None, None, RequestMode::default());
    in_time("the preview", previewed).await.unwrap();
    shop.store.refuse_commits(0);
    assert_eq!(shop.withdraw(revision).await.unwrap(), 3);
    shop.settle().await;
    shop.shut_down().await;
}
