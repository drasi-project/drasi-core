// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

// @generated from this plugin's configuration schemas by `drasi_plugin_sdk::settings::check`.
// Do not edit: change the schema, then run this crate's tests, which rewrite the file.
// Digest: 6b04020402036b18

//! The settings of this plugin's kinds as Rust structs, for DrasiLib's builder
//! (`with_source`, `with_continuous_model`, `with_reaction`).
//!
//! - [`StandardLog`]: `drasi.standard/log`, a reaction

use drasi_plugin_sdk::contracts::definition::Entry;
use drasi_plugin_sdk::settings::serde::{Serialize, Serializer};
use drasi_plugin_sdk::settings::Writer;

/// The settings of a reaction of kind `drasi.standard/log`, version 1, for
/// DrasiLib's `with_reaction`.
///
/// A field left at its default is not written, so the plugin's default applies.
/// `entry()` gives the entry, for what has no field here: a reference such as
/// `${param:name}` in a setting that is not text, the component's store, or
/// whether it starts.
#[derive(Debug, Clone, PartialEq)]
pub struct StandardLog {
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
    pub format: StandardLogFormat,
    /// Emit one header line per input naming the output, sequence and change count;
    /// change lines are then indented.
    ///
    /// Default: `false`.
    pub include_header: bool,
    /// Level of each log record when output is 'log'.
    ///
    /// Default: `"info"`.
    pub level: StandardLogLevel,
    /// What the graph does with an input the destination can never accept: stall
    /// records a terminal failure on the reaction and delivers nothing more until
    /// an operator acts; skip logs the input, counts it on the reaction and
    /// continues with the next input. Transient failures are always retried in
    /// place.
    ///
    /// Default: `"stall"`.
    pub on_permanent_failure: StandardLogOnPermanentFailure,
    /// Where lines go: 'log' (the host's logger, also when the reaction is loaded
    /// as a plugin library), 'stdout' or 'stderr' (complete lines, flushed before
    /// the input completes).
    ///
    /// Default: `"log"`.
    pub output: StandardLogOutput,
    /// On a template render failure: 'fallback' emits the change in `format` with a
    /// warning; 'strict' emits nothing from the input and fails it permanently, so
    /// onPermanentFailure applies.
    ///
    /// Default: `"fallback"`.
    pub render_failure_policy: StandardLogRenderFailurePolicy,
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

impl StandardLog {
    /// The kind these settings are of.
    pub const KIND: &str = "drasi.standard/log";
    /// The version of the kind this struct was generated from.
    pub const VERSION: &str = "1";

    /// Returns the entry of these settings, to set what has no field here:
    /// `setting(key, value)` for a reference, `storage` or `auto_start`.
    pub fn entry(self) -> Entry {
        Entry::kind(Self::KIND).version(Self::VERSION).config(self)
    }

    /// Returns the entry of these settings with the input `producer`: a
    /// producer's name, or `name.port`. Add further inputs to the entry.
    pub fn input(self, producer: impl Into<String>) -> Entry {
        self.entry().input(producer)
    }
}

impl Default for StandardLog {
    fn default() -> Self {
        Self {
            default_template: None,
            format: StandardLogFormat::Json,
            include_header: false,
            level: StandardLogLevel::Info,
            on_permanent_failure: StandardLogOnPermanentFailure::Stall,
            output: StandardLogOutput::Log,
            render_failure_policy: StandardLogRenderFailurePolicy::Fallback,
            routes: None,
            target: String::from("drasi.log"),
        }
    }
}

impl Serialize for StandardLog {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut settings = Writer::new(serializer)?;
        settings.optional("defaultTemplate", &self.default_template)?;
        settings.unless("format", &self.format, &StandardLogFormat::Json)?;
        settings.unless("includeHeader", &self.include_header, &false)?;
        settings.unless("level", &self.level, &StandardLogLevel::Info)?;
        settings.unless(
            "onPermanentFailure",
            &self.on_permanent_failure,
            &StandardLogOnPermanentFailure::Stall,
        )?;
        settings.unless("output", &self.output, &StandardLogOutput::Log)?;
        settings.unless(
            "renderFailurePolicy",
            &self.render_failure_policy,
            &StandardLogRenderFailurePolicy::Fallback,
        )?;
        settings.optional("routes", &self.routes)?;
        settings.unless("target", self.target.as_str(), "drasi.log")?;
        settings.end()
    }
}

impl From<StandardLog> for Entry {
    fn from(settings: StandardLog) -> Self {
        settings.entry()
    }
}

/// The values of the `format` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum StandardLogFormat {
    /// `json`
    Json,
    /// `compact`
    Compact,
}

impl StandardLogFormat {
    /// Returns the value as the setting spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Compact => "compact",
        }
    }
}

impl Serialize for StandardLogFormat {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// The values of the `level` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum StandardLogLevel {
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

impl StandardLogLevel {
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

impl Serialize for StandardLogLevel {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// The values of the `onPermanentFailure` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum StandardLogOnPermanentFailure {
    /// `stall`
    Stall,
    /// `skip`
    Skip,
}

impl StandardLogOnPermanentFailure {
    /// Returns the value as the setting spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stall => "stall",
            Self::Skip => "skip",
        }
    }
}

impl Serialize for StandardLogOnPermanentFailure {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// The values of the `output` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum StandardLogOutput {
    /// `log`
    Log,
    /// `stdout`
    Stdout,
    /// `stderr`
    Stderr,
}

impl StandardLogOutput {
    /// Returns the value as the setting spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Log => "log",
            Self::Stdout => "stdout",
            Self::Stderr => "stderr",
        }
    }
}

impl Serialize for StandardLogOutput {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// The values of the `renderFailurePolicy` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum StandardLogRenderFailurePolicy {
    /// `fallback`
    Fallback,
    /// `strict`
    Strict,
}

impl StandardLogRenderFailurePolicy {
    /// Returns the value as the setting spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fallback => "fallback",
            Self::Strict => "strict",
        }
    }
}

impl Serialize for StandardLogRenderFailurePolicy {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}
