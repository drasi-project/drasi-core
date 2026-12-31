// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A reader of a query that is too slow (S3, G9).

use drasi_graph_runner::{Doing, Failure, LostInput, Start};

use crate::{
    graph::*,
    host::{quiet, Host},
    index_store::in_memory,
};

#[tokio::test(start_paused = true)]
async fn s3_g9_a_query_never_waits_for_its_reader_and_a_person_ends_the_error() {
    let mut host = Host::new();
    host.source("orders", BUFFER).await;
    add_query(
        &mut host,
        "big-orders",
        2,
        &["orders"],
        big_orders(),
        Start::FromInputs,
        in_memory(),
    );
    host.begins("big-orders").await;
    reaction(&mut host, "email", "big-orders").await;
    reaction(&mut host, "audit", "big-orders").await;
    let gate = host.script("email").hold_step();
    let before = host.runner.graph_time().as_millis();
    for n in 0..10 {
        push(&host, insert(&n.to_string(), 200 + n)).await;
        // `big-orders` has done its step, for its other reader has the row.
        assert_eq!(got(&host, "audit").len() as i64, n + 1);
    }
    gate.entered().await.expect("the step has begun");
    // Only the turns of the test took time, one millisecond each.
    assert!(host.runner.graph_time().as_millis() - before <= 20);
    let failure = host.failure("email").await;
    let input = LostInput {
        port: "in".to_owned(),
        sender: "big-orders".to_owned(),
    };
    assert!(
        matches!(&failure, Failure::LostItsPlace(inputs) if *inputs == [input]),
        "{failure}"
    );
    assert_eq!(host.flow_of("email").doing, Doing::Failed);
    assert_eq!(host.flow_of("big-orders").doing, Doing::Processes);
    assert!(got(&host, "email").is_empty());

    host.fail("email").await;
    host.start("email").await;
    quiet().await;
    // It starts completely (B6): the ten rows, and then what comes.
    assert!(host.script("email").records()[0].is_starting_data());
    assert_eq!(holds(&host, "email").len(), 10);
    push(&host, update("3", 50)).await;
    let last = [r#"- BigOrder {"id":"3","total":203}"#];
    assert_eq!(
        got(&host, "email").last(),
        Some(&last.map(String::from).to_vec())
    );
    assert_eq!(holds(&host, "email"), holds(&host, "audit"));
    host.no_event().await;
}
