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

use std::{sync::Arc, time::Duration};

use crate::state_stores::StateStores;
use crate::GraphClock;

/// Runtime configuration with applied defaults
///
/// `RuntimeConfig` is the instance's resolved settings, which
/// [`DrasiLib::settings`](crate::DrasiLib::settings) returns. It holds no
/// components: they are part of the instance's desired state.
#[derive(Clone)]
pub struct RuntimeConfig {
    /// Unique identifier for this DrasiLib instance
    pub id: String,
    /// Immutable component identity-admission policy.
    pub allow_external_component_ids: bool,
    /// State stores registered on the instance, for query storage
    pub state_stores: Arc<StateStores>,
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
    /// How many times the graph tries a component that failed again by itself, if set
    /// (default [`crate::graph::DEFAULT_RETRY_LIMIT`]); zero for never.
    pub retry_limit: Option<u32>,
    /// The time limit in milliseconds of an all-or-nothing change that names none, if set
    /// (default 60000). A definition that changes it has its effect when the instance is
    /// built again.
    pub change_time_limit_ms: Option<u64>,
    /// The clock that the Graph Time follows; `None` for the one of the system.
    pub graph_clock: Option<GraphClock>,
    /// See `HostFacts::has_the_ids_in_memory`.
    #[cfg(test)]
    pub(crate) has_the_ids_in_memory: bool,
}

impl std::fmt::Debug for RuntimeConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimeConfig")
            .field("id", &self.id)
            .field("state_stores", &self.state_stores)
            .field("activation_timeout_ms", &self.activation_timeout_ms)
            .field("startup_timeout_ms", &self.startup_timeout_ms)
            .field("shutdown_timeout_ms", &self.shutdown_timeout_ms)
            .field("construction_timeout_ms", &self.construction_timeout_ms)
            .field(
                "resource_construction_timeout_ms",
                &self.resource_construction_timeout_ms,
            )
            .field("cleanup_timeout_ms", &self.cleanup_timeout_ms)
            .field("retry_limit", &self.retry_limit)
            .field("change_time_limit_ms", &self.change_time_limit_ms)
            .field("graph_clock", &self.graph_clock.is_some())
            .finish()
    }
}

/// The time limit of an all-or-nothing change when neither it nor the instance names one.
const DEFAULT_CHANGE_TIME_LIMIT: Duration = Duration::from_secs(60);

/// Whether this can be a time limit: it is not zero, and a clock can hold its end.
pub(crate) fn is_time_limit(limit: Duration) -> bool {
    !limit.is_zero() && std::time::Instant::now().checked_add(limit).is_some()
}

impl RuntimeConfig {
    /// The time limit of an all-or-nothing change that names none.
    pub(crate) fn change_time_limit(&self) -> Duration {
        self.change_time_limit_ms
            .map_or(DEFAULT_CHANGE_TIME_LIMIT, Duration::from_millis)
    }

    /// Refuses a time limit that is zero or that no clock can hold.
    pub(crate) fn validate(&self) -> crate::error::Result<()> {
        for (name, value) in [
            ("activationTimeoutMs", self.activation_timeout_ms),
            ("startupTimeoutMs", self.startup_timeout_ms),
            ("shutdownTimeoutMs", self.shutdown_timeout_ms),
            ("constructionTimeoutMs", self.construction_timeout_ms),
            (
                "resourceConstructionTimeoutMs",
                self.resource_construction_timeout_ms,
            ),
            ("cleanupTimeoutMs", self.cleanup_timeout_ms),
            ("changeTimeLimitMs", self.change_time_limit_ms),
        ] {
            let Some(milliseconds) = value else {
                continue;
            };
            if !is_time_limit(Duration::from_millis(milliseconds)) {
                return Err(crate::DrasiError::invalid_config_cause(anyhow::anyhow!(
                    "{name} must be positive and representable"
                )));
            }
        }
        Ok(())
    }
}
