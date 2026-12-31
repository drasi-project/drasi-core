// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A record has the form that its OUT port promises (C3), and the place of a push in
//! the log of its source (B4).

use drasi_contracts::contract::prelude::*;
use drasi_graph_runner::{Failure, Start};
use drasi_scripted_components::{ScriptedBootstrapProvider, ScriptedReaction, ScriptedSource};
use serde_json::json;

use crate::host::{order, orders, quiet, Host};

/// Promises orders with a number, and sends what it gets. It corrects a wrong
/// order when it is told to.
#[derive(Settings)]
pub struct Typed {
    #[setting(default = false)]
    corrects: bool,
}

pub fn typed(ports: &mut Ports) {
    let port = ports.output("out");
    port.schema(Schema::node("Order").property("total", PropertyType::Integer));
}

#[component("example/typed")]
impl ContinuousModel for Typed {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        typed(ports);
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        step.state().put("last", record.changes()[0].id()).await?;
        match step.push("out", record.changes().to_vec()) {
            Err(PushError::DoesNotFit { place, .. }) if self.corrects => {
                Ok(step.push("out", order(&place, 0))?)
            }
            pushed => Ok(pushed?),
        }
    }
}

pub fn wrong(id: &str) -> Change {
    Change::insert(Node::new("Order", id).set("total", "many"))
}

async fn typed_line(corrects: bool) -> Host {
    let mut host = Host::new();
    host.source("orders", 10).await;
    let settings = json!({ "corrects": corrects });
    host.add_with::<Typed>("big-orders", 10, settings, |plan| {
        plan.start = drasi_graph_runner::Start::Empty;
    });
    host.connect("big-orders", "orders");
    host.begins("big-orders").await;
    host.reaction("email", "big-orders").await;
    host
}

#[tokio::test(start_paused = true)]
async fn c3_a_step_that_sends_a_record_that_does_not_fit_fails_and_nothing_is_kept() {
    let mut host = typed_line(false).await;
    host.push("1").await.expect("a push");
    let pushed = host.script("orders").push("out", wrong("2")).await;
    pushed.expect("`orders` promises nothing");
    let failure = host.failure("big-orders").await;
    assert!(!failure.is_retryable());
    let Failure::Step { error, .. } = &failure else {
        panic!("{failure:?}");
    };
    assert!(matches!(error.as_push(), Some(PushError::DoesNotFit { place, .. }) if place == "2"));
    assert_eq!(host.received("email"), ["1"]);
    let side = host.runner.graph_side(&crate::host::id("big-orders"));
    let last = side
        .expect("a side")
        .read("", "last")
        .await
        .expect("a read");
    let last = last.expect("the first step kept it");
    assert!(last.ends_with(b"1"), "{last:?}");
}

#[tokio::test(start_paused = true)]
async fn c3_a_step_can_send_the_record_again_in_the_right_form() {
    let mut host = typed_line(true).await;
    for change in [wrong("1"), order("2", 7)] {
        let pushed = host.script("orders").push("out", change).await;
        pushed.expect("a push");
    }
    quiet().await;
    let email = host.script("email").received();
    let totals: Vec<_> = email.iter().map(|change| change.number("total")).collect();
    assert_eq!(totals, [Some(0.0), Some(7.0)]);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn c3_a_source_hears_at_the_push_that_its_record_does_not_fit() {
    let mut host = Host::new();
    host.add_with::<ScriptedSource>("orders", 10, json!({}), |plan| {
        let mut ports = Ports::default();
        typed(&mut ports);
        plan.ports = ports;
    });
    host.begins("orders").await;
    host.reaction("email", "orders").await;
    let out = host.script("orders").outputs().await.expect("`run`");
    let refused = out.push("out", wrong("1")).with_state("last", 1).await;
    assert!(matches!(refused, Err(PushError::DoesNotFit { .. })));
    let last: Option<u64> = out.state().get("last").await.expect("the state");
    assert_eq!(last, None);
    let two = [order("2", 1), wrong("3")].to_vec();
    assert!(out.push("out", two).await.is_err(), "the whole record");
    out.push("out", orders(["4"])).await.expect("a push");
    quiet().await;
    assert_eq!(host.received("email"), ["4"]);
    // A refused push takes no number.
    let first = host.script("email").records()[0].id().position();
    assert_eq!(first.number(), 1);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn b4_a_source_that_begins_again_may_start_from_an_older_place_in_its_log() {
    let mut host = Host::new();
    host.source("orders", 10).await;
    host.reaction("email", "orders").await;
    let source = host.script("orders");
    source.push_as_of("out", 5, orders(["1"])).await.expect("5");
    host.stop("orders").await;
    host.build("orders", false);
    host.start("orders").await;
    source.push_as_of("out", 2, orders(["2"])).await.expect("2");
    quiet().await;
    assert_eq!(host.received("email"), ["1", "2"]);
    // The new numbering binds it as the old one did.
    let refused = source.push_as_of("out", 1, orders(["3"])).await;
    assert!(refused.is_err());
}

#[tokio::test(start_paused = true)]
async fn b4_a_source_that_goes_on_with_its_data_goes_on_in_its_log() {
    let mut host = Host::new();
    host.source("orders", 10).await;
    host.reaction("email", "orders").await;
    let source = host.script("orders");
    source.push_as_of("out", 5, orders(["1"])).await.expect("5");
    // A stop, a failure, and a new object that keeps the data.
    for round in 0..3 {
        match round {
            0 => host.stop("orders").await,
            1 => host.fail("orders").await,
            _ => {
                host.stop("orders").await;
                host.build("orders", true);
            }
        }
        host.start("orders").await;
        let refused = source.push_as_of("out", 4, orders(["2"])).await;
        let refused = Error::from(refused.expect_err("4 is before 5"));
        assert!(refused.to_string().contains("before 5"), "{refused}");
    }
    source.push_as_of("out", 6, orders(["3"])).await.expect("6");
    quiet().await;
    assert_eq!(host.received("email"), ["1", "3"]);
}

/// A present state is what the port carries too, so it has the form of the port. The
/// answer of the sender fails, and with it the load of the reader. The sender goes on.
#[tokio::test(start_paused = true)]
async fn c3_b2_a_present_state_that_does_not_fit_its_port_fails_the_load() {
    let mut host = Host::new();
    host.add_with::<ScriptedSource>("orders", 10, json!({}), |plan| {
        let mut ports = Ports::default();
        typed(&mut ports);
        plan.ports = ports;
    });
    host.begins("orders").await;
    let source = host.script("orders");
    source.present_state([order("1", 7), wrong("2")].to_vec());
    host.starts::<ScriptedReaction>("email", "orders", Start::FromInputs)
        .await;
    let failure = host.failure("email").await;
    let Failure::StartingData { port, from, error } = &failure else {
        panic!("{failure:?}");
    };
    assert_eq!((&**port, &**from), ("in", "orders"));
    assert!(matches!(error.as_push(), Some(PushError::DoesNotFit { place, .. }) if place == "2"));
    assert!(!failure.is_retryable());
    host.push("3").await.expect("`orders` works on");

    // The same load, with a state that fits.
    source.present_state([order("1", 7)].to_vec());
    host.fail("email").await;
    host.start("email").await;
    assert_eq!(host.received("email").last().map(String::as_str), Some("1"));
    host.no_event().await;
}

/// The data of a provider is the user's: no port of the graph promises its form.
#[tokio::test(start_paused = true)]
async fn b3_the_data_of_a_provider_is_not_checked() {
    let mut host = Host::new();
    host.add_with::<ScriptedSource>("orders", 10, json!({}), |plan| {
        let mut ports = Ports::default();
        typed(&mut ports);
        plan.ports = ports;
    });
    host.begins("orders").await;
    host.add::<ScriptedBootstrapProvider>("history", 1);
    host.script("history").provide([wrong("1")].to_vec());
    host.begins("history").await;
    let start = Start::FromProvider(crate::host::id("history"));
    host.starts::<ScriptedReaction>("email", "orders", start)
        .await;
    assert_eq!(host.received("email"), ["1"]);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn c1_a_port_that_is_not_there_has_no_handle() {
    let host = Host::line().await;
    let out = host.script("orders").outputs().await.expect("`run`");
    let refused = Error::from(out.port("typo").err().expect("no such port"));
    assert_eq!(refused.to_string(), "the component has no OUT port `typo`");
    assert!(!refused.is_retryable());
}
