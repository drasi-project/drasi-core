// Copyright 2026 The Drasi Authors.
// SPDX-License-Identifier: Apache-2.0

use anyhow::{Context, Result};
use drasi_kubernetes_common::{client, config, ConnectionConfig, Selection};
use drasi_plugin_sdk::config::{Field, Schema, ValueType};
use drasi_plugin_sdk::contracts::{
    definition::DerivedSetting, ChangeClass, ConfigurationRefusal, StreamId,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const OWN_KEYS: [&str; 3] = ["stream", "connection", "reconnectBudgetMs"];

fn reconnect_budget() -> u64 {
    30_000
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Own {
    stream: StreamId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    connection: Option<ConnectionConfig>,
    #[serde(default = "reconnect_budget")]
    reconnect_budget_ms: u64,
}

/// Validated Kubernetes source settings, including the graph-derived stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KubernetesSourceConfig {
    pub stream: StreamId,
    pub connection: ConnectionConfig,
    pub selection: Selection,
    pub reconnect_budget_ms: u64,
    connection_configured: bool,
}

impl KubernetesSourceConfig {
    pub fn from_value(value: &Value) -> Result<Self> {
        let (own, selection) = config::split(value, &OWN_KEYS)?;
        let own: Own = serde_json::from_value(Value::Object(own))
            .context("invalid Kubernetes source configuration")?;
        let connection_configured = own.connection.is_some();
        let connection = own.connection.unwrap_or_default();
        connection.validate()?;
        ConfigurationRefusal::ensure(
            own.reconnect_budget_ms <= 600_000,
            "reconnectBudgetMs",
            "must be at most 600000 milliseconds",
        )?;
        Ok(Self {
            stream: own.stream,
            connection,
            selection,
            connection_configured,
            reconnect_budget_ms: own.reconnect_budget_ms,
        })
    }

    pub fn to_value(&self) -> Result<Value> {
        config::merge(
            serde_json::to_value(Own {
                stream: self.stream.clone(),
                connection: self.connection_configured.then(|| self.connection.clone()),
                reconnect_budget_ms: self.reconnect_budget_ms,
            })?,
            &self.selection,
        )
    }
}

/// The source schema; selection and connectivity are shared with the provider.
pub fn definition() -> Schema {
    Schema::new(
        [
            Field::new(
                "stream",
                ValueType::String,
                true,
                "Graph-derived output stream.",
            )
            .derived(DerivedSetting::Stream),
            client::definition(),
            Field::new(
                "reconnectBudgetMs",
                ValueType::Integer,
                false,
                "Bounded reconnect budget in milliseconds; zero fails immediately.",
            )
            .default(30_000)
            .minimum(0)
            .maximum(600_000u64)
            .change(ChangeClass::Runtime),
        ]
        .into_iter()
        .chain(Selection::options()),
    )
}
