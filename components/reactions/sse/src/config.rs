// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Configuration, validation and update planning for `drasi.network/sse-reaction`.

use crate::render::SseRenderer;
use crate::routing::SseRoute;
use anyhow::{ensure, Context, Result};
use axum::http::HeaderValue;
use drasi_network_common::config::{self as shared, ListenerDescriptions, ListenerSettings};
use drasi_plugin_sdk::contracts::RefusesSetting;
use drasi_plugin_sdk::contracts::{OutputAliases, ReactionOutputs};
use drasi_plugin_sdk::update_planning::{ensure_same_component, inputs_changed, BoundaryPlanner};
use drasi_plugin_sdk::{
    lifecycle::{Assessment, UpdateBoundary},
    wire::UpdateRequest,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashMap, time::Duration};

pub(crate) const MAX_BROADCAST_CAPACITY: usize = 1_048_576;
pub(crate) const MAX_PATHS: usize = 65_536;
pub(crate) const MAX_SUBSCRIBERS: usize = 65_536;
pub(crate) const MAX_CORS_ORIGINS: usize = 64;

fn port() -> u16 {
    8080
}
fn path() -> String {
    "/events".into()
}
fn heartbeat() -> u64 {
    30_000
}
fn keep_alive() -> u64 {
    15_000
}
fn capacity() -> usize {
    1024
}
fn max_paths() -> usize {
    1024
}
fn max_subscribers() -> usize {
    1024
}
fn yes() -> bool {
    true
}

/// Settings for one SSE reaction.
///
/// Secret fields (`authToken`, `authTokenSecondary`, `tlsPrivateKeyPem`) are
/// never printed by `Debug`; `configuration()` still returns them because it is
/// the persistence hook.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SseReactionConfig {
    /// Optional aliases for incoming outputs: a map of alias to {component, port?}. Every incoming
    /// graph edge is accepted whether or not it is aliased; the graph supplies the producing
    /// component, output port and stream. An unaliased output is named after its producing
    /// component. The alias names the output in routes and snapshot URLs.
    #[serde(default, skip_serializing_if = "OutputAliases::is_empty")]
    pub outputs: OutputAliases,
    /// TCP port; zero requests an available local port.
    #[serde(default = "port")]
    pub port: u16,
    /// Absolute event-stream path without query, fragment or control characters; /snapshot and its
    /// descendants are reserved.
    #[serde(default = "path")]
    pub sse_path: String,
    /// Interval in milliseconds between JSON heartbeat data frames ({"type":"heartbeat","ts"});
    /// suspended while paused.
    #[serde(default = "heartbeat")]
    pub heartbeat_interval_ms: u64,
    /// Interval in milliseconds between SSE comment keep-alives (': keep-alive'); continue while
    /// paused so proxies keep idle streams open.
    #[serde(default = "keep_alive")]
    pub keep_alive_interval_ms: u64,
    /// Send an 'id:' field with a monotonic per-path counter. Volatile: counters restart with each
    /// activation and Last-Event-ID is not replayed.
    #[serde(default)]
    pub event_ids: bool,
    /// Maximum retained notifications per path broadcast buffer; a lagging client is disconnected
    /// and must obtain a fresh snapshot.
    #[serde(default = "capacity")]
    pub broadcast_capacity: usize,
    /// Per-output-alias added/updated/deleted body templates and optional static or templated
    /// paths; full aliases take precedence over their last dotted segment.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub routes: HashMap<String, SseRoute>,
    /// Fallback operation templates for outputs without a matching route; an empty body uses the
    /// default graph-change SSE payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_template: Option<SseRoute>,
    /// Maximum number of configured and dynamically rendered event paths, including the base path.
    /// Idle dynamic paths are pruned when the bound is reached; exceeding it otherwise fails before
    /// broadcasting the input.
    #[serde(default = "max_paths")]
    pub max_paths: usize,
    /// Maximum simultaneously connected event-stream subscribers across all paths; further
    /// subscriptions get 503.
    #[serde(default = "max_subscribers")]
    pub max_subscribers: usize,
    /// Also accept the bearer token as the access_token query parameter, for browser EventSource
    /// clients that cannot set headers. Query strings may be logged by proxies.
    #[serde(default = "yes")]
    pub allow_query_token: bool,
    /// Origins (`scheme://host[:port]`) allowed to read cross-origin; `["*"]` allows any origin. Empty
    /// sends no CORS headers.
    #[serde(default)]
    pub cors_allowed_origins: Vec<String>,
    /// Address, connection limit, header deadline, tokens, rate limit and
    /// TLS (top-level keys).
    #[serde(flatten)]
    pub listener: ListenerSettings,
    /// What the graph does with an input the reaction can never publish.
    #[serde(default)]
    pub on_permanent_failure: drasi_plugin_sdk::contracts::PermanentFailurePolicy,
}

impl SseReactionConfig {
    /// Returns the published configuration schema.
    pub fn definition() -> drasi_plugin_sdk::config::Schema {
        use drasi_plugin_sdk::contracts::ChangeClass::{Live, Runtime};
        use drasi_plugin_sdk::{config::Field, config::Schema, config::ValueType::*};
        Schema::new([
            Field::new("outputs", Object, false, "Optional aliases for incoming outputs: a map of alias to {component, port?}. Every incoming graph edge is accepted whether or not it is aliased; the graph supplies the producing component, output port and stream. An unaliased output is named after its producing component. The alias names the output in routes and snapshot URLs.").constraint(drasi_plugin_sdk::contracts::ConfigurationConstraint::output_aliases()),
            Field::new("port", Integer, false, "TCP port; zero requests an available local port.").default(port()).minimum(0).maximum(u16::MAX as u64).change(Runtime),
            Field::new("ssePath", String, false, "Absolute event-stream path without query, fragment or control characters; /snapshot and its descendants are reserved.").default(path()).change(Runtime),
            Field::new("heartbeatIntervalMs", Integer, false, "Interval in milliseconds between JSON heartbeat data frames ({\"type\":\"heartbeat\",\"ts\"}); suspended while paused.").default(heartbeat()).minimum(1).change(Live),
            Field::new("keepAliveIntervalMs", Integer, false, "Interval in milliseconds between SSE comment keep-alives (': keep-alive'); continue while paused so proxies keep idle streams open.").default(keep_alive()).minimum(1).change(Live),
            Field::new("eventIds", Boolean, false, "Send an 'id:' field with a monotonic per-path counter. Volatile: counters restart with each activation and Last-Event-ID is not replayed.").default(false).change(Live),
            Field::new("broadcastCapacity", Integer, false, "Maximum retained notifications per path broadcast buffer; a lagging client is disconnected and must obtain a fresh snapshot.").default(capacity()).minimum(1).maximum(MAX_BROADCAST_CAPACITY as u64).change(Runtime),
            Field::new("routes", Object, false, "Per-output-alias added/updated/deleted body templates and optional static or templated paths; full aliases take precedence over their last dotted segment.").default(serde_json::json!({})).try_constraint(drasi_plugin_sdk::contracts::ConfigurationConstraint::input_label_keys(serde_json::json!({}))).change(Live),
            Field::new("defaultTemplate", Object, false, "Fallback operation templates for outputs without a matching route; an empty body uses the default graph-change SSE payload.").change(Live),
            Field::new("maxPaths", Integer, false, "Maximum number of configured and dynamically rendered event paths, including the base path. Idle dynamic paths are pruned when the bound is reached; exceeding it otherwise fails before broadcasting the input.").default(max_paths()).minimum(1).maximum(MAX_PATHS as u64).change(Runtime),
            Field::new("maxSubscribers", Integer, false, "Maximum simultaneously connected event-stream subscribers across all paths; further subscriptions get 503.").default(max_subscribers()).minimum(1).maximum(MAX_SUBSCRIBERS as u64).change(Live),
            Field::new("allowQueryToken", Boolean, false, "Also accept the bearer token as the access_token query parameter, for browser EventSource clients that cannot set headers. Query strings may be logged by proxies.").default(true).change(Live),
            Field::array("corsAllowedOrigins", false, "Origins (scheme://host[:port]) allowed to read cross-origin; [\"*\"] allows any origin. Empty sends no CORS headers.", Field::item(String, "An origin, scheme://host[:port], or * alone.")).default(serde_json::json!([])).try_constraint(drasi_plugin_sdk::contracts::ConfigurationConstraint::try_new(serde_json::json!({"maxItems": MAX_CORS_ORIGINS}))).change(Live),
            Field::on_permanent_failure(),
        ]
        .into_iter()
        .chain(ListenerSettings::options(ListenerDescriptions {
            auth_token: "Bearer token required on event-stream and snapshot routes (Authorization: Bearer <token>, or ?access_token= when allowQueryToken). At least 16 visible ASCII characters.",
            rate_limit: "Per-client-address rate limit on new subscriptions, snapshot reads and preflights. Unset disables rate limiting.",
            header_read_timeout: "Deadline in milliseconds for a client to send complete request headers (and finish a TLS handshake).",
        })
        .into_iter()
        // The listener's address, limits and TLS are bound when it starts;
        // tokens and rate limits are read per request.
        .map(|field| match field.name() {
            "authToken" | "authTokenSecondary" | "allowUnauthenticated" | "rateLimitPerSecond"
            | "rateLimitBurst" => field.change(Live),
            _ => field.change(Runtime),
        })))
    }

    /// Parses and validates a configuration, including the exposure rule.
    ///
    /// # Errors
    ///
    /// Returns an error for an unknown key, a wrong type, an invalid value or
    /// an unauthenticated non-loopback listener without
    /// `allowUnauthenticated: true`.
    pub fn parse(value: Value) -> Result<Self> {
        if let Some(routes) = value.get("routes").and_then(Value::as_object) {
            for config in routes.values() {
                validate_template_fields(config)?;
            }
        }
        if let Some(config) = value
            .get("defaultTemplate")
            .filter(|value| !value.is_null())
        {
            validate_template_fields(config)?;
        }
        let config: Self = serde_json::from_value(value)?;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<()> {
        self.outputs.validate().at_setting("outputs")?;
        self.listener.validate()?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(valid_path(&self.sse_path), "ssePath", "ssePath must be an absolute HTTP path without query, fragment or control characters and outside /snapshot")?;
        shared::duration(self.heartbeat_interval_ms, "heartbeatIntervalMs")?;
        shared::duration(self.keep_alive_interval_ms, "keepAliveIntervalMs")?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            (1..=MAX_BROADCAST_CAPACITY).contains(&self.broadcast_capacity),
            "broadcastCapacity",
            "broadcastCapacity must be in 1..=1048576",
        )?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            (1..=MAX_PATHS).contains(&self.max_paths),
            "maxPaths",
            "maxPaths must be in 1..=65536",
        )?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            (1..=MAX_SUBSCRIBERS).contains(&self.max_subscribers),
            "maxSubscribers",
            "maxSubscribers must be in 1..=65536",
        )?;
        validate_cors(&self.cors_allowed_origins).at_setting("corsAllowedOrigins")?;
        self.listener.validate_exposure(true)?;
        let paths = self.renderer()?.static_paths();
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            paths.len() <= self.max_paths && paths.iter().all(|path| valid_path(path)),
            "routes",
            "configured SSE paths are invalid or exceed maxPaths",
        )?;
        Ok(())
    }

    /// Runs the checks that depend on the incoming edges: routes must name an output of
    /// this reaction.
    pub(crate) fn validate_outputs(&self, outputs: &ReactionOutputs) -> Result<()> {
        SseRenderer::validate_routes(self.routes.keys(), outputs.aliases())
    }

    /// Compiles every body and path template.
    pub(crate) fn renderer(&self) -> Result<SseRenderer> {
        SseRenderer::new(
            self.sse_path.clone(),
            self.routes.clone(),
            self.default_template.clone(),
        )
    }

    pub(crate) fn heartbeat(&self) -> Duration {
        Duration::from_millis(self.heartbeat_interval_ms)
    }

    pub(crate) fn keep_alive(&self) -> Duration {
        Duration::from_millis(self.keep_alive_interval_ms)
    }
}

pub(crate) fn valid_path(path: &str) -> bool {
    path.starts_with('/')
        && !path.contains(['?', '#'])
        && !path.chars().any(char::is_control)
        && path != "/snapshot"
        && !path.starts_with("/snapshot/")
}

/// Checks the CORS origins: `["*"]` alone, or distinct
/// `http(s)://host[:port]` origins without a path.
fn validate_cors(origins: &[String]) -> Result<()> {
    drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
        origins.len() <= MAX_CORS_ORIGINS,
        "corsAllowedOrigins",
        format!("corsAllowedOrigins accepts at most {MAX_CORS_ORIGINS} entries"),
    )?;
    if origins.iter().any(|origin| origin == "*") {
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            origins.len() == 1,
            "corsAllowedOrigins",
            "corsAllowedOrigins: \"*\" must be the only entry",
        )?;
        return Ok(());
    }
    for (index, origin) in origins.iter().enumerate() {
        let rest = origin
            .strip_prefix("https://")
            .or_else(|| origin.strip_prefix("http://"))
            .with_context(|| {
                format!("CORS origin {origin:?} must start with http:// or https://")
            })?;
        ensure!(
            !rest.is_empty()
                && !rest.contains(['/', '?', '#', '@'])
                && rest.bytes().all(|byte| byte.is_ascii_graphic())
                && HeaderValue::from_str(origin).is_ok(),
            "CORS origin {origin:?} must be scheme://host[:port] without a path"
        );
        ensure!(
            !origins[..index]
                .iter()
                .any(|other| other.eq_ignore_ascii_case(origin)),
            "duplicate CORS origin {origin:?}"
        );
    }
    Ok(())
}

fn validate_template_fields(config: &Value) -> Result<()> {
    for (operation, spec) in config
        .as_object()
        .context("SSE templates must be an object")?
    {
        ensure!(
            matches!(operation.as_str(), "added" | "updated" | "deleted"),
            "unsupported SSE template operation: {operation}"
        );
        if spec.is_null() {
            continue;
        }
        for field in spec
            .as_object()
            .context("SSE operation template must be an object")?
            .keys()
        {
            ensure!(
                matches!(field.as_str(), "template" | "path"),
                "unsupported SSE template field: {field}"
            );
        }
    }
    Ok(())
}

/// Classifies each configuration change by the weakest safe boundary.
///
/// * Pause (in place): values read per delivery or per request — templates,
///   routes, heartbeat and keep-alive intervals, event ids, tokens, CORS,
///   rate limits and the subscriber cap.
/// * Stop (restart): anything bound when the listener starts — address,
///   port, TLS, base path, broadcast capacity, path bound, connection limit
///   and header deadline.
/// * Replace: output aliases (the bound inputs are checked separately).
pub(crate) fn plan(current: &SseReactionConfig, proposed: &SseReactionConfig) -> Assessment {
    use UpdateBoundary::*;
    let (c, p) = (current, proposed);
    let mut planner = BoundaryPlanner::default();
    planner.field("outputs", c.outputs != p.outputs, Replace);
    // The policy is part of the description captured at construction.
    planner.field(
        "onPermanentFailure",
        c.on_permanent_failure != p.on_permanent_failure,
        Replace,
    );
    c.listener.plan(&p.listener, &mut planner);
    planner.field("port", c.port != p.port, Stop);
    planner.field("ssePath", c.sse_path != p.sse_path, Stop);
    planner.field(
        "broadcastCapacity",
        c.broadcast_capacity != p.broadcast_capacity,
        Stop,
    );
    planner.field("maxPaths", c.max_paths != p.max_paths, Stop);
    planner.field(
        "templates",
        c.routes != p.routes || c.default_template != p.default_template,
        Pause,
    );
    planner.field(
        "heartbeatIntervalMs",
        c.heartbeat_interval_ms != p.heartbeat_interval_ms,
        Pause,
    );
    planner.field(
        "keepAliveIntervalMs",
        c.keep_alive_interval_ms != p.keep_alive_interval_ms,
        Pause,
    );
    planner.field("eventIds", c.event_ids != p.event_ids, Pause);
    planner.field(
        "allowQueryToken",
        c.allow_query_token != p.allow_query_token,
        Pause,
    );
    planner.field(
        "corsAllowedOrigins",
        c.cors_allowed_origins != p.cors_allowed_origins,
        Pause,
    );
    planner.field(
        "maxSubscribers",
        c.max_subscribers != p.max_subscribers,
        Pause,
    );
    planner.assessment()
}

/// Assesses an update without side effects; the factory and the live
/// instance both use it. A change to the
/// incoming edges or aliases replaces the component; an invalid proposal is
/// an error, never an implicit Replace.
pub(crate) fn assess(request: &UpdateRequest) -> Result<Assessment> {
    ensure_same_component(request)?;
    let current = SseReactionConfig::parse(request.current.configuration.clone())
        .context("current configuration")?;
    let proposed = SseReactionConfig::parse(request.proposed.configuration.clone())
        .context("proposed configuration")?;
    let outputs = ReactionOutputs::from_inputs(&request.proposed.inputs, &proposed.outputs)
        .context("proposed outputs")?;
    proposed.validate_outputs(&outputs)?;
    if inputs_changed(request) {
        return Ok(Assessment::supported(
            UpdateBoundary::Replace,
            drasi_plugin_sdk::contracts::ComponentUpdateData::Preserve,
        ));
    }
    Ok(plan(&current, &proposed))
}
