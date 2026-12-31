// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! [`Query`]: a short writer of a Continuous Query's definition entry, and
//! [`IntoEntry`]: what the builder and the shortcuts of [`DrasiLib`] take
//! as a component.
//!
//! [`DrasiLib`]: crate::DrasiLib

use crate::application::{supplied::SuppliedObject, Function, OnChange};
use crate::builder::{Bootstrap, Entry};
use crate::config::{ComponentId, QueryJoinConfig};
use crate::definition::{ComponentEntry, InputEntry, InputSettings, ObjectEntry, TransformEntry};

/// The kind of the query plugin's Continuous Query.
const QUERY_KIND: &str = "drasi.continuous-model/query";

/// The definition entry of a Continuous Query: a continuous model of the
/// query plugin's kind, `drasi.continuous-model/query`, with its query text
/// and language. The name is given where the entry is used:
///
/// ```
/// use drasi_lib::{DrasiLib, Query};
///
/// let builder = DrasiLib::builder().with_continuous_model(
///     "big-orders",
///     Query::cypher("MATCH (o:Order) WHERE o.total > 1000 RETURN o.id AS id, o.total AS total")
///         .input("orders")
///         .state_store("disk"),
/// );
/// # let _ = builder;
/// ```
///
/// The common settings have their own methods; any other setting of the
/// query plugin is written with [`setting`](Self::setting), or with the
/// plugin's generated settings struct
/// (`drasi_continuous_model_query::ContinuousQuery`) in place of this
/// writer.
#[derive(Debug, Clone)]
#[must_use]
pub struct Query {
    entry: Entry,
}

impl Query {
    /// An openCypher query with this text.
    pub fn cypher(text: impl Into<String>) -> Self {
        Self::new(text.into(), "cypher")
    }

    /// A GQL (ISO/IEC 39075) query with this text.
    pub fn gql(text: impl Into<String>) -> Self {
        Self::new(text.into(), "gql")
    }

    fn new(text: String, language: &str) -> Self {
        Self {
            entry: Entry::kind(QUERY_KIND)
                .setting("query", text)
                .setting("language", language),
        }
    }

    /// Adds an input: the name of a producer. Inputs are read in
    /// the order they are added.
    pub fn input(mut self, producer: impl Into<String>) -> Self {
        self.entry = self.entry.input(producer);
        self
    }

    /// Sets what changes the records of an input before the query reads them, in this
    /// order (`ports.<input>.transforms`). `input` is the name of the IN port: the name of
    /// the component that it reads, or the `toPort` of the input.
    ///
    /// ```
    /// use drasi_lib::{definition::TransformEntry, Query};
    /// use serde_json::json;
    ///
    /// # fn main() -> Result<(), serde_json::Error> {
    /// let total: TransformEntry = serde_json::from_value(json!({
    ///     "kind": "promote",
    ///     "config": { "mappings": [{ "path": "$.price.total", "targetName": "total" }] },
    /// }))?;
    /// let query = Query::cypher("MATCH (o:Order) WHERE o.total > 1000 RETURN o.total AS total")
    ///     .input("orders")
    ///     .transforms("orders", [total]);
    /// # let _ = query;
    /// # Ok(())
    /// # }
    /// ```
    pub fn transforms(
        mut self,
        input: impl Into<String>,
        transforms: impl IntoIterator<Item = TransformEntry>,
    ) -> Self {
        self.entry = self.entry.edit(|entry| {
            let port = entry.ports.entry(input.into()).or_default();
            port.transforms = transforms.into_iter().collect();
        });
        self
    }

    /// Sets the state store that keeps the query's data. Default: the
    /// definition's `defaults.stateStore`, else `memory`. A logged graph refuses it: there
    /// every query is in the store that `graph` names.
    pub fn state_store(mut self, store: impl Into<String>) -> Self {
        self.entry = self.entry.state_store(store);
        self
    }

    /// Sets whether the query starts with the instance. Default: `true`.
    pub fn auto_start(mut self, auto_start: bool) -> Self {
        self.entry = self.entry.auto_start(auto_start);
        self
    }

    /// Sets the query plugin's setting `key`, as its schema spells it.
    pub fn setting(mut self, key: impl Into<String>, value: impl serde::Serialize) -> Self {
        self.entry = self.entry.setting(key, value);
        self
    }

    /// Sets the synthetic joins between input labels (the setting `joins`):
    /// each join names a relation of the query and the `{label, property}`
    /// pairs whose equal values relate two nodes.
    pub fn joins(self, joins: impl IntoIterator<Item = QueryJoinConfig>) -> Self {
        self.setting("joins", joins.into_iter().collect::<Vec<_>>())
    }

    /// Sets the node label of the query's result rows (the setting
    /// `result.label`). Default: `Result`.
    pub fn result_label(self, label: impl Into<String>) -> Self {
        self.setting("result", serde_json::json!({ "label": label.into() }))
    }

    /// Adds an input written as a map: the producer and its port, the
    /// size of its buffer and the query's settings for this input.
    pub fn input_with(mut self, input: InputSettings) -> Self {
        self.entry = self
            .entry
            .edit(|entry| entry.inputs.push(InputEntry::Map(input)));
        self
    }

    /// Sets what the query starts from. Default: [`Bootstrap::Inputs`].
    pub fn bootstrap(mut self, bootstrap: Bootstrap) -> Self {
        self.entry = self.entry.bootstrap(bootstrap);
        self
    }

    /// Gives the query this component ID. An ID the instance does not have
    /// yet needs `instance.allowExternalComponentIds`.
    pub fn id(mut self, id: ComponentId) -> Self {
        self.entry = self.entry.edit(|entry| entry.id = Some(id));
        self
    }
}

impl From<Query> for Entry {
    fn from(query: Query) -> Self {
        query.entry
    }
}

/// A component as the builder's role methods and the shortcuts of
/// [`crate::DrasiLib`] take it: an [`Entry`] (or anything that converts
/// into one, such as [`Query`] or a plugin's settings struct), an
/// [`OnChange`], which has the function of the program beside its entry, or an
/// [`ObjectEntry`], which has an object that the program built.
///
/// `Way` is there for the compiler, which finds it by itself: an [`ObjectEntry`] is no
/// [`Entry`], and never becomes one.
pub trait IntoEntry<Way = FromEntry> {
    /// The entry, and what the program gives beside it.
    fn into_entry(self) -> WrittenEntry;
}

/// The `Way` of an entry of a definition ([`IntoEntry`]).
#[derive(Debug)]
pub struct FromEntry;

/// The `Way` of an object of the program ([`IntoEntry`]).
#[derive(Debug)]
pub struct FromObject;

/// An entry with what the program gives beside it ([`IntoEntry`]).
#[derive(Debug)]
pub struct WrittenEntry {
    /// The entry, or the problem found while it was written.
    pub(crate) entry: Result<ComponentEntry, String>,
    pub(crate) beside: Option<Beside>,
}

/// Code of the program that a component runs, and no definition has.
pub(crate) enum Beside {
    Function(Function),
    Object(SuppliedObject),
}

impl std::fmt::Debug for Beside {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Function(_) => formatter.write_str("Function"),
            Self::Object(object) => object.fmt(formatter),
        }
    }
}

impl<T: Into<Entry>> IntoEntry for T {
    fn into_entry(self) -> WrittenEntry {
        WrittenEntry {
            entry: self.into().into_component_entry(),
            beside: None,
        }
    }
}

impl IntoEntry for OnChange {
    fn into_entry(self) -> WrittenEntry {
        WrittenEntry {
            entry: self.entry.into_component_entry(),
            beside: Some(Beside::Function(self.function)),
        }
    }
}

impl IntoEntry<FromObject> for ObjectEntry {
    fn into_entry(self) -> WrittenEntry {
        let (entry, component, object) = self.into_parts();
        let entry = entry.into_component_entry();
        let object = entry.and_then(|entry| Ok((entry, SuppliedObject::new(component, object)?)));
        match object {
            Ok((entry, object)) => WrittenEntry {
                entry: Ok(entry),
                beside: Some(Beside::Object(object)),
            },
            Err(problem) => WrittenEntry {
                entry: Err(problem),
                beside: None,
            },
        }
    }
}
