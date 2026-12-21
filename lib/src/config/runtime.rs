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

use std::sync::Arc;

use crate::state_stores::StateStores;

/// Runtime configuration with applied defaults
///
/// `RuntimeConfig` is the instance's resolved settings. It's created from
/// [`DrasiLibConfig`](super::schema::DrasiLibConfig) and used internally by
/// [`DrasiLib`](crate::DrasiLib) for execution. It holds no components: they
/// are part of the instance's desired state.
///
/// `priorityQueueCapacity` is the default input queue capacity of a query
/// [`DrasiLib::add_continuous_model`](crate::DrasiLib::add_continuous_model) declares without its
/// own (default: 10000).
#[derive(Clone)]
pub struct RuntimeConfig {
    /// Unique identifier for this DrasiLib instance
    pub id: String,
    /// Immutable component identity-admission policy.
    pub allow_external_component_ids: bool,
    /// State stores registered on the instance, for query storage
    pub state_stores: Arc<StateStores>,
    /// Original global priority queue capacity (before applying to queries)
    pub global_priority_queue_capacity: Option<usize>,
    /// Per-component activation deadline in milliseconds, if set; `None` keeps
    /// the default (300000) and stays omitted in snapshots.
    pub activation_timeout_ms: Option<u64>,
    /// Instance startup deadline in milliseconds, if set (default 600000).
    pub startup_timeout_ms: Option<u64>,
    /// Instance stop and shutdown deadline in milliseconds, if set (default 60000).
    pub shutdown_timeout_ms: Option<u64>,
    /// Per-component construction deadline in milliseconds, if set (default 5000).
    pub construction_timeout_ms: Option<u64>,
    /// Per-resource construction deadline in milliseconds, if set (default 30000).
    pub resource_construction_timeout_ms: Option<u64>,
    /// Per-owner cleanup deadline in milliseconds, if set (default 5000).
    pub cleanup_timeout_ms: Option<u64>,
    /// Opt-in same-graph feedback drain at whole-graph stop.
    pub feedback_shutdown: bool,
}

impl std::fmt::Debug for RuntimeConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimeConfig")
            .field("id", &self.id)
            .field("state_stores", &self.state_stores)
            .field(
                "global_priority_queue_capacity",
                &self.global_priority_queue_capacity,
            )
            .field("activation_timeout_ms", &self.activation_timeout_ms)
            .field("startup_timeout_ms", &self.startup_timeout_ms)
            .field("shutdown_timeout_ms", &self.shutdown_timeout_ms)
            .field("construction_timeout_ms", &self.construction_timeout_ms)
            .field(
                "resource_construction_timeout_ms",
                &self.resource_construction_timeout_ms,
            )
            .field("cleanup_timeout_ms", &self.cleanup_timeout_ms)
            .field("feedback_shutdown", &self.feedback_shutdown)
            .finish()
    }
}

impl RuntimeConfig {
    /// Create a new RuntimeConfig with the instance's state stores.
    ///
    /// Queries naming a registered provider keep their storage there. Without
    /// any provider, queries use in-memory storage.
    pub fn new(config: super::schema::DrasiLibConfig, state_stores: StateStores) -> Self {
        // Preserve original global defaults for config snapshot round-tripping
        let global_priority_queue_capacity = config.priority_queue_capacity;

        Self {
            id: config.id,
            allow_external_component_ids: config.allow_external_component_ids,
            state_stores: Arc::new(state_stores),
            global_priority_queue_capacity,
            activation_timeout_ms: config.activation_timeout_ms,
            startup_timeout_ms: config.startup_timeout_ms,
            shutdown_timeout_ms: config.shutdown_timeout_ms,
            construction_timeout_ms: config.construction_timeout_ms,
            resource_construction_timeout_ms: config.resource_construction_timeout_ms,
            cleanup_timeout_ms: config.cleanup_timeout_ms,
            feedback_shutdown: config.feedback_shutdown,
        }
    }
}

impl From<super::schema::DrasiLibConfig> for RuntimeConfig {
    fn from(config: super::schema::DrasiLibConfig) -> Self {
        Self::new(config, StateStores::default())
    }
}
