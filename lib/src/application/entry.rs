// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! [`ApplicationEntry`]: the entry of an application component together
//! with the code that builds it, so that a program names the component
//! once; [`on_change`] and [`on_input`], which make the program itself the
//! reaction of a Continuous Query; and [`input`], which makes it a source.

use std::future::Future;
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex};

use drasi_contracts::sync::MutexExt as _;
use drasi_core::models::{ElementPropertyMap, SourceChange};

use crate::application::{
    ApplicationConstructor, ApplicationContext, ApplicationReaction, ApplicationSource,
    ApplicationSourceHandle, RowChange,
};
use crate::builder::Entry;
use crate::definition::{Completion, ComponentEntry};
use crate::graph::{ConstructedComponent, GraphChangeCodec, InputEnvelope, QueryChangeCodec};

/// The kind of an application reaction.
const REACTION_KIND: &str = "drasi.reaction/application";
/// The kind of an application source.
const SOURCE_KIND: &str = "drasi.source/application";

/// The entry of an application component (`kind: drasi.<role>/application`)
/// and the code that builds it. The builder's role methods
/// ([`crate::DrasiLibBuilder::with_reaction`] and the others) and the
/// shortcuts ([`crate::DrasiLib::add_reaction`], [`crate::DrasiLib::add_source`])
/// take it, and give DrasiLib the code under the component's name, as
/// [`crate::DrasiLib::supply_application_component`] does.
#[must_use]
#[derive(Clone)]
pub struct ApplicationEntry {
    entry: Entry,
    code: Arc<dyn ApplicationConstructor>,
}

impl std::fmt::Debug for ApplicationEntry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ApplicationEntry")
            .field("entry", &self.entry)
            .finish_non_exhaustive()
    }
}

impl ApplicationEntry {
    /// An application reaction built by `constructor` that completes each
    /// input when it has handled it (`completion: handled`).
    pub fn reaction(constructor: impl ApplicationConstructor) -> Self {
        Self {
            entry: Entry::from(ComponentEntry {
                kind: REACTION_KIND.into(),
                completion: Some(Completion::Handled),
                ..ComponentEntry::default()
            }),
            code: Arc::new(constructor),
        }
    }

    /// An application source built by `constructor`.
    pub fn source(constructor: impl ApplicationConstructor) -> Self {
        Self {
            entry: Entry::kind(SOURCE_KIND),
            code: Arc::new(constructor),
        }
    }

    /// Adds an input: a producer's name, or `name.port`.
    pub fn input(mut self, producer: impl Into<String>) -> Self {
        self.entry = self.entry.input(producer);
        self
    }

    /// Sets the component's state store.
    pub fn state_store(mut self, store: impl Into<String>) -> Self {
        self.entry = self.entry.state_store(store);
        self
    }

    /// Sets whether the component starts with the instance. Default: `true`.
    pub fn auto_start(mut self, auto_start: bool) -> Self {
        self.entry = self.entry.auto_start(auto_start);
        self
    }

    /// Makes the reaction's inputs snapshot inputs: at every start the
    /// reaction gets the current rows of each input first, then the changes
    /// after them. [`on_change`] hands the current rows to its handler as
    /// [`RowChange::Added`]; [`on_input`] hands their envelopes on the
    /// input's bootstrap port. Without it, a reaction gets changes only.
    pub fn with_starting_rows(mut self) -> Self {
        self.code = Arc::new(StartingRows(self.code));
        self
    }

    /// The entry and the code.
    pub(crate) fn into_parts(self) -> (Entry, Arc<dyn ApplicationConstructor>) {
        (self.entry, self.code)
    }
}

/// An application reaction that hands each change of a row of its
/// Continuous Query inputs to `handler`, read as a `T` (a struct that
/// derives `serde::Deserialize`, or `serde_json::Value`).
///
/// The reaction receives changes only, from its start on, unless it is
/// made [`with_starting_rows`](ApplicationEntry::with_starting_rows): then
/// each start first hands the handler every current row as
/// [`RowChange::Added`]. It completes an input when the handler returns
/// `Ok` for each of its changes; an error fails the delivery, which the
/// graph tries again.
///
/// ```no_run
/// use drasi_lib::application::{on_change, RowChange};
/// use drasi_lib::{DrasiLib, Query};
///
/// #[derive(serde::Deserialize)]
/// struct BigOrder { id: String, total: f64 }
///
/// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
/// let lib = DrasiLib::builder()
///     .with_continuous_model("big-orders",
///         Query::cypher("MATCH (o:Order) WHERE o.total > 1000 RETURN o.id AS id, o.total AS total")
///             .input("orders"))
///     .with_reaction("email", on_change(|change: RowChange<BigOrder>| async move {
///         if let RowChange::Added(order) = change {
///             println!("{} {}", order.id, order.total);
///         }
///         Ok(())
///     }).input("big-orders"))
///     .build()
///     .await?;
/// # Ok(())
/// # }
/// ```
pub fn on_change<T, F, Fut>(handler: F) -> ApplicationEntry
where
    T: serde::de::DeserializeOwned + Send + 'static,
    F: Fn(RowChange<T>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
{
    let handler = Arc::new(handler);
    on_input(move |input: InputEnvelope| {
        let handler = handler.clone();
        async move {
            for change in row_changes::<T>(&input)? {
                handler(change).await?;
            }
            Ok(())
        }
    })
}

/// An application reaction that hands each input envelope to `handler` as
/// it arrives. [`on_change`] reads the envelopes of a Continuous Query for
/// the program; this is for a program that reads them itself.
pub fn on_input<F, Fut>(handler: F) -> ApplicationEntry
where
    F: Fn(InputEnvelope) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
{
    let handler = Arc::new(handler);
    ApplicationEntry::reaction(move |context: ApplicationContext| {
        let handler = handler.clone();
        let reaction = ApplicationReaction::callback_for(&context, move |input| handler(input))?;
        Ok(ConstructedComponent::reaction(Box::new(reaction)))
    })
}

/// The row changes of one input envelope: the current rows of a starting
/// state (an input port other than `in`) as added rows, else the changes
/// of the query's result.
fn row_changes<T: serde::de::DeserializeOwned>(
    input: &InputEnvelope,
) -> anyhow::Result<Vec<RowChange<T>>> {
    if input.port.as_str() == "in" {
        let result = QueryChangeCodec::to_query_result(&input.envelope)?;
        return Ok(RowChange::<T>::from_result(result)?);
    }
    let mut rows = Vec::new();
    for change in GraphChangeCodec::decode_changes(&input.envelope)? {
        if let SourceChange::Insert { element } | SourceChange::Replace { element } = change {
            let row = serde_json::Value::Object(serde_json::Map::from(element.properties()));
            rows.push(RowChange::Added(serde_json::from_value(row)?));
        }
    }
    Ok(rows)
}

/// The constructor of a reaction with snapshot inputs.
struct StartingRows(Arc<dyn ApplicationConstructor>);

impl ApplicationConstructor for StartingRows {
    fn construct(&self, context: ApplicationContext) -> anyhow::Result<ConstructedComponent> {
        self.0.construct(context)
    }

    fn snapshot_input(&self) -> bool {
        true
    }
}

/// An application source that the program feeds through an
/// [`ApplicationInput`], with room for `capacity` changes that the graph
/// has not taken yet (at least 1). Returns the source's entry and its
/// input, so the program writes no constructor:
///
/// ```no_run
/// use drasi_lib::application::{self, PropertyMapBuilder};
/// use drasi_lib::DrasiLib;
///
/// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
/// let (orders, input) = application::input(1024);
/// let lib = DrasiLib::builder().with_source("orders", orders).build().await?;
/// lib.start().await?;
/// input
///     .send_node_insert("o1", vec!["Order"], PropertyMapBuilder::new().with_integer("total", 1500).build())
///     .await?;
/// # Ok(())
/// # }
/// ```
pub fn input(capacity: usize) -> (ApplicationEntry, ApplicationInput) {
    let input = ApplicationInput::default();
    let current = input.current.clone();
    let entry = ApplicationEntry::source(move |context: ApplicationContext| {
        let capacity = NonZeroUsize::new(capacity).ok_or_else(|| {
            anyhow::anyhow!("an application input needs a capacity of at least 1")
        })?;
        let (source, handle) = ApplicationSource::channel_for(&context, capacity)?;
        *current.lock_recover() = Some(handle);
        Ok(ConstructedComponent::source(Box::new(source)))
    });
    (entry, input)
}

/// The program's side of an application source made by [`input`]. It
/// sends to the source the graph built last: a source that is built again
/// (after a failure, or an update that needs a new object) gets the
/// changes sent after it was built. A send before the source is built, or
/// after it is removed, is an error.
#[derive(Clone, Default)]
pub struct ApplicationInput {
    current: Arc<Mutex<Option<ApplicationSourceHandle>>>,
}

impl std::fmt::Debug for ApplicationInput {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ApplicationInput")
            .finish_non_exhaustive()
    }
}

impl ApplicationInput {
    fn handle(&self) -> crate::Result<ApplicationSourceHandle> {
        self.current.lock_recover().clone().ok_or_else(|| {
            crate::DrasiError::invalid_state("the application input's source is not built yet")
        })
    }

    /// Sends a raw source change.
    ///
    /// # Errors
    ///
    /// The source is not built, or it no longer receives.
    pub async fn send(&self, change: SourceChange) -> crate::Result<()> {
        self.handle()?.send(change).await
    }

    /// Inserts a node.
    ///
    /// # Errors
    ///
    /// As for [`send`](Self::send).
    pub async fn send_node_insert(
        &self,
        element_id: impl Into<Arc<str>>,
        labels: Vec<impl Into<Arc<str>>>,
        properties: ElementPropertyMap,
    ) -> crate::Result<()> {
        self.handle()?
            .send_node_insert(element_id, labels, properties)
            .await
    }

    /// Updates a node.
    ///
    /// # Errors
    ///
    /// As for [`send`](Self::send).
    pub async fn send_node_update(
        &self,
        element_id: impl Into<Arc<str>>,
        labels: Vec<impl Into<Arc<str>>>,
        properties: ElementPropertyMap,
    ) -> crate::Result<()> {
        self.handle()?
            .send_node_update(element_id, labels, properties)
            .await
    }

    /// Deletes a node or a relation.
    ///
    /// # Errors
    ///
    /// As for [`send`](Self::send).
    pub async fn send_delete(
        &self,
        element_id: impl Into<Arc<str>>,
        labels: Vec<impl Into<Arc<str>>>,
    ) -> crate::Result<()> {
        self.handle()?.send_delete(element_id, labels).await
    }

    /// Inserts a relation from `start_node_id` to `end_node_id`.
    ///
    /// # Errors
    ///
    /// As for [`send`](Self::send).
    pub async fn send_relation_insert(
        &self,
        element_id: impl Into<Arc<str>>,
        labels: Vec<impl Into<Arc<str>>>,
        properties: ElementPropertyMap,
        start_node_id: impl Into<Arc<str>>,
        end_node_id: impl Into<Arc<str>>,
    ) -> crate::Result<()> {
        self.handle()?
            .send_relation_insert(element_id, labels, properties, start_node_id, end_node_id)
            .await
    }

    /// Sends several changes in order.
    ///
    /// # Errors
    ///
    /// As for [`send`](Self::send).
    pub async fn send_batch(&self, changes: Vec<SourceChange>) -> crate::Result<()> {
        self.handle()?.send_batch(changes).await
    }
}
