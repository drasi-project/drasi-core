// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The tools of a sender.

use drasi_contracts::contract::{
    graph_side::{GraphSide, ReadOutPort, ReadPorts},
    prelude::*,
    testing::LoneComponent,
    ComponentType,
};
use drasi_scripted_components::*;
use futures_util::poll;
use serde_json::json;
use std::pin::pin;

use crate::{lone, none, order};

fn reader(behind: usize) -> Reader {
    Reader {
        name: "audit".to_owned(),
        port: "in".to_owned(),
        behind,
        records_per_second: 1.0,
        slow: true,
        activity: Activity::Processing,
    }
}

fn with_a_full_buffer(lone: &LoneComponent) {
    lone.side().set_size("out", 2);
    lone.side().set_readers("out", vec![reader(2)]);
}

async fn look_and_resize(lone: &LoneComponent, script: &Script) -> Result<()> {
    with_a_full_buffer(lone);
    let out = script.port("out").await?;
    assert_eq!(out.readers(), [reader(2)]);
    assert!(out.would_lose_a_reader());
    out.resize(3).await?;
    assert_eq!(size(lone), 3);
    assert!(!out.would_lose_a_reader());
    Ok(())
}

#[tokio::test]
async fn s7_s8_s9_a_source_looks_at_its_readers_and_changes_the_size() -> Result<()> {
    let (lone, script) = lone::<ScriptedSource>(none()).await?;
    let mut run = pin!(lone.run());
    assert!(poll!(run.as_mut()).is_pending());
    let refused = script.port("typo").await.err().expect("no such port");
    assert_eq!(refused.to_string(), "the component has no OUT port `typo`");
    look_and_resize(&lone, &script).await
}

#[tokio::test]
async fn s7_s8_s9_a_model_looks_at_its_readers_and_changes_the_size() -> Result<()> {
    let (lone, script) = lone::<ScriptedModel>(none()).await?;
    lone.step("in", order("1", 10)).await?;
    look_and_resize(&lone, &script).await
}

#[tokio::test]
async fn s9_a_sender_makes_its_buffer_larger_before_it_would_lose_a_reader() -> Result<()> {
    let (source, script) = lone::<ScriptedSource>(none()).await?;
    let mut run = pin!(source.run());
    assert!(poll!(run.as_mut()).is_pending());
    with_a_full_buffer(&source);
    script.push("out", order("1", 10)).await?;
    assert_eq!(size(&source), 2);
    script.grow_buffer_to(3);
    script.push("out", order("2", 20)).await?;
    assert_eq!(size(&source), 3);

    let (model, script) = lone::<ScriptedModel>(none()).await?;
    with_a_full_buffer(&model);
    script.grow_buffer_to(100);
    model.step("in", order("1", 10)).await?;
    assert_eq!(size(&model), 4);
    Ok(())
}

fn size(lone: &LoneComponent) -> usize {
    GraphSide::size(lone.side(), "out")
}

#[tokio::test]
async fn c3_an_out_port_has_the_schema_that_the_settings_give() -> Result<()> {
    let settings = json!({
        "outputs": ["out", "rest"],
        "schemas": { "out": {
            "nodes": [{
                "label": "Order",
                "properties": [{ "name": "total", "dataType": "integer" }],
            }],
            "relations": [{ "label": "PAID" }],
            "rows": [{ "label": "BigOrder" }],
        }},
    });
    let (graph, script) = lone::<ScriptedSource>(settings).await?;
    let expected = [
        Schema::node("Order").property("total", PropertyType::Integer),
        Schema::relation("PAID"),
        Schema::row("BigOrder"),
    ];
    let ports = graph.side().ports();
    let ports = ports.out_ports();
    assert_eq!(ports[0].schemas(), expected);
    assert!(ports[1].schemas().is_empty());

    // A test can send what does not fit, to see it refused.
    script.push_in_run(
        "out",
        Change::insert(Node::new("Order", "1").set("total", "many")),
    );
    let refused = graph.run().await.unwrap_err();
    assert_eq!(
        refused.to_string(),
        "1: `out` wants a whole number as `total`, and got a text"
    );

    let declared = |schemas: serde_json::Value| {
        let component = ComponentType::of::<ScriptedSource>()?;
        component.ports(&json!({ "schemas": schemas }))
    };
    let refused = declared(json!({ "in": {} })).unwrap_err().to_string();
    assert_eq!(refused, "there is no OUT port `in`");
    let refused = declared(json!({ "out": { "nodes": ["Order"] } })).unwrap_err();
    assert!(refused.to_string().starts_with("`schemas`"), "{refused}");
    Ok(())
}
