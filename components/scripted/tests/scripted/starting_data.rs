// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Present state, kept state and the data of a bootstrap provider.

use drasi_contracts::contract::prelude::*;
use drasi_scripted_components::*;
use futures_util::poll;
use std::pin::pin;

use crate::{items, lone, none, order, text};

#[tokio::test]
async fn b2_a_source_and_a_model_give_the_present_state_of_the_script() -> Result<()> {
    let (source, script) = lone::<ScriptedSource>(none()).await?;
    script.present_state([order("1", 10)]);
    assert_eq!(
        source.present_state("out").await?,
        (None, vec![order("1", 10)])
    );
    assert_eq!(script.calls()[3].with, With::Port("out".to_owned()));

    let (model, script) = lone::<ScriptedModel>(none()).await?;
    assert_eq!(model.present_state("out").await?, (None, vec![]));
    script.present_state_as_of(7, [order("2", 20)]);
    let given = model.present_state("out").await?;
    assert_eq!(given, (Some(7), vec![order("2", 20)]));
    Ok(())
}

#[tokio::test]
async fn b4_a_source_says_where_a_record_stands_in_the_outside_log() -> Result<()> {
    let (lone, orders) = lone::<ScriptedSource>(none()).await?;
    let mut run = pin!(lone.run());
    assert!(poll!(run.as_mut()).is_pending());
    orders.push_as_of("out", 7, order("1", 10)).await?;
    orders.push_as_of("out", 8, order("2", 20)).await?;
    // Every push to the port has a position, or none has.
    let refused = orders.push("out", order("3", 30)).await;
    assert!(matches!(refused, Err(PushError::WrongPosition { .. })));
    assert_eq!(lone.side().log_positions("out"), [Some(7), Some(8)]);
    Ok(())
}

#[tokio::test]
async fn p10_a_model_that_counts_goes_on_in_a_new_object() -> Result<()> {
    let (mut lone, script) = lone::<ScriptedModel>(none()).await?;
    script.keep(Keep::Count);
    let count = |count: u64| Change::update(Row::new("count").set("count", count));
    assert_eq!(lone.present_state("out").await?.1, []);
    lone.step("in", vec![order("1", 10), order("2", 20)])
        .await?;
    lone.rebuild(none())?;
    lone.start().await?;
    lone.step("in", order("3", 30)).await?;
    assert_eq!(lone.side().sent("out"), [count(2), count(3)]);
    assert_eq!(lone.present_state("out").await?.1, [count(3)]);
    Ok(())
}

#[tokio::test]
async fn b2_a_model_keeps_the_last_item_for_each_id() -> Result<()> {
    let (lone, script) = lone::<ScriptedModel>(none()).await?;
    script.keep(Keep::Last);
    let relation = Change::insert(Relation::new("HAS", "r", "1", "2").set("n", 1));
    // A time stays a time in the state.
    let time = SourceTime::from_millis(1);
    let row = Change::insert(Row::new("row").set("at", time));
    let first = vec![
        order("1", 10),
        order("2", 20),
        relation.clone(),
        row.clone(),
    ];
    lone.step("in", first).await?;
    lone.step("in", order("1", 11)).await?;
    lone.step("in", Change::delete("2")).await?;
    let kept = lone.present_state("out").await?.1;
    assert_eq!(items(&kept), items(&[order("1", 11), relation, row]));
    Ok(())
}

#[tokio::test]
async fn c6_a_source_keeps_its_state_with_what_it_sends() -> Result<()> {
    let (mut lone, orders) = lone::<ScriptedSource>(none()).await?;
    orders.keep(Keep::Last);
    {
        let mut run = pin!(lone.run());
        assert!(poll!(run.as_mut()).is_pending());
        orders
            .push("out", vec![order("1", 10), order("2", 20)])
            .await?;
        orders.push("out", Change::delete("2")).await?;
        lone.side().switch_off("maintenance");
        assert!(orders.push("out", order("3", 30)).await.is_err());
        lone.side().switch_on();
    }
    lone.rebuild(none())?;
    lone.start().await?;
    orders.push_in_run("out", order("4", 40));
    lone.run_until("out", 3).await?;
    let kept = lone.present_state("out").await?.1;
    assert_eq!(items(&kept), items(&[order("1", 10), order("4", 40)]));
    Ok(())
}

#[tokio::test]
async fn b3_a_provider_gives_each_port_its_data() -> Result<()> {
    let (lone, history) = lone::<ScriptedBootstrapProvider>(none()).await?;
    let line = Change::insert(Node::new("Line", "l"));
    history.provide([order("1", 10), line.clone()]);
    history.provide_to("lines", [line.clone()]);
    let request = |port: &str, labels: &[&str]| StartRequest {
        port: port.to_owned(),
        labels: labels.iter().map(ToString::to_string).collect(),
    };
    assert_eq!(lone.provide(&request("in", &[])).await?.len(), 2);
    let orders = request("in", &["Order"]);
    assert_eq!(lone.provide(&orders).await?, [order("1", 10)]);
    assert_eq!(lone.provide(&request("lines", &[])).await?, [line]);
    // One of its labels is enough.
    let both = Change::insert(Node::new("Line", "b").and_label("Order"));
    history.provide_to("in", [both.clone()]);
    assert_eq!(lone.provide(&orders).await?, [both]);
    assert!(history
        .calls()
        .iter()
        .any(|call| call.with == With::Request(orders.clone())));
    Ok(())
}

#[tokio::test]
async fn b5_a_reader_is_held_while_it_loads_or_its_data_breaks_off() -> Result<()> {
    let (lone, history) = lone::<ScriptedBootstrapProvider>(none()).await?;
    history.provide([order("1", 10)]);
    let request = StartRequest {
        port: "in".to_owned(),
        labels: vec![],
    };
    history.fail_next(Hook::Provide, Error::retryable("no file"));
    assert_eq!(text(lone.provide(&request).await), "no file");
    history.fail_next(Hook::DataEnd, Error::retryable("the file broke off"));
    assert_eq!(text(lone.provide(&request).await), "the file broke off");

    let gate = history.hold(Hook::DataEnd);
    let mut data = pin!(lone.provide(&request));
    assert!(poll!(data.as_mut()).is_pending());
    gate.entered().await?;
    gate.release();
    assert_eq!(data.await?, [order("1", 10)]);
    Ok(())
}
