// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Many changes through a line of two queries, on several threads.

use std::{collections::BTreeMap, time::Instant};

use drasi_contracts::contract::prelude::*;
use drasi_graph_runner::Start;
use drasi_scripted_components::Hook;

use crate::{graph::*, host::Host, index_store::in_memory};

const CHANGES: usize = 20_000;
const ORDERS: u64 = 2_000;

/// Random numbers that are the same in each run.
struct Random(u64);

impl Random {
    fn below(&mut self, end: u64) -> u64 {
        let next = self.0.wrapping_mul(6_364_136_223_846_793_005);
        self.0 = next.wrapping_add(1);
        (self.0 >> 33) % end
    }
}

/// The changes, the number of records that `big-orders` sends for them, and what
/// `email` must get, computed without a graph.
fn without_a_graph() -> (Vec<Change>, usize, Vec<Vec<String>>) {
    let mut random = Random(7);
    let mut totals: BTreeMap<String, i64> = BTreeMap::new();
    let mut lines = Vec::new();
    let mut changes = Vec::new();
    let mut big = 0;
    let above = |least: i64, total: Option<i64>| total.filter(|total| *total > least);
    for _ in 0..CHANGES {
        let id = random.below(ORDERS).to_string();
        let total = random.below(2000) as i64;
        let (before, after, change) = if totals.contains_key(&id) && random.below(4) == 0 {
            (totals.remove(&id), None, Change::delete(id.clone()))
        } else {
            let before = totals.insert(id.clone(), total);
            let change = match before {
                None => insert(&id, total),
                Some(_) => update(&id, total),
            };
            (before, Some(total), change)
        };
        big += usize::from(above(100, before) != above(100, after));
        let is_rush = |total| above(1000, total).is_some();
        match (is_rush(before), is_rush(after)) {
            (false, true) => lines.push(vec![format!(r#"+ RushOrder {{"id":"{id}"}}"#)]),
            (true, false) => lines.push(vec![format!(r#"- RushOrder {{"id":"{id}"}}"#)]),
            _ => {}
        }
        changes.push(change);
    }
    (changes, big, lines)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s1_c5_many_changes_pass_through_two_queries_in_their_order() {
    let mut host = Host::new();
    // Each buffer has room for everything, so no reader loses its place (S3).
    host.source("orders", CHANGES).await;
    for (name, sender, settings) in [
        ("big-orders", "orders", big_orders()),
        ("rush-orders", "big-orders", rush_orders()),
    ] {
        let start = Start::FromInputs;
        add_query(
            &mut host,
            name,
            CHANGES,
            &[sender],
            settings,
            start,
            in_memory(),
        );
        host.begins(name).await;
    }
    reaction(&mut host, "email", "rush-orders").await;
    let (changes, big, expected) = without_a_graph();

    let begin = Instant::now();
    let out = host.script("orders").outputs().await.expect("`run`");
    for change in changes {
        out.push("out", change).await.expect("a push");
    }
    let pushed = begin.elapsed();
    let email = host.script("email");
    // Each wait has its own limit, so a slow machine is no failure.
    for steps in (0..expected.len()).step_by(100).chain([expected.len()]) {
        email
            .wait_count(Hook::Step, steps)
            .await
            .expect("the steps");
    }
    let all = begin.elapsed();
    // The drain of each ends what still runs, so a record too many would show.
    for name in ["orders", "big-orders", "rush-orders", "email"] {
        host.stop(name).await;
    }
    // Each query and `email` do one step for each record.
    let steps = CHANGES + big + expected.len();
    println!(
        "{CHANGES} changes and {steps} steps in {all:?} (pushed in {pushed:?}): {:.0} \
         changes and {:.0} steps a second",
        CHANGES as f64 / all.as_secs_f64(),
        steps as f64 / all.as_secs_f64(),
    );
    let got = got(&host, "email");
    let first = got
        .iter()
        .zip(&expected)
        .position(|(got, want)| got != want);
    assert_eq!(first.map(|at| (&got[at], &expected[at])), None);
    assert_eq!(got.len(), expected.len());

    // What `email` holds at the end is what the plain function has.
    let mut rows: Vec<String> = Vec::new();
    for line in expected.concat() {
        let (sign, row) = line.split_once(" RushOrder ").expect("a line");
        match sign {
            "+" => rows.push(row.to_owned()),
            _ => rows.retain(|other| other != row),
        }
    }
    rows.sort();
    assert!(rows.len() > 100);
    assert_eq!(holds(&host, "email"), rows);
}
