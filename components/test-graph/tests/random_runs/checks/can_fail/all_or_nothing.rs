// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The checks of `checks/all_or_nothing.rs` and `run/all_or_nothing.rs`. In each test
//! `big-orders` holds a step, so the change that is all or nothing is open for as long as the test
//! needs it.

use std::future::IntoFuture as _;

use drasi_contracts::configuration_change::PutBackReason;
use drasi_lib::{definition::DefinitionError, management::Request, DrasiError};

use super::*;
use crate::{run::OpenChange, script::How};

const ITS_END: &str = "unit 33, 52, 55";

pub(super) fn whole(line: Line) -> Line {
    let how = How {
        all_or_nothing: Some(5_000),
        ..How::default()
    };
    Line::With(how, Box::new(line))
}

fn is_open_with(edit: Edit) -> Vec<Line> {
    let change = whole(change(BIG_ORDERS, edit));
    vec![Line::Hold(BIG_ORDERS), push(0..1), change]
}

async fn with_an_open_change(edit: Edit) -> (Run<'static>, u64) {
    let run = after(&is_open_with(edit)).await;
    let revision = run.open.as_ref().expect("an open change").revision;
    (run, revision)
}

#[tokio::test]
async fn u53_another_answer_while_a_change_is_open_is_found() {
    let (mut run, revision) = with_an_open_change(Edit::Kept).await;
    let named = |open| Err(DrasiError::ChangeInProgress { open });
    let right = named(revision);
    holds(run.answered_while_open(&right, revision, revision).await);
    let another = named(revision + 1);
    let answer = run.answered_while_open(&another, revision, revision);
    finds("unit 53", answer.await);
    // Nothing has put it back, so nothing moves the revision.
    let answer = run.answered_while_open(&right, revision, revision + 1);
    finds("U2", answer.await);
}

#[tokio::test]
async fn u52_a_change_that_is_open_at_a_rest_is_found() {
    let (mut run, _) = with_an_open_change(Edit::Kept).await;
    finds("unit 52, P12", run.each_change_has_ended().await);
}

#[tokio::test]
async fn u52_a_withdrawal_of_what_is_not_open_is_found() {
    let (mut run, _) = with_an_open_change(Edit::Kept).await;
    run.open = None;
    finds("unit 52", run.line(&Line::Withdraw).await);
}

/// The reasons that a put-back can have, each without what must have happened for it.
#[tokio::test]
async fn u55_a_put_back_without_its_cause_is_found() {
    let (mut run, revision) = with_an_open_change(Edit::Kept).await;
    let open: OpenChange = run.open.take().expect("an open change");
    let failed = |component: &str, cause: &str| PutBackReason::Failed {
        component: component.into(),
        cause: cause.into(),
    };
    let back = revision + 1;
    for reason in [
        PutBackReason::Withdrawn,
        PutBackReason::TimeLimit,
        PutBackReason::NewInstance,
        failed("big-orders", "the script says so"),
        failed("orders", "too slow"),
    ] {
        let found = run.the_put_back_has_its_cause(&open, back, &reason);
        finds(ITS_END, found);
    }
    let lost = failed("big-orders", "too slow");
    holds(run.the_put_back_has_its_cause(&open, back, &lost));
    let found = run.the_put_back_has_its_cause(&open, back + 1, &lost);
    finds(ITS_END, found);
}

#[tokio::test]
async fn u33_a_change_that_is_applied_without_an_object_is_found() {
    let fails = Line::Fail(BIG_ORDERS, Hook::Build, Fails::CanPass);
    let lines = [Line::Rest, fails, whole(change(BIG_ORDERS, Edit::Kept))];
    let mut run = after(&lines).await;
    while run.open.is_some() {
        tokio::task::yield_now().await;
        holds(run.looks_at_the_open_change().await);
    }
    let open = run.since.put_back.pop().expect("a put-back");
    finds("unit 20, 33", run.nothing_that_it_built_has_failed(&open));
}

#[tokio::test]
async fn u20_a_change_that_ends_before_an_object_has_its_setting_is_found() {
    let lens = calls(|calls| {
        let took = calls.iter_mut();
        let took = took.filter(|it| it.hook == Hook::SettingsChanged);
        took.for_each(|it| it.succeeded = false);
    });
    a_rest_finds(&is_open_with(Edit::Live), lens, "unit 20").await;
}

#[tokio::test]
async fn u22_another_configuration_or_end_after_a_put_back_is_found() {
    let (mut run, _) = with_an_open_change(Edit::Kept).await;
    let now = holds(run.export().await);
    run.open.as_mut().expect("an open change").before = now;
    finds("unit 20, 22", run.line(&Line::Withdraw).await);

    let (mut run, _) = with_an_open_change(Edit::Kept).await;
    holds(run.line(&Line::Withdraw).await);
    let ended = run.since.ended.last_mut();
    ended.expect("its end").1 = None;
    finds("unit 22, 52", run.line(&Line::Rest).await);
}

/// The object that the change built takes the place of the one from before.
#[tokio::test]
async fn u54_another_object_after_a_put_back_is_found() {
    let lens = calls(|calls| {
        let built = calls.iter().find(|it| it.component == "big-orders");
        let had = built.expect("big-orders").clone();
        let (mut another, mut goes) = (had.clone(), had);
        another.object = 99;
        goes.hook = Hook::Dispose;
        goes.with = With::Dispose(Data::Keep);
        calls.extend([another, goes]);
    });
    let mut lines = is_open_with(Edit::Kept);
    lines.push(Line::Withdraw);
    a_rest_finds(&lines, lens, "unit 20, 54").await;
}

#[tokio::test]
async fn t1_a_refusal_at_another_place_is_found() {
    let mut run = after(&[]).await;
    let at = |place: &str| DefinitionError::single(place, "no");
    holds(run.names_another(&at("sources.orders.kind")));
    holds(run.names_another(&at("sources.orders.id")));
    finds("T1", run.names_another(&at("reactions.email.inputs")));
    assert!(!Run::has_gone_since(&at("remove[0]")));
}

/// Two removals are sent before the first one is accepted. So the second one is refused only at its
/// turn. An open change that is put back does the same to a removal.
#[tokio::test]
async fn t1_a_removal_of_what_has_gone_meanwhile_is_no_finding() {
    let run = after(&[]).await;
    let core = run.test.core();
    let removes = || core.apply(Request::removal("email")).into_future();
    let (first, second) = tokio::join!(removes(), removes());
    first.expect("it is there");
    let is_right = match &second {
        Err(DrasiError::NotFound { .. }) => true,
        Err(DrasiError::Refused(why)) => Run::has_gone_since(why),
        _ => false,
    };
    assert!(is_right, "{second:?}");
}
