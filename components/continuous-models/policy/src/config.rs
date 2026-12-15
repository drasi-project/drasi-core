// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Configuration, its published definition and update classification.

use anyhow::{Context, Result};
use drasi_plugin_sdk::contracts::{ChangeClass, ConfigurationRefusal, RefusesSetting, StreamId};
use drasi_plugin_sdk::{
    config::Field,
    config::Schema,
    config::ValueType,
    lifecycle::{Assessment, UpdateBoundary},
    update_planning::BoundaryPlanner,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

use crate::template::Template;

/// Property names the continuous model always owns on decision elements.
pub(crate) const STATUS_PROPERTY: &str = "policy_status";
pub(crate) const ERROR_PROPERTY: &str = "policy_error";
pub(crate) const HASH_PROPERTY: &str = "policy_hash";
pub(crate) const FINGERPRINT_PROPERTY: &str = "policy_input_fingerprint";
pub(crate) const RESERVED: [&str; 4] = [
    STATUS_PROPERTY,
    ERROR_PROPERTY,
    HASH_PROPERTY,
    FINGERPRINT_PROPERTY,
];

/// Roots available to `input` selectors.
pub(crate) const INPUT_ROOTS: &[&str] = &[
    "id",
    "namespace",
    "kind",
    "labels",
    "properties",
    "in_node",
    "out_node",
];
/// Roots available to `outputProperties` selectors.
pub(crate) const OUTPUT_ROOTS: &[&str] = &["decision", "input", "element", "status", "error"];

const MIB: u64 = 1024 * 1024;

fn default_rego_version() -> RegoVersion {
    RegoVersion::V1
}
fn default_input() -> Value {
    json!("$properties")
}
fn default_output_label() -> String {
    "PolicyDecision".into()
}
fn default_output_properties() -> Map<String, Value> {
    Map::from_iter([("decision".to_owned(), json!("$decision"))])
}
fn default_true() -> bool {
    true
}
fn default_timeout_ms() -> u64 {
    100
}
fn default_check_interval() -> u32 {
    64
}
fn default_max_input_bytes() -> u64 {
    MIB
}
fn default_max_decision_bytes() -> u64 {
    MIB
}
fn default_max_retained_inputs() -> u64 {
    100_000
}
fn default_max_policy_bytes() -> u64 {
    MIB
}
fn default_max_data_bytes() -> u64 {
    16 * MIB
}

/// One Rego module: a unique name (used in error locations) and its source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Module {
    pub name: String,
    pub source: String,
}

/// Rego language version of every module.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum RegoVersion {
    V0,
    V1,
}

/// What a per-record evaluation failure does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum OnError {
    /// Emit a decision element with `policy_status = "error"` and the message.
    #[default]
    Emit,
    /// Fail the whole input batch (or refuse the update); nothing is emitted.
    Fail,
}

/// The complete, normalized configuration of `drasi.continuous-model/policy`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PolicyConfig {
    pub stream: StreamId,
    /// Whether an input gives a starting state; DrasiLib derives it.
    #[serde(default)]
    pub bootstrap: bool,
    pub modules: Vec<Module>,
    #[serde(default)]
    pub data: Map<String, Value>,
    pub query: String,
    #[serde(default = "default_rego_version")]
    pub rego_version: RegoVersion,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default = "default_input")]
    pub input: Value,
    #[serde(default = "default_output_label")]
    pub output_label: String,
    #[serde(default = "default_output_properties")]
    pub output_properties: Map<String, Value>,
    #[serde(default)]
    pub copy_input_properties: bool,
    #[serde(default = "default_true")]
    pub provenance: bool,
    #[serde(default)]
    pub on_error: OnError,
    #[serde(default)]
    pub strict_builtin_errors: bool,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default = "default_check_interval")]
    pub timeout_check_instructions: u32,
    #[serde(default = "default_max_input_bytes")]
    pub max_input_bytes: u64,
    #[serde(default = "default_max_decision_bytes")]
    pub max_decision_bytes: u64,
    #[serde(default = "default_max_retained_inputs")]
    pub max_retained_inputs: u64,
    #[serde(default = "default_max_policy_bytes")]
    pub max_policy_bytes: u64,
    #[serde(default = "default_max_data_bytes")]
    pub max_data_bytes: u64,
}

/// Compiled templates derived from a configuration.
pub(crate) struct Templates {
    pub(crate) input: Template,
    pub(crate) output: Vec<(String, Template)>,
}

impl PolicyConfig {
    /// The published field definition.
    pub(crate) fn definition() -> Schema {
        use ValueType::*;
        let bytes = |name: &str, default: u64, maximum: u64, description: &str| {
            Field::new(name, Integer, false, description)
                .default(default)
                .minimum(1)
                .maximum(maximum)
        };
        // A running policy re-evaluates its retained inputs and emits only
        // the changed decisions, so every setting but `labels` (inputs
        // outside the old filter were never retained) applies in place.
        let fields = [
            Field::new(
                "stream",
                String,
                true,
                "Nonempty stream identifier for this continuous model's own volatile decision output.",
            )
            .derived(drasi_plugin_sdk::contracts::definition::DerivedSetting::Stream),
            Field::new(
                "bootstrap",
                Boolean,
                false,
                "Load the connected inputs' current state at every start and evaluate it before live input.",
            )
            .default(false)
            .derived(drasi_plugin_sdk::contracts::definition::DerivedSetting::Bootstrap),
            Field::new(
                "modules",
                Array,
                true,
                "Nonempty list of Rego modules, each {name, source}. Names are unique; modules are compiled at construction.",
            ),
            Field::new(
                "data",
                Object,
                false,
                "Static JSON object loaded as the Rego base `data` document.",
            )
            .default(json!({})),
            Field::new(
                "query",
                String,
                true,
                "Rule path evaluated for every input, e.g. data.example.decision. Must name a rule in the modules.",
            ),
            Field::new(
                "regoVersion",
                String,
                false,
                "Rego language version of all modules.",
            )
            .default("v1")
            .allowed([json!("v1"), json!("v0")]),
            Field::new(
                "labels",
                Array,
                false,
                "Element labels to evaluate; elements with none of them are ignored. Empty evaluates every element.",
            )
            .default(json!([])),
            Field::new(
                "input",
                Json,
                false,
                "JSON template building the Rego input. `$` selects the element document (id, namespace, kind, labels, properties, in_node, out_node); `$$` escapes a literal `$`.",
            )
            .default(default_input()),
            Field::new(
                "outputLabel",
                String,
                false,
                "Label of every decision element.",
            )
            .default(default_output_label()),
            Field::new(
                "outputProperties",
                Object,
                false,
                "Output property name to template over decision, input, element, status and error. Unresolved selectors omit the property.",
            )
            .default(Value::Object(default_output_properties())),
            Field::new(
                "copyInputProperties",
                Boolean,
                false,
                "Copy every input element property onto its decision before outputProperties are applied.",
            )
            .default(false),
            Field::new(
                "provenance",
                Boolean,
                false,
                "Add policy_hash and policy_input_fingerprint to every decision.",
            )
            .default(true),
            Field::new(
                "onError",
                String,
                false,
                "Per-record evaluation failure: emit an error decision, or fail the input batch.",
            )
            .default("emit")
            .allowed([json!("emit"), json!("fail")]),
            Field::new(
                "strictBuiltinErrors",
                Boolean,
                false,
                "Builtin errors fail evaluation instead of making the expression undefined.",
            )
            .default(false),
            Field::new(
                "timeoutMs",
                Integer,
                false,
                "Wall-clock budget of one evaluation in milliseconds.",
            )
            .default(default_timeout_ms())
            .minimum(1)
            .maximum(60_000),
            Field::new(
                "timeoutCheckInstructions",
                Integer,
                false,
                "Interpreter instructions between timeout checks.",
            )
            .default(default_check_interval())
            .minimum(1)
            .maximum(1_000_000),
            bytes(
                "maxInputBytes",
                default_max_input_bytes(),
                64 * MIB,
                "Largest canonical JSON Rego input, in bytes.",
            ),
            bytes(
                "maxDecisionBytes",
                default_max_decision_bytes(),
                64 * MIB,
                "Largest canonical JSON decision value, in bytes.",
            ),
            bytes(
                "maxRetainedInputs",
                default_max_retained_inputs(),
                10_000_000,
                "Most input elements retained for re-evaluation; more fails the input batch.",
            ),
            bytes(
                "maxPolicyBytes",
                default_max_policy_bytes(),
                16 * MIB,
                "Largest total size of all module sources, in bytes.",
            ),
            bytes(
                "maxDataBytes",
                default_max_data_bytes(),
                256 * MIB,
                "Largest canonical JSON data document, in bytes.",
            ),
        ];
        Schema::new(fields.map(|field| match field.name() {
            "stream" | "bootstrap" | "labels" => field,
            _ => field.change(ChangeClass::Live),
        }))
    }

    /// Parses and validates everything except Rego compilation, each rule
    /// refused at its setting.
    pub(crate) fn parse(value: Value) -> Result<Self> {
        Self::definition().details().validate(&value)?;
        let config: Self =
            serde_json::from_value(value).context("invalid Continuous Policy configuration")?;
        config.templates()?;
        ConfigurationRefusal::ensure(
            !config.modules.is_empty(),
            "modules",
            "policy configuration needs at least one module",
        )?;
        let mut names = BTreeSet::new();
        let mut total = 0u64;
        for (index, module) in config.modules.iter().enumerate() {
            let at = format!("modules[{index}]");
            ConfigurationRefusal::ensure(
                !module.name.trim().is_empty(),
                &at,
                "policy module names must be nonempty",
            )?;
            ConfigurationRefusal::ensure(
                names.insert(module.name.as_str()),
                &at,
                format!("duplicate policy module name `{}`", module.name),
            )?;
            total = total.saturating_add(module.source.len() as u64);
        }
        ConfigurationRefusal::ensure(
            total <= config.max_policy_bytes,
            "modules",
            format!(
                "policy modules total {total} bytes, above max_policy_bytes {}",
                config.max_policy_bytes
            ),
        )?;
        ConfigurationRefusal::ensure(
            config.query.starts_with("data.") && config.query.len() > 5,
            "query",
            "query must be a rule path starting with `data.`",
        )?;
        ConfigurationRefusal::ensure(
            !config.output_label.is_empty(),
            "outputLabel",
            "outputLabel must be nonempty",
        )?;
        ConfigurationRefusal::ensure(
            config.labels.iter().all(|label| !label.is_empty()),
            "labels",
            "labels must be nonempty",
        )?;
        for name in config.output_properties.keys() {
            ConfigurationRefusal::ensure(
                !name.is_empty(),
                "outputProperties",
                "output property names must be nonempty",
            )?;
            ConfigurationRefusal::ensure(
                !RESERVED.contains(&name.as_str()),
                "outputProperties",
                format!("output property `{name}` is reserved for the continuous model"),
            )?;
        }
        Ok(config)
    }

    pub(crate) fn templates(&self) -> Result<Templates> {
        Ok(Templates {
            input: Template::compile(&self.input, INPUT_ROOTS, true)
                .context("input template")
                .at_setting("input")?,
            output: self
                .output_properties
                .iter()
                .map(|(name, value)| {
                    Ok((
                        name.clone(),
                        Template::compile(value, OUTPUT_ROOTS, false)
                            .with_context(|| format!("output property `{name}`"))
                            .at_setting(&format!("outputProperties.{name}"))?,
                    ))
                })
                .collect::<Result<_>>()?,
        })
    }

    /// Classifies a configuration change by the weakest safe boundary.
    ///
    /// * Replace: `stream` (the producer identity), `labels` (inputs outside
    ///   the old filter were never retained), `bootstrap` (whether a start
    ///   loads the inputs' state) and changed input bindings.
    /// * Pause (in place): everything else. Retained inputs are re-evaluated
    ///   and only changed decisions are emitted.
    pub(crate) fn plan(&self, proposed: &Self, inputs_changed: bool) -> Assessment {
        let mut planner = BoundaryPlanner::default();
        planner.field("inputs", inputs_changed, UpdateBoundary::Replace);
        planner.field(
            "stream",
            self.stream != proposed.stream,
            UpdateBoundary::Replace,
        );
        planner.field(
            "labels",
            self.labels != proposed.labels,
            UpdateBoundary::Replace,
        );
        planner.field(
            "bootstrap",
            self.bootstrap != proposed.bootstrap,
            UpdateBoundary::Replace,
        );
        planner.field("policy", self != proposed, UpdateBoundary::Pause);
        planner.assessment()
    }
}
