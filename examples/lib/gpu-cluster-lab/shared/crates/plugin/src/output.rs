// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Output records: what was emitted, the changes that bring it up to date,
//! and the snapshot a new subscriber starts from.

use anyhow::{ensure, Context as _, Result};
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::sync::RwLockExt;
use drasi_plugin_sdk::contracts::{
    ElementImage, GraphChangeCodec, GraphProducerIdentity, OutputCursor, OutputReadError,
    OutputSnapshot, SnapshotProvider,
};
use drasi_plugin_sdk::types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, RwLock, Weak},
};

use crate::rows::Properties;

/// How a record's value becomes element properties.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shape {
    /// The value's fields, plus `id` (the key), `payload` (the whole value
    /// as JSON text) and, for the fleet's own record, `fleet_id`.
    Keyed,
    /// The value's fields and nothing else.
    Plain,
}

#[derive(Clone, Debug)]
struct Record {
    value: Properties,
    element: Element,
}

/// The records emitted so far, by `<label>/<key>`.
#[derive(Clone, Debug)]
pub(crate) struct Records {
    namespace: Arc<str>,
    rows: BTreeMap<String, Record>,
}

/// Graph integers are signed: an unsigned value above that range has to be
/// carried as a decimal string.
fn validate_numbers(value: &Value) -> Result<()> {
    match value {
        Value::Number(number) => ensure!(
            !number.is_u64() || number.as_i64().is_some(),
            "integer {number} exceeds the signed 64-bit range of a graph property"
        ),
        Value::Array(values) => {
            for value in values {
                validate_numbers(value)?;
            }
        }
        Value::Object(values) => {
            for value in values.values() {
                validate_numbers(value)?;
            }
        }
        _ => {}
    }
    Ok(())
}

impl Records {
    /// No records yet; elements are identified within `namespace`.
    pub(crate) fn new(namespace: &str) -> Self {
        Self {
            namespace: Arc::from(namespace),
            rows: BTreeMap::new(),
        }
    }

    fn metadata(&self, identity: &str, label: &str, at: u64) -> ElementMetadata {
        ElementMetadata {
            reference: ElementReference {
                namespace: self.namespace.clone(),
                element_id: Arc::from(identity),
            },
            labels: Arc::from([Arc::from(label)]),
            effective_from: at,
        }
    }

    /// Sets the record `key` of `label` to `value`, effective at `at` (UTC
    /// milliseconds). Returns the change to emit: an insert for a new
    /// record, a replacement for a changed one, nothing for an equal one.
    ///
    /// # Errors
    ///
    /// Returns an error when the value holds an integer a graph property
    /// cannot carry.
    pub(crate) fn record(
        &mut self,
        label: &str,
        key: &str,
        value: Properties,
        shape: Shape,
        at: u64,
    ) -> Result<Option<SourceChange>> {
        let identity = format!("{label}/{key}");
        let existed = match self.rows.get(&identity) {
            Some(record) if record.value == value => return Ok(None),
            Some(_) => true,
            None => false,
        };
        let mut properties = ElementPropertyMap::new();
        if shape == Shape::Keyed {
            properties.insert("id", ElementValue::String(key.into()));
            if key == crate::adapter::FLEET_ID {
                properties.insert("fleet_id", ElementValue::String(key.into()));
            }
            properties.insert(
                "payload",
                ElementValue::String(serde_json::to_string(&value)?.into()),
            );
        }
        for (name, field) in &value {
            validate_numbers(field)?;
            properties.insert(name, ElementValue::from(field));
        }
        let element = Element::Node {
            metadata: self.metadata(&identity, label, at),
            properties,
        };
        self.rows.insert(
            identity,
            Record {
                value,
                element: element.clone(),
            },
        );
        Ok(Some(if existed {
            SourceChange::Replace { element }
        } else {
            SourceChange::Insert { element }
        }))
    }

    /// Removes the record `key` of `label`; returns its deletion if it was
    /// emitted.
    pub(crate) fn remove(&mut self, label: &str, key: &str, at: u64) -> Option<SourceChange> {
        let identity = format!("{label}/{key}");
        self.rows.remove(&identity)?;
        Some(SourceChange::Delete {
            metadata: self.metadata(&identity, label, at),
        })
    }

    /// Removes every record of `label` whose key is not in `keys`.
    pub(crate) fn retain(
        &mut self,
        label: &str,
        keys: &BTreeSet<String>,
        at: u64,
    ) -> Vec<SourceChange> {
        let prefix = format!("{label}/");
        let removed = self
            .rows
            .keys()
            .filter_map(|identity| identity.strip_prefix(&prefix))
            .filter(|key| !keys.contains(*key))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        removed
            .iter()
            .filter_map(|key| self.remove(label, key, at))
            .collect()
    }

    fn images(&self) -> Result<Vec<ElementImage>> {
        self.rows
            .values()
            .map(|record| Ok(ElementImage::try_from(record.element.clone())?))
            .collect()
    }

    /// Forgets every record without emitting a deletion.
    pub(crate) fn clear(&mut self) {
        self.rows.clear();
    }
}

struct Published {
    /// The output's position; `None` until the graph assigns its
    /// incarnation at start.
    cursor: Option<OutputCursor>,
    rows: Vec<ElementImage>,
    readable: bool,
    retired: bool,
}

/// The `out` snapshot: the records emitted so far, at the last sequence.
pub(crate) struct Output {
    published: Arc<RwLock<Published>>,
    reader: Arc<Reader>,
}

const SNAPSHOT_STATE: &str = "telemetry simulator snapshot state";

impl Output {
    pub(crate) fn new() -> Self {
        let published = Arc::new(RwLock::new(Published {
            cursor: None,
            rows: Vec::new(),
            readable: false,
            retired: false,
        }));
        let reader = Arc::new(Reader(Arc::downgrade(&published)));
        Self { published, reader }
    }

    /// Names the output's numbering by `identity` from now on.
    pub(crate) fn set_identity(&self, identity: GraphProducerIdentity) -> Result<()> {
        let mut published = self.published.write_checked(SNAPSHOT_STATE)?;
        let sequence = published.cursor.as_ref().map_or(0, OutputCursor::sequence);
        published.cursor = Some(OutputCursor::try_new(identity, sequence)?);
        Ok(())
    }

    pub(crate) fn reader(&self) -> Arc<dyn SnapshotProvider> {
        self.reader.clone()
    }

    /// Opens or closes the snapshot to readers. It is open while the
    /// simulator runs with its starting state loaded.
    pub(crate) fn set_readable(&self, readable: bool) -> Result<()> {
        let mut published = self.published.write_checked(SNAPSHOT_STATE)?;
        ensure!(
            !published.retired || !readable,
            "telemetry simulator state has been removed"
        );
        published.readable = readable;
        Ok(())
    }

    /// Moves the snapshot's position to `sequence` without changing its
    /// records.
    pub(crate) fn advance(&self, sequence: u64) -> Result<()> {
        let mut published = self.published.write_checked(SNAPSHOT_STATE)?;
        if let Some(cursor) = &published.cursor {
            if sequence > cursor.sequence() {
                published.cursor = Some(cursor.at_sequence(sequence));
            }
        }
        Ok(())
    }

    /// Publishes `records` as the snapshot at `sequence`.
    pub(crate) fn publish(&self, records: &Records, sequence: u64) -> Result<()> {
        let rows = records.images()?;
        let mut published = self.published.write_checked(SNAPSHOT_STATE)?;
        ensure!(
            !published.retired,
            "telemetry simulator state has been removed"
        );
        let cursor = published
            .cursor
            .as_ref()
            .context("the output has no incarnation before it starts")?
            .at_sequence(sequence);
        published.rows = rows;
        published.cursor = Some(cursor);
        Ok(())
    }

    /// Closes the snapshot for good and drops its records.
    pub(crate) fn retire(&self) -> Result<()> {
        let mut published = self.published.write_checked(SNAPSHOT_STATE)?;
        published.retired = true;
        published.readable = false;
        published.rows.clear();
        Ok(())
    }
}

struct Reader(Weak<RwLock<Published>>);

#[async_trait]
impl SnapshotProvider for Reader {
    async fn snapshot(&self) -> Result<OutputSnapshot, OutputReadError> {
        let published = self.0.upgrade().ok_or(OutputReadError::Retired)?;
        let (cursor, rows) = {
            let published = published
                .read_checked(SNAPSHOT_STATE)
                .map_err(|poisoned| OutputReadError::Failed(poisoned.into()))?;
            if published.retired {
                return Err(OutputReadError::Retired);
            }
            if !published.readable {
                return Err(OutputReadError::NotReady(
                    "the telemetry simulator is not running".into(),
                ));
            }
            (
                published.cursor.clone().ok_or_else(|| {
                    OutputReadError::NotReady(
                        "the output has no incarnation before it starts".into(),
                    )
                })?,
                published.rows.clone(),
            )
        };
        let records = rows
            .iter()
            .map(|image| {
                let record = GraphChangeCodec::element_record(image)?;
                Ok((record.identity().clone(), record))
            })
            .collect::<Result<_>>()
            .map_err(OutputReadError::Failed)?;
        let dataset = cursor.producer().component_id().to_string();
        OutputSnapshot::try_new(
            cursor,
            dataset,
            GraphChangeCodec::schema().descriptor().clone(),
            records,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn value(value: Value) -> Properties {
        match value {
            Value::Object(object) => object,
            _ => Properties::new(),
        }
    }

    fn properties(change: &SourceChange) -> Value {
        match change {
            SourceChange::Insert { element } | SourceChange::Replace { element } => Value::Object(
                element
                    .properties()
                    .map_iter(|name, value| (name.to_string(), Value::from(value)))
                    .collect(),
            ),
            _ => Value::Null,
        }
    }

    #[test]
    fn a_record_is_inserted_then_replaced_only_when_it_changes() -> Result<()> {
        let mut records = Records::new("simulator");
        let first = records
            .record(
                "GpuSample",
                "g1",
                value(json!({"busy_percent": 10, "report_sequence": "1"})),
                Shape::Keyed,
                7,
            )?
            .context("first record")?;
        let SourceChange::Insert { element } = &first else {
            anyhow::bail!("expected an insert");
        };
        assert_eq!(&*element.metadata().reference.namespace, "simulator");
        assert_eq!(&*element.metadata().reference.element_id, "GpuSample/g1");
        assert_eq!(&*element.metadata().labels[0], "GpuSample");
        assert_eq!(element.metadata().effective_from, 7);
        assert_eq!(
            properties(&first),
            json!({
                "id": "g1",
                "payload": "{\"busy_percent\":10,\"report_sequence\":\"1\"}",
                "busy_percent": 10,
                "report_sequence": "1"
            })
        );
        let same = records.record(
            "GpuSample",
            "g1",
            value(json!({"busy_percent": 10, "report_sequence": "1"})),
            Shape::Keyed,
            8,
        )?;
        assert!(same.is_none());
        let changed = records.record(
            "GpuSample",
            "g1",
            value(json!({"busy_percent": 20, "report_sequence": "2"})),
            Shape::Keyed,
            9,
        )?;
        assert!(matches!(changed, Some(SourceChange::Replace { .. })));
        Ok(())
    }

    #[test]
    fn the_fleet_record_names_its_fleet_and_a_plain_record_adds_nothing() -> Result<()> {
        let mut records = Records::new("simulator");
        let fleet = records
            .record(
                "AppliedPlan",
                "demo",
                value(json!({"source_ready": true})),
                Shape::Keyed,
                1,
            )?
            .context("fleet record")?;
        assert_eq!(properties(&fleet)["fleet_id"], json!("demo"));
        let plain = records
            .record(
                "fleet_events",
                "sim/1",
                value(json!({"event_id": "sim/1", "sequence": 1, "decision_id": null})),
                Shape::Plain,
                1,
            )?
            .context("plain record")?;
        assert_eq!(
            properties(&plain),
            json!({"event_id": "sim/1", "sequence": 1, "decision_id": null})
        );
        Ok(())
    }

    #[test]
    fn removed_and_unretained_records_are_deleted_once() -> Result<()> {
        let mut records = Records::new("simulator");
        for key in ["a/0", "a/1", "b/0"] {
            records.record(
                "PolicyEnforcement",
                key,
                value(json!({"state": "running"})),
                Shape::Keyed,
                1,
            )?;
        }
        records.record("GpuSample", "a/0", value(json!({})), Shape::Keyed, 1)?;
        let deleted = records.retain("PolicyEnforcement", &BTreeSet::from(["a/1".to_owned()]), 2);
        let ids = deleted
            .iter()
            .map(|change| match change {
                SourceChange::Delete { metadata } => metadata.reference.element_id.to_string(),
                _ => String::new(),
            })
            .collect::<Vec<_>>();
        assert_eq!(ids, ["PolicyEnforcement/a/0", "PolicyEnforcement/b/0"]);
        assert!(records.remove("PolicyEnforcement", "a/0", 3).is_none());
        assert!(records.remove("GpuSample", "a/0", 3).is_some());
        assert_eq!(records.images()?.len(), 1);
        Ok(())
    }

    #[test]
    fn an_integer_a_graph_property_cannot_carry_is_refused() {
        let mut records = Records::new("simulator");
        let refused = records.record(
            "GpuSample",
            "g1",
            value(json!({"report_sequence": u64::MAX})),
            Shape::Keyed,
            1,
        );
        assert!(refused.is_err());
        assert!(records.remove("GpuSample", "g1", 1).is_none());
    }
}
