// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The outside form of a value: plain JSON, for everything that leaves the graph.

use chrono::NaiveDateTime;
use drasi_core_types::{
    data_value::DataValue,
    models::{Element, ElementMetadata, ElementPropertyMap, ElementValue},
};
use serde_json::{json, Map, Value as Json};

/// The properties of an item as plain JSON.
pub(super) fn plain_object(properties: &ElementPropertyMap) -> Map<String, Json> {
    let properties = properties.map_iter(|name, value| (name.to_string(), plain(value)));
    properties.collect()
}

/// A date is an RFC 3339 text, and a duration an ISO 8601 text. JSON has no word for
/// a number that is not finite, so it is null.
pub(super) fn plain(value: &ElementValue) -> Json {
    match value {
        ElementValue::Null => Json::Null,
        ElementValue::Bool(value) => (*value).into(),
        ElementValue::Float(value) => value.into_inner().into(),
        ElementValue::Integer(value) => (*value).into(),
        ElementValue::String(value) => (**value).into(),
        ElementValue::List(values) => values.iter().map(plain).collect(),
        ElementValue::Object(values) => Json::Object(plain_object(values)),
        ElementValue::LocalDateTime(value) => local(value),
        ElementValue::ZonedDateTime(value) => value.to_rfc3339().into(),
        ElementValue::Typed(value) => plain_data(value.as_data_value()),
    }
}

fn local(value: &NaiveDateTime) -> Json {
    value.format("%Y-%m-%dT%H:%M:%S%.f").to_string().into()
}

fn plain_data(value: &DataValue) -> Json {
    match value {
        // An expression, and a result that is still to come, have no value.
        DataValue::Null | DataValue::Expression(_) | DataValue::Awaiting => Json::Null,
        DataValue::Bool(value) => (*value).into(),
        DataValue::Signed(value) => (*value).into(),
        DataValue::Unsigned(value) => (*value).into(),
        DataValue::Float(bits) => f64::from_bits(*bits).into(),
        DataValue::String(value) => value.as_str().into(),
        DataValue::List(values) => values.iter().map(plain_data).collect(),
        DataValue::Object(values) => {
            let values = values.iter();
            values
                .map(|(name, value)| (name.clone(), plain_data(value)))
                .collect()
        }
        DataValue::Date(value) => value.to_string().into(),
        DataValue::LocalTime(value) => value.format("%H:%M:%S%.f").to_string().into(),
        DataValue::ZonedTime(value, offset) => {
            let time = value.format("%H:%M:%S%.f");
            format!("{time}{}", offset_of(*offset)).into()
        }
        DataValue::LocalDateTime(value) => local(value),
        DataValue::ZonedDateTime(value, _) => value.to_rfc3339().into(),
        DataValue::Duration {
            seconds,
            nanos,
            years,
            months,
        } => duration(*seconds, *nanos, *years, *months).into(),
        DataValue::Range(from, to) => json!({ "from": from, "to": to }),
        DataValue::Element(element) => plain_element(element),
        DataValue::Metadata(metadata) => Json::Object(labels_and_id(metadata)),
        DataValue::Reference(reference) => json!({ "id": &*reference.element_id }),
    }
}

/// `3600` is `+01:00`.
fn offset_of(seconds: i32) -> String {
    let sign = if seconds < 0 { '-' } else { '+' };
    let minutes = seconds.unsigned_abs() / 60;
    format!("{sign}{:02}:{:02}", minutes / 60, minutes % 60)
}

/// `P1Y2MT90.5S`, without the parts that are zero.
fn duration(seconds: i64, nanos: i32, years: i64, months: i64) -> String {
    let mut text = "P".to_owned();
    for (count, letter) in [(years, 'Y'), (months, 'M')] {
        if count != 0 {
            text.push_str(&format!("{count}{letter}"));
        }
    }
    let nanos = i128::from(seconds) * 1_000_000_000 + i128::from(nanos);
    if nanos != 0 || text.len() == 1 {
        let sign = if nanos < 0 { "-" } else { "" };
        let nanos = nanos.unsigned_abs();
        let rest = format!("{:09}", nanos % 1_000_000_000);
        let rest = match rest.trim_end_matches('0') {
            "" => String::new(),
            rest => format!(".{rest}"),
        };
        text.push_str(&format!("T{sign}{}{rest}S", nanos / 1_000_000_000));
    }
    text
}

/// An element that is a value has the entries of an item.
fn plain_element(element: &Element) -> Json {
    let (metadata, ends, properties) = match element {
        Element::Node {
            metadata,
            properties,
        } => (metadata, None, properties),
        Element::Relation {
            metadata,
            in_node,
            out_node,
            properties,
        } => (metadata, Some((in_node, out_node)), properties),
    };
    let mut item = labels_and_id(metadata);
    if let Some((from, to)) = ends {
        item.insert("from".to_owned(), (*from.element_id).into());
        item.insert("to".to_owned(), (*to.element_id).into());
    }
    item.insert("properties".to_owned(), plain_object(properties).into());
    Json::Object(item)
}

fn labels_and_id(metadata: &ElementMetadata) -> Map<String, Json> {
    let mut item = Map::new();
    let mut labels = metadata.labels.iter().map(|label| Json::from(&**label));
    if let Some(label) = labels.next() {
        item.insert("label".to_owned(), label);
    }
    let others: Vec<_> = labels.collect();
    if !others.is_empty() {
        item.insert("otherLabels".to_owned(), others.into());
    }
    let id = &*metadata.reference.element_id;
    item.insert("id".to_owned(), id.into());
    item
}
