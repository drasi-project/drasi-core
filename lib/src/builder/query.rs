// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! [`Query`]: a short writer of a Continuous Query's definition entry, and
//! [`IntoEntry`]: what the builder and the shortcuts of [`DrasiLib`] take
//! as a component.
//!
//! [`DrasiLib`]: crate::DrasiLib

use std::sync::Arc;

use drasi_core::models::SourceMiddlewareConfig;

use crate::application::{ApplicationConstructor, ApplicationEntry};
use crate::builder::Entry;
use crate::config::{ComponentId, QueryJoinConfig, RecoveryPolicy};
use crate::definition::{
    BootstrapEntry, BootstrapMode, BootstrapProvider, InputEntry, InputSettings, PluginConfig,
};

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

    /// Adds an input: a producer's name, or `name.port`. Inputs are read in
    /// the order they are added.
    pub fn input(mut self, producer: impl Into<String>) -> Self {
        self.entry = self.entry.input(producer);
        self
    }

    /// Sets the state store that keeps the query's data. Default: the
    /// definition's `defaults.stateStore`, else `memory`.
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

    /// Sets the middleware the inputs' pipelines name (the setting
    /// `middleware`). Name a pipeline with [`input_pipeline`](Self::input_pipeline).
    pub fn middleware(self, middleware: impl IntoIterator<Item = SourceMiddlewareConfig>) -> Self {
        self.setting("middleware", middleware.into_iter().collect::<Vec<_>>())
    }

    /// Sets the node label of the query's result rows (the setting
    /// `result.label`). Default: `Result`.
    pub fn result_label(self, label: impl Into<String>) -> Self {
        self.setting("result", serde_json::json!({ "label": label.into() }))
    }

    /// Adds an input whose changes pass through the named middleware, in
    /// order, before the query reads them: a producer's name, or
    /// `name.port`, and the names of entries of [`middleware`](Self::middleware).
    pub fn input_pipeline(
        self,
        producer: impl Into<String>,
        pipeline: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        let pipeline: Vec<String> = pipeline.into_iter().map(Into::into).collect();
        let mut config = PluginConfig::new();
        config.insert("pipeline".into(), serde_json::json!(pipeline));
        self.input_with(InputSettings {
            from: producer.into(),
            config: Some(config),
            ..InputSettings::default()
        })
    }

    /// Adds an input written as a map: the producer and its port, the
    /// query's settings for this input (`nodes`, `relations`, `pipeline`),
    /// whether it supplies starting state (`initial_state`) and the pipe
    /// that delivers it (for example its `capacity`).
    pub fn input_with(mut self, input: InputSettings) -> Self {
        self.entry = self
            .entry
            .edit(|entry| entry.inputs.push(InputEntry::Map(input)));
        self
    }

    /// Sets whether the query takes the current state of its inputs before
    /// their changes (`bootstrap: inputs`, the default) or starts empty
    /// (`bootstrap: none`). One input can say otherwise with `initial_state`
    /// in [`input_with`](Self::input_with).
    pub fn bootstrap(mut self, from_inputs: bool) -> Self {
        let mode = if from_inputs {
            BootstrapMode::Inputs
        } else {
            BootstrapMode::None
        };
        self.entry = self
            .entry
            .edit(|entry| entry.bootstrap = Some(BootstrapEntry::Mode(mode)));
        self
    }

    /// Takes the query's starting state from the bootstrap provider `name`,
    /// an entry of the definition's `bootstrapProviders`.
    pub fn bootstrap_provider(mut self, name: impl Into<String>) -> Self {
        let provider = BootstrapProvider {
            provider: name.into(),
            pipe: None,
        };
        self.entry = self
            .entry
            .edit(|entry| entry.bootstrap = Some(BootstrapEntry::Provider(provider)));
        self
    }

    /// Sets what happens to retained state that cannot be reused (the
    /// setting `recovery`). Default: [`RecoveryPolicy::Strict`].
    pub fn recovery(self, policy: RecoveryPolicy) -> Self {
        let value = match policy {
            RecoveryPolicy::Strict => "strict",
            RecoveryPolicy::AutoReset => "autoReset",
        };
        self.setting("recovery", value)
    }

    /// Sets how many committed outputs the query keeps for replay and
    /// restart delivery (the setting `outboxCapacity`). Default: 1000.
    pub fn outbox_capacity(self, capacity: u64) -> Self {
        self.setting("outboxCapacity", capacity)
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
/// into one, such as [`Query`] or a plugin's settings struct), or an
/// [`ApplicationEntry`], which carries the code that builds the component
/// beside its entry.
pub trait IntoEntry {
    /// The entry, and the code of an application component.
    fn into_entry(self) -> (Entry, Option<Arc<dyn ApplicationConstructor>>);
}

impl<T: Into<Entry>> IntoEntry for T {
    fn into_entry(self) -> (Entry, Option<Arc<dyn ApplicationConstructor>>) {
        (self.into(), None)
    }
}

impl IntoEntry for ApplicationEntry {
    fn into_entry(self) -> (Entry, Option<Arc<dyn ApplicationConstructor>>) {
        let (entry, code) = self.into_parts();
        (entry, Some(code))
    }
}
