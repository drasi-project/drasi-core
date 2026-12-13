// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path, PathBuf},
};

use anyhow::{ensure, Context, Result};
use drasi_bridge_common::{BRIDGE_REACTION, BRIDGE_SOURCE};
use drasi_lib::{
    definition::GraphDefinition,
    graph::{ComponentConstruction, ComponentId, ComponentName, ConfigurationValue},
    management::DesiredInstance,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
/// The only accepted manifest version.
pub const MANIFEST_VERSION: u32 = 3;
/// At most this many named provider instances.
pub const MAX_PROVIDERS: usize = 32;
pub const MAX_HIERARCHY_DEPTH: usize = 8;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PluginLibrary {
    /// An exact library path, not a directory to discover or execute.
    pub path: PathBuf,
    /// Optional content pin, checked before loading any executable metadata.
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfigurationStorage {
    /// An external, owner-only file containing exactly 32 raw key bytes.
    pub key_file: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeBudget {
    pub worker_threads: usize,
    pub blocking_threads: usize,
    pub max_owned_children: usize,
    pub max_control_connections: usize,
    pub max_control_frame_bytes: usize,
    pub max_control_operations: usize,
    pub diagnostic_bytes: usize,
    pub index_memory_bytes: usize,
    pub startup_timeout_ms: u64,
    pub operation_timeout_ms: u64,
    pub peer_timeout_ms: u64,
    pub health_interval_ms: u64,
    /// A requested hard sandbox is rejected rather than confused with scheduling.
    pub require_hard_resource_isolation: bool,
    pub require_kernel_parent_death: bool,
}

impl Default for RuntimeBudget {
    fn default() -> Self {
        Self {
            worker_threads: 2,
            blocking_threads: 4,
            max_owned_children: 8,
            max_control_connections: 8,
            max_control_frame_bytes: MAX_MANIFEST_BYTES + 64 * 1024,
            max_control_operations: 128,
            diagnostic_bytes: 4096,
            index_memory_bytes: 64 * 1024 * 1024,
            startup_timeout_ms: 30_000,
            operation_timeout_ms: 30_000,
            peer_timeout_ms: 500,
            health_interval_ms: 250,
            require_hard_resource_isolation: false,
            require_kernel_parent_death: false,
        }
    }
}

impl RuntimeBudget {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (1..=64).contains(&self.worker_threads),
            "workerThreads must be 1..64"
        );
        ensure!(
            (1..=64).contains(&self.blocking_threads),
            "blockingThreads must be 1..64"
        );
        ensure!(
            self.max_owned_children <= 32,
            "at most 32 local children are supported"
        );
        ensure!(
            (1..=64).contains(&self.max_control_connections),
            "invalid control connection budget"
        );
        ensure!(
            (4096..=2 * MAX_MANIFEST_BYTES).contains(&self.max_control_frame_bytes),
            "invalid control frame budget"
        );
        ensure!(
            (8..=1024).contains(&self.max_control_operations),
            "invalid operation budget"
        );
        ensure!(
            (256..=65536).contains(&self.diagnostic_bytes),
            "invalid diagnostic budget"
        );
        ensure!(
            (1024 * 1024..=1024 * 1024 * 1024).contains(&self.index_memory_bytes),
            "invalid shared RocksDB memory budget"
        );
        for timeout in [self.startup_timeout_ms, self.operation_timeout_ms] {
            ensure!(
                (100..=300_000).contains(&timeout),
                "lifecycle timeout must be 100..300000 ms"
            );
        }
        ensure!(
            (20..=5000).contains(&self.peer_timeout_ms),
            "invalid peer timeout"
        );
        ensure!(
            (20..=5000).contains(&self.health_interval_ms),
            "invalid health interval"
        );
        ensure!(
            !self.require_hard_resource_isolation,
            "hard CPU/memory/security isolation is unsupported; runtime budgets are not an OS sandbox"
        );
        ensure!(
            !self.require_kernel_parent_death,
            "kernel-enforced parent-death fencing is unsupported; the Unix watchdog requires OS scheduling"
        );
        Ok(())
    }
}

/// Host-level cuts, not a special DrasiLib shutdown mode. A stage names
/// components of this instance's graph by name; the host resolves each name
/// to its component ID when it stops.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum StopStage {
    Quiesce { components: Vec<ComponentName> },
    StopChild { component: ComponentName },
}

/// A stop stage with its names resolved to component IDs.
#[derive(Debug, Clone)]
pub(crate) enum ResolvedStage {
    Quiesce(Vec<ComponentId>),
    StopChild(ComponentId),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HostConfig {
    pub version: u32,
    pub instance_id: String,
    /// Stable, private directory exclusively locked by this instance process.
    pub state_dir: PathBuf,
    #[serde(default)]
    pub plugins: Vec<PluginLibrary>,
    /// The instance's graph. It seeds the instance when its configuration
    /// store holds no configuration, and is applied as the desired state
    /// otherwise. It is not part of the manifest fingerprint: a change to it
    /// reaches a running instance by an apply.
    pub definition: GraphDefinition,
    #[serde(default)]
    pub runtime: RuntimeBudget,
    #[serde(default)]
    pub configuration_store: Option<ConfigurationStorage>,
    /// Named host provider instances (secret stores, identity providers and
    /// index providers), constructed before the graph. Secret stores are
    /// constructed first; others may reference them by name. File-backed
    /// index providers store data under `stateDir/indexes/<name>`.
    #[serde(default)]
    pub providers: BTreeMap<String, drasi_host_sdk::management::ProviderSelector>,
    /// Required for graphs containing inter-instance data endpoints.
    #[serde(default)]
    pub stop_stages: Vec<StopStage>,
}

impl HostConfig {
    pub fn empty(instance_id: impl Into<String>, state_dir: impl Into<PathBuf>) -> Self {
        Self {
            version: MANIFEST_VERSION,
            instance_id: instance_id.into(),
            state_dir: state_dir.into(),
            plugins: Vec::new(),
            definition: GraphDefinition::new(),
            runtime: RuntimeBudget::default(),
            configuration_store: None,
            providers: BTreeMap::new(),
            stop_stages: Vec::new(),
        }
    }

    /// Pure structural validation. In particular this never loads a child's
    /// library, asks for its factory metadata, or runs its record validators.
    pub fn validate(&self) -> Result<()> {
        ensure!(
            serde_json::to_vec(self)?.len() <= MAX_MANIFEST_BYTES,
            "manifest exceeds byte budget"
        );
        let mut instances = BTreeSet::new();
        let mut paths = BTreeSet::new();
        self.validate_tree(0, &mut instances, &mut paths)
    }

    fn validate_tree(
        &self,
        depth: usize,
        instances: &mut BTreeSet<String>,
        paths: &mut BTreeSet<PathBuf>,
    ) -> Result<()> {
        ensure!(
            depth <= MAX_HIERARCHY_DEPTH,
            "instance hierarchy is too deep"
        );
        ensure!(
            self.version == MANIFEST_VERSION,
            "unsupported host manifest version {}; version {MANIFEST_VERSION} is required",
            self.version
        );
        validate_name(&self.instance_id)?;
        validate_path(&self.state_dir)?;
        ensure!(
            instances.insert(self.instance_id.clone()),
            "instance identity is shared across owned hosts"
        );
        ensure!(
            paths.insert(self.state_dir.clone()),
            "state directory is shared across owned hosts"
        );
        self.runtime.validate()?;
        ensure!(self.plugins.len() <= 64, "plugin allowlist exceeds budget");
        let mut plugins = BTreeSet::new();
        for plugin in &self.plugins {
            validate_path(&plugin.path)?;
            ensure!(
                plugins.insert(plugin.path.clone()),
                "duplicate plugin allowlist path"
            );
            if let Some(hash) = &plugin.sha256 {
                ensure!(
                    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
                    "invalid plugin SHA-256"
                );
            }
        }
        if let Some(store) = &self.configuration_store {
            validate_path(&store.key_file)?;
        }
        ensure!(
            self.providers.len() <= MAX_PROVIDERS,
            "provider budget exceeded"
        );
        for name in self.providers.keys() {
            validate_name(name)?;
            ensure!(
                name != drasi_host_sdk::management::ENVIRONMENT_RESOLVER,
                "provider name {name} is reserved"
            );
        }
        let children = self.child_configs()?;
        ensure!(
            children.len() <= self.runtime.max_owned_children,
            "owned-child budget exceeded"
        );
        for (name, child) in &children {
            child
                .validate_tree(depth + 1, instances, paths)
                .with_context(|| format!("services.{name}.config.manifest"))?;
        }
        ensure!(self.stop_stages.len() <= 256, "stop-stage budget exceeded");
        Ok(())
    }

    /// The digest of the host settings: the manifest without its
    /// definition.
    pub fn fingerprint(&self) -> Result<String> {
        let mut value = serde_json::to_value(self)?;
        if let Some(settings) = value.as_object_mut() {
            settings.remove("definition");
        }
        Ok(digest(&serde_json::to_vec(&value)?))
    }

    /// The manifests of the children the definition declares, by the name
    /// of their `drasi.host/local-child` service.
    pub fn child_configs(&self) -> Result<BTreeMap<String, HostConfig>> {
        let mut children = BTreeMap::new();
        for (name, entry) in &self.definition.services {
            if entry.kind != crate::HOST_LOCAL_CHILD {
                continue;
            }
            let manifest = entry
                .config
                .as_ref()
                .and_then(|config| config.get("manifest"))
                .with_context(|| format!("services.{name}.config.manifest is required"))?;
            let child = serde_json::from_value(manifest.clone())
                .with_context(|| format!("services.{name}.config.manifest"))?;
            children.insert(name.clone(), child);
        }
        Ok(children)
    }

    /// The stop stages with their names resolved against the stored
    /// configuration `desired`, checked as a composition plan when the graph
    /// has bridge endpoints.
    pub(crate) fn stop_plan(&self, desired: &DesiredInstance) -> Result<Vec<ResolvedStage>> {
        let id = |name: &ComponentName| {
            desired
                .topology
                .components
                .iter()
                .find(|component| &component.name == name)
                .map(|component| component.descriptor.id().clone())
                .with_context(|| {
                    format!("stop stage names `{name}`, which is no component of this instance")
                })
        };
        let stages = self
            .stop_stages
            .iter()
            .map(|stage| {
                Ok(match stage {
                    StopStage::Quiesce { components } => {
                        ResolvedStage::Quiesce(components.iter().map(id).collect::<Result<_>>()?)
                    }
                    StopStage::StopChild { component } => ResolvedStage::StopChild(id(component)?),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let children = stored_children(desired);
        let bridge_components: Vec<_> = desired
            .topology
            .components
            .iter()
            .filter_map(|component| {
                let ComponentConstruction::Factory(spec) = &component.construction else {
                    return None;
                };
                matches!(
                    spec.implementation.name.as_ref(),
                    BRIDGE_SOURCE | BRIDGE_REACTION
                )
                .then_some((component, spec))
            })
            .collect();
        if bridge_components.is_empty() {
            return Ok(stages);
        }
        ensure!(!stages.is_empty(), "bridge composition requires an explicit quiesce/child-stop plan; endpoints remain open");
        let mut cuts = BTreeMap::new();
        let mut stops = BTreeMap::new();
        for (stage, value) in stages.iter().enumerate() {
            match value {
                ResolvedStage::Quiesce(components) => {
                    for id in components {
                        ensure!(
                            cuts.insert(id.clone(), stage).is_none(),
                            "duplicate quiesce cut"
                        );
                    }
                }
                ResolvedStage::StopChild(component) => {
                    ensure!(
                        children.contains_key(component),
                        "stop plan refers to an unowned child"
                    );
                    ensure!(
                        stops.insert(component.clone(), stage).is_none(),
                        "duplicate child-stop stage"
                    );
                }
            }
        }
        ensure!(
            children.keys().all(|id| stops.contains_key(id)),
            "stop plan does not cover every owned child"
        );
        for (component, spec) in bridge_components {
            let source = spec.implementation.name.as_ref() == BRIDGE_SOURCE;
            let peer_key = if source {
                "senderInstance"
            } else {
                "receiverInstance"
            };
            let peer = match spec.configuration.get(peer_key) {
                Some(ConfigurationValue::Literal(value)) => value.as_str(),
                _ => None,
            }
            .context("composition stop requires a literal bridge peer identity")?;
            let child = children
                .iter()
                .find(|(_, instance)| instance.as_deref() == Some(peer));
            let own = component.descriptor.id();
            if source {
                let cut = cuts
                    .get(own)
                    .context("every bridge ingress needs an explicit local drain/quiesce stage")?;
                if let Some((id, _)) = child {
                    ensure!(
                        *cut > stops[id],
                        "return ingress must remain live until its child stops"
                    );
                }
            } else {
                let cut = cuts
                    .get(own)
                    .context("every bridge egress needs an explicit local quiesce cut")?;
                let mut upstream = vec![own.clone()];
                let mut seen = BTreeSet::new();
                while let Some(consumer) = upstream.pop() {
                    if !seen.insert(consumer.clone()) {
                        continue;
                    }
                    for producer in desired
                        .topology
                        .relationships
                        .iter()
                        .filter(|edge| edge.definition.to.component == consumer)
                        .map(|edge| &edge.definition.from.component)
                        .chain(
                            desired
                                .topology
                                .subscriptions
                                .iter()
                                .filter(|(_, target)| *target == consumer)
                                .map(|(source, _)| source),
                        )
                    {
                        ensure!(cuts.get(producer).is_some_and(|stage| stage <= cut),
                            "bridge egress cut must include its complete local upstream path before the receiver stops");
                        upstream.push(producer.clone());
                    }
                }
                if let Some((id, _)) = child {
                    ensure!(
                        *cut < stops[id],
                        "drain child-bound egress before stopping the receiver"
                    );
                }
            }
        }
        Ok(stages)
    }
}

/// The stored configuration's `drasi.host/local-child` components, with the
/// instance ID of each child where its manifest states it literally.
fn stored_children(desired: &DesiredInstance) -> BTreeMap<ComponentId, Option<String>> {
    desired
        .topology
        .components
        .iter()
        .filter_map(|component| {
            let ComponentConstruction::Factory(spec) = &component.construction else {
                return None;
            };
            (spec.implementation.name.as_ref() == crate::HOST_LOCAL_CHILD).then(|| {
                let instance = match spec.configuration.get("manifest") {
                    Some(ConfigurationValue::Literal(manifest)) => manifest
                        .get("instanceId")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned),
                    Some(ConfigurationValue::Object(members)) => members
                        .get("instanceId")
                        .and_then(ConfigurationValue::literal)
                        .and_then(|value| value.as_str().map(str::to_owned)),
                    _ => None,
                };
                (component.descriptor.id().clone(), instance)
            })
        })
        .collect()
}

pub(crate) fn validate_name(value: &str) -> Result<()> {
    ensure!(
        !value.is_empty()
            && value.len() <= 128
            && value
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
            && value != "."
            && value != "..",
        "identity must contain 1..128 ASCII letters, digits, '.', '_' or '-'"
    );
    Ok(())
}

pub(crate) fn validate_path(path: &Path) -> Result<()> {
    ensure!(path.is_absolute(), "host paths must be absolute and stable");
    ensure!(
        path.components()
            .all(|c| !matches!(c, Component::ParentDir | Component::CurDir)),
        "host paths must be normalized"
    );
    Ok(())
}

pub(crate) fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn manifest_identity_does_not_include_process_generation() {
        let config = HostConfig::empty("stable", PathBuf::from("/stable/instance"));
        config.validate().unwrap();
        let decoded: HostConfig =
            serde_json::from_slice(&serde_json::to_vec(&config).unwrap()).unwrap();
        assert_eq!(
            config.fingerprint().unwrap(),
            decoded.fingerprint().unwrap()
        );
        assert!(HostConfig::empty("../escape", "/stable")
            .validate()
            .is_err());
    }

    #[test]
    fn manifest_keys_and_stop_stage_kinds_are_camel_case() {
        let config: HostConfig = serde_json::from_value(serde_json::json!({
            "version": MANIFEST_VERSION,
            "instanceId": "host",
            "stateDir": "/stable",
            "configurationStore": {"keyFile": "/stable/key"},
            "runtime": {"workerThreads": 3, "maxOwnedChildren": 2},
            "definition": {"version": 1},
            "stopStages": [{"kind": "stopChild", "component": "orders"}]
        }))
        .unwrap();
        assert_eq!(config.runtime.worker_threads, 3);
        assert!(matches!(
            config.stop_stages[..],
            [StopStage::StopChild { .. }]
        ));
        assert!(serde_json::from_value::<HostConfig>(serde_json::json!({
            "version": MANIFEST_VERSION,
            "instance_id": "host",
            "state_dir": "/stable",
            "definition": {"version": 1}
        }))
        .is_err());
    }

    #[test]
    fn impossible_hard_resource_guarantees_are_rejected() {
        let mut config = HostConfig::empty("host", "/stable");
        config.runtime.require_hard_resource_isolation = true;
        assert!(config
            .validate()
            .unwrap_err()
            .to_string()
            .contains("unsupported"));
    }
}
