// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

// @generated from this plugin's configuration schemas by `drasi_plugin_sdk::settings::check`.
// Do not edit: change the schema, then run this crate's tests, which rewrite the file.
// Digest: 71f61d16b67fa4e7

//! The settings of this plugin's kinds as Rust structs, for DrasiLib's builder
//! (`with_source`, `with_continuous_model`, `with_reaction`).
//!
//! - [`TickerSource`]: `example.source/ticker`, a source
//! - [`PrinterReaction`]: `example.reaction/printer`, a reaction

use drasi_plugin_sdk::contracts::definition::Entry;
use drasi_plugin_sdk::settings::serde::{Serialize, Serializer};
use drasi_plugin_sdk::settings::Writer;

/// The settings of a source of kind `example.source/ticker`, version 1, for
/// DrasiLib's `with_source`.
///
/// A field left at its default is not written, so the plugin's default applies.
/// `entry()` gives the entry, for what has no field here: a reference such as
/// `${param:name}` in a setting that is not text, the component's store, or
/// whether it starts.
#[derive(Debug, Clone, PartialEq)]
pub struct TickerSource {
    /// Anything else.
    pub extra: Option<drasi_plugin_sdk::settings::Value>,
    /// How a tick is written.
    ///
    /// Default: `"json"`.
    pub format: TickerSourceFormat,
    /// Headers to send.
    pub headers: Option<std::collections::BTreeMap<String, String>>,
    /// Delay between ticks, such as \[1, 2\] or \<none\>.
    ///
    /// Default: `1000`.
    pub interval_ms: u64,
    /// The label of each tick.
    ///
    /// Default: `"Tick"`.
    pub label: String,
    /// The largest request.
    pub max_http_size: Option<u64>,
    /// The delivery mode.
    pub mode: Option<TickerSourceMode>,
    /// The first value.
    ///
    /// Default: `0`.
    pub offset: i64,
    /// The names to take; `*` takes all.
    pub pattern: Option<String>,
    /// Whether the source starts paused.
    ///
    /// Default: `false`.
    pub paused: bool,
    /// The port to listen on.
    ///
    /// Default: `8080`.
    pub port: u16,
    /// The routes to serve.
    pub routes: Option<Vec<TickerSourceRoutesItem>>,
    /// Tags on every tick.
    ///
    /// Default: `[]`.
    pub tags: Vec<String>,
    /// TLS settings.
    pub tls: Option<TickerSourceTls>,
    /// The token callers present.
    ///
    /// A secret: write a reference, such as `${secret:name}`.
    pub token: Option<String>,
    /// The type of tick.
    pub r#type: Option<String>,
}

impl TickerSource {
    /// The kind these settings are of.
    pub const KIND: &str = "example.source/ticker";
    /// The version of the kind this struct was generated from.
    pub const VERSION: &str = "1";

    /// Returns the entry of these settings, to set what has no field here:
    /// `setting(key, value)` for a reference, `state_store` or `auto_start`.
    pub fn entry(self) -> Entry {
        Entry::kind(Self::KIND).version(Self::VERSION).config(self)
    }
}

impl Default for TickerSource {
    fn default() -> Self {
        Self {
            extra: None,
            format: TickerSourceFormat::Json,
            headers: None,
            interval_ms: 1000,
            label: String::from("Tick"),
            max_http_size: None,
            mode: None,
            offset: 0,
            pattern: None,
            paused: false,
            port: 8080,
            routes: None,
            tags: Vec::new(),
            tls: None,
            token: None,
            r#type: None,
        }
    }
}

impl Serialize for TickerSource {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut settings = Writer::new(serializer)?;
        settings.optional("extra", &self.extra)?;
        settings.unless("format", &self.format, &TickerSourceFormat::Json)?;
        settings.optional("headers", &self.headers)?;
        settings.unless("intervalMs", &self.interval_ms, &1000)?;
        settings.unless("label", self.label.as_str(), "Tick")?;
        settings.optional("maxHTTPSize", &self.max_http_size)?;
        settings.optional("mode", &self.mode)?;
        settings.unless("offset", &self.offset, &0)?;
        settings.optional("pattern", &self.pattern)?;
        settings.unless("paused", &self.paused, &false)?;
        settings.unless("port", &self.port, &8080)?;
        settings.optional("routes", &self.routes)?;
        if !self.tags.is_empty() {
            settings.required("tags", &self.tags)?;
        }
        settings.optional("tls", &self.tls)?;
        settings.optional("token", &self.token)?;
        settings.optional("type", &self.r#type)?;
        settings.end()
    }
}

impl From<TickerSource> for Entry {
    fn from(settings: TickerSource) -> Self {
        settings.entry()
    }
}

/// The values of the `format` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum TickerSourceFormat {
    /// `json`
    Json,
    /// `compact`
    Compact,
}

impl TickerSourceFormat {
    /// Returns the value as the setting spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Compact => "compact",
        }
    }
}

impl Serialize for TickerSourceFormat {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// The values of the `mode` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum TickerSourceMode {
    /// `at-least-once`
    AtLeastOnce,
    /// `exactly-once`
    ExactlyOnce,
}

impl TickerSourceMode {
    /// Returns the value as the setting spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AtLeastOnce => "at-least-once",
            Self::ExactlyOnce => "exactly-once",
        }
    }
}

impl Serialize for TickerSourceMode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// An item of the `routes` setting of [`TickerSource`].
#[derive(Debug, Clone, PartialEq)]
pub struct TickerSourceRoutesItem {
    /// The methods the route takes.
    pub methods: Option<Vec<TickerSourceMethodsItem>>,
    /// The route's path.
    pub path: String,
}

impl TickerSourceRoutesItem {
    /// Returns the settings with the required ones as given and the others at
    /// their defaults.
    pub fn new(path: impl Into<String>) -> Self {
        Self {
            methods: None,
            path: path.into(),
        }
    }
}

impl Serialize for TickerSourceRoutesItem {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut settings = Writer::new(serializer)?;
        settings.optional("methods", &self.methods)?;
        settings.required("path", &self.path)?;
        settings.end()
    }
}

/// The values of the `methods` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum TickerSourceMethodsItem {
    /// `get`
    Get,
    /// `post`
    Post,
}

impl TickerSourceMethodsItem {
    /// Returns the value as the setting spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "get",
            Self::Post => "post",
        }
    }
}

impl Serialize for TickerSourceMethodsItem {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// The `tls` setting of [`TickerSource`].
#[derive(Debug, Clone, PartialEq)]
pub struct TickerSourceTls {
    /// The certificate.
    pub certificate_pem: String,
    /// Whether peers are verified.
    ///
    /// Default: `true`.
    pub verify: bool,
}

impl TickerSourceTls {
    /// Returns the settings with the required ones as given and the others at
    /// their defaults.
    pub fn new(certificate_pem: impl Into<String>) -> Self {
        Self {
            certificate_pem: certificate_pem.into(),
            verify: true,
        }
    }
}

impl Serialize for TickerSourceTls {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut settings = Writer::new(serializer)?;
        settings.required("certificatePem", &self.certificate_pem)?;
        settings.unless("verify", &self.verify, &true)?;
        settings.end()
    }
}

/// The settings of a reaction of kind `example.reaction/printer`, version 2,
/// for DrasiLib's `with_reaction`.
///
/// A field left at its default is not written, so the plugin's default applies.
/// `entry()` gives the entry, for what has no field here: a reference such as
/// `${param:name}` in a setting that is not text, the component's store, or
/// whether it starts.
#[derive(Debug, Clone, PartialEq)]
pub struct PrinterReaction {
    /// The level to print at.
    ///
    /// Default: `"info"`.
    pub level: PrinterReactionLevel,
    /// Attempts after the first.
    ///
    /// Default: `3`.
    pub retries: u16,
    /// The line to print.
    pub template: String,
}

impl PrinterReaction {
    /// The kind these settings are of.
    pub const KIND: &str = "example.reaction/printer";
    /// The version of the kind this struct was generated from.
    pub const VERSION: &str = "2";

    /// Returns the settings with the required ones as given and the others at
    /// their defaults.
    pub fn new(template: impl Into<String>) -> Self {
        Self {
            level: PrinterReactionLevel::Info,
            retries: 3,
            template: template.into(),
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

impl Serialize for PrinterReaction {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut settings = Writer::new(serializer)?;
        settings.unless("level", &self.level, &PrinterReactionLevel::Info)?;
        settings.unless("retries", &self.retries, &3)?;
        settings.required("template", &self.template)?;
        settings.end()
    }
}

impl From<PrinterReaction> for Entry {
    fn from(settings: PrinterReaction) -> Self {
        settings.entry()
    }
}

/// The values of the `level` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum PrinterReactionLevel {
    /// `error`
    Error,
    /// `warn`
    Warn,
    /// `info`
    Info,
}

impl PrinterReactionLevel {
    /// Returns the value as the setting spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warn => "warn",
            Self::Info => "info",
        }
    }
}

impl Serialize for PrinterReactionLevel {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}
