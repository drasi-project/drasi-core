// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The outside form of a value: plain JSON, in both directions.

use chrono::{DateTime, FixedOffset, NaiveDateTime, Utc};
use drasi_contracts::contract::testing::LoneComponent;
use drasi_plugin_sdk::prelude::*;
use serde_json::json;

const PLACED: &str = "2027-01-31T23:59:58+05:30";

fn placed() -> Result<DateTime<FixedOffset>> {
    Ok(DateTime::parse_from_rfc3339(PLACED)?)
}

#[test]
fn a_date_goes_outside_as_a_text() -> Result<()> {
    let order = Node::new("Order", "7")
        .set("placed", placed()?)
        .set("paid", placed()?.naive_local())
        .set("dates", vec![placed()?]);
    let change = Change::update(order.clone()).with_before(order);
    let written = serde_json::to_value(&change)?;
    let properties = json!({
        "placed": PLACED, "paid": "2027-01-31T23:59:58", "dates": [PLACED],
    });
    assert_eq!(written["properties"], properties);
    assert_eq!(written["before"]["properties"], properties);
    Ok(())
}

#[test]
fn a_change_with_a_date_becomes_a_type_of_the_author() -> Result<()> {
    #[derive(Debug, PartialEq, serde::Deserialize)]
    struct Order {
        placed: DateTime<Utc>,
        paid: NaiveDateTime,
    }
    #[derive(Debug, PartialEq, serde::Deserialize)]
    struct Texts {
        placed: String,
        paid: String,
    }
    let order = Node::new("Order", "7")
        .set("placed", placed()?)
        .set("paid", placed()?.naive_local());
    let change = Change::insert(order);
    let expected = Order {
        placed: placed()?.to_utc(),
        paid: placed()?.naive_local(),
    };
    assert_eq!(change.to::<Order>()?, expected);
    let expected = Texts {
        placed: PLACED.to_owned(),
        paid: "2027-01-31T23:59:58".to_owned(),
    };
    assert_eq!(change.to::<Texts>()?, expected);
    Ok(())
}

#[test]
fn json_from_outside_makes_no_typed_value() -> Result<()> {
    let internal = serde_json::Value::from(placed()?.into_value().as_ref());
    // A typed value would go outside as a text.
    let plain = |value: Option<&Value>| value.is_some_and(|value| json!(value) == internal);
    let node = Node::new("Order", "7").set("placed", internal.clone());
    assert!(plain(node.properties().get("placed")), "{node:?}");

    let written = json!({
        "change": "insert", "label": "Order", "id": "7", "properties": { "placed": internal },
    });
    let read = serde_json::from_value::<Change>(written)?;
    assert!(plain(read.get("placed")), "{read:?}");
    // The stored form is refused too.
    let stored = json!({
        "change": "insert", "label": "Order", "id": "7",
        "values": { "placed": { "ZonedDateTime": PLACED } },
    });
    assert!(serde_json::from_value::<Change>(stored).is_err());
    Ok(())
}

/// Writes a part of each change to the outside, and each change as MessagePack.
#[derive(Settings)]
struct Writer {}

/// What the last step wrote, in the state only to give it to the test.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct Written {
    body: String,
    file: Vec<u8>,
    kept: Value,
    again: String,
}

#[component("example/writer")]
impl ContinuousModel for Writer {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.output("out");
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        for change in record.changes() {
            let item = change.item().ok_or_else(|| Error::permanent("a delete"))?;
            let body = json!({
                "placed": change.get("placed"),
                "nothing": item.get("nothing"),
                "missing": change.get("missing"),
                "before": change.before().map(Item::properties),
                "all": item.properties(),
                "each": item.properties().iter().collect::<std::collections::BTreeMap<_, _>>(),
                "index": item.properties()["address"],
            });
            let before = step.state().get::<Written>("written").await?;
            let written = Written {
                body: body.to_string(),
                file: rmp_serde::to_vec_named(change).map_err(Error::permanent)?,
                kept: item.properties()["placed"].clone(),
                again: json!(before.map(|before| before.kept)).to_string(),
            };
            step.state().put("written", written).await?;
        }
        Ok(())
    }

    async fn present_state(&self, _: &str, _: &StateView) -> Result<Present> {
        Ok(Present::empty())
    }
}

/// Runs two steps with this order, and returns what the second wrote.
async fn written(order: &Node) -> Result<Written> {
    let graph = LoneComponent::started::<Writer>(json!({})).await?;
    for _ in 0..2 {
        let change = Change::update(order.clone()).with_before(order.clone());
        graph.step("in", change).await?;
    }
    Ok(graph.state().get("written").await?.unwrap_or_default())
}

fn order_with_every_kind() -> Result<Node> {
    let address = std::collections::BTreeMap::from([("since", placed()?)]);
    Ok(Node::new("Order", "7")
        .set("placed", placed()?)
        .set("nothing", None::<i64>)
        .set("total", 5)
        .set("address", address))
}

#[tokio::test]
async fn a_value_in_the_body_of_a_request_is_plain_json() -> Result<()> {
    let written = written(&order_with_every_kind()?).await?;
    let all = json!({
        "placed": PLACED, "nothing": null, "total": 5, "address": { "since": PLACED },
    });
    let expected = json!({
        "placed": PLACED,
        "nothing": null,
        "missing": null,
        "before": all,
        "all": all,
        "each": all,
        "index": { "since": PLACED },
    });
    let body: serde_json::Value = serde_json::from_str(&written.body)?;
    assert_eq!(body, expected);
    // The state kept the type, and the value from it goes outside as a text too.
    assert_eq!(written.kept, placed()?.into_value());
    assert_eq!(written.again, json!(PLACED).to_string());
    Ok(())
}

#[tokio::test]
async fn a_change_that_a_component_writes_as_messagepack_has_the_plain_form() -> Result<()> {
    let written = written(&order_with_every_kind()?).await?;
    let read: serde_json::Value = rmp_serde::from_slice(&written.file).map_err(Error::permanent)?;
    let all = json!({
        "placed": PLACED, "nothing": null, "total": 5, "address": { "since": PLACED },
    });
    assert_eq!(read["properties"], all, "{read}");
    assert_eq!(read["before"]["properties"], all);
    assert!(read["time"].is_string(), "{read}");
    // The outside reads its own form.
    let change: Change = rmp_serde::from_slice(&written.file).map_err(Error::permanent)?;
    assert_eq!(change.text("placed"), Some(PLACED));
    Ok(())
}

#[test]
fn a_wrong_name_in_a_written_change_is_refused() {
    for wrong in [
        json!({ "change": "insert", "id": "1", "propertes": { "total": 1 } }),
        json!({ "change": "delete", "id": "1", "properties": { "total": 1 } }),
        json!({ "change": "insert", "id": "1", "before": { "id": "1", "time": 5 } }),
    ] {
        let read = serde_json::from_value::<Change>(wrong.clone());
        assert!(read.is_err(), "{wrong}");
    }
}
