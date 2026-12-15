// Copyright 2025 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Shared plugin management types used by the host-sdk lifecycle layer
//! and consumed by host applications like drasi-server.

use std::path::PathBuf;

pub use drasi_contracts::Role;

/// Lightweight representation of a single descriptor kind provided by a plugin.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginKindEntry {
    /// The role the kind implements, one of the eight.
    pub role: Role,
    /// The kind, `<publisher>.<role>/<name>`.
    pub kind: String,
    pub config_version: String,
    pub config_schema_name: String,
    /// Optional human-facing presentation of the kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// An icon name, URL or data URI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// Lifecycle status of a loaded plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PluginStatus {
    /// Library loaded, factories registered, no instances yet.
    Loaded,
    /// Has running component instances.
    Active,
    /// Load or initialization failed.
    Failed,
}

impl std::fmt::Display for PluginStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PluginStatus::Loaded => write!(f, "Loaded"),
            PluginStatus::Active => write!(f, "Active"),
            PluginStatus::Failed => write!(f, "Failed"),
        }
    }
}

/// Events emitted by the plugin lifecycle layer.
///
/// These are broadcast through a `tokio::sync::broadcast` channel and can be
/// consumed by server-level logging or UI updates.
#[derive(Debug, Clone)]
pub enum PluginEvent {
    /// A new plugin was loaded.
    Loaded {
        plugin_id: String,
        version: String,
        kinds: Vec<PluginKindEntry>,
    },
}

/// Raw filesystem events emitted by the `PluginWatcher`.
///
/// These are policy-neutral: the watcher does not decide whether a file change
/// means load or reload. That decision belongs to the host application's
/// orchestrator layer.
#[derive(Debug, Clone)]
pub enum PluginFileEvent {
    Added(PathBuf),
    Changed(PathBuf),
    Removed(PathBuf),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kind_entry_writes_its_role_as_the_role_is_spelled() {
        let entry = PluginKindEntry {
            role: Role::BootstrapProvider,
            kind: "drasi.bootstrap-provider/postgres".into(),
            config_version: "1".into(),
            config_schema_name: "drasi.bootstrap-provider/postgres".into(),
            display_name: None,
            description: None,
            icon: None,
        };
        let value = serde_json::to_value(&entry).unwrap();
        assert_eq!(value["role"], Role::BootstrapProvider.as_str());
        assert_eq!(value["kind"], "drasi.bootstrap-provider/postgres");
    }

    #[test]
    fn plugin_status_display() {
        assert_eq!(PluginStatus::Loaded.to_string(), "Loaded");
        assert_eq!(PluginStatus::Active.to_string(), "Active");
        assert_eq!(PluginStatus::Failed.to_string(), "Failed");
    }

    #[test]
    fn plugin_kind_entry_serde_roundtrip() {
        let entry = PluginKindEntry {
            role: Role::Source,
            kind: "postgres".to_string(),
            config_version: "1.0.0".to_string(),
            config_schema_name: "PostgresSourceConfig".to_string(),
            display_name: Some("PostgreSQL".to_string()),
            description: None,
            icon: None,
        };
        let json = serde_json::to_string(&entry).expect("serialize");
        assert!(json.contains("\"displayName\":\"PostgreSQL\""));
        assert!(!json.contains("description") && !json.contains("icon"));
        let deserialized: PluginKindEntry = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(entry, deserialized);
    }
}
