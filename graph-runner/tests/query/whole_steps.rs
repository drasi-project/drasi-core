// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A step of a query is whole or not at all (C6), in its index and in its state.

use drasi_contracts::contract::prelude::*;
use drasi_graph_runner::Failure;
use serde_json::json;

use crate::{
    graph::*,
    host::{quiet, Host},
    index_store::{Trouble, TroubledStore},
};

const TROUBLES: [Trouble; 2] = [Trouble::AfterAWrite, Trouble::Commit];

/// The step of `big-orders` failed, and a person starts it.
async fn fails_and_starts(host: &mut Host, store: &TroubledStore) {
    let failure = host.failure("big-orders").await;
    assert!(
        matches!(&failure, Failure::Step { record, .. } if record.port() == "out"),
        "{failure}"
    );
    assert!(failure.is_retryable() && store.is_over());
    host.fail("big-orders").await;
    host.start("big-orders").await;
    quiet().await;
}

#[tokio::test(start_paused = true)]
async fn c6_s5_a_step_that_failed_half_way_loses_and_doubles_no_row() {
    for trouble in TROUBLES {
        let (store, index) = TroubledStore::new();
        let mut host = line(big_orders(), index).await;
        push(&host, insert("7", 150)).await;
        store.next(trouble);
        push(&host, vec![update("7", 250), insert("8", 200)]).await;
        // `orders` goes on while the query has failed.
        push(&host, update("8", 300)).await;
        assert_eq!(got(&host, "email").len(), 1, "{trouble:?}");
        fails_and_starts(&mut host, &store).await;
        push(&host, Change::delete("7")).await;
        let expected = [
            vec![r#"+ BigOrder {"id":"7","total":150}"#],
            vec![
                r#"+ BigOrder {"id":"8","total":200}"#,
                r#"BigOrder {"id":"7","total":150} > {"id":"7","total":250}"#,
            ],
            vec![r#"BigOrder {"id":"8","total":200} > {"id":"8","total":300}"#],
            vec![r#"- BigOrder {"id":"7","total":250}"#],
        ];
        assert_eq!(got(&host, "email"), expected, "{trouble:?}");
        host.no_event().await;
    }
}

#[tokio::test(start_paused = true)]
async fn c6_a_count_is_right_after_steps_that_failed() {
    let (store, index) = TroubledStore::new();
    let mut host = line(by_customer(), index).await;
    push(&host, insert_of("ann", "1", 10)).await;
    let mut total = 10;
    for (at, trouble) in (2..10).zip(TROUBLES.into_iter().cycle()) {
        // One order comes and one changes, and the second time all of it counts once.
        store.next(trouble);
        let changes = vec![
            insert_of("ann", &at.to_string(), at),
            update_of("ann", "1", 10 + at),
            insert_of("bob", &format!("b{at}"), 1),
        ];
        push(&host, changes).await;
        fails_and_starts(&mut host, &store).await;
        total += at + if at == 2 { 2 } else { 1 };
        let row = |customer: &str, orders: i64, total: i64| {
            json!({ "customer": customer, "orders": orders, "total": total as f64 }).to_string()
        };
        let expected = [row("ann", at, total), row("bob", at - 1, at - 1)];
        assert_eq!(holds(&host, "email"), expected, "{trouble:?} at {at}");
        assert_eq!(got(&host, "email").len() as i64, at);
    }
    // A reader that comes now gets the same.
    reaction(&mut host, "audit", "big-orders").await;
    assert_eq!(holds(&host, "audit"), holds(&host, "email"));
    host.no_event().await;
}
