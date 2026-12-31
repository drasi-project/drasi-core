// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The settings outside `config` that may take an environment or parameter
//! reference (3.10): resolving them for a run, and the field each was
//! written in.

use std::collections::BTreeMap;

use serde::de::DeserializeOwned;

use super::error::Location;
use super::{DefinitionIssue, GraphDefinition, InstanceSettings, Setting, TelemetryEntry};
use crate::management::references::{self, Piece, Run};
use crate::management::DesiredInstance;

/// Resolves the settings of a definition, or of the authored parts of a
/// stored desired state, for one run.
pub(crate) struct Settings<'r> {
    run: Run<'r>,
    /// Whether each reference is replaced with its value.
    replace: bool,
    /// Each reference as written, by the field it was written in.
    pub(crate) expressions: BTreeMap<String, String>,
    pub(crate) issues: Vec<DefinitionIssue>,
}

impl<'r> Settings<'r> {
    pub(crate) fn new(run: Run<'r>, replace: bool) -> Self {
        Self {
            run,
            replace,
            expressions: BTreeMap::new(),
            issues: Vec::new(),
        }
    }

    /// A setting that is not text: a reference is its whole value.
    fn value<T: DeserializeOwned>(&mut self, setting: &mut Option<Setting<T>>, at: &Location) {
        let Some(Setting::Reference(expression)) = setting else {
            return;
        };
        let expression = expression.clone();
        self.expressions
            .insert(at.as_str().to_owned(), expression.clone());
        let resolved = whole(&expression)
            .and_then(|()| references::evaluate(&expression, &self.run))
            .and_then(|value| references::convert::<T>(&value));
        match resolved {
            Ok(value) if self.replace => *setting = Some(Setting::Value(value)),
            Ok(_) => {}
            Err(message) => self.problem(at, &expression, message),
        }
    }

    /// A string setting: parameter references may be part of a longer
    /// string, and `$${` writes a literal `${`.
    fn text(&mut self, setting: &mut Option<Setting<String>>, at: &Location) {
        let Some(setting) = setting else {
            return;
        };
        match setting {
            Setting::Value(text) => {
                if let Ok(Some(unescaped)) = unescaped(text) {
                    if self.replace {
                        *text = unescaped;
                    }
                }
            }
            Setting::Reference(expression) => {
                let expression = expression.clone();
                self.expressions
                    .insert(at.as_str().to_owned(), expression.clone());
                match references::evaluate(&expression, &self.run).and_then(references::text) {
                    Ok(text) if self.replace => *setting = Setting::Value(text),
                    Ok(_) => {}
                    Err(message) => self.problem(at, &expression, message),
                }
            }
        }
    }

    fn problem(&mut self, at: &Location, expression: &str, message: String) {
        self.issues.push(DefinitionIssue::new(
            at.as_str(),
            format!("`{expression}`: {message}"),
        ));
    }

    /// Every setting of a definition.
    pub(crate) fn definition(&mut self, definition: &mut GraphDefinition) {
        let root = Location::root();
        if let Some(instance) = &mut definition.instance {
            self.instance(instance, &root.key("instance"));
        }
    }

    fn instance(&mut self, instance: &mut InstanceSettings, at: &Location) {
        for (key, setting) in [
            ("activationTimeoutMs", &mut instance.activation_timeout_ms),
            ("startupTimeoutMs", &mut instance.startup_timeout_ms),
            ("shutdownTimeoutMs", &mut instance.shutdown_timeout_ms),
            (
                "constructionTimeoutMs",
                &mut instance.construction_timeout_ms,
            ),
            (
                "resourceConstructionTimeoutMs",
                &mut instance.resource_construction_timeout_ms,
            ),
            ("cleanupTimeoutMs", &mut instance.cleanup_timeout_ms),
            ("changeTimeLimitMs", &mut instance.change_time_limit_ms),
        ] {
            self.value(setting, &at.key(key));
        }
        self.value(&mut instance.retry_limit, &at.key("retryLimit"));
        if let Some(telemetry) = &mut instance.telemetry {
            self.telemetry(telemetry, &at.key("telemetry"));
        }
    }

    fn telemetry(&mut self, telemetry: &mut TelemetryEntry, at: &Location) {
        self.value(&mut telemetry.profile, &at.key("profile"));
        for (key, setting) in [
            ("tracing", &mut telemetry.tracing),
            ("metrics", &mut telemetry.metrics),
            (
                "requireDistributedTracing",
                &mut telemetry.require_distributed_tracing,
            ),
            (
                "requirePluginMetrics",
                &mut telemetry.require_plugin_metrics,
            ),
        ] {
            self.value(setting, &at.key(key));
        }
        for (index, metric) in telemetry.exclude_metrics.iter_mut().enumerate() {
            let mut setting = Some(metric.clone());
            self.text(&mut setting, &at.key("excludeMetrics").index(index));
            if let Some(setting) = setting {
                *metric = setting;
            }
        }
        self.value(&mut telemetry.sampling, &at.key("sampling"));
        self.text(&mut telemetry.trace_directives, &at.key("traceDirectives"));
        if let Some(limits) = &mut telemetry.link_limits {
            let at = at.key("linkLimits");
            self.value(&mut limits.max_links, &at.key("maxLinks"));
            self.value(&mut limits.max_bytes, &at.key("maxBytes"));
        }
    }
}

/// Refuses a reference that is not the whole value of a setting that is
/// not text.
fn whole(expression: &str) -> Result<(), String> {
    match references::scan(expression)?.as_slice() {
        [Piece::Reference { .. }] => Ok(()),
        _ => Err(
            "a reference is the whole value here; only a string setting takes a reference inside a longer string"
                .into(),
        ),
    }
}

/// Text with each `$${` escape written as `${`; `None` when it has none.
pub(crate) fn unescaped(text: &str) -> Result<Option<String>, String> {
    let pieces = references::scan(text)?;
    if !pieces.iter().any(|piece| matches!(piece, Piece::Escape)) {
        return Ok(None);
    }
    let mut output = String::new();
    for piece in pieces {
        match piece {
            Piece::Text(text) => output.push_str(text),
            Piece::Escape => output.push_str("${"),
            Piece::Reference { .. } => return Ok(None),
        }
    }
    Ok(Some(output))
}

/// Checks that the references the authored `instance` of a stored desired
/// state keeps as written still resolve in this run.
pub(crate) fn check_stored_settings(
    stored: &DesiredInstance,
    run: &Run<'_>,
    issues: &mut Vec<DefinitionIssue>,
) {
    let mut settings = Settings::new(*run, false);
    if let Some(instance) = &stored.instance {
        settings.instance(&mut instance.clone(), &Location::root().key("instance"));
    }
    issues.extend(settings.issues);
}

/// The `instance` settings of a stored desired state, each reference
/// resolved with the values of this run; `None` when it has none.
pub(crate) fn resolved_instance(
    stored: &DesiredInstance,
    parameters: &BTreeMap<String, serde_json::Value>,
) -> Result<Option<InstanceSettings>, super::DefinitionError> {
    let Some(instance) = &stored.instance else {
        return Ok(None);
    };
    let run = Run {
        declarations: &stored.parameters,
        parameters,
    };
    let mut settings = Settings::new(run, true);
    let mut resolved = instance.clone();
    settings.instance(&mut resolved, &Location::root().key("instance"));
    if settings.issues.is_empty() {
        Ok(Some(resolved))
    } else {
        Err(super::DefinitionError {
            issues: settings.issues,
        })
    }
}
