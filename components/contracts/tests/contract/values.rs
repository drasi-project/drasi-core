// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The data of the contract: changes, times, errors and `retry`.

use drasi_contracts::{
    contract::graph_side::{self, parts_of, position, record_id, MarkRecord},
    telemetry::TelemetryError,
};
use drasi_plugin_sdk::prelude::*;

#[test]
fn a_change_gives_its_values() -> Result<()> {
    #[derive(Debug, PartialEq, serde::Deserialize)]
    struct Order {
        total: f64,
        note: Option<String>,
    }

    let order = Node::new("Order", "1")
        .set("total", 10)
        .set("note", "a")
        .set("big", u64::MAX)
        .set("none", None::<i64>);
    let change = Change::update(order.clone()).with_before(order);
    assert_eq!(change.number("total"), Some(10.0));
    assert_eq!(change.number("big"), Some(u64::MAX as f64));
    assert_eq!(change.text("note"), Some("a"));
    assert_eq!(change.text("total"), None);
    assert!(change.get("none").is_some_and(Value::is_null));
    assert_eq!(change.before().and_then(Item::label), Some("Order"));
    let expected = Order {
        total: 10.0,
        note: Some("a".to_owned()),
    };
    assert_eq!(change.to::<Order>()?, expected);

    let deleted = Change::delete("1");
    assert!(deleted.is_delete() && deleted.get("total").is_none());
    assert!(deleted.to::<Order>().is_err());
    Ok(())
}

#[test]
fn a_change_is_written_as_json() -> Result<()> {
    let paid = Relation::new("PAID", "r", "ann", "1").set("at", 1.5);
    let change = Change::insert(paid).at("2027-01-01T00:00:00Z".parse()?);
    assert_eq!(
        serde_json::to_value(&change)?,
        serde_json::json!({
            "change": "insert", "label": "PAID", "id": "r", "from": "ann", "to": "1",
            "properties": { "at": 1.5 }, "time": "2027-01-01T00:00:00.000Z"
        })
    );
    Ok(())
}

#[test]
fn a_node_can_have_several_labels() -> Result<()> {
    let user = Node::new("User", "1");
    let staff = user.clone().and_label("Staff").and_label("User");
    assert_eq!(staff.labels().collect::<Vec<_>>(), ["User", "Staff"]);
    assert_eq!((staff.label(), staff.id()), ("User", "1"));
    assert_ne!(staff, user);
    assert_eq!(
        serde_json::to_value(&staff)?,
        serde_json::json!({
            "label": "User", "otherLabels": ["Staff"], "id": "1", "properties": {}
        })
    );
    // With one label nothing more is written.
    let written = serde_json::to_value(&user)?;
    assert!(written.get("otherLabels").is_none());
    Ok(())
}

#[test]
fn a_time_is_read_and_moved() -> Result<()> {
    let time: GraphTime = "2027-01-01T00:00:00Z".parse()?;
    let later = time + Duration::from_secs(1800);
    assert_eq!(later.to_string(), "2027-01-01T00:30:00.000Z");
    assert!("yesterday".parse::<GraphTime>().is_err());
    assert!("1969-01-01T00:00:00Z".parse::<SourceTime>().is_err());
    Ok(())
}

#[test]
fn an_error_keeps_the_kind_of_a_refused_push() {
    let of = |error: PushError| Error::from(error);
    assert!(of(PushError::NotRunning).is_retryable());
    assert!(!of(PushError::NoSuchPort {
        port: "typo".into()
    })
    .is_retryable());
    assert!(!of(PushError::Store(Error::permanent("full"))).is_retryable());
    let slow = Error::retryable("busy").after(Duration::from_secs(5));
    let stored = of(PushError::Store(slow));
    assert_eq!(stored.wait(), Some(Duration::from_secs(5)));
    assert!(matches!(stored.as_push(), Some(PushError::Store(_))));
    assert!(Error::from(std::io::Error::other("gone")).is_retryable());
}

#[test]
fn a_wrong_metric_stays_wrong() {
    let wrong = [
        TelemetryError::Invalid("`Orders Read`".into()),
        TelemetryError::Conflict("orders_read".into()),
    ];
    for error in wrong {
        let text = error.to_string();
        let of_a_library = anyhow::Error::from(error.clone()).context("the metrics");
        let of_a_library = Error::from_anyhow(of_a_library);
        assert_eq!(of_a_library.to_string(), format!("the metrics: {text}"));
        let error = Error::from(error);
        assert_eq!(error.to_string(), text);
        assert!(!error.is_retryable() && !of_a_library.is_retryable());
    }
    let full = || TelemetryError::Capacity("metric series");
    assert!(Error::from(full()).is_retryable());
    assert!(Error::from_anyhow(full().into()).is_retryable());
}

#[tokio::test(start_paused = true)]
async fn retry_waits_longer_each_time_and_ends() -> Result<()> {
    let started = tokio::time::Instant::now();
    let mut tries = 0;
    let work = || {
        tries += 1;
        let done = tries == 4;
        async move { done.then_some(()).ok_or_else(|| Error::retryable("busy")) }
    };
    retry(Duration::from_secs(60), work).await?;
    // It returns what the work returned.
    assert_eq!(retry(Duration::ZERO, || async { Ok(7) }).await?, 7);
    assert_eq!(started.elapsed().as_millis(), 100 + 200 + 400);

    let busy = || async { Err::<(), _>(Error::retryable("busy").after(Duration::from_secs(5))) };
    let error = retry(Duration::from_secs(12), busy).await.unwrap_err();
    assert_eq!(error.to_string(), "busy");
    assert_eq!(started.elapsed().as_millis(), 700 + 10_000);

    let hangs = || std::future::pending::<Result<()>>();
    let error = retry(Duration::from_secs(1), hangs).await.unwrap_err();
    assert_eq!(error.to_string(), "no answer within 1000 ms");
    Ok(())
}

#[test]
fn a_list_is_a_stream_of_changes() -> Result<()> {
    let list = || vec![Change::delete("1"), Change::delete("2")];
    let all = |stream: ChangeStream| {
        let all = stream.try_collect::<Changes>();
        futures::executor::block_on(all)
    };
    assert_eq!(all(ChangeStream::of(list()))?, list());
    let present = Present::of(list()).as_of(4);
    let (position, changes) = parts_of(present);
    assert_eq!((position, all(changes)?), (Some(4), list()));
    let (position, changes) = parts_of(Present::of(list()));
    assert_eq!((position, all(changes)?), (None, list()));
    assert_eq!(all(parts_of(Present::empty()).1)?, []);
    Ok(())
}

#[test]
fn equal_records_are_equal() {
    let record = |number| {
        let id = ComponentId::predictable([("name", "orders")]);
        let id = record_id(id, "out", position(1, number), None);
        graph_side::record(id, "in", [Change::delete("1")], SourceTime::default())
    };
    assert_eq!(record(1), record(1));
    assert_ne!(record(1), record(2));
    assert_ne!(record(1), record(1).late());
    assert!(!record(1).is_notice() && record(1).notice().is_notice());
}

#[test]
fn the_item_before_has_the_calls_of_the_change() -> Result<()> {
    let at: chrono::DateTime<chrono::Utc> = "2027-01-01T00:00:00Z".parse()?;
    let order = Node::new("Order", "1")
        .set("total", 10)
        .set("rate", 1.5)
        .set("paid", true)
        .set("customer", "ann")
        .set("at", at)
        .set("local", at.naive_utc());
    let change = Change::update(order.clone()).with_before(order);
    let before = change
        .before()
        .cloned()
        .unwrap_or_else(|| Row::new("").into());
    assert_eq!(before.number("total"), Some(10.0));
    assert_eq!(before.whole_number("total"), Some(10));
    assert_eq!(before.whole_number("rate"), None);
    assert_eq!(before.boolean("paid"), Some(true));
    assert_eq!(before.text("customer"), Some("ann"));
    assert_eq!(before.date_time("at"), Some(at.fixed_offset()));
    assert_eq!(before.date_time("local"), None);
    assert_eq!(before.get("nothing"), None);
    assert_eq!(change.whole_number("total"), Some(10));
    assert_eq!(change.boolean("paid"), Some(true));
    assert_eq!(change.date_time("at"), Some(at.fixed_offset()));
    Ok(())
}

#[test]
fn a_property_takes_a_date_a_time_and_a_map() -> Result<()> {
    let time: GraphTime = "2027-01-31T00:00:00Z".parse()?;
    let source: SourceTime = "2027-01-31T00:00:00Z".parse()?;
    let day = chrono::NaiveDate::from_ymd_opt(2027, 1, 31).unwrap_or_default();
    let map = std::collections::BTreeMap::from([("a", 1), ("b", 2)]);
    let row = Row::new("1")
        .set("day", day)
        .set("time", time)
        .set("source", source)
        .set("map", map)
        .set("hash", std::collections::HashMap::from([("a", 1)]));
    assert_eq!(
        serde_json::to_value(&row)?["properties"],
        serde_json::json!({
            "day": "2027-01-31", "time": "2027-01-31T00:00:00+00:00",
            "source": "2027-01-31T00:00:00+00:00", "map": { "a": 1, "b": 2 }, "hash": { "a": 1 }
        })
    );
    assert_eq!(row.date_time("time"), Some("2027-01-31T00:00:00Z".parse()?));
    Ok(())
}
