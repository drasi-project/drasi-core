// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Template compilation, route resolution and change formatting.
//!
//! Every template is compiled once, when the renderer is built (construction
//! or an in-place update), by the shared template engine
//! (`drasi-template-common`): strict, unescaped, and checked
//! statically against the shared helper set in every branch.

use crate::config::{LogFormat, LogReactionConfig, RenderFailurePolicy};
use anyhow::{Context, Result};
use drasi_plugin_sdk::contracts::DeliveryFailure;
use drasi_plugin_sdk::contracts::{ChangeNotification, ChangeRoute, ReactionOutputs};
use drasi_template_common::{change_context, Templates};
use serde_json::Value;
use std::collections::BTreeMap;

const OPERATIONS: [&str; 3] = ["added", "updated", "deleted"];

fn group(route: ChangeRoute) -> usize {
    match route {
        ChangeRoute::Added => 0,
        ChangeRoute::Updated => 1,
        ChangeRoute::Deleted => 2,
    }
}

/// What one operation group of one output renders with.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Selection {
    /// A compiled template, by its source text.
    Template(String),
    /// No template, or an empty one: the configured `format`.
    Plain,
}

/// The outcome of rendering one change.
#[derive(Debug)]
pub(crate) struct Rendered {
    pub message: String,
    /// The render error when a template failed and `fallback` applied.
    pub fallback: Option<String>,
}

/// Compiled templates and the resolved per-output selections.
pub(crate) struct Renderer {
    templates: Templates,
    by_alias: BTreeMap<String, [Selection; 3]>,
    default: [Selection; 3],
    format: LogFormat,
    policy: RenderFailurePolicy,
}

impl Renderer {
    /// Compiles and validates every template and resolves every route
    /// against the bound outputs.
    pub(crate) fn new(config: &LogReactionConfig, outputs: &ReactionOutputs) -> Result<Self> {
        let mut renderer = Self::compile(config)?;
        validate_routes(config, outputs)?;
        for alias in outputs.aliases() {
            renderer
                .by_alias
                .insert(alias.to_owned(), selections(Some(alias), config));
        }
        Ok(renderer)
    }

    /// Compiles and validates templates only, for planning without inputs.
    pub(crate) fn compile(config: &LogReactionConfig) -> Result<Self> {
        let mut engine = Templates::new();
        let named = config
            .routes
            .iter()
            .map(|(route, templates)| (Some(route.as_str()), templates))
            .chain(
                config
                    .default_template
                    .iter()
                    .map(|templates| (None, templates)),
            );
        for (route, templates) in named {
            for (operation, spec) in OPERATIONS.iter().zip(templates.specs()) {
                let Some(spec) = spec.filter(|spec| !spec.template.is_empty()) else {
                    continue;
                };
                let label = match route {
                    Some(route) => format!("route '{route}' {operation}"),
                    None => format!("defaultTemplate {operation}"),
                };
                engine
                    .compile(&spec.template)
                    .with_context(|| format!("invalid log template in {label}"))?;
            }
        }
        Ok(Self {
            templates: engine,
            by_alias: BTreeMap::new(),
            default: selections(None, config),
            format: config.format,
            policy: config.render_failure_policy,
        })
    }

    /// Renders one change. Under `strict`, a render failure is an error;
    /// under `fallback`, the change is formatted with `format` and the error
    /// is returned for a warning.
    pub(crate) fn render(&self, notification: &ChangeNotification) -> Result<Rendered> {
        let context = change_context(notification)?;
        let index = group(notification.change().route());
        let selection = self
            .by_alias
            .get(notification.alias())
            .map_or(&self.default[index], |selections| &selections[index]);
        let Selection::Template(source) = selection else {
            return Ok(Rendered {
                message: format_plain(self.format, &context)?,
                fallback: None,
            });
        };
        match self.templates.render(source, &context) {
            Ok(message) => Ok(Rendered {
                message,
                fallback: None,
            }),
            Err(error) => match self.policy {
                // The same input renders the same way every time.
                RenderFailurePolicy::Strict => Err(DeliveryFailure::permanent(
                    anyhow::Error::new(error).context(format!(
                        "log template for output '{}' failed to render",
                        notification.alias()
                    )),
                )
                .into()),
                RenderFailurePolicy::Fallback => Ok(Rendered {
                    message: format_plain(self.format, &context)?,
                    fallback: Some(error.to_string()),
                }),
            },
        }
    }
}

/// Selects what each operation group renders with, by the shared rule
/// (`drasi_template_common::routing`):
/// the route named by the full alias, then by its last dotted segment, then
/// the default template; the first that defines the operation wins, and
/// none means `Plain`. An empty template is `Plain`. Without an alias only
/// the default template applies.
fn selections(alias: Option<&str>, config: &LogReactionConfig) -> [Selection; 3] {
    std::array::from_fn(|index| {
        let chosen = match alias {
            Some(alias) => drasi_template_common::routing::select(
                &config.routes,
                config.default_template.as_ref(),
                alias,
                |templates| templates.specs()[index],
            ),
            None => config
                .default_template
                .as_ref()
                .and_then(|templates| templates.specs()[index]),
        };
        match chosen {
            Some(spec) if !spec.template.is_empty() => Selection::Template(spec.template.clone()),
            _ => Selection::Plain,
        }
    })
}

/// Every route must select at least one incoming output, fully or by its
/// last dotted segment: the rule changes are routed with.
pub(crate) fn validate_routes(config: &LogReactionConfig, outputs: &ReactionOutputs) -> Result<()> {
    drasi_template_common::routing::validate_routes(
        config.routes.keys().map(String::as_str),
        outputs.aliases(),
    )
    .context("log route does not select any incoming output")
}

/// Returns the no-template representation of one change context.
pub(crate) fn format_plain(format: LogFormat, context: &Value) -> Result<String> {
    match format {
        LogFormat::Json => Ok(serde_json::to_string(context)?),
        LogFormat::Compact => Ok(format_compact(context)),
    }
}

/// Formats the compact one-line form. An image the record does not carry is shown as the
/// element identity `{namespace, id}`. A patch that removes properties
/// appends ` removed [...]`.
fn format_compact(context: &Value) -> String {
    let image = |name: &str| {
        context
            .get(name)
            .unwrap_or_else(|| context.get("identity").unwrap_or(&Value::Null))
            .to_string()
    };
    match context.get("operation").and_then(Value::as_str) {
        Some("ADD") => format!("[ADD] {}", image("after")),
        Some("DELETE") => format!("[DELETE] {}", image("before")),
        _ => {
            let mut line = format!("[UPDATE] {} -> {}", image("before"), image("after"));
            if let Some(removed) = context
                .get("removedProperties")
                .and_then(Value::as_array)
                .filter(|removed| !removed.is_empty())
            {
                line.push_str(&format!(" removed {}", Value::Array(removed.clone())));
            }
            line
        }
    }
}
