// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The checks of `checks/stops.rs`: how a change stops what it stops.

use drasi_lib::management::ChangeStop;
use drasi_test_graph::prelude::StopMode;

use super::*;
use crate::script::How;

const ITS_WAY: &str = "unit 62, P5";
const A_DRAIN: &str = "P5, G5, UF6";

pub(super) fn at_once(line: Line) -> Line {
    let how = How {
        stop: Some(ChangeStop::StopAtOnce),
        ..How::default()
    };
    Line::With(how, Box::new(line))
}

/// Each `stop` of `orders` is told the other way.
fn orders_is_told_the_other_way(calls: &mut Vec<Call>) {
    for call in calls.iter_mut().filter(|call| call.component == "orders") {
        call.with = match call.with.clone() {
            With::Stop(StopMode::Drain) => With::Stop(StopMode::Abort),
            With::Stop(StopMode::Abort) => With::Stop(StopMode::Drain),
            with => with,
        };
    }
}

/// A removal, a new object and another kind, each with and without the word.
#[tokio::test]
async fn u62_a_stop_in_another_way_than_its_change_says_is_found() {
    let lines = [
        change(ORDERS, Edit::Remove),
        change(ORDERS, Edit::Kept),
        another(ORDERS),
    ];
    for line in lines.into_iter().flat_map(|it| [at_once(it.clone()), it]) {
        let lens = calls(orders_is_told_the_other_way);
        a_rest_finds(&[Line::Rest, line], lens, ITS_WAY).await;
    }
}

/// `big-orders` works on one record of `orders` and another one waits when it is removed.
fn big_orders_leaves() -> Vec<Line> {
    vec![
        push(0..1),
        Line::Rest,
        Line::Hold(BIG_ORDERS),
        push(1..3),
        change(BIG_ORDERS, Edit::Remove),
    ]
}

fn without_the_last_of(calls: &mut Vec<Call>, name: &str) {
    let last = calls
        .iter()
        .rposition(|call| call.component == name && call.record().is_some());
    calls.remove(last.expect("a record"));
}

#[tokio::test]
async fn g5_a_drain_that_leaves_a_record_is_found() {
    let lens = calls(|calls| without_the_last_of(calls, "big-orders"));
    a_rest_finds(&big_orders_leaves(), lens, A_DRAIN).await;
}

#[tokio::test]
async fn uf6_a_reader_that_does_not_get_what_a_drain_sent_is_found() {
    let lens = calls(|calls| without_the_last_of(calls, "email"));
    a_rest_finds(&big_orders_leaves(), lens, A_DRAIN).await;
}
