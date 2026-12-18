// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Shared selection and connection settings, plus bounded snapshot reads.

use anyhow::Result;
use drasi_kubernetes_common::{client, config, ConnectionConfig, Selection};
use drasi_plugin_sdk::config::{Field, Schema, ValueType};
use drasi_plugin_sdk::contracts::{ChangeClass, ConfigurationRefusal, RefusesSetting};
use serde::de::DeserializeOwned;
use serde_json::{json, Map, Value};
use std::time::Duration;

const OWN_KEYS: &[&str] = &[
    "connection",
    "pageSize",
    "maxPages",
    "maxApiCalls",
    "maxResponseBytes",
    "maxElementBytes",
    "maxDurationMs",
    "requestTimeoutMs",
    "outputCapacity",
    "shutdownTimeoutMs",
];
const DAY_MS: u64 = 86_400_000;
const MAX_BYTES: usize = 512 * 1024 * 1024;

/// Validated Kubernetes snapshot configuration. Selection and connection
/// settings use the same types and schema as the Kubernetes source.
#[derive(Clone, Debug)]
pub struct KubernetesBootstrapConfig {
    /// Upper bound on resources, namespaces, selectors and mapped elements.
    pub selection: Selection,
    /// Cluster selection; no activation credentials are bound to bootstrap sessions.
    pub connection: ConnectionConfig,
    /// Requested objects per page (1..=10,000).
    pub page_size: u32,
    /// Maximum total list pages across all targets.
    pub max_pages: u32,
    /// Maximum discovery and list client calls combined.
    pub max_api_calls: u32,
    /// Maximum bytes read for each discovery, list or error response.
    pub max_response_bytes: usize,
    /// Maximum serialized bytes for each emitted graph element.
    pub max_element_bytes: usize,
    /// Whole-snapshot deadline, including connection and backpressure.
    pub max_duration_ms: u64,
    /// Deadline for each API call, including its response body.
    pub request_timeout_ms: u64,
    /// Maximum envelopes buffered ahead of the subscriber.
    pub output_capacity: usize,
    /// Maximum time allowed for awaited worker cleanup.
    pub shutdown_timeout_ms: u64,
    connection_present: bool,
}

fn take<T: DeserializeOwned>(map: &mut Map<String, Value>, key: &str, default: Value) -> Result<T> {
    serde_json::from_value(map.remove(key).unwrap_or(default)).at_setting(key)
}

impl KubernetesBootstrapConfig {
    /// Parses without I/O, refusing unknown or invalid settings at their location.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid connection, selection or snapshot bound.
    pub fn from_value(value: &Value) -> Result<Self> {
        let (mut own, selection) = config::split(value, OWN_KEYS)?;
        let connection_present = own.contains_key("connection");
        let config = Self {
            selection,
            connection: take(&mut own, "connection", json!({}))?,
            page_size: take(&mut own, "pageSize", json!(500))?,
            max_pages: take(&mut own, "maxPages", json!(10_000))?,
            max_api_calls: take(&mut own, "maxApiCalls", json!(10_000))?,
            max_response_bytes: take(&mut own, "maxResponseBytes", json!(16 * 1024 * 1024))?,
            max_element_bytes: take(&mut own, "maxElementBytes", json!(1024 * 1024))?,
            max_duration_ms: take(&mut own, "maxDurationMs", json!(300_000))?,
            request_timeout_ms: take(&mut own, "requestTimeoutMs", json!(30_000))?,
            output_capacity: take(&mut own, "outputCapacity", json!(16))?,
            shutdown_timeout_ms: take(&mut own, "shutdownTimeoutMs", json!(10_000))?,
            connection_present,
        };
        config.validate()?;
        Ok(config)
    }

    /// Checks configuration-only rules, including directly constructed values.
    ///
    /// # Errors
    ///
    /// Returns a setting-located refusal for any invalid value.
    pub fn validate(&self) -> Result<()> {
        self.selection.validate()?;
        self.connection.validate()?;
        for (setting, value, maximum) in [
            ("pageSize", u64::from(self.page_size), 10_000),
            ("maxPages", u64::from(self.max_pages), 1_000_000),
            ("maxApiCalls", u64::from(self.max_api_calls), 1_000_000),
            (
                "maxResponseBytes",
                self.max_response_bytes as u64,
                MAX_BYTES as u64,
            ),
            (
                "maxElementBytes",
                self.max_element_bytes as u64,
                MAX_BYTES as u64,
            ),
            ("maxDurationMs", self.max_duration_ms, DAY_MS),
            ("requestTimeoutMs", self.request_timeout_ms, DAY_MS),
            ("outputCapacity", self.output_capacity as u64, 100_000),
            ("shutdownTimeoutMs", self.shutdown_timeout_ms, DAY_MS),
        ] {
            ConfigurationRefusal::ensure(
                (1..=maximum).contains(&value),
                setting,
                format!("must be between 1 and {maximum}"),
            )?;
        }
        Ok(())
    }

    /// Serializes scalar defaults, preserving optional connection/default-field presence.
    ///
    /// # Errors
    ///
    /// Returns an error if shared configuration cannot be serialized.
    pub fn to_value(&self) -> Result<Value> {
        let mut own = json!({
            "pageSize": self.page_size,
            "maxPages": self.max_pages,
            "maxApiCalls": self.max_api_calls,
            "maxResponseBytes": self.max_response_bytes,
            "maxElementBytes": self.max_element_bytes,
            "maxDurationMs": self.max_duration_ms,
            "requestTimeoutMs": self.request_timeout_ms,
            "outputCapacity": self.output_capacity,
            "shutdownTimeoutMs": self.shutdown_timeout_ms,
        });
        if self.connection_present || self.connection != ConnectionConfig::default() {
            own["connection"] = serde_json::to_value(&self.connection)?;
        }
        config::merge(own, &self.selection)
    }

    pub(crate) fn duration(&self) -> Duration {
        Duration::from_millis(self.max_duration_ms)
    }

    pub(crate) fn request_timeout(&self) -> Duration {
        Duration::from_millis(self.request_timeout_ms)
    }
}

/// Published configuration, with shared settings and per-declaration change marks.
pub fn definition() -> Schema {
    let integer = |name, description, default, maximum| {
        Field::new(name, ValueType::Integer, false, description)
            .default(default)
            .minimum(1)
            .maximum(maximum)
            .change(ChangeClass::Runtime)
    };
    Schema::new(Selection::options().into_iter().chain([
        client::definition(),
        integer("pageSize", "Objects requested per list page.", 500u64, 10_000),
        integer("maxPages", "Maximum list pages across the whole snapshot.", 10_000, 1_000_000),
        integer("maxApiCalls", "Maximum discovery and list client calls combined; injected client middleware may retry within a call.", 10_000, 1_000_000),
        integer("maxResponseBytes", "Maximum bytes in each discovery, list or error response; exceeding it fails without truncation.", 16 * 1024 * 1024, MAX_BYTES as u64),
        integer("maxElementBytes", "Maximum serialized bytes in one emitted graph element.", 1024 * 1024, MAX_BYTES as u64),
        integer("maxDurationMs", "Deadline for the whole snapshot, including connection and subscriber backpressure.", 300_000, DAY_MS),
        integer("requestTimeoutMs", "Deadline for each API request and its response body.", 30_000, DAY_MS),
        integer("outputCapacity", "Envelopes buffered ahead of the subscriber.", 16, 100_000),
        integer("shutdownTimeoutMs", "Deadline for awaited snapshot-worker cleanup.", 10_000, DAY_MS),
    ]))
}
