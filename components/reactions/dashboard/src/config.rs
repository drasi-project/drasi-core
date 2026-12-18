// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Strict configuration and pure update planning.

use std::{collections::BTreeSet, time::Duration};

use anyhow::{Context, Result};
use axum::http::HeaderValue;
use drasi_network_common::config::{ListenerDescriptions, ListenerSettings};
use drasi_plugin_sdk::{
    config::{Field, Schema, ValueType},
    contracts::{
        ChangeClass, ConfigurationConstraint, ConfigurationRefusal, OutputAliases,
        PermanentFailurePolicy, ReactionOutputs, RefusesSetting,
    },
    lifecycle::{Assessment, UpdateBoundary},
    update_planning::{self, BoundaryPlanner},
    wire::UpdateRequest,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::dashboards::{self, Dashboard};

const MAX_SNAPSHOT_ROWS: usize = 10_000_000;
const MAX_BROADCAST_CAPACITY: usize = 1_048_576;
const MAX_SUBSCRIBERS: usize = 65_536;
const MAX_HEARTBEAT_MS: u64 = 3_600_000;
const MAX_CORS_ORIGINS: usize = 64;

fn port() -> u16 {
    3000
}
fn heartbeat() -> u64 {
    30_000
}
fn max_drafts() -> usize {
    16
}
fn max_rows() -> usize {
    100_000
}
fn capacity() -> usize {
    1024
}
fn subscribers() -> usize {
    256
}
fn yes() -> bool {
    true
}

/// Dashboard settings. Secret listener values have redacted `Debug`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DashboardReactionConfig {
    /// Derived input labels; authors never write this setting.
    #[serde(default, skip_serializing_if = "OutputAliases::is_empty")]
    pub outputs: OutputAliases,
    /// Listener port; zero requests an available local port.
    #[serde(default = "port")]
    pub port: u16,
    /// WebSocket heartbeat interval, suspended while paused.
    #[serde(default = "heartbeat")]
    pub heartbeat_interval_ms: u64,
    /// Authoritative, read-only authored dashboards.
    #[serde(default)]
    pub dashboards: Vec<Dashboard>,
    /// Maximum in-memory browser drafts; zero disables editing.
    #[serde(default = "max_drafts")]
    pub max_draft_dashboards: usize,
    /// Maximum materialized rows per alias; overflow fails the view.
    #[serde(default = "max_rows")]
    pub max_snapshot_rows: usize,
    /// Maximum retained live batches.
    #[serde(default = "capacity")]
    pub broadcast_capacity: usize,
    /// Maximum connected WebSocket sessions.
    #[serde(default = "subscribers")]
    pub max_subscribers: usize,
    /// Accept access_token in URLs; query strings may be logged by proxies.
    #[serde(default = "yes")]
    pub allow_query_token: bool,
    /// Allowed cross-origin callers; empty permits only same-origin use.
    #[serde(default)]
    pub cors_allowed_origins: Vec<String>,
    /// Shared address, connection limits, tokens, rate limit and (m)TLS.
    #[serde(flatten)]
    pub listener: ListenerSettings,
    /// The graph's policy for an input that cannot be published.
    #[serde(default)]
    pub on_permanent_failure: PermanentFailurePolicy,
}

impl DashboardReactionConfig {
    /// Publishes all settings, defaults, ranges and change classes.
    pub fn definition() -> Schema {
        use ChangeClass::{Live, Runtime};
        use ValueType::*;
        Schema::new([
            Field::new("outputs", Object, false, "The derived `inputLabels` setting: DrasiLib fills this from graph inputs (as labels, or producer names), mapping each label to {component, port}, and refuses a definition that writes it. Authors never write it. Hosts constructing outside definitions supply it. Widgets and browser queries use these labels.").constraint(ConfigurationConstraint::output_aliases()),
            Field::new("port", Integer, false, "TCP port for the UI, API and WebSocket; zero requests an available local port.").default(port()).minimum(0).maximum(u16::MAX as u64).change(Runtime),
            Field::new("heartbeatIntervalMs", Integer, false, "Milliseconds between WebSocket heartbeats; suspended while paused.").default(heartbeat()).minimum(1).maximum(MAX_HEARTBEAT_MS).change(Live),
            Field::new("dashboards", Array, false, "Authoritative, read-only dashboards. Widget query settings must name an incoming input label.").default(serde_json::json!([])).try_constraint(ConfigurationConstraint::try_new(dashboards::schema())).change(Live),
            Field::new("maxDraftDashboards", Integer, false, "Maximum in-memory editable browser drafts; zero disables editing. Drafts are lost on recreation or process exit.").default(max_drafts()).minimum(0).maximum(dashboards::MAX_DRAFTS as u64).change(Live),
            Field::new("maxSnapshotRows", Integer, false, "Maximum materialized rows per input label. Exceeding it fails loudly, never truncates. A change replaces the component and rebuilds its views.").default(max_rows()).minimum(1).maximum(MAX_SNAPSHOT_ROWS as u64).change(Runtime),
            Field::new("broadcastCapacity", Integer, false, "Retained live batches; lagging browsers atomically resynchronize from the current view.").default(capacity()).minimum(1).maximum(MAX_BROADCAST_CAPACITY as u64).change(Runtime),
            Field::new("maxSubscribers", Integer, false, "Maximum connected WebSocket sessions; further sessions receive 503.").default(subscribers()).minimum(1).maximum(MAX_SUBSCRIBERS as u64).change(Live),
            Field::new("allowQueryToken", Boolean, false, "Accept access_token on page, API and WebSocket URLs. The page exchanges it for an HttpOnly SameSite=Strict cookie and redirects without the token. Proxies may log query strings.").default(yes()).change(Live),
            Field::array("corsAllowedOrigins", false, "Allowed scheme://host[:port] origins; * alone allows any origin. Empty permits only same-origin callers.", Field::item(String, "An HTTP(S) origin, or * alone.")).default(serde_json::json!([])).try_constraint(ConfigurationConstraint::try_new(serde_json::json!({"maxItems": MAX_CORS_ORIGINS}))).change(Live),
            Field::on_permanent_failure(),
        ].into_iter().chain(ListenerSettings::options(ListenerDescriptions {
            auth_token: "Bearer token protecting API and WebSocket routes, accepted in Authorization headers, session cookies, or access_token URLs when enabled. At least 16 visible ASCII characters.",
            rate_limit: "Per-client-address rate limit for API requests, sign-in, WebSocket upgrades and preflights. Unset disables it.",
            header_read_timeout: "Milliseconds allowed for request headers and TLS handshakes.",
        }).into_iter().map(|field| match field.name() {
            "authToken" | "authTokenSecondary" | "allowUnauthenticated" | "rateLimitPerSecond" | "rateLimitBurst" => field.change(Live),
            _ => field.change(Runtime),
        })))
    }

    /// Parses settings and checks cross-field rules without I/O.
    ///
    /// # Errors
    ///
    /// Refuses unknown fields, invalid dashboards, unsafe exposure or invalid limits.
    pub fn parse(value: Value) -> Result<Self> {
        let config: Self = serde_json::from_value(value)?;
        config.outputs.validate().at_setting("outputs")?;
        config.listener.validate()?;
        config.listener.validate_exposure(true)?;
        for (valid, setting, message) in [
            (
                (1..=MAX_HEARTBEAT_MS).contains(&config.heartbeat_interval_ms),
                "heartbeatIntervalMs",
                "must be in 1..=3600000",
            ),
            (
                config.max_draft_dashboards <= dashboards::MAX_DRAFTS,
                "maxDraftDashboards",
                "must be in 0..=256",
            ),
            (
                (1..=MAX_SNAPSHOT_ROWS).contains(&config.max_snapshot_rows),
                "maxSnapshotRows",
                "must be in 1..=10000000",
            ),
            (
                (1..=MAX_BROADCAST_CAPACITY).contains(&config.broadcast_capacity),
                "broadcastCapacity",
                "must be in 1..=1048576",
            ),
            (
                (1..=MAX_SUBSCRIBERS).contains(&config.max_subscribers),
                "maxSubscribers",
                "must be in 1..=65536",
            ),
        ] {
            ConfigurationRefusal::ensure(valid, setting, message)?;
        }
        dashboards::validate_configured(&config.dashboards).at_setting("dashboards")?;
        validate_cors(&config.cors_allowed_origins).at_setting("corsAllowedOrigins")?;
        Ok(config)
    }

    pub(crate) fn validate_outputs(&self, outputs: &ReactionOutputs) -> Result<()> {
        let aliases: BTreeSet<_> = outputs.aliases().collect();
        for dashboard in &self.dashboards {
            dashboard.check_queries(&aliases)?;
        }
        Ok(())
    }

    pub(crate) fn heartbeat(&self) -> Duration {
        Duration::from_millis(self.heartbeat_interval_ms)
    }
}

fn validate_cors(origins: &[String]) -> Result<()> {
    anyhow::ensure!(origins.len() <= MAX_CORS_ORIGINS, "at most 64 CORS origins");
    if origins.iter().any(|origin| origin == "*") {
        anyhow::ensure!(origins.len() == 1, "* must be the only CORS origin");
        return Ok(());
    }
    for (index, origin) in origins.iter().enumerate() {
        let rest = origin
            .strip_prefix("https://")
            .or_else(|| origin.strip_prefix("http://"))
            .context("CORS origins must start with http:// or https://")?;
        anyhow::ensure!(
            !rest.is_empty()
                && !rest.contains(['/', '?', '#', '@'])
                && rest.bytes().all(|byte| byte.is_ascii_graphic())
                && HeaderValue::from_str(origin).is_ok(),
            "CORS origin must be scheme://host[:port]"
        );
        anyhow::ensure!(
            !origins[..index]
                .iter()
                .any(|other| other.eq_ignore_ascii_case(origin)),
            "duplicate CORS origin"
        );
    }
    Ok(())
}

pub(crate) fn assess(request: &UpdateRequest) -> Result<Assessment> {
    use UpdateBoundary::*;
    let (c, p) = update_planning::configurations(request, |value| {
        DashboardReactionConfig::parse(value.clone())
    })?;
    let outputs =
        ReactionOutputs::from_inputs(&request.proposed.inputs, &p.outputs).at_setting("outputs")?;
    p.validate_outputs(&outputs).at_setting("dashboards")?;
    let mut planner = BoundaryPlanner::default();
    planner.field("inputs", update_planning::inputs_changed(request), Replace);
    planner.field("outputs", c.outputs != p.outputs, Replace);
    planner.field(
        "onPermanentFailure",
        c.on_permanent_failure != p.on_permanent_failure,
        Replace,
    );
    planner.field(
        "maxSnapshotRows",
        c.max_snapshot_rows != p.max_snapshot_rows,
        Replace,
    );
    planner.field("port", c.port != p.port, Stop);
    planner.field(
        "broadcastCapacity",
        c.broadcast_capacity != p.broadcast_capacity,
        Stop,
    );
    planner.field("dashboards", c.dashboards != p.dashboards, Pause);
    planner.field(
        "maxDraftDashboards",
        c.max_draft_dashboards != p.max_draft_dashboards,
        Pause,
    );
    planner.field(
        "heartbeatIntervalMs",
        c.heartbeat_interval_ms != p.heartbeat_interval_ms,
        Pause,
    );
    planner.field(
        "maxSubscribers",
        c.max_subscribers != p.max_subscribers,
        Pause,
    );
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
    c.listener.plan(&p.listener, &mut planner);
    Ok(planner.assessment())
}
