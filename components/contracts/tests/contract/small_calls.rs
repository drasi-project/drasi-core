// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The short examples of the page: reading a change, `retry`, a value of a type, and the
//! calls of the kit.

use std::collections::BTreeMap;

use drasi_contracts::contract::{
    testing::{loses, LoneComponent},
    Data, Loss, StopMode,
};
use drasi_plugin_sdk::prelude::*;
use serde_json::json;

use crate::{
    delayed_work::Unpaid, model::AtLeast, model_with_state::CustomerTotals, source::Counter,
};

#[test]
fn a_change_reads_the_same_before_and_after() {
    let order = |total: i64| Node::new("Order", "7").set("total", total);
    let change = Change::update(order(150)).with_before(order(100));
    let grew = |change: &Change| {
        let before = change.before().and_then(|order| order.number("total"));
        change.number("total") > before
    };
    assert!(grew(&change));
}

#[test]
fn an_item_takes_the_values_of_the_program() -> Result<()> {
    let lines = BTreeMap::from([("apples", 3)]);
    let placed: chrono::DateTime<chrono::Utc> = "2026-12-30T10:00:00Z".parse()?;
    let order = Node::new("Order", "7")
        .set("placed", placed) // a chrono type, a `GraphTime` or a `SourceTime`
        .set("lines", lines); // a map with texts as its keys
    assert_eq!(order.date_time("placed"), Some(placed.fixed_offset()));
    assert!(order.get("lines").is_some());
    Ok(())
}

struct Rates;

impl Rates {
    async fn rate(&self, currency: &str) -> Result<String> {
        match currency {
            "EUR" => Ok("1.25".to_owned()),
            _ => Ok("none".to_owned()),
        }
    }
}

async fn rate(rates: &Rates, currency: &str) -> Result<f64> {
    let answer = retry(Duration::from_secs(60), || rates.rate(currency)).await?;
    let rate = answer.parse().map_err(Error::permanent)?; // a wrong text stays wrong
    Ok(rate)
}

#[tokio::test]
async fn retry_gives_the_answer() -> Result<()> {
    assert_eq!(rate(&Rates, "EUR").await?, 1.25);
    assert!(!rate(&Rates, "?").await.unwrap_err().is_retryable());
    Ok(())
}

fn order(id: &str, total: i64) -> Change {
    let order = Node::new("Order", id).set("customer", "ann");
    Change::insert(order.set("total", total))
}

#[tokio::test]
async fn the_calls_of_the_kit() -> Result<()> {
    let mut model = LoneComponent::started::<CustomerTotals>(json!({})).await?;

    model.step("orders", order("1", 250)).await?;
    let again = model.record("orders", order("2", 20));
    model.step_not_taken(again.clone()).await?; // the step ended, and nothing of it is kept
    model.step_record(again).await?; // the same record, with the same id

    // Starting data sends nothing. It is in the present state.
    model.load("orders", order("3", 5)).await?;
    assert_eq!(model.side().sent("totals").len(), 2);
    let (_, totals) = model.present_state("totals").await?;
    assert_eq!(totals[0].number("total"), Some(275.0));

    model.stop(StopMode::Drain).await?;
    model.start().await?;

    let mut unpaid = LoneComponent::started::<Unpaid>(json!({ "withinMs": 1000 })).await?;
    unpaid.step("orders", order("1", 250)).await?;
    unpaid.step_notice("overdue", "1").await?; // one that comes too early
    assert_eq!(unpaid.side().sent("unpaid"), []);
    unpaid.advance(Duration::from_secs(1)).await?; // brings each notice that is due
    assert_eq!(unpaid.side().sent("unpaid").len(), 1);

    let loss = unpaid.change_settings(json!({ "withinMs": 500 })).await?;
    assert_eq!(loss, Loss::Data); // no mark: it began again, and is started
    unpaid.pause().await?; // no record, no notice, and each push of a source is refused
    unpaid.resume().await?;
    unpaid.dispose(Data::Erase).await?; // stops it, and erases its state

    let source = LoneComponent::started::<Counter>(json!({ "everyMs": 1 })).await?;
    source.run_until("orders", 3).await?; // an error when `run` ends before
    assert_eq!(source.side().sent("orders")[2].id(), "3");
    Ok(())
}

#[test]
fn a_test_asks_what_a_change_loses() -> Result<()> {
    let old = json!({ "property": "total", "min": 100.0 });
    let new = json!({ "property": "total", "min": 200.0 });
    assert_eq!(loses::<AtLeast>(&old, &new, false, vec![])?, Loss::Data);
    Ok(())
}

/// Every `Result` of a component and of the graph has room for one.
#[test]
fn an_error_is_as_small_as_a_pointer() {
    assert_eq!(size_of::<Error>(), size_of::<usize>());
    assert!(size_of::<PushError>() <= 64);
}
