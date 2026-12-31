// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A query that stops and starts again, and one that begins again.

use drasi_contracts::contract::prelude::*;

use crate::{graph::*, host::quiet, index_store::in_memory};

#[tokio::test(start_paused = true)]
async fn f2_s5_a_query_that_drained_and_starts_again_keeps_its_rows_and_its_index() {
    let mut host = line(big_orders(), in_memory()).await;
    let orders = host.script("orders");
    // The stop comes before `big-orders` had a turn, and it processes all three.
    for (id, total) in [("7", 150), ("8", 200), ("9", 90)] {
        orders.push("out", insert(id, total)).await.expect("a push");
    }
    host.stop("big-orders").await;
    quiet().await;
    let rows = [
        [r#"+ BigOrder {"id":"7","total":150}"#],
        [r#"+ BigOrder {"id":"8","total":200}"#],
    ];
    assert_eq!(got(&host, "email"), rows);
    // This one waits for the start.
    push(&host, update("7", 250)).await;
    assert_eq!(got(&host, "email").len(), 2);
    host.start("big-orders").await;
    push(&host, Change::delete("8")).await;
    push(&host, update("9", 900)).await;
    let later = [
        [r#"BigOrder {"id":"7","total":150} > {"id":"7","total":250}"#],
        [r#"- BigOrder {"id":"8","total":200}"#],
        [r#"+ BigOrder {"id":"9","total":900}"#],
    ];
    assert_eq!(got(&host, "email")[2..], later);
    // The rows are there for a new reader.
    reaction(&mut host, "audit", "big-orders").await;
    assert_eq!(holds(&host, "audit"), holds(&host, "email"));
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn b6_b7_a_query_that_begins_again_has_no_row_and_an_empty_index() {
    let mut host = line(big_orders(), in_memory()).await;
    query(&mut host, "by-customer", &["orders"], by_customer()).await;
    reaction(&mut host, "audit", "by-customer").await;
    push(&host, insert_of("ann", "7", 150)).await;
    push(&host, insert_of("ann", "8", 200)).await;
    for name in ["big-orders", "by-customer"] {
        host.stop(name).await;
        host.build(name, false);
        host.start(name).await;
    }
    // `orders` gives no present state, so nothing comes back.
    assert_eq!(got(&host, "email").len(), 2);
    push(&host, update_of("ann", "7", 250)).await;
    // An insert, and a count of one: nothing knows the orders of before.
    let row = [r#"+ BigOrder {"id":"7","total":250}"#];
    assert_eq!(got(&host, "email")[2..], [row]);
    let count = [r#"+ Customer {"customer":"ann","orders":1,"total":250.0}"#];
    assert_eq!(got(&host, "audit")[2..], [count]);
    // The order that went with the index has no row that could go.
    push(&host, Change::delete("8")).await;
    assert_eq!(got(&host, "email").len(), 3);
    // The numbers of the records begin again.
    let records = host.script("email").records();
    let numbers: Vec<_> = records.iter().map(|r| r.id().position().number()).collect();
    assert_eq!(numbers, [1, 2, 1]);
    host.no_event().await;
}
