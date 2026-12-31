// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a sender can find out about its readers, and do about them (S4, S7 to
//! S9).

use drasi_contracts::contract::prelude::*;
use drasi_graph_runner::{Command, Failure, InPortNow};
use drasi_scripted_components::ScriptedReaction;

use crate::host::{id, quiet, Host};

#[tokio::test(start_paused = true)]
async fn s4_s7_a_sender_sees_where_its_readers_are_and_what_they_do() {
    let mut host = Host::two_readers(2).await;
    let gate = host.script("email").hold_step();
    host.pushes(["1"]).await;
    quiet().await;
    host.pushes(["2"]).await;
    quiet().await;
    let port = host.script("orders").port("out").await.expect("a port");
    let see = || {
        let seen = port.readers().into_iter();
        let seen = seen.map(|r| (r.name, r.behind, r.slow, r.activity));
        seen.collect::<Vec<_>>()
    };
    let email = |behind, slow, activity| ("email".to_owned(), behind, slow, activity);
    let audit = |behind, slow, activity| ("audit".to_owned(), behind, slow, activity);
    let works = Activity::Processing;
    // The buffer is full, and `email` has not processed its oldest record.
    assert_eq!(see(), [email(2, true, works), audit(0, false, works)]);
    assert!(port.readers().iter().all(|reader| reader.port == "in"));
    assert!(port.would_lose_a_reader());
    // The graph sees the same.
    let graph = host.runner.readers(&id("orders"), "out").expect("a port");
    assert_eq!(graph, port.readers());

    gate.release();
    quiet().await;
    assert_eq!(see()[0], email(0, false, works));
    assert!(!port.would_lose_a_reader());

    host.command("audit", Command::Stop);
    host.stop("email").await;
    let stopped = Activity::Stopped;
    assert_eq!(see(), [email(0, false, stopped), audit(0, false, stopped)]);
    host.command("audit", Command::Start);
    host.start("email").await;
    host.script("email")
        .fail_step(1, Error::permanent("no address"));
    host.pushes(["3"]).await;
    host.failure("email").await;
    quiet().await;
    assert_eq!(
        see(),
        [email(1, false, Activity::Failed), audit(0, false, works)]
    );
    host.fail("email").await;
    assert_eq!(see()[0], email(1, false, Activity::Failed));
}

#[tokio::test(start_paused = true)]
async fn s7_a_sender_sees_how_many_records_a_reader_processes_in_a_second() {
    let host = Host::two_readers(1_000).await;
    host.script("email").records_per_second(4);
    for order in 0..200 {
        host.push(&order.to_string()).await.expect("a push");
    }
    sleep(Duration::from_secs(30)).await;
    let port = host.script("orders").port("out").await.expect("a port");
    let rates: Vec<_> = port
        .readers()
        .iter()
        .map(|r| r.records_per_second)
        .collect();
    assert!((3.5..=4.5).contains(&rates[0]), "{rates:?}");
    // `audit` processed everything at once, more than ten seconds ago.
    assert_eq!(rates[1], 0.0);
}

/// `big-orders` has a port for notices too, and that is no input of the definition.
#[tokio::test(start_paused = true)]
async fn s7_the_graph_sees_every_port_of_a_component_at_one_moment() {
    let mut host = Host::with_notices(Duration::ZERO).await;
    host.pushes(["1", "2"]).await;
    quiet().await;
    let gate = host.script("big-orders").hold_step();
    host.pushes(["3", "4", "5"]).await;
    gate.entered().await.expect("the step has begun");
    let ports = |host: &Host, name| host.runner.ports_of(&id(name)).expect("the ports");

    let model = ports(&host, "big-orders");
    let host_input = host.input("big-orders", "orders");
    let place = |position| InPortNow {
        input: host_input.clone(),
        position,
    };
    assert_eq!(model.inputs, [place(Some(2))]);
    let [port] = model.outputs.as_slice() else {
        panic!("one OUT port: {model:?}");
    };
    assert_eq!((port.sent, port.held, port.size), (2, 0, 100));
    assert_eq!(ports(&host, "email").inputs[0].position, Some(2));

    let orders = ports(&host, "orders");
    assert_eq!(orders.inputs, []);
    assert_eq!((orders.outputs[0].sent, orders.outputs[0].held), (5, 3));
    let readers = &orders.outputs[0].readers;
    assert_eq!(readers.len(), 1);
    assert_eq!((readers[0].behind, readers[0].records_per_second), (3, 2.0));
    let out = host.runner.readers(&id("orders"), "out");
    assert_eq!(out.expect("a port"), *readers);

    gate.release();
    quiet().await;
    // It begins again without its data (B6): so do the numbers of what it sends, and its
    // place is at the end of what its sender has.
    host.stop("big-orders").await;
    host.build("big-orders", false);
    let model = ports(&host, "big-orders");
    assert_eq!(model.inputs, [place(None)]);
    assert_eq!((model.outputs[0].sent, model.outputs[0].held), (0, 0));
    host.start("big-orders").await;
    assert_eq!(ports(&host, "big-orders").inputs, [place(Some(5))]);
    assert!(host.runner.ports_of(&id("audit")).is_err());
}

#[tokio::test(start_paused = true)]
async fn s7_a_reader_of_a_model_that_waits_is_not_called_slow() {
    let mut host = Host::new();
    host.source("orders", 10).await;
    host.model("big-orders", "orders", 1).await;
    host.reaction("email", "big-orders").await;
    host.push("1").await.expect("a push");
    host.stop("orders").await;
    quiet().await;
    let readers = host
        .runner
        .readers(&id("big-orders"), "out")
        .expect("a port");
    assert_eq!(readers[0].activity, Activity::WaitingForSender);
    assert!(!readers[0].slow);
}

#[tokio::test(start_paused = true)]
async fn s8_a_component_makes_its_buffer_larger_and_smaller() {
    let mut host = Host::two_readers(1).await;
    let gate = host.script("email").hold_step();
    let port = host.script("orders").port("out").await.expect("a port");
    port.resize(3).await.expect("a larger buffer");
    port.resize(3).await.expect("the same size is no error");
    assert_eq!(port.size(), 3);
    host.pushes(["1", "2", "3"]).await;
    host.no_event().await;
    assert!(port.resize(0).await.is_err());

    // S3: a smaller buffer drops the oldest records, and `email` has not processed them.
    port.resize(2).await.expect("a smaller buffer");
    assert!(matches!(
        host.failure("email").await,
        Failure::LostItsPlace(_)
    ));
    gate.release();
    quiet().await;
    assert_eq!(host.received("audit"), ["1", "2", "3"]);
    assert!(host.received("email").is_empty());

    host.command("orders", Command::Stop);
    let refused = port.resize(5).await.expect_err("the switch is off");
    assert!(matches!(refused.as_push(), Some(PushError::SwitchedOff(_))));
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn s9_a_sender_that_checks_before_a_push_makes_its_buffer_larger() {
    let mut host = Host::two_readers(1).await;
    host.script("orders").grow_buffer_to(4);
    let gate = host.script("email").hold_step();
    host.pushes(["1", "2", "3", "4"]).await;
    host.no_event().await;
    let port = host.script("orders").port("out").await.expect("a port");
    assert_eq!(port.size(), 4);
    gate.release();
    quiet().await;
    assert_eq!(host.received("email"), ["1", "2", "3", "4"]);
}

#[tokio::test(start_paused = true)]
async fn s9_a_model_makes_its_buffer_larger_inside_a_step() {
    let mut host = Host::new();
    host.source("orders", 10).await;
    host.model("big-orders", "orders", 1).await;
    host.reaction("email", "big-orders").await;
    host.add::<ScriptedReaction>("audit", 1);
    host.connect("audit", "big-orders");
    host.begins("audit").await;
    host.script("big-orders").grow_buffer_to(8);
    let gate = host.script("email").hold_step();
    host.pushes(["1", "2", "3"]).await;
    host.no_event().await;
    gate.release();
    quiet().await;
    assert_eq!(host.received("email"), ["1", "2", "3"]);
    assert_eq!(host.received("audit"), ["1", "2", "3"]);
}
