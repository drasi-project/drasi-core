// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a step does, and how it ends.

use drasi_contracts::contract::{graph_side::MarkRecord, prelude::*};
use drasi_scripted_components::*;
use futures_util::poll;
use std::pin::pin;
use tokio::time::Instant;

use crate::{lone, none, order, text};

#[tokio::test]
async fn a_model_passes_each_record_on_to_every_out_port() -> Result<()> {
    let settings = serde_json::json!({ "inputs": ["orders"], "outputs": ["a", "b"] });
    let (lone, script) = lone::<ScriptedModel>(settings).await?;
    lone.step("orders", order("1", 10)).await?;
    assert_eq!(lone.side().sent("a"), [order("1", 10)]);
    assert_eq!(lone.side().sent("b"), [order("1", 10)]);
    assert_eq!(script.records()[0].port(), "orders");
    Ok(())
}

#[tokio::test]
async fn c6_a_model_filters_and_sends_to_each_port_what_the_script_says() -> Result<()> {
    let settings = serde_json::json!({ "outputs": ["orders", "ids"] });
    let (lone, script) = lone::<ScriptedModel>(settings).await?;
    script.push_when(|record| !record.is_late());
    script.sends("ids", |record| {
        let changes = record.changes().iter();
        changes
            .map(|change| Change::insert(Row::new(change.id())))
            .collect()
    });
    let late = lone.record("in", order("1", 10)).late();
    lone.step_record(late).await?;
    lone.step("in", order("2", 20)).await?;
    assert_eq!(lone.side().records("orders"), [vec![order("2", 20)]]);
    assert_eq!(lone.side().sent("ids"), [Change::insert(Row::new("2"))]);
    Ok(())
}

#[tokio::test]
async fn a_reaction_records_what_it_got() -> Result<()> {
    let (lone, audit) = lone::<ScriptedReaction>(none()).await?;
    let record = lone.record("in", vec![order("1", 10), order("2", 20)]);
    lone.step_record(record.clone()).await?;
    assert_eq!(audit.received(), [order("1", 10), order("2", 20)]);
    assert_eq!(audit.calls()[3].with, With::Record(record.clone()));
    assert_ne!(audit.calls()[3].with, With::Record(record.late()));
    Ok(())
}

#[tokio::test]
async fn s5_the_nth_step_fails_and_the_record_can_come_again() -> Result<()> {
    let (mut lone, audit) = lone::<ScriptedReaction>(none()).await?;
    audit.fail_step(2, Error::retryable("no answer"));
    lone.step("in", order("1", 10)).await?;
    let second = lone.record("in", order("2", 20));
    assert_eq!(text(lone.step_record(second.clone()).await), "no answer");
    assert_eq!(audit.received(), [order("1", 10)]);
    lone.start().await?;
    lone.step_record(second).await?;
    assert_eq!(audit.received(), [order("1", 10), order("2", 20)]);
    assert_eq!(audit.count(Hook::Step), 3);
    Ok(())
}

#[tokio::test]
async fn c6_a_step_that_fails_has_written_something_to_undo() -> Result<()> {
    let settings = serde_json::json!({ "notices": ["due"] });
    let (mut lone, script) = lone::<ScriptedModel>(settings).await?;
    script.keep(Keep::Last);
    script.notify("due", "1", Duration::from_secs(5));
    script.fail_step(1, Error::retryable("no"));
    assert!(lone.step("in", order("1", 10)).await.is_err());
    assert_eq!(lone.side().calls(), []);
    lone.start().await?;
    assert_eq!(lone.present_state("out").await?.1, []);

    // The notice is asked for again with the record.
    lone.step("in", order("1", 10)).await?;
    lone.advance(Duration::from_secs(5)).await?;
    assert_eq!(script.records()[1].port(), "due");
    Ok(())
}

#[tokio::test]
async fn a_step_waits_at_a_gate_before_it_ends() -> Result<()> {
    let (lone, script) = lone::<ScriptedModel>(none()).await?;
    let gate = script.hold_step();
    let mut step = pin!(lone.step("in", order("1", 10)));
    assert!(poll!(step.as_mut()).is_pending());
    gate.entered().await?;
    assert_eq!(lone.side().calls(), []);
    assert_eq!(script.received(), []);
    gate.release();
    step.await?;
    assert_eq!(lone.side().sent("out"), [order("1", 10)]);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn s3_a_slow_reader_takes_its_time_for_each_record() -> Result<()> {
    let (lone, audit) = lone::<ScriptedReaction>(none()).await?;
    audit.records_per_second(5);
    let begun = Instant::now();
    lone.step("in", order("1", 10)).await?;
    lone.step("in", order("2", 20)).await?;
    assert_eq!(begun.elapsed().as_millis(), 400);
    audit.full_speed();
    lone.step("in", order("3", 30)).await?;
    assert_eq!(begun.elapsed().as_millis(), 400);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_reader_stops_reading_until_it_gets_another_rate() -> Result<()> {
    let (lone, audit) = lone::<ScriptedReaction>(none()).await?;
    audit.records_per_second(0);
    let mut step = pin!(lone.step("in", order("1", 10)));
    let hour = Duration::from_secs(3600);
    assert!(tokio::time::timeout(hour, step.as_mut()).await.is_err());
    audit.full_speed();
    step.await
}

#[tokio::test]
async fn c10_a_step_asks_for_a_notice_and_withdraws_one() -> Result<()> {
    let settings = serde_json::json!({ "notices": ["due"] });
    let (lone, script) = lone::<ScriptedModel>(settings).await?;
    script.notify("due", "1", Duration::from_secs(5));
    script.notify("due", "2", Duration::from_secs(5));
    lone.step("in", order("1", 10)).await?;
    script.withdraw_notice("due", "1");
    lone.step("in", order("2", 20)).await?;
    lone.advance(Duration::from_secs(5)).await?;

    let due = Change::insert(Row::new("2")).at(SourceTime::from_millis(5000));
    let last = script.records().pop().map(|due| due.port().to_owned());
    assert_eq!(last.as_deref(), Some("due"));
    assert_eq!(script.received()[2..], [due]);
    Ok(())
}
