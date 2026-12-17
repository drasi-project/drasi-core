// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

// @generated from this plugin's configuration schemas by `drasi_plugin_sdk::settings::check`.
// Do not edit: change the schema, then run this crate's tests, which rewrite the file.
// Digest: b18e276fda687397

//! The settings of this plugin's kinds as Rust structs, for DrasiLib's builder
//! (`with_source`, `with_continuous_model`, `with_reaction`).
//!
//! - [`WarehouseFeedSource`]: `stockroom.source/warehouse-feed`, a source
//! - [`ReorderNotifierReaction`]: `stockroom.reaction/reorder-notifier`, a reaction
//! - [`ContinuousReorderPriority`]: `stockroom.continuous-model/reorder-priority`, a continuous model
//! - [`ContinuousStoredPriority`]: `stockroom.continuous-model/stored-priority`, a continuous model
//! - [`ReorderListReaction`]: `stockroom.reaction/reorder-list`, a reaction
//! - [`TrackedNotifierReaction`]: `stockroom.reaction/tracked-notifier`, a reaction

use drasi_plugin_sdk::contracts::definition::Entry;
use drasi_plugin_sdk::settings::serde::{Serialize, Serializer};
use drasi_plugin_sdk::settings::Writer;

/// The settings of a source of kind `stockroom.source/warehouse-feed`, version
/// 1, for DrasiLib's `with_source`.
///
/// A field left at its default is not written, so the plugin's default applies.
/// `entry()` gives the entry, for what has no field here: a reference such as
/// `${param:name}` in a setting that is not text, the component's store, or
/// whether it starts.
#[derive(Debug, Clone, PartialEq)]
pub struct WarehouseFeedSource {
    /// The warehouse's stock file: a JSON array of products.
    pub path: String,
    /// How often the file is read, in milliseconds.
    ///
    /// Default: `500`.
    pub poll_interval_ms: u64,
    /// Publish only this warehouse's products.
    ///
    /// Default: every warehouse.
    pub warehouse: Option<String>,
}

impl WarehouseFeedSource {
    /// The kind these settings are of.
    pub const KIND: &str = "stockroom.source/warehouse-feed";
    /// The version of the kind this struct was generated from.
    pub const VERSION: &str = "1";

    /// Returns the settings with the required ones as given and the others at
    /// their defaults.
    pub fn new(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            poll_interval_ms: 500,
            warehouse: None,
        }
    }

    /// Returns the entry of these settings, to set what has no field here:
    /// `setting(key, value)` for a reference, `state_store` or `auto_start`.
    pub fn entry(self) -> Entry {
        Entry::kind(Self::KIND).version(Self::VERSION).config(self)
    }
}

impl Serialize for WarehouseFeedSource {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut settings = Writer::new(serializer)?;
        settings.required("path", &self.path)?;
        settings.unless("pollIntervalMs", &self.poll_interval_ms, &500)?;
        settings.optional("warehouse", &self.warehouse)?;
        settings.end()
    }
}

impl From<WarehouseFeedSource> for Entry {
    fn from(settings: WarehouseFeedSource) -> Self {
        settings.entry()
    }
}

/// The settings of a reaction of kind `stockroom.reaction/reorder-notifier`,
/// version 1, for DrasiLib's `with_reaction`.
///
/// A field left at its default is not written, so the plugin's default applies.
/// `entry()` gives the entry, for what has no field here: a reference such as
/// `${param:name}` in a setting that is not text, the component's store, or
/// whether it starts.
#[derive(Debug, Clone, PartialEq)]
pub struct ReorderNotifierReaction {
    /// What the graph does with an input the destination can never accept: stall
    /// records a terminal failure on the reaction and delivers nothing more until
    /// an operator acts; skip logs the input, counts it on the reaction and
    /// continues with the next input. Transient failures are always retried in
    /// place.
    ///
    /// Default: `"stall"`.
    pub on_permanent_failure: ReorderNotifierReactionOnPermanentFailure,
    /// The supplier's order file; each reorder is appended as one line.
    pub path: String,
}

impl ReorderNotifierReaction {
    /// The kind these settings are of.
    pub const KIND: &str = "stockroom.reaction/reorder-notifier";
    /// The version of the kind this struct was generated from.
    pub const VERSION: &str = "1";

    /// Returns the settings with the required ones as given and the others at
    /// their defaults.
    pub fn new(path: impl Into<String>) -> Self {
        Self {
            on_permanent_failure: ReorderNotifierReactionOnPermanentFailure::Stall,
            path: path.into(),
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

impl Serialize for ReorderNotifierReaction {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut settings = Writer::new(serializer)?;
        settings.unless(
            "onPermanentFailure",
            &self.on_permanent_failure,
            &ReorderNotifierReactionOnPermanentFailure::Stall,
        )?;
        settings.required("path", &self.path)?;
        settings.end()
    }
}

impl From<ReorderNotifierReaction> for Entry {
    fn from(settings: ReorderNotifierReaction) -> Self {
        settings.entry()
    }
}

/// The values of the `onPermanentFailure` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum ReorderNotifierReactionOnPermanentFailure {
    /// `stall`
    Stall,
    /// `skip`
    Skip,
}

impl ReorderNotifierReactionOnPermanentFailure {
    /// Returns the value as the setting spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stall => "stall",
            Self::Skip => "skip",
        }
    }
}

impl Serialize for ReorderNotifierReactionOnPermanentFailure {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// The settings of a continuous model of kind
/// `stockroom.continuous-model/reorder-priority`, version 1, for DrasiLib's
/// `with_continuous_model`.
///
/// A field left at its default is not written, so the plugin's default applies.
/// `entry()` gives the entry, for what has no field here: a reference such as
/// `${param:name}` in a setting that is not text, the component's store, or
/// whether it starts.
#[derive(Debug, Clone, PartialEq)]
pub struct ContinuousReorderPriority {
    /// A reorder is urgent when the quantity is below this percentage of the
    /// minimum.
    ///
    /// Default: `50`.
    pub urgent_percent: u16,
}

impl ContinuousReorderPriority {
    /// The kind these settings are of.
    pub const KIND: &str = "stockroom.continuous-model/reorder-priority";
    /// The version of the kind this struct was generated from.
    pub const VERSION: &str = "1";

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

impl Default for ContinuousReorderPriority {
    fn default() -> Self {
        Self { urgent_percent: 50 }
    }
}

impl Serialize for ContinuousReorderPriority {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut settings = Writer::new(serializer)?;
        settings.unless("urgentPercent", &self.urgent_percent, &50)?;
        settings.end()
    }
}

impl From<ContinuousReorderPriority> for Entry {
    fn from(settings: ContinuousReorderPriority) -> Self {
        settings.entry()
    }
}

/// The settings of a continuous model of kind
/// `stockroom.continuous-model/stored-priority`, version 1, for DrasiLib's
/// `with_continuous_model`.
///
/// A field left at its default is not written, so the plugin's default applies.
/// `entry()` gives the entry, for what has no field here: a reference such as
/// `${param:name}` in a setting that is not text, the component's store, or
/// whether it starts.
#[derive(Debug, Clone, PartialEq)]
pub struct ContinuousStoredPriority {
    /// Committed outputs retained for replay and restart delivery.
    ///
    /// Default: `1`.
    pub outbox_capacity: u64,
    /// Recovery policy for retained state that cannot be reused: strict (default)
    /// or autoReset.
    pub recovery: Option<String>,
    /// Reset retained state when the configuration changed.
    pub reset_configuration: Option<bool>,
    /// A reorder is urgent when the quantity is below this percentage of the
    /// minimum.
    ///
    /// Default: `50`.
    pub urgent_percent: u16,
}

impl ContinuousStoredPriority {
    /// The kind these settings are of.
    pub const KIND: &str = "stockroom.continuous-model/stored-priority";
    /// The version of the kind this struct was generated from.
    pub const VERSION: &str = "1";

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

impl Default for ContinuousStoredPriority {
    fn default() -> Self {
        Self {
            outbox_capacity: 1,
            recovery: None,
            reset_configuration: None,
            urgent_percent: 50,
        }
    }
}

impl Serialize for ContinuousStoredPriority {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut settings = Writer::new(serializer)?;
        settings.unless("outboxCapacity", &self.outbox_capacity, &1)?;
        settings.optional("recovery", &self.recovery)?;
        settings.optional("resetConfiguration", &self.reset_configuration)?;
        settings.unless("urgentPercent", &self.urgent_percent, &50)?;
        settings.end()
    }
}

impl From<ContinuousStoredPriority> for Entry {
    fn from(settings: ContinuousStoredPriority) -> Self {
        settings.entry()
    }
}

/// The settings of a reaction of kind `stockroom.reaction/reorder-list`,
/// version 1, for DrasiLib's `with_reaction`.
///
/// A field left at its default is not written, so the plugin's default applies.
/// `entry()` gives the entry, for what has no field here: a reference such as
/// `${param:name}` in a setting that is not text, the component's store, or
/// whether it starts.
#[derive(Debug, Clone, PartialEq)]
pub struct ReorderListReaction {
    /// The file that lists the current reorders, one per line.
    pub path: String,
}

impl ReorderListReaction {
    /// The kind these settings are of.
    pub const KIND: &str = "stockroom.reaction/reorder-list";
    /// The version of the kind this struct was generated from.
    pub const VERSION: &str = "1";

    /// Returns the settings with the required ones as given and the others at
    /// their defaults.
    pub fn new(path: impl Into<String>) -> Self {
        Self { path: path.into() }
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

impl Serialize for ReorderListReaction {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut settings = Writer::new(serializer)?;
        settings.required("path", &self.path)?;
        settings.end()
    }
}

impl From<ReorderListReaction> for Entry {
    fn from(settings: ReorderListReaction) -> Self {
        settings.entry()
    }
}

/// The settings of a reaction of kind `stockroom.reaction/tracked-notifier`,
/// version 1, for DrasiLib's `with_reaction`.
///
/// A field left at its default is not written, so the plugin's default applies.
/// `entry()` gives the entry, for what has no field here: a reference such as
/// `${param:name}` in a setting that is not text, the component's store, or
/// whether it starts.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackedNotifierReaction {
    /// What the graph does with an input the destination can never accept: stall
    /// records a terminal failure on the reaction and delivers nothing more until
    /// an operator acts; skip logs the input, counts it on the reaction and
    /// continues with the next input. Transient failures are always retried in
    /// place.
    ///
    /// Default: `"stall"`.
    pub on_permanent_failure: TrackedNotifierReactionOnPermanentFailure,
    /// The supplier's order file; each reorder is appended as one line.
    pub path: String,
}

impl TrackedNotifierReaction {
    /// The kind these settings are of.
    pub const KIND: &str = "stockroom.reaction/tracked-notifier";
    /// The version of the kind this struct was generated from.
    pub const VERSION: &str = "1";

    /// Returns the settings with the required ones as given and the others at
    /// their defaults.
    pub fn new(path: impl Into<String>) -> Self {
        Self {
            on_permanent_failure: TrackedNotifierReactionOnPermanentFailure::Stall,
            path: path.into(),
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

impl Serialize for TrackedNotifierReaction {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut settings = Writer::new(serializer)?;
        settings.unless(
            "onPermanentFailure",
            &self.on_permanent_failure,
            &TrackedNotifierReactionOnPermanentFailure::Stall,
        )?;
        settings.required("path", &self.path)?;
        settings.end()
    }
}

impl From<TrackedNotifierReaction> for Entry {
    fn from(settings: TrackedNotifierReaction) -> Self {
        settings.entry()
    }
}

/// The values of the `onPermanentFailure` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum TrackedNotifierReactionOnPermanentFailure {
    /// `stall`
    Stall,
    /// `skip`
    Skip,
}

impl TrackedNotifierReactionOnPermanentFailure {
    /// Returns the value as the setting spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stall => "stall",
            Self::Skip => "skip",
        }
    }
}

impl Serialize for TrackedNotifierReactionOnPermanentFailure {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}
