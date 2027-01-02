// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The end of the keeping of the configuration (rules 47 to 49), with a store that fails, and
//! with a preview of an object. `tests/management/keeping_ends.rs` has what a host sees.

use super::put_back::{retried, with_an_unfinished_update};
use super::*;
use crate::status::Persistence;

/// The two modes, without and with the word.
fn mode(is_whole: bool, ending_persistence: bool) -> RequestMode {
    RequestMode {
        all_or_nothing: is_whole.then_some(HOUR),
        ending_persistence,
        ..RequestMode::default()
    }
}

/// Hands over `invoice`, which ends the keeping, and gives the revision.
async fn takes_invoice(shop: &Shop) -> Result<u64> {
    let (request, _) = one_object("invoice");
    let management = shop.management();
    let sent = management.apply_definition(request, None, None, mode(false, true));
    Ok(in_time("the request", sent).await?.0.revision)
}

async fn persistence(shop: &Shop) -> Persistence {
    shop.core.status().await.unwrap().persistence
}

/// Rule 47: no request of the public API previews an object, and the driver answers one.
#[tokio::test]
async fn u7_a_preview_ends_no_keeping() {
    let shop = Shop::started().await;
    let preview = |request, mode| {
        let previewed = shop
            .management()
            .preview_definition(request, None, None, mode);
        in_time("the preview", previewed)
    };
    for is_whole in [false, true] {
        let (invoice, dropped) = one_object("invoice");
        let refused = preview(invoice, mode(is_whole, false)).await.err().unwrap();
        assert!(matches!(
            refused.downcast_ref(),
            Some(ManagementError::WouldEndPersistence(component)) if component == "invoice"
        ));
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
        let (invoice, dropped) = one_object("invoice");
        let previewed = preview(invoice, mode(is_whole, true)).await.unwrap();
        assert!(previewed.ends_persistence);
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
        // The word alone ends nothing.
        let others = preview(request(SHOP), mode(is_whole, true)).await.unwrap();
        assert!(!others.ends_persistence);
    }
    assert_eq!(persistence(&shop).await, Persistence::Kept);

    takes_invoice(&shop).await.unwrap();
    shop.settle().await;
    let (audit, _) = one_object("audit");
    let after = preview(audit, mode(false, false)).await.unwrap();
    assert!(!after.ends_persistence);
    shop.shut_down().await;
}

/// The store has an earlier request whose answer was lost: that is settled first, and the
/// store has its revision as the last one.
#[tokio::test]
async fn u7_a_lost_answer_is_settled_before_the_keeping_ends() {
    let shop = Shop::started().await;
    shop.store.lose_an_answer(2);
    let second = SHOP.replace("setting: 1", "setting: 2");
    let sent = shop.send(&second, RequestMode::default()).await;
    sent.unwrap_err();
    // The store cannot be read yet, so nothing is known of it and nothing ends.
    let send = || {
        let (request, _) = one_object("invoice");
        let id = Some("invoice".to_owned());
        let management = shop.management();
        in_time(
            "the request",
            management.apply_definition(request, None, id, mode(false, true)),
        )
    };
    let refused = send().await.unwrap_err();
    let why = format!("{refused:#}");
    assert!(why.contains("the disk is away"), "{why}");
    send().await.unwrap();
    shop.settle().await;
    let last_on_disk = 2;
    assert_eq!(shop.configuration().revision, 3);
    assert_eq!(
        persistence(&shop).await,
        Persistence::Ended { last_on_disk }
    );
    let stored = shop.store.stored().load().unwrap();
    assert_eq!(stored.revision, last_on_disk);
    assert_eq!(shop.store.journal().len(), 2);
    shop.shut_down().await;
}

/// The one write after the point: an update from before it is complete, so the next instance
/// does not do it again. A store that does not take it holds nothing back.
#[tokio::test]
async fn u7_an_update_from_before_the_point_is_completed_in_the_store() {
    for is_refused in [false, true] {
        let (shop, update) = with_an_unfinished_update().await;
        takes_invoice(&shop).await.unwrap();
        shop.settle().await;
        assert_eq!(
            shop.configuration().pending_updates,
            std::slice::from_ref(&update)
        );
        let before = shop.store.journal();
        if is_refused {
            shop.store.refuse_completions(usize::MAX);
        }
        retried(&shop).await;
        shop.settle().await;
        assert_eq!(shop.configuration().pending_updates, []);
        let status = shop.management().status().await.unwrap();
        assert!(status.error.is_none(), "{status:?}");
        let stored = shop.store.stored().load().unwrap();
        assert_eq!(stored.pending_updates.is_empty(), !is_refused);
        assert_eq!(shop.store.journal(), before);
        shop.shut_down().await;
    }
}

/// A later change replaces an update from before the point. The store has the earlier
/// settings, so the next instance has that update still to do.
#[tokio::test]
async fn u7_an_update_that_a_later_change_replaced_stays_in_the_store() {
    let (shop, update) = with_an_unfinished_update().await;
    takes_invoice(&shop).await.unwrap();
    let fourth = SHOP.replace("setting: 1", "setting: 4");
    let sent = shop.send(&fourth, RequestMode::default()).await;
    sent.unwrap();
    shop.settle().await;
    assert_eq!(settings(&shop.script("big-orders")), [1, 3, 4]);
    assert_eq!(shop.configuration().pending_updates, []);
    let stored = shop.store.stored().load().unwrap();
    assert_eq!(stored.pending_updates, [update]);
    shop.shut_down().await;
}

/// Rule 11: whether a request from before the point was accepted, only the store can say. A
/// request that DrasiLib gives its ID to is a new one, so nothing asks the store for it.
#[tokio::test]
async fn u7_a_receipt_that_the_store_cannot_look_up_is_an_error() {
    let shop = Shop::started().await;
    let first = shop.store.journal()[0].request_id.clone();
    takes_invoice(&shop).await.unwrap();
    shop.settle().await;
    let last = shop.configuration().revision;
    shop.store.refuse_receipts(usize::MAX);
    let read = shop.core.receipt(&first).await;
    assert!(format!("{:#}", anyhow::Error::from(read.unwrap_err())).contains("the disk is away"));
    let second = SHOP.replace("setting: 1", "setting: 2");
    let management = shop.management();
    let named = Some("named".to_owned());
    let sent = management.apply_definition(request(&second), None, named, mode(false, false));
    let refused = in_time("the request", sent).await.unwrap_err();
    assert!(format!("{refused:#}").contains("the disk is away"));
    assert_eq!(shop.configuration().revision, last);

    let sent = shop.send(&second, RequestMode::default()).await.unwrap();
    assert_eq!(sent.revision, last + 1);
    // A put-back of a later change is a later request too.
    let revision = shop.opens(HOUR).await;
    assert_eq!(shop.withdraw(revision).await.unwrap(), last + 3);
    let later = shop.core.receipt(&sent.request_id).await.unwrap();
    assert_eq!(later, Some(sent));
    shop.shut_down().await;
}
