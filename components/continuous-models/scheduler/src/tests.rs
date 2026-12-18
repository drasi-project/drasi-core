// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The Continuous Scheduler over in-memory continuous model state, run the
//! way the shared runtime runs it: each input envelope and each scheduled
//! wakeup is one operation that commits only if it succeeds, and a
//! non-empty output is published as the next output change. Storage,
//! recovery, readers and delivery are the runtime's, covered by its own
//! tests and by the scheduler's graph tests in the Host SDK suites
//! (`components/host-sdk/tests/continuous_scheduler.rs`).

use super::*;
use crate::{
    component::SchedulerLogic,
    state::{Engine, State},
};
use anyhow::Result;
use drasi_plugin_sdk::continuous_model::{
    apply_operations, ContinuousModelLogic, MemoryState, QueryObservationPhase, Rows,
};
use drasi_plugin_sdk::contracts::{ChangeEnvelope, ComponentId, StreamId};
use drasi_plugin_sdk::testing;
use drasi_plugin_sdk::types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

mod firing;
mod recovery;
mod schedules;
mod standard;

const ID: &str = "7d3f0a52-1b2c-4c8e-9a10-5e6f7a8b9c0d";

fn base() -> Value {
    json!({"stream": "scheduler/out"})
}

/// The base configuration with `extra`'s fields.
fn with(extra: Value) -> Value {
    let mut configuration = base();
    if let (Some(target), Value::Object(extra)) = (configuration.as_object_mut(), extra) {
        target.extend(extra);
    }
    configuration
}

/// An RFC 3339 time, as epoch milliseconds.
fn t(text: &str) -> u64 {
    u64::try_from(
        chrono::DateTime::parse_from_rfc3339(text)
            .expect("RFC 3339 time")
            .timestamp_millis(),
    )
    .expect("after 1970")
}

fn node(id: &str, label: &str, effective: &str, properties: Value) -> Element {
    Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new("source", id),
            labels: Arc::from([Arc::from(label)]),
            effective_from: t(effective),
        },
        properties: ElementPropertyMap::from(properties),
    }
}

fn schedule(id: &str, effective: &str, properties: Value) -> SourceChange {
    SourceChange::Insert {
        element: node(id, "Schedule", effective, properties),
    }
}

fn replace(id: &str, effective: &str, properties: Value) -> SourceChange {
    SourceChange::Replace {
        element: node(id, "Schedule", effective, properties),
    }
}

fn delete(id: &str, effective: &str) -> SourceChange {
    SourceChange::Delete {
        metadata: ElementMetadata {
            reference: ElementReference::new("source", id),
            labels: Arc::from([Arc::from("Schedule")]),
            effective_from: t(effective),
        },
    }
}

fn label(element: &Element) -> String {
    element
        .metadata()
        .labels
        .first()
        .map(|label| label.to_string())
        .unwrap_or_default()
}

/// Each change as `+Label id` (insert), `~Label id` (replace) or `-Label id`
/// (delete).
fn summary(changes: &[SourceChange]) -> Vec<String> {
    changes
        .iter()
        .map(|change| match change {
            SourceChange::Insert { element } => {
                format!("+{} {}", label(element), element.reference().element_id)
            }
            SourceChange::Replace { element } => {
                format!("~{} {}", label(element), element.reference().element_id)
            }
            SourceChange::Update { element, .. } => {
                format!("^{} {}", label(element), element.reference().element_id)
            }
            SourceChange::Delete { metadata } => format!(
                "-{} {}",
                metadata
                    .labels
                    .first()
                    .map(|label| label.to_string())
                    .unwrap_or_default(),
                metadata.reference.element_id
            ),
            SourceChange::Future { .. } => "future".into(),
        })
        .collect()
}

fn property<'a>(element: &'a Element, name: &str) -> &'a ElementValue {
    element
        .properties()
        .get(name)
        .unwrap_or_else(|| panic!("{} has no property {name}", element.reference()))
}

fn text(element: &Element, name: &str) -> String {
    match property(element, name) {
        ElementValue::String(value) => value.to_string(),
        other => panic!("{name} is not a string: {other:?}"),
    }
}

fn int(element: &Element, name: &str) -> i64 {
    match property(element, name) {
        ElementValue::Integer(value) => *value,
        other => panic!("{name} is not an integer: {other:?}"),
    }
}

/// A date and time property in RFC 3339, or `None` when it is null.
fn time(element: &Element, name: &str) -> Option<String> {
    match property(element, name) {
        ElementValue::ZonedDateTime(value) => Some(value.to_rfc3339()),
        ElementValue::Null => None,
        other => panic!("{name} is not a date and time: {other:?}"),
    }
}

fn logic(configuration: Value) -> Result<SchedulerLogic> {
    let request = testing::create_request(
        &ContinuousSchedulerFactory,
        &ComponentId::try_new(ID)?,
        configuration,
    );
    Ok(SchedulerLogic::create(&request)?.0)
}

struct Harness {
    logic: SchedulerLogic,
    /// The scheduler's stored state.
    store: MemoryState,
    state: Mutex<State>,
    sequence: u64,
    /// The output position of the last published change.
    published: u64,
    rows: Rows,
}

impl Harness {
    fn new(configuration: Value) -> Result<Self> {
        Ok(Self {
            logic: logic(configuration)?,
            store: MemoryState::default(),
            state: Mutex::new(State::default()),
            sequence: 0,
            published: 0,
            rows: Rows::new(),
        })
    }

    fn engine(&self) -> Arc<Engine> {
        self.logic.engine().expect("engine")
    }

    fn next_due(&self) -> Option<u64> {
        self.state.lock().expect("state").next_due()
    }

    /// One input batch, as one operation; returns the output changes.
    async fn send(&mut self, changes: Vec<SourceChange>) -> Result<Vec<SourceChange>> {
        self.sequence += 1;
        let input = GraphChangeCodec::encode_changes(
            &changes,
            StreamId::try_new("source/out")?,
            self.sequence,
            None,
        )?;
        let prepared = self
            .logic
            .prepare(&input, None, None, QueryObservationPhase::Steady)?;
        let operation = self.store.transaction();
        let engine = self.engine();
        let applied =
            match crate::state::apply(&operation, &self.state, &engine, &prepared, true).await {
                Ok(applied) => applied,
                Err(error) => {
                    // A failed operation fences the scheduler until the
                    // runtime reopens its stored state.
                    drop(operation);
                    self.reopen().await?;
                    return Err(error);
                }
            };
        let next = self.published + 1;
        let output = applied.changes.clone();
        let envelope = self
            .logic
            .project(&input, prepared, applied.changes, next)?;
        operation.commit();
        self.publish(envelope, next)?;
        Ok(output)
    }

    /// Scheduled work at physical time `now`, as one operation.
    async fn at(&mut self, now: u64) -> Result<Vec<SourceChange>> {
        let operation = self.store.transaction();
        let engine = self.engine();
        let fired = match crate::state::fire(&operation, &self.state, &engine, now).await {
            Ok(fired) => fired,
            Err(error) => {
                drop(operation);
                self.reopen().await?;
                return Err(error);
            }
        };
        let next = self.published + 1;
        let envelope = self.logic.envelope(&fired.changes, next, fired.effective)?;
        operation.commit();
        if let Some(envelope) = &envelope {
            assert_eq!(
                envelope
                    .system()
                    .timestamp()
                    .map(|time| time.timestamp_millis()),
                Some(i64::try_from(fired.effective)?),
                "a scheduled output's time is its effective time"
            );
        }
        self.publish(envelope, next)?;
        Ok(fired.changes)
    }

    fn publish(&mut self, envelope: Option<ChangeEnvelope>, next: u64) -> Result<()> {
        if let Some(envelope) = envelope {
            assert_eq!(envelope.system().sequence(), next);
            assert_eq!(envelope.system().stream().as_str(), "scheduler/out");
            apply_operations(&mut self.rows, envelope.changes().operations())?;
            self.published = next;
        }
        Ok(())
    }

    /// Opens the stored state again, as after a failure or a restart.
    async fn reopen(&mut self) -> Result<()> {
        let operation = self.store.transaction();
        let state = State::open(&operation, &self.engine(), None).await?;
        operation.commit();
        self.state = Mutex::new(state);
        Ok(())
    }

    /// A new scheduler object over the stored state, as after a restart.
    async fn restart(&mut self, configuration: Value) -> Result<()> {
        self.logic = logic(configuration)?;
        self.reopen().await
    }

    /// The current rows with `label`, by element ID.
    fn rows(&self, label: &str) -> Vec<Element> {
        let mut rows: Vec<Element> = self
            .rows
            .values()
            .map(|row| {
                Element::try_from(GraphChangeCodec::decode_element(row).expect("row"))
                    .expect("element")
            })
            .filter(|element| self::label(element) == label)
            .collect();
        rows.sort_by(|a, b| a.reference().element_id.cmp(&b.reference().element_id));
        rows
    }

    fn ids(&self, label: &str) -> Vec<String> {
        self.rows(label)
            .iter()
            .map(|row| row.reference().element_id.to_string())
            .collect()
    }

    fn row(&self, label: &str, id: &str) -> Element {
        self.rows(label)
            .into_iter()
            .find(|row| &*row.reference().element_id == id)
            .unwrap_or_else(|| panic!("no {label} row {id}"))
    }

    fn status(&self, id: &str) -> Element {
        self.row("ScheduleStatus", id)
    }

    fn fire(&self, id: &str) -> Element {
        self.row("Fire", id)
    }
}
