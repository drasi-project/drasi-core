// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A change and its values, written to the state of a component or as JSON, and
//! read again.

use std::sync::Arc;

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveTime};
use drasi_contracts::contract::testing::LoneComponent;
use drasi_core_types::{
    data_value::{DataExpression, DataLiteral, DataUnary, DataValue},
    models::{
        Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue,
        TypedElementValue,
    },
};
use drasi_plugin_sdk::prelude::*;
use serde::{Deserialize, Serialize};

/// Keeps each change that it gets, and the last value of `at` alone.
#[derive(Settings)]
struct Keeper {}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Kept {
    port: String,
    value: Option<Value>,
    #[serde(flatten)]
    change: Change,
}

#[component("example/keeper")]
impl ContinuousModel for Keeper {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.output("out");
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        for change in record.changes() {
            step.state().put(change.id(), change).await?;
            let kept = Kept {
                port: record.port().to_owned(),
                value: change.get("at").cloned(),
                change: change.clone(),
            };
            step.state().map("kept").put(change.id(), &kept).await?;
        }
        Ok(())
    }

    async fn present_state(&self, _: &str, state: &StateView) -> Result<Present> {
        Ok(Present::from(
            state.entries::<Change>().map_ok(|(_, change)| change),
        ))
    }
}

/// One value of each kind, by a name.
fn every_value() -> Result<Vec<(&'static str, Value)>> {
    let date = NaiveDate::from_ymd_opt(2027, 1, 31).unwrap_or_default();
    let time = NaiveTime::from_hms_nano_opt(23, 59, 58, 123_456_789).unwrap_or_default();
    let zoned: DateTime<FixedOffset> = "2027-01-31T23:59:58.123456789+05:30".parse()?;
    let typed = |value: DataValue| {
        let value = TypedElementValue::try_from(value)?;
        Ok::<_, Error>(Value::from(ElementValue::Typed(Box::new(value))))
    };
    let reference = ElementReference::new("shop", "1");
    let metadata = ElementMetadata {
        reference: reference.clone(),
        labels: Arc::from([Arc::from("Order")]),
        effective_from: 7,
    };
    let mut inner = ElementPropertyMap::new();
    inner.insert("day", ElementValue::LocalDateTime(date.and_time(time)));
    inner.insert(
        "list",
        vec![1.into_value(), 1.0.into_value()]
            .into_value()
            .as_ref()
            .clone(),
    );
    let element = Element::Node {
        metadata: metadata.clone(),
        properties: inner.clone(),
    };
    let literal = DataExpression::Unary(DataUnary::Literal(DataLiteral::Integer(1)));
    let duration = DataValue::Duration {
        seconds: 90,
        nanos: 5,
        years: 1,
        months: 2,
    };
    Ok(vec![
        ("null", Value::default()),
        ("bool", true.into_value()),
        ("whole", 3.into_value()),
        ("smallest", i64::MIN.into_value()),
        ("largest", u64::MAX.into_value()),
        ("float", 3.0.into_value()),
        ("fraction", 0.1.into_value()),
        ("minus zero", (-0.0).into_value()),
        ("not a number", f64::NAN.into_value()),
        ("infinity", f64::INFINITY.into_value()),
        ("text", "2027-01-31".into_value()),
        ("list", vec![zoned, zoned].into_value()),
        ("object", ElementValue::Object(inner).into()),
        ("local date and time", date.and_time(time).into_value()),
        ("date and time", zoned.into_value()),
        ("date", typed(DataValue::Date(date))?),
        ("time", typed(DataValue::LocalTime(time))?),
        ("zoned time", typed(DataValue::ZonedTime(time, 3600))?),
        (
            "named zone",
            typed(DataValue::ZonedDateTime(
                zoned,
                Some("Asia/Kolkata".to_owned()),
            ))?,
        ),
        ("duration", typed(duration)?),
        ("range", typed(DataValue::Range(Some(1), None))?),
        ("element", typed(DataValue::Element(element))?),
        ("metadata", typed(DataValue::Metadata(metadata))?),
        ("reference", typed(DataValue::Reference(reference))?),
        ("expression", typed(DataValue::Expression(literal))?),
        ("awaiting", typed(DataValue::Awaiting)?),
    ])
}

/// Every form of a change, each with every value.
fn every_change() -> Result<Changes> {
    let mut node = Node::new("Order", "node");
    let mut relation = Relation::new("PAID", "relation", "ann", "node");
    let mut row = Row::new("row");
    for (name, value) in every_value()? {
        node = node.set(name, value.clone());
        relation = relation.set(name, value.clone());
        row = row.set(name, value);
    }
    Ok(vec![
        Change::insert(node.clone()).at("2027-01-01T00:00:00.001Z".parse()?),
        Change::update(relation).with_before(node),
        Change::update(
            Node::new("User", "ann")
                .and_label("Staff")
                .and_label("Guest"),
        ),
        Change::update(row.clone()),
        Change::delete("gone").with_before(row),
        Change::delete("bare"),
    ])
}

#[tokio::test]
async fn a_change_comes_back_from_the_state_as_it_was() -> Result<()> {
    let graph = LoneComponent::started::<Keeper>(serde_json::json!({})).await?;
    let changes = every_change()?;
    let record = graph.record("in", changes);
    let changes = record.changes().to_vec();
    graph.step_record(record).await?;

    for change in &changes {
        let stored = graph.state().get::<Change>(change.id()).await?;
        assert_eq!(stored.as_ref(), Some(change));
        // Inside a type of the author too.
        let kept = graph.state().map("kept").get::<Kept>(change.id()).await?;
        assert_eq!(kept.map(|kept| kept.change).as_ref(), Some(change));
    }
    assert_eq!(graph.present_state("out").await?.1.len(), changes.len());
    Ok(())
}

#[tokio::test]
async fn a_value_comes_back_from_the_state_with_its_type() -> Result<()> {
    let graph = LoneComponent::started::<Keeper>(serde_json::json!({})).await?;
    for (name, value) in every_value()? {
        let order = Node::new("Order", name).set("at", value.clone());
        graph.step("in", Change::insert(order)).await?;
        let kept = graph.state().map("kept").get::<Kept>(name).await?;
        assert_eq!(kept.and_then(|kept| kept.value), Some(value), "{name}");
    }
    Ok(())
}

/// JSON is the form of the outside: it has the texts and the numbers of a change, and
/// not the types of its values.
#[test]
fn a_change_goes_to_json_and_back_without_its_types() -> Result<()> {
    for change in every_change()? {
        let json = serde_json::to_value(&change)?;
        assert!(!json.to_string().contains("__drasi"), "{json}");
        let read = serde_json::from_value::<Change>(json.clone())?;
        assert_eq!(serde_json::to_value(&read)?, json);
        assert_eq!((read.id(), read.time()), (change.id(), change.time()));
        if let Some(item) = change.item() {
            let json = serde_json::to_value(item)?;
            let read = serde_json::from_value::<Item>(json.clone())?;
            assert_eq!(serde_json::to_value(&read)?, json);
        }
    }
    let row = Row::new("ann").set("total", 5);
    assert_eq!(
        serde_json::from_value::<Row>(serde_json::to_value(&row)?)?,
        row
    );
    Ok(())
}

#[test]
fn what_is_no_change_is_refused() {
    let refused = |json: serde_json::Value| {
        let read = serde_json::from_value::<Change>(json);
        read.unwrap_err().to_string()
    };
    assert_eq!(
        refused(serde_json::json!({ "id": "1" })),
        "missing field `change`"
    );
    assert_eq!(
        refused(serde_json::json!({ "change": "insert", "id": "r", "label": "PAID", "from": "a" })),
        "`r`: a relation has `label`, `from` and `to`"
    );
    let only_a_node = "`1`: only a node with a `label` has `otherLabels`";
    for json in [
        serde_json::json!({ "change": "insert", "id": "1", "otherLabels": ["Staff"] }),
        serde_json::json!({ "change": "insert", "id": "1", "label": "PAID", "otherLabels": ["A"],
            "from": "a", "to": "b" }),
    ] {
        assert_eq!(refused(json), only_a_node);
    }
    let node = serde_json::json!({ "id": "1", "label": "Order" });
    let error = serde_json::from_value::<Row>(node).unwrap_err();
    assert_eq!(error.to_string(), "`1` is not a row");
}
