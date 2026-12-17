// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Log reaction configuration: fields, published schema and defaults.
//!
//! See `CONFIGURATION.md` in this crate for the operator reference.

use anyhow::Result;
use drasi_plugin_sdk::contracts::{ConfigurationConstraint, OutputAliases, PermanentFailurePolicy};
use drasi_plugin_sdk::log;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// Default `log` target used when `target` is omitted.
pub const DEFAULT_TARGET: &str = "drasi.log";

/// One Handlebars template.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogTemplate {
    /// Handlebars source. An empty template selects the no-template `format`.
    pub template: String,
}

impl LogTemplate {
    /// Creates a spec with the Handlebars source `template`.
    pub fn new(template: impl Into<String>) -> Self {
        Self {
            template: template.into(),
        }
    }
}

/// Templates for the three operation groups. `updated` serves both
/// `REPLACE` and `PATCH`; the context's `operation` tells them apart.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OperationTemplates {
    /// The template for an added element.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added: Option<LogTemplate>,
    /// The template for an updated element (a replacement or a patch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated: Option<LogTemplate>,
    /// The template for a deleted element.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted: Option<LogTemplate>,
}

impl OperationTemplates {
    /// Returns the specs in `[added, updated, deleted]` order.
    pub(crate) fn specs(&self) -> [Option<&LogTemplate>; 3] {
        [
            self.added.as_ref(),
            self.updated.as_ref(),
            self.deleted.as_ref(),
        ]
    }
}

/// Representation of a change that has no template (or an empty one), and of
/// a change whose template failed under the `fallback` policy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LogFormat {
    /// The complete change context as compact JSON.
    #[default]
    Json,
    /// One-line form: `[ADD] {after}`, `[UPDATE] {before} -> {after}`,
    /// `[DELETE] {before}`.
    Compact,
}

/// `log` record level. Ignored for `stdout`/`stderr` output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LogLevel {
    /// `error`.
    Error,
    /// `warn`.
    Warn,
    /// `info`.
    #[default]
    Info,
    /// `debug`.
    Debug,
    /// `trace`.
    Trace,
}

impl From<LogLevel> for log::Level {
    fn from(level: LogLevel) -> Self {
        match level {
            LogLevel::Error => log::Level::Error,
            LogLevel::Warn => log::Level::Warn,
            LogLevel::Info => log::Level::Info,
            LogLevel::Debug => log::Level::Debug,
            LogLevel::Trace => log::Level::Trace,
        }
    }
}

/// Where rendered lines go.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LogOutput {
    /// The process `log` facade, with `level` and `target`.
    #[default]
    Log,
    /// Complete lines written to standard output and flushed per input.
    Stdout,
    /// Complete lines written to standard error and flushed per input.
    Stderr,
}

/// What a template render failure does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RenderFailurePolicy {
    /// Emit the change in the configured `format` instead, with a warning.
    /// The input completes.
    #[default]
    Fallback,
    /// Nothing from the input is emitted and it fails permanently; the
    /// reaction's `onPermanentFailure` decides whether the reaction stalls or skips it.
    Strict,
}

fn default_target() -> String {
    DEFAULT_TARGET.into()
}

/// Configuration of `drasi.reaction/log`. Unknown keys are rejected.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogReactionConfig {
    /// The derived `inputLabels` setting, which DrasiLib fills from the graph
    /// definition's input labels; an author never writes it. Maps each label
    /// to the output it names, `{component, port}`.
    #[serde(default)]
    pub outputs: OutputAliases,
    /// Per-output templates keyed by output alias, or by a dotted suffix of
    /// one (`orders` matches `east.orders`).
    #[serde(default)]
    pub routes: BTreeMap<String, OperationTemplates>,
    /// Templates for operations a matching route does not define.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_template: Option<OperationTemplates>,
    /// Representation of a change without a template, and of a failed render
    /// under the fallback policy: `json` (full change context) or `compact`
    /// (`[ADD] after`, `[UPDATE] before -> after`, `[DELETE] before`).
    #[serde(default)]
    pub format: LogFormat,
    /// Emit one header line per input before its changes.
    #[serde(default)]
    pub include_header: bool,
    /// Level of each log record when output is 'log'.
    #[serde(default)]
    pub level: LogLevel,
    /// Target of each log record when output is 'log'.
    #[serde(default = "default_target")]
    pub target: String,
    /// Where lines go: 'log' (the host's logger, also when the reaction is loaded as a plugin
    /// library), 'stdout' or 'stderr' (complete lines, flushed before the input completes).
    #[serde(default)]
    pub output: LogOutput,
    /// On a template render failure: 'fallback' emits the change in `format` with a warning;
    /// 'strict' emits nothing from the input and fails it permanently, so onPermanentFailure
    /// applies.
    #[serde(default)]
    pub render_failure_policy: RenderFailurePolicy,
    /// What the graph does with an input that failed permanently.
    #[serde(default)]
    pub on_permanent_failure: PermanentFailurePolicy,
}

impl Default for LogReactionConfig {
    fn default() -> Self {
        Self {
            outputs: OutputAliases::default(),
            routes: BTreeMap::new(),
            default_template: None,
            format: LogFormat::default(),
            include_header: false,
            level: LogLevel::default(),
            target: default_target(),
            output: LogOutput::default(),
            render_failure_policy: RenderFailurePolicy::default(),
            on_permanent_failure: PermanentFailurePolicy::default(),
        }
    }
}

impl LogReactionConfig {
    /// Parses and checks everything that does not need the graph's inputs.
    /// Templates are compiled and routes resolved when the reaction is
    /// constructed.
    ///
    /// # Errors
    ///
    /// Returns an error for an unknown key, a wrong type or an invalid value.
    pub fn parse(value: Value) -> Result<Self> {
        let config: Self = serde_json::from_value(value)?;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<()> {
        use drasi_plugin_sdk::contracts::{ConfigurationRefusal, RefusesSetting};
        self.outputs.validate().at_setting("outputs")?;
        ConfigurationRefusal::ensure(
            !self.target.is_empty() && !self.target.chars().any(char::is_control),
            "target",
            "log target must be nonempty and contain no control characters",
        )?;
        ConfigurationRefusal::ensure(
            self.routes.keys().all(|route| !route.is_empty()),
            "routes",
            "log route names must be nonempty",
        )
    }

    /// Returns the published field definitions, defaults and nested schemas.
    pub fn definition() -> drasi_plugin_sdk::config::Schema {
        use drasi_plugin_sdk::contracts::ChangeClass::Live;
        use drasi_plugin_sdk::{config::Field, config::Schema, config::ValueType::*};
        Schema::new([
            Field::new(
                "outputs",
                Object,
                false,
                "The derived `inputLabels` setting: DrasiLib fills it from the graph definition's inputs, mapping each input's label (its `as`, or the producer's name) to {component, port}, and refuses a definition that writes it. A host that builds the configuration outside a definition supplies it; an output it leaves out is named after its producing component. The label names the output in routes and the template context.",
            )
            .constraint(ConfigurationConstraint::output_aliases())
            .default(json!({})),
            Field::new(
                "routes",
                Object,
                false,
                "Templates per output: route name to {added?, updated?, deleted?}, each {template: string}. A route name is an output alias, or its last dotted segment ('orders' matches 'east.orders'); per operation, the full alias wins, then the last segment, then defaultTemplate. Every route must select at least one incoming output.",
            )
            .try_constraint(ConfigurationConstraint::input_label_keys(
                operation_templates_schema(),
            ))
            .default(json!({}))
            .change(Live),
            Field::new(
                "defaultTemplate",
                Object,
                false,
                "Templates {added?, updated?, deleted?}, each {template: string}, for operations that the output's route does not define.",
            )
            .try_constraint(constraint(operation_templates_schema()))
            .default_description("none: such changes use `format`")
            .change(Live),
            Field::new(
                "format",
                String,
                false,
                "Representation of a change without a template, and of a failed render under the fallback policy: 'json' (full change context) or 'compact' ([ADD] after, [UPDATE] before -> after, [DELETE] before).",
            )
            .allowed([json!("json"), json!("compact")])
            .default("json")
            .change(Live),
            Field::new(
                "includeHeader",
                Boolean,
                false,
                "Emit one header line per input naming the output, sequence and change count; change lines are then indented.",
            )
            .default(false)
            .change(Live),
            Field::new(
                "level",
                String,
                false,
                "Level of each log record when output is 'log'.",
            )
            .allowed(["error", "warn", "info", "debug", "trace"].map(|level| json!(level)))
            .default("info")
            .change(Live),
            Field::new(
                "target",
                String,
                false,
                "Target of each log record when output is 'log'.",
            )
            .try_constraint(constraint(json!({"type": "string", "minLength": 1})))
            .default(DEFAULT_TARGET)
            .change(Live),
            Field::new(
                "output",
                String,
                false,
                "Where lines go: 'log' (the host's logger, also when the reaction is loaded as a plugin library), 'stdout' or 'stderr' (complete lines, flushed before the input completes).",
            )
            .allowed([json!("log"), json!("stdout"), json!("stderr")])
            .default("log")
            .change(Live),
            Field::new(
                "renderFailurePolicy",
                String,
                false,
                "On a template render failure: 'fallback' emits the change in `format` with a warning; 'strict' emits nothing from the input and fails it permanently, so onPermanentFailure applies.",
            )
            .allowed([json!("fallback"), json!("strict")])
            .default("fallback")
            .change(Live),
            Field::on_permanent_failure(),
        ])
    }
}

fn template_spec_schema() -> Value {
    json!({
        "type": "object",
        "required": ["template"],
        "properties": {"template": {"type": "string"}},
        "additionalProperties": false,
    })
}

fn operation_templates_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "added": template_spec_schema(),
            "updated": template_spec_schema(),
            "deleted": template_spec_schema(),
        },
        "additionalProperties": false,
    })
}

fn constraint(schema: Value) -> anyhow::Result<ConfigurationConstraint> {
    ConfigurationConstraint::try_new(schema)
}
