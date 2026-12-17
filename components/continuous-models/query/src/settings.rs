// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

// @generated from this plugin's configuration schemas by `drasi_plugin_sdk::settings::check`.
// Do not edit: change the schema, then run this crate's tests, which rewrite the file.
// Digest: df8a25c146002aad

//! The settings of this plugin's kinds as Rust structs, for DrasiLib's builder
//! (`with_source`, `with_continuous_model`, `with_reaction`).
//!
//! - [`ContinuousQuery`]: `drasi.continuous-model/query`, a continuous model

use drasi_plugin_sdk::contracts::definition::Entry;
use drasi_plugin_sdk::settings::serde::{Serialize, Serializer};
use drasi_plugin_sdk::settings::Writer;

/// The settings of a continuous model of kind `drasi.continuous-model/query`,
/// version 1, for DrasiLib's `with_continuous_model`.
///
/// A field left at its default is not written, so the plugin's default applies.
/// `entry()` gives the entry, for what has no field here: a reference such as
/// `${param:name}` in a setting that is not text, the component's store, or
/// whether it starts.
#[derive(Debug, Clone, PartialEq)]
pub struct ContinuousQuery {
    /// Synthetic joins between input labels.
    pub joins: Option<Vec<drasi_plugin_sdk::settings::Value>>,
    /// Query language: cypher (default) or gql.
    pub language: Option<String>,
    /// Input-local middleware applied before evaluation.
    pub middleware: Option<Vec<drasi_plugin_sdk::settings::Value>>,
    /// Committed outputs retained for replay and restart delivery.
    ///
    /// Default: `1000`.
    pub outbox_capacity: u64,
    /// The continuous query text.
    pub query: String,
    /// Recovery policy for retained state that cannot be reused: strict (default)
    /// or autoReset.
    pub recovery: Option<String>,
    /// Reset retained state when the configuration changed.
    pub reset_configuration: Option<bool>,
    /// Result dataset settings, such as its label.
    pub result: Option<drasi_plugin_sdk::settings::Value>,
    /// Limits for complete source transactions (maxChanges, maxBytes,
    /// maxDurationMs); they require atomic publication on a persistent store.
    pub source_transactions: Option<ContinuousQuerySourceTransactions>,
}

impl ContinuousQuery {
    /// The kind these settings are of.
    pub const KIND: &str = "drasi.continuous-model/query";
    /// The version of the kind this struct was generated from.
    pub const VERSION: &str = "1";

    /// Returns the settings with the required ones as given and the others at
    /// their defaults.
    pub fn new(query: impl Into<String>) -> Self {
        Self {
            joins: None,
            language: None,
            middleware: None,
            outbox_capacity: 1000,
            query: query.into(),
            recovery: None,
            reset_configuration: None,
            result: None,
            source_transactions: None,
        }
    }

    /// Returns the entry of these settings, to set what has no field here:
    /// `setting(key, value)` for a reference, `state_store` or `auto_start`.
    pub fn entry(self) -> Entry {
        Entry::kind(Self::KIND).version(Self::VERSION).config(self)
    }

    /// Returns the entry of these settings with the input `producer`: a
    /// producer's name, or `name.port`. Add further inputs to the entry.
    pub fn input(self, producer: impl Into<String>) -> Entry {
        self.entry().input(producer)
    }
}

impl Serialize for ContinuousQuery {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut settings = Writer::new(serializer)?;
        settings.optional("joins", &self.joins)?;
        settings.optional("language", &self.language)?;
        settings.optional("middleware", &self.middleware)?;
        settings.unless("outboxCapacity", &self.outbox_capacity, &1000)?;
        settings.required("query", &self.query)?;
        settings.optional("recovery", &self.recovery)?;
        settings.optional("resetConfiguration", &self.reset_configuration)?;
        settings.optional("result", &self.result)?;
        settings.optional("sourceTransactions", &self.source_transactions)?;
        settings.end()
    }
}

impl From<ContinuousQuery> for Entry {
    fn from(settings: ContinuousQuery) -> Self {
        settings.entry()
    }
}

/// The `sourceTransactions` setting of [`ContinuousQuery`].
#[derive(Debug, Clone, PartialEq)]
pub struct ContinuousQuerySourceTransactions {
    /// Most bytes in one transaction.
    pub max_bytes: i64,
    /// Most changes in one transaction.
    pub max_changes: i64,
    /// Longest a transaction stays open, in milliseconds.
    pub max_duration_ms: i64,
}

impl ContinuousQuerySourceTransactions {
    /// Returns the settings with the required ones as given and the others at
    /// their defaults.
    pub fn new(max_bytes: i64, max_changes: i64, max_duration_ms: i64) -> Self {
        Self {
            max_bytes,
            max_changes,
            max_duration_ms,
        }
    }
}

impl Serialize for ContinuousQuerySourceTransactions {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut settings = Writer::new(serializer)?;
        settings.required("maxBytes", &self.max_bytes)?;
        settings.required("maxChanges", &self.max_changes)?;
        settings.required("maxDurationMs", &self.max_duration_ms)?;
        settings.end()
    }
}
