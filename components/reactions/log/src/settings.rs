// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

// @generated from this plugin's configuration schemas by `drasi_plugin_sdk::settings::check`.
// Do not edit: change the schema, then run this crate's tests, which rewrite the file.
// Digest: 595f7900ceb441f4

//! The settings of this plugin's kinds as Rust structs, for DrasiLib's builder
//! (`with_source`, `with_continuous_model`, `with_reaction`).
//!
//! - [`LogReaction`]: `drasi.reaction/log`, a reaction

use drasi_plugin_sdk::contracts::definition::Entry;
use drasi_plugin_sdk::settings::serde::{Serialize, Serializer};
use drasi_plugin_sdk::settings::Writer;

/// The settings of a reaction of kind `drasi.reaction/log`, version 1, for
/// DrasiLib's `with_reaction`.
///
/// A field left at its default is not written, so the plugin's default applies.
/// `entry()` gives the entry, for what has no field here: a reference such as
/// `${param:name}` in a setting that is not text, the component's store, or
/// whether it starts.
#[derive(Debug, Clone, PartialEq)]
pub struct LogReaction {
    /// Templates {added?, updated?, deleted?}, each {template: string}, for
    /// operations that the output's route does not define.
    ///
    /// Default: none: such changes use `format`.
    pub default_template: Option<drasi_plugin_sdk::settings::Value>,
    /// Representation of a change without a template, and of a failed render under
    /// the fallback policy: 'json' (full change context) or 'compact' (\[ADD\]
    /// after, \[UPDATE\] before -\> after, \[DELETE\] before).
    ///
    /// Default: `"json"`.
    pub format: LogReactionFormat,
    /// Emit one header line per input naming the output, sequence and change count;
    /// change lines are then indented.
    ///
    /// Default: `false`.
    pub include_header: bool,
    /// Level of each log record when output is 'log'.
    ///
    /// Default: `"info"`.
    pub level: LogReactionLevel,
    /// What the graph does with an input the destination can never accept: stall
    /// records a terminal failure on the reaction and delivers nothing more until
    /// an operator acts; skip logs the input, counts it on the reaction and
    /// continues with the next input. Transient failures are always retried in
    /// place.
    ///
    /// Default: `"stall"`.
    pub on_permanent_failure: LogReactionOnPermanentFailure,
    /// Where lines go: 'log' (the host's logger, also when the reaction is loaded
    /// as a plugin library), 'stdout' or 'stderr' (complete lines, flushed before
    /// the input completes).
    ///
    /// Default: `"log"`.
    pub output: LogReactionOutput,
    /// On a template render failure: 'fallback' emits the change in `format` with a
    /// warning; 'strict' emits nothing from the input and fails it permanently, so
    /// onPermanentFailure applies.
    ///
    /// Default: `"fallback"`.
    pub render_failure_policy: LogReactionRenderFailurePolicy,
    /// Templates per output: route name to {added?, updated?, deleted?}, each
    /// {template: string}. A route name is an output alias, or its last dotted
    /// segment ('orders' matches 'east.orders'); per operation, the full alias
    /// wins, then the last segment, then defaultTemplate. Every route must select
    /// at least one incoming output.
    ///
    /// Default: `{}`.
    pub routes: Option<drasi_plugin_sdk::settings::Value>,
    /// Target of each log record when output is 'log'.
    ///
    /// Default: `"drasi.log"`.
    pub target: String,
}

impl LogReaction {
    /// The kind these settings are of.
    pub const KIND: &str = "drasi.reaction/log";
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

impl Default for LogReaction {
    fn default() -> Self {
        Self {
            default_template: None,
            format: LogReactionFormat::Json,
            include_header: false,
            level: LogReactionLevel::Info,
            on_permanent_failure: LogReactionOnPermanentFailure::Stall,
            output: LogReactionOutput::Log,
            render_failure_policy: LogReactionRenderFailurePolicy::Fallback,
            routes: None,
            target: String::from("drasi.log"),
        }
    }
}

impl Serialize for LogReaction {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut settings = Writer::new(serializer)?;
        settings.optional("defaultTemplate", &self.default_template)?;
        settings.unless("format", &self.format, &LogReactionFormat::Json)?;
        settings.unless("includeHeader", &self.include_header, &false)?;
        settings.unless("level", &self.level, &LogReactionLevel::Info)?;
        settings.unless(
            "onPermanentFailure",
            &self.on_permanent_failure,
            &LogReactionOnPermanentFailure::Stall,
        )?;
        settings.unless("output", &self.output, &LogReactionOutput::Log)?;
        settings.unless(
            "renderFailurePolicy",
            &self.render_failure_policy,
            &LogReactionRenderFailurePolicy::Fallback,
        )?;
        settings.optional("routes", &self.routes)?;
        settings.unless("target", self.target.as_str(), "drasi.log")?;
        settings.end()
    }
}

impl From<LogReaction> for Entry {
    fn from(settings: LogReaction) -> Self {
        settings.entry()
    }
}

/// The values of the `format` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum LogReactionFormat {
    /// `json`
    Json,
    /// `compact`
    Compact,
}

impl LogReactionFormat {
    /// Returns the value as the setting spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Compact => "compact",
        }
    }
}

impl Serialize for LogReactionFormat {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// The values of the `level` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum LogReactionLevel {
    /// `error`
    Error,
    /// `warn`
    Warn,
    /// `info`
    Info,
    /// `debug`
    Debug,
    /// `trace`
    Trace,
}

impl LogReactionLevel {
    /// Returns the value as the setting spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warn => "warn",
            Self::Info => "info",
            Self::Debug => "debug",
            Self::Trace => "trace",
        }
    }
}

impl Serialize for LogReactionLevel {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// The values of the `onPermanentFailure` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum LogReactionOnPermanentFailure {
    /// `stall`
    Stall,
    /// `skip`
    Skip,
}

impl LogReactionOnPermanentFailure {
    /// Returns the value as the setting spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stall => "stall",
            Self::Skip => "skip",
        }
    }
}

impl Serialize for LogReactionOnPermanentFailure {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// The values of the `output` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum LogReactionOutput {
    /// `log`
    Log,
    /// `stdout`
    Stdout,
    /// `stderr`
    Stderr,
}

impl LogReactionOutput {
    /// Returns the value as the setting spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Log => "log",
            Self::Stdout => "stdout",
            Self::Stderr => "stderr",
        }
    }
}

impl Serialize for LogReactionOutput {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// The values of the `renderFailurePolicy` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum LogReactionRenderFailurePolicy {
    /// `fallback`
    Fallback,
    /// `strict`
    Strict,
}

impl LogReactionRenderFailurePolicy {
    /// Returns the value as the setting spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fallback => "fallback",
            Self::Strict => "strict",
        }
    }
}

impl Serialize for LogReactionRenderFailurePolicy {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}
