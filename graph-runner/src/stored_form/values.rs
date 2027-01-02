// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The bytes of each value. The first byte is the version of the form, and `bincode`
//! wrote the rest: it is smaller and faster than JSON here, and it writes the exact bits of
//! a number.

use std::{borrow::Cow, sync::Arc};

use bincode::Options;
use drasi_contracts::contract::{
    graph_side, Change, ComponentId, Item, Node, RecordId, Relation, Row, SourceTime, Value,
};
use drasi_core_types::models::ElementValue;
use drasi_graph_flow::{Phase, Place, Record, StoredComponent, StoredReading, Switch};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::FormError;
use crate::world::{epochs::StoredEpochs, Stored};

/// The version of the form of every row. There is one: a store with another one is refused.
pub(super) const VERSION: u8 = 1;

fn options() -> impl Options {
    bincode::DefaultOptions::new()
}

/// The bytes of a value. `row` is for the text of an error.
pub(super) fn to_bytes(row: &'static str, value: &impl Serialize) -> Result<Vec<u8>, FormError> {
    let mut bytes = vec![VERSION];
    let written = options().serialize_into(&mut bytes, value);
    written.map_err(|error| FormError::NotWritten { row, error })?;
    Ok(bytes)
}

pub(super) fn from_bytes<'a, T: Deserialize<'a>>(
    row: &'static str,
    bytes: &'a [u8],
) -> Result<T, FormError> {
    let damaged = |why: String| FormError::Damaged { row, why };
    match bytes.split_first() {
        None => Err(damaged("it has no bytes".to_owned())),
        Some((&VERSION, value)) => {
            let value = options().deserialize(value);
            value.map_err(|error| damaged(error.to_string()))
        }
        Some((&found, _)) => Err(FormError::OtherVersion { row, found }),
    }
}

// ---- The rows of the flow. Each form names every field, so a new one does not compile
// until it is here.

#[derive(Serialize, Deserialize)]
#[serde(remote = "Switch")]
enum SwitchForm {
    On,
    Off,
    Draining,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Phase")]
enum PhaseForm {
    New,
    Loading,
    Ready,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Place")]
enum PlaceForm {
    None,
    Placed,
    Lost,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "StoredComponent")]
struct ComponentForm {
    #[serde(with = "SwitchForm")]
    switch: Switch,
    drain_at: u64,
    #[serde(with = "PhaseForm")]
    phase: Phase,
    since: Option<u64>,
    epoch: u64,
    steps: u64,
    made: u64,
    passed: u64,
    lates: u64,
}

#[derive(Serialize, Deserialize)]
pub(super) struct ComponentRow(#[serde(with = "ComponentForm")] pub(super) StoredComponent);

#[derive(Serialize, Deserialize)]
#[serde(remote = "StoredReading")]
struct ReadingForm {
    #[serde(with = "PlaceForm")]
    place: Place,
    in_error: bool,
    done: u64,
}

#[derive(Serialize, Deserialize)]
pub(super) struct ReadingRow(#[serde(with = "ReadingForm")] pub(super) StoredReading);

/// C9: what the store keeps for the epochs of one component.
#[derive(Serialize, Deserialize)]
pub(super) enum EpochRow {
    /// It left the definition with this epoch of the flow.
    Last(u64),
    /// It is in the definition, and its epochs count after this one.
    After(u64),
}

#[derive(Serialize, Deserialize)]
pub(super) struct GraphRow {
    pub(super) graph_time: u64,
    pub(super) epochs: StoredEpochs,
}

#[derive(Serialize, Deserialize)]
pub(super) struct BufferRow {
    pub(super) size: usize,
    pub(super) base: u64,
}

#[derive(Serialize, Deserialize)]
pub(super) struct PartRow<'a> {
    pub(super) epoch: u64,
    pub(super) step: u64,
    #[serde(borrow, with = "serde_bytes")]
    pub(super) value: &'a [u8],
}

// ---- A record

/// A record of the flow. Its number and its epoch are in its key.
#[derive(Serialize, Deserialize)]
struct RecordRow<'a> {
    step: u64,
    source_time: u64,
    graph_time: u64,
    log_position: Option<u64>,
    /// C9: the id as the whole chain, the last link first.
    #[serde(borrow)]
    id: Vec<LinkForm<'a>>,
    #[serde(borrow)]
    changes: Vec<ChangeForm<'a>>,
}

#[derive(Serialize, Deserialize)]
struct LinkForm<'a> {
    component: Uuid,
    port: &'a str,
    epoch: u64,
    number: u64,
}

#[derive(Serialize, Deserialize)]
struct ChangeForm<'a> {
    #[serde(borrow)]
    what: WhatForm<'a>,
    #[serde(borrow)]
    before: Option<ItemForm<'a>>,
    time: Option<u64>,
}

#[derive(Serialize, Deserialize)]
enum WhatForm<'a> {
    #[serde(borrow)]
    Insert(ItemForm<'a>),
    #[serde(borrow)]
    Update(ItemForm<'a>),
    Delete(&'a str),
}

#[derive(Serialize, Deserialize)]
struct ItemForm<'a> {
    #[serde(borrow)]
    kind: KindForm<'a>,
    id: &'a str,
    /// Each value keeps its type.
    #[serde(borrow)]
    properties: Vec<(&'a str, Cow<'a, ElementValue>)>,
}

#[derive(Serialize, Deserialize)]
enum KindForm<'a> {
    #[serde(borrow)]
    Node(Vec<&'a str>),
    Relation {
        label: &'a str,
        from: &'a str,
        to: &'a str,
    },
    Row,
}

impl<'a> From<&'a Item> for ItemForm<'a> {
    fn from(item: &'a Item) -> Self {
        let kind = match item {
            Item::Node(node) => KindForm::Node(node.labels().collect()),
            Item::Relation(relation) => KindForm::Relation {
                label: relation.label(),
                from: relation.from_id(),
                to: relation.to_id(),
            },
            Item::Row(_) => KindForm::Row,
        };
        let properties = item.properties().iter();
        Self {
            kind,
            id: item.id(),
            properties: properties
                .map(|(name, value)| (name, Cow::Borrowed(value.as_ref())))
                .collect(),
        }
    }
}

impl ItemForm<'_> {
    fn into_item(self) -> Result<Item, &'static str> {
        macro_rules! with_properties {
            ($item:expr) => {
                self.properties
                    .into_iter()
                    .fold($item, |item, (name, value)| {
                        item.set(name, Value::from(value.into_owned()))
                    })
                    .into()
            };
        }
        Ok(match self.kind {
            KindForm::Node(labels) => {
                let mut labels = labels.into_iter();
                let first = labels.next().ok_or("a node has no label")?;
                let node = Node::new(first, self.id);
                with_properties!(labels.fold(node, Node::and_label))
            }
            KindForm::Relation { label, from, to } => {
                with_properties!(Relation::new(label, self.id, from, to))
            }
            KindForm::Row => with_properties!(Row::new(self.id)),
        })
    }
}

impl<'a> From<&'a Change> for ChangeForm<'a> {
    fn from(change: &'a Change) -> Self {
        Self {
            what: match change.item() {
                None => WhatForm::Delete(change.id()),
                Some(item) if change.is_insert() => WhatForm::Insert(item.into()),
                Some(item) => WhatForm::Update(item.into()),
            },
            before: change.before().map(ItemForm::from),
            time: change.time().map(SourceTime::as_millis),
        }
    }
}

impl ChangeForm<'_> {
    fn into_change(self) -> Result<Change, &'static str> {
        let mut change = match self.what {
            WhatForm::Insert(item) => Change::insert(item.into_item()?),
            WhatForm::Update(item) => Change::update(item.into_item()?),
            WhatForm::Delete(id) => Change::delete(id),
        };
        if let Some(before) = self.before {
            change = change.with_before(before.into_item()?);
        }
        Ok(match self.time {
            Some(time) => change.at(SourceTime::from_millis(time)),
            None => change,
        })
    }
}

fn links(id: &RecordId) -> Vec<LinkForm<'_>> {
    let chain = std::iter::successors(Some(id), |id| id.cause());
    let links = chain.map(|id| LinkForm {
        component: *id.component().as_uuid(),
        port: id.port(),
        epoch: id.position().epoch(),
        number: id.position().number(),
    });
    links.collect()
}

fn id_of(links: Vec<LinkForm<'_>>) -> Option<RecordId> {
    links.into_iter().rev().fold(None, |cause, link| {
        let position = graph_side::position(link.epoch, link.number);
        let component = ComponentId::from_uuid(link.component);
        Some(graph_side::record_id(component, link.port, position, cause))
    })
}

/// Without [`Stored::accepted`], which is a time of the clock of this process.
pub(super) fn record_to_bytes(record: &Record<Stored>) -> Result<Vec<u8>, FormError> {
    let Record {
        number: _,
        epoch: _,
        step,
        source_time,
        graph_time,
        payload:
            Stored {
                id,
                changes,
                log_position,
                accepted: _,
            },
    } = record;
    let row = RecordRow {
        step: *step,
        source_time: *source_time,
        graph_time: *graph_time,
        log_position: *log_position,
        id: links(id),
        changes: changes.iter().map(ChangeForm::from).collect(),
    };
    to_bytes("a record", &row)
}

/// The record with this epoch and this number, which its key has.
pub(super) fn record_from_bytes(
    (epoch, number): (u64, u64),
    bytes: &[u8],
) -> Result<Record<Stored>, FormError> {
    let damaged = |why: &str| FormError::Damaged {
        row: "a record",
        why: why.to_owned(),
    };
    let row: RecordRow<'_> = from_bytes("a record", bytes)?;
    let changes = row.changes.into_iter().map(ChangeForm::into_change);
    let changes: Arc<[Change]> = changes.collect::<Result<_, _>>().map_err(damaged)?;
    Ok(Record {
        number,
        epoch,
        step: row.step,
        source_time: row.source_time,
        graph_time: row.graph_time,
        payload: Stored {
            id: id_of(row.id).ok_or_else(|| damaged("its id has no link"))?,
            changes,
            log_position: row.log_position,
            accepted: None,
        },
    })
}
