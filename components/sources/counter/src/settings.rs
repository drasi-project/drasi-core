// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

// @generated from this plugin's configuration schemas by `drasi_plugin_sdk::settings::check`.
// Do not edit: change the schema, then run this crate's tests, which rewrite the file.
// Digest: 7e900651d027d909

//! The settings of this plugin's kinds as Rust structs, for DrasiLib's builder
//! (`with_source`, `with_continuous_model`, `with_reaction`).
//!
//! - [`StandardCounter`]: `drasi.standard/counter`, a source

use drasi_plugin_sdk::contracts::definition::Entry;
use drasi_plugin_sdk::settings::serde::{Serialize, Serializer};
use drasi_plugin_sdk::settings::Writer;

/// The settings of a source of kind `drasi.standard/counter`, version 1, for
/// DrasiLib's `with_source`.
///
/// A field left at its default is not written, so the plugin's default applies.
/// `entry()` gives the entry, for what has no field here: a reference such as
/// `${param:name}` in a setting that is not text, the component's store, or
/// whether it starts.
#[derive(Debug, Clone, PartialEq)]
pub struct StandardCounter {
    /// Number of events; zero produces no events. The complete start/step range
    /// must fit signed 64-bit integers.
    ///
    /// Default: `10`.
    pub count: u64,
    /// Delay between events in milliseconds; zero emits without a timer. Must be
    /// representable by the system clock.
    ///
    /// Default: `0`.
    pub interval_ms: u64,
    /// Start paused until the component receives a resume command.
    ///
    /// Default: `false`.
    pub paused: bool,
    /// First counter value.
    ///
    /// Default: `0`.
    pub start: i64,
    /// Signed increment for each event.
    ///
    /// Default: `1`.
    pub step: i64,
}

impl StandardCounter {
    /// The kind these settings are of.
    pub const KIND: &str = "drasi.standard/counter";
    /// The version of the kind this struct was generated from.
    pub const VERSION: &str = "1";

    /// Returns the entry of these settings, to set what has no field here:
    /// `setting(key, value)` for a reference, `storage` or `auto_start`.
    pub fn entry(self) -> Entry {
        Entry::kind(Self::KIND).version(Self::VERSION).config(self)
    }
}

impl Default for StandardCounter {
    fn default() -> Self {
        Self {
            count: 10,
            interval_ms: 0,
            paused: false,
            start: 0,
            step: 1,
        }
    }
}

impl Serialize for StandardCounter {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut settings = Writer::new(serializer)?;
        settings.unless("count", &self.count, &10)?;
        settings.unless("intervalMs", &self.interval_ms, &0)?;
        settings.unless("paused", &self.paused, &false)?;
        settings.unless("start", &self.start, &0)?;
        settings.unless("step", &self.step, &1)?;
        settings.end()
    }
}

impl From<StandardCounter> for Entry {
    fn from(settings: StandardCounter) -> Self {
        settings.entry()
    }
}
