// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::sync::Arc;

use chrono::{DateTime, FixedOffset};
use drasi_core_types::models::ElementPropertyMap;
use serde::{
    de::{self, DeserializeOwned},
    ser::SerializeMap,
    Deserialize, Deserializer, Serialize, Serializer,
};

use super::{state::is_stored, Error, IntoValue, Properties, Result, SourceTime, Value};

/// A node of a graph: one or more labels, an id and properties.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    label: String,
    other_labels: Vec<String>,
    id: String,
    properties: Properties,
}

impl Node {
    /// A node with one label and no properties yet.
    pub fn new(label: impl Into<String>, id: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            other_labels: Vec::new(),
            id: id.into(),
            properties: Properties::default(),
        }
    }

    /// Adds a label: `Node::new("User", "1").and_label("Staff")`. A label that the
    /// node already has changes nothing.
    #[must_use]
    pub fn and_label(mut self, label: impl Into<String>) -> Self {
        let label = label.into();
        if self.labels().all(|has| has != label) {
            self.other_labels.push(label);
        }
        self
    }

    /// The first label.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Every label, in the order in which they were given.
    pub fn labels(&self) -> impl Iterator<Item = &str> {
        std::iter::once(&self.label)
            .chain(&self.other_labels)
            .map(String::as_str)
    }
}

/// A relation of a graph: a label, an id, the ids of the two nodes that it
/// joins, and properties.
#[derive(Debug, Clone, PartialEq)]
pub struct Relation {
    label: String,
    id: String,
    from: String,
    to: String,
    properties: Properties,
}

impl Relation {
    /// A relation from the node `from` to the node `to`, with no properties
    /// yet.
    pub fn new(
        label: impl Into<String>,
        id: impl Into<String>,
        from: impl Into<String>,
        to: impl Into<String>,
    ) -> Self {
        Self {
            label: label.into(),
            id: id.into(),
            from: from.into(),
            to: to.into(),
            properties: Properties::default(),
        }
    }

    /// The label.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// The id of the node that the relation starts from.
    pub fn from_id(&self) -> &str {
        &self.from
    }

    /// The id of the node that the relation ends at.
    pub fn to_id(&self) -> &str {
        &self.to
    }
}

/// A row of a result: a key and properties.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    id: String,
    properties: Properties,
}

impl Row {
    /// A row with no properties yet. The key says which row a later change is
    /// about.
    pub fn new(key: impl Into<String>) -> Self {
        Self {
            id: key.into(),
            properties: Properties::default(),
        }
    }
}

fn to<T: DeserializeOwned>(id: &str, properties: &Properties) -> Result<T> {
    serde_json::from_value(serde_json::Value::Object(properties.plain()))
        .map_err(|error| Error::permanent(format!("`{id}`: {error}")))
}

/// The calls that read the properties of an item.
macro_rules! reads_properties {
    ($name:ident) => {
        impl $name {
            /// A property as a number. A large whole number can lose its last
            /// digits here, and not in [`Self::whole_number`].
            pub fn number(&self, name: &str) -> Option<f64> {
                self.get(name)?.number()
            }

            /// A property as a whole number. A number with a fraction, and one that
            /// does not fit, gives none.
            pub fn whole_number(&self, name: &str) -> Option<i64> {
                self.get(name)?.whole_number()
            }

            /// A property as text.
            pub fn text(&self, name: &str) -> Option<&str> {
                self.get(name)?.text()
            }

            /// A property that is true or false.
            pub fn boolean(&self, name: &str) -> Option<bool> {
                self.get(name)?.boolean()
            }

            /// A property as a date and time with its offset from UTC. One that
            /// has no offset gives none: read it with [`Self::to`].
            pub fn date_time(&self, name: &str) -> Option<DateTime<FixedOffset>> {
                self.get(name)?.date_time()
            }

            /// A property.
            pub fn get(&self, name: &str) -> Option<&Value> {
                self.properties().get(name)
            }

            /// The properties as a type of the author. A date is an RFC 3339 text
            /// here, so a field of a type of `chrono` takes it, and a `String` too.
            ///
            /// # Errors
            ///
            /// Returns a permanent error for properties that do not fit the type.
            pub fn to<T: DeserializeOwned>(&self) -> Result<T> {
                to(self.id(), self.properties())
            }
        }
    };
}

macro_rules! item_type {
    ($($name:ident)*) => {$(
        impl $name {
            /// Sets a property.
            #[must_use]
            pub fn set(mut self, name: &str, value: impl IntoValue) -> Self {
                self.properties.set(name, value.into_value());
                self
            }

            /// The id, which is the key for a row.
            pub fn id(&self) -> &str {
                &self.id
            }

            /// The properties.
            pub fn properties(&self) -> &Properties {
                &self.properties
            }
        }

        reads_properties!($name);

        impl From<$name> for Item {
            fn from(item: $name) -> Self {
                Self::$name(item)
            }
        }
    )*};
}
item_type!(Node Relation Row);

/// What a change is about.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    /// A node of a graph.
    Node(Node),
    /// A relation of a graph.
    Relation(Relation),
    /// A row of a result.
    Row(Row),
}

impl Item {
    /// The id, which is the key for a row.
    pub fn id(&self) -> &str {
        match self {
            Self::Node(node) => node.id(),
            Self::Relation(relation) => relation.id(),
            Self::Row(row) => row.id(),
        }
    }

    /// The label, which a row does not have: [`super::Record::row_label`] gives
    /// that of the rows of a record. It is the first one of a node, and
    /// [`Node::labels`] gives them all.
    pub fn label(&self) -> Option<&str> {
        match self {
            Self::Node(node) => Some(node.label()),
            Self::Relation(relation) => Some(relation.label()),
            Self::Row(_) => None,
        }
    }

    /// The properties.
    pub fn properties(&self) -> &Properties {
        match self {
            Self::Node(node) => node.properties(),
            Self::Relation(relation) => relation.properties(),
            Self::Row(row) => row.properties(),
        }
    }
}
reads_properties!(Item);

/// The changes of one record: what one cause changed.
pub type Changes = Vec<Change>;

/// One change: an item that is new, an item that has new contents, or the id
/// of an item that is gone. A clone shares the contents.
///
/// It has two written forms, and they never mix:
///
/// - In the state of a component each value keeps its type: a date comes back as a
///   date.
/// - Everywhere else, such as in what a reaction writes to a file, it is plain JSON
///   with a date as an RFC 3339 text. A change that is read from JSON has that text,
///   and no date.
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    contents: Arc<Contents>,
    /// Beside the contents, so that the graph fills it in and copies nothing.
    time: Option<SourceTime>,
}

#[derive(Debug, Clone, PartialEq)]
struct Contents {
    what: What,
    before: Option<Item>,
}

#[derive(Debug, Clone, PartialEq)]
enum What {
    Insert(Item),
    Update(Item),
    Delete(String),
}

impl Change {
    fn new(what: What) -> Self {
        Self {
            contents: Arc::new(Contents { what, before: None }),
            time: None,
        }
    }

    /// An item that is new.
    pub fn insert(item: impl Into<Item>) -> Self {
        Self::new(What::Insert(item.into()))
    }

    /// An item as it is now, whole.
    pub fn update(item: impl Into<Item>) -> Self {
        Self::new(What::Update(item.into()))
    }

    /// An item that is gone.
    pub fn delete(id: impl Into<String>) -> Self {
        Self::new(What::Delete(id.into()))
    }

    /// Adds the item as it was before the change.
    #[must_use]
    pub fn with_before(mut self, item: impl Into<Item>) -> Self {
        Arc::make_mut(&mut self.contents).before = Some(item.into());
        self
    }

    /// Sets the time of the change, when the outside gives one (Rule C8). A live
    /// change without a time gets the Graph Time of its push. Starting data without a
    /// time has the time 0, so that a new record always updates it (Rule B2). A condition
    /// over time in a query, such as `drasi.trueFor`, then counts it as true since the
    /// beginning, so a sender that knows the real time gives it here.
    #[must_use]
    pub fn at(mut self, time: SourceTime) -> Self {
        self.time = Some(time);
        self
    }

    /// The id of the item, which is the key for a row.
    pub fn id(&self) -> &str {
        match &self.contents.what {
            What::Insert(item) | What::Update(item) => item.id(),
            What::Delete(id) => id,
        }
    }

    /// Returns whether the item is new.
    pub fn is_insert(&self) -> bool {
        matches!(self.contents.what, What::Insert(_))
    }

    /// Returns whether the item is gone.
    pub fn is_delete(&self) -> bool {
        matches!(self.contents.what, What::Delete(_))
    }

    /// The item as it is after the change. A delete has none.
    pub fn item(&self) -> Option<&Item> {
        match &self.contents.what {
            What::Insert(item) | What::Update(item) => Some(item),
            What::Delete(_) => None,
        }
    }

    /// The item as it was before the change, when the sender gave it. It has the
    /// same calls as the change: `change.before()?.number("total")`.
    pub fn before(&self) -> Option<&Item> {
        self.contents.before.as_ref()
    }

    /// The time of the change (Rule C8). In a record that a component gets, every
    /// change has one: the time that the outside gave, else the Graph Time of the
    /// push, else 0 for starting data. A change that no push has taken yet may have
    /// none.
    pub fn time(&self) -> Option<SourceTime> {
        self.time
    }

    /// [`Item::number`] of the item after the change.
    pub fn number(&self, name: &str) -> Option<f64> {
        self.item()?.number(name)
    }

    /// [`Item::whole_number`] of the item after the change.
    pub fn whole_number(&self, name: &str) -> Option<i64> {
        self.item()?.whole_number(name)
    }

    /// [`Item::text`] of the item after the change.
    pub fn text(&self, name: &str) -> Option<&str> {
        self.item()?.text(name)
    }

    /// [`Item::boolean`] of the item after the change.
    pub fn boolean(&self, name: &str) -> Option<bool> {
        self.item()?.boolean(name)
    }

    /// [`Item::date_time`] of the item after the change.
    pub fn date_time(&self, name: &str) -> Option<DateTime<FixedOffset>> {
        self.item()?.date_time(name)
    }

    /// A property of the item after the change.
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.item()?.get(name)
    }

    /// The properties of the item after the change, as a type of the author:
    /// [`Item::to`].
    ///
    /// # Errors
    ///
    /// Returns a permanent error for a delete, and for properties that do not
    /// fit the type.
    pub fn to<T: DeserializeOwned>(&self) -> Result<T> {
        self.item()
            .ok_or_else(|| Error::permanent(format!("`{}` is deleted", self.id())))?
            .to()
    }
}

impl From<Change> for Changes {
    fn from(change: Change) -> Self {
        vec![change]
    }
}

/// The parts of an item that every form of it is written from.
struct Parts<'a> {
    label: Option<&'a str>,
    other_labels: &'a [String],
    id: &'a str,
    ends: Option<(&'a str, &'a str)>,
    properties: &'a Properties,
}

impl<'a> From<&'a Node> for Parts<'a> {
    fn from(node: &'a Node) -> Self {
        Self {
            label: Some(&node.label),
            other_labels: &node.other_labels,
            id: &node.id,
            ends: None,
            properties: &node.properties,
        }
    }
}

impl<'a> From<&'a Relation> for Parts<'a> {
    fn from(relation: &'a Relation) -> Self {
        Self {
            label: Some(&relation.label),
            other_labels: &[],
            id: &relation.id,
            ends: Some((&relation.from, &relation.to)),
            properties: &relation.properties,
        }
    }
}

impl<'a> From<&'a Row> for Parts<'a> {
    fn from(row: &'a Row) -> Self {
        Self {
            label: None,
            other_labels: &[],
            id: &row.id,
            ends: None,
            properties: &row.properties,
        }
    }
}

impl<'a> From<&'a Item> for Parts<'a> {
    fn from(item: &'a Item) -> Self {
        match item {
            Item::Node(node) => node.into(),
            Item::Relation(relation) => relation.into(),
            Item::Row(row) => row.into(),
        }
    }
}

impl Parts<'_> {
    /// Writes the entries of the item. The stored form has `values`, with the type
    /// of each value. The other one has `properties`, as plain JSON.
    fn write<M: SerializeMap>(
        &self,
        map: &mut M,
        stored: bool,
    ) -> std::result::Result<(), M::Error> {
        if let Some(label) = self.label {
            map.serialize_entry("label", label)?;
        }
        if !self.other_labels.is_empty() {
            map.serialize_entry("otherLabels", self.other_labels)?;
        }
        map.serialize_entry("id", self.id)?;
        if let Some((from, to)) = self.ends {
            map.serialize_entry("from", from)?;
            map.serialize_entry("to", to)?;
        }
        if stored {
            map.serialize_entry("values", self.properties)
        } else {
            map.serialize_entry("properties", self.properties)
        }
    }
}

macro_rules! written_as_parts {
    ($($name:ident)*) => {$(
        impl Serialize for $name {
            fn serialize<S: Serializer>(
                &self,
                serializer: S,
            ) -> std::result::Result<S::Ok, S::Error> {
                let stored = is_stored();
                let mut map = serializer.serialize_map(None)?;
                Parts::from(self).write(&mut map, stored)?;
                map.end()
            }
        }
    )*};
}
written_as_parts!(Node Relation Row Item);

impl Serialize for Change {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let stored = is_stored();
        let mut map = serializer.serialize_map(None)?;
        match &self.contents.what {
            What::Insert(item) => {
                map.serialize_entry("change", &Word::Insert)?;
                Parts::from(item).write(&mut map, stored)?;
            }
            What::Update(item) => {
                map.serialize_entry("change", &Word::Update)?;
                Parts::from(item).write(&mut map, stored)?;
            }
            What::Delete(id) => {
                map.serialize_entry("change", &Word::Delete)?;
                map.serialize_entry("id", id)?;
            }
        }
        if let Some(before) = &self.contents.before {
            map.serialize_entry("before", before)?;
        }
        if let Some(time) = &self.time {
            map.serialize_entry("time", time)?;
        }
        map.end()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Word {
    Insert,
    Update,
    Delete,
}

/// An item or a change as it was written.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Written {
    change: Option<Word>,
    label: Option<String>,
    #[serde(default, rename = "otherLabels")]
    other_labels: Vec<String>,
    id: String,
    from: Option<String>,
    to: Option<String>,
    properties: Option<serde_json::Map<String, serde_json::Value>>,
    values: Option<ElementPropertyMap>,
    before: Option<Item>,
    time: Option<SourceTime>,
}

impl Written {
    /// Reads it, and refuses the values of the form that is not wanted here: JSON
    /// from outside cannot make a typed value.
    fn read<'de, D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let stored = is_stored();
        let written = Self::deserialize(deserializer)?;
        let wrong = match stored {
            true => written.properties.is_some().then_some("properties"),
            false => written.values.is_some().then_some("values"),
        };
        match wrong {
            Some(name) => Err(written.no_such(name)),
            None => Ok(written),
        }
    }

    fn no_such<E: de::Error>(&self, name: &str) -> E {
        E::custom(format!("`{}`: there is no `{name}` here", self.id))
    }

    /// The id of an item that is gone, which has nothing else.
    fn into_id<E: de::Error>(self) -> std::result::Result<String, E> {
        let others = [
            ("label", self.label.is_some()),
            ("otherLabels", !self.other_labels.is_empty()),
            ("from", self.from.is_some()),
            ("to", self.to.is_some()),
            ("properties", self.properties.is_some()),
            ("values", self.values.is_some()),
        ];
        match others.iter().find(|(_, is_there)| *is_there) {
            Some((name, _)) => Err(self.no_such(name)),
            None => Ok(self.id),
        }
    }

    fn into_item<E: de::Error>(self) -> std::result::Result<Item, E> {
        let of_a_change = [
            ("change", self.change.is_some()),
            ("before", self.before.is_some()),
            ("time", self.time.is_some()),
        ];
        if let Some((name, _)) = of_a_change.iter().find(|(_, is_there)| *is_there) {
            return Err(self.no_such(name));
        }
        let mut properties = Properties::from(self.values.unwrap_or_default());
        for (name, value) in self.properties.iter().flatten() {
            let set = properties.set_from_outside(name, value);
            set.map_err(|error| E::custom(format!("`{name}`: {error}")))?;
        }
        let id = self.id;
        if !self.other_labels.is_empty() && (self.label.is_none() || self.from.is_some()) {
            return Err(E::custom(format!(
                "`{id}`: only a node with a `label` has `otherLabels`"
            )));
        }
        Ok(match (self.label, self.from, self.to) {
            (Some(label), None, None) => {
                let node = Node {
                    properties,
                    ..Node::new(label, id)
                };
                Item::Node(self.other_labels.into_iter().fold(node, Node::and_label))
            }
            (Some(label), Some(from), Some(to)) => Item::Relation(Relation {
                label,
                id,
                from,
                to,
                properties,
            }),
            (None, None, None) => Item::Row(Row { id, properties }),
            _ => {
                return Err(E::custom(format!(
                    "`{id}`: a relation has `label`, `from` and `to`"
                )))
            }
        })
    }
}

impl<'de> Deserialize<'de> for Item {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        Written::read(deserializer)?.into_item()
    }
}

macro_rules! read_as_item {
    ($($name:ident $what:literal)*) => {$(
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(
                deserializer: D,
            ) -> std::result::Result<Self, D::Error> {
                match Item::deserialize(deserializer)? {
                    Item::$name(item) => Ok(item),
                    other => Err(de::Error::custom(format!("`{}` is not {}", other.id(), $what))),
                }
            }
        }
    )*};
}
read_as_item!(Node "a node" Relation "a relation" Row "a row");

impl<'de> Deserialize<'de> for Change {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let mut written = Written::read(deserializer)?;
        let before = written.before.take();
        let time = written.time.take();
        let what = match written.change.take() {
            Some(Word::Insert) => What::Insert(written.into_item()?),
            Some(Word::Update) => What::Update(written.into_item()?),
            Some(Word::Delete) => What::Delete(written.into_id()?),
            None => return Err(de::Error::missing_field("change")),
        };
        Ok(Self {
            contents: Arc::new(Contents { what, before }),
            time,
        })
    }
}
