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

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

use super::{ComponentId, ComponentName};
use crate::component_events::ComponentStatus;
use crate::state_stores::StateStores;

/// Identity, current name and status from one coherent inventory publication.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentListEntry {
    /// The component's UUID.
    pub id: ComponentId,
    /// The component's current name.
    pub name: ComponentName,
    /// The component's current status.
    pub status: ComponentStatus,
}

/// Runtime representation of a source with execution status
///
/// `SourceRuntime` combines configuration with runtime state information like
/// current execution status and error messages. It's used for monitoring and
/// managing source lifecycle.
///
/// # Status Values
///
/// - `ComponentStatus::Stopped`: Source is configured but not running
/// - `ComponentStatus::Starting`: Source is initializing
/// - `ComponentStatus::Running`: Source is actively ingesting data
/// - `ComponentStatus::Error`: Source encountered an error (see `error_message`)
///
/// # Thread Safety
///
/// This struct is `Clone` and `Serialize` for sharing across threads and APIs.
///
/// # Examples
///
/// ```no_run
/// use drasi_lib::{DrasiLib, ComponentStatus};
///
/// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
/// let core = DrasiLib::builder().with_id("my-server").build().await?;
/// core.start().await?;
///
/// // Get runtime information for a source
/// let source_info = core.get_source_info_by_name(&drasi_lib::ComponentName::try_new("orders_db")?).await?;
/// println!("Source {} is {:?}", source_info.id, source_info.status);
///
/// if let Some(error) = source_info.error_message {
///     eprintln!("Source error: {}", error);
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceRuntime {
    /// Unique identifier for the source
    pub id: ComponentId,
    /// Current graph-owned name.
    pub name: ComponentName,
    /// The source's kind, such as `drasi.source/postgres-changes`; `None` for a
    /// component a program built without a factory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Current status of the source
    pub status: ComponentStatus,
    /// The error when status is Error, the last error of a retry in place
    /// while status is Running, or what the component waits for
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    /// Source-specific configuration properties
    pub properties: HashMap<String, serde_json::Value>,
}

/// Runtime representation of a reaction with execution status
///
/// `ReactionRuntime` combines reaction configuration with runtime state information.
/// Used for monitoring reaction execution, tracking which components it reads,
/// and inspecting delivery status.
///
/// # Status Values
///
/// - `ComponentStatus::Stopped`: Reaction is configured but not running
/// - `ComponentStatus::Starting`: Reaction is initializing connections
/// - `ComponentStatus::Running`: Reaction is actively delivering results
/// - `ComponentStatus::Error`: Reaction encountered an error (see `error_message`)
///
/// # Examples
///
/// ```no_run
/// use drasi_lib::{DrasiLib, ComponentStatus};
///
/// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
/// let core = DrasiLib::builder().with_id("my-server").build().await?;
/// core.start().await?;
///
/// // Get runtime information for a reaction
/// let reaction_info = core.get_reaction_info_by_name(&drasi_lib::ComponentName::try_new("order_webhook")?).await?;
/// println!("Reaction {} ({}) is {:?}",
///     reaction_info.id,
///     reaction_info.kind.as_deref().unwrap_or("none"),
///     reaction_info.status
/// );
/// println!("Inputs: {:?}", reaction_info.inputs);
///
/// if let Some(error) = reaction_info.error_message {
///     eprintln!("Reaction error: {}", error);
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReactionRuntime {
    /// Unique identifier for the reaction
    pub id: ComponentId,
    /// Current graph-owned name.
    pub name: ComponentName,
    /// The reaction's kind, such as `drasi.reaction/http`; `None` for a
    /// component a program built without a factory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Current status of the reaction
    pub status: ComponentStatus,
    /// The error when status is Error, the last error of a retry in place
    /// while status is Running, or what the component waits for
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    /// The sources and continuous models this reaction reads
    pub inputs: Vec<super::ComponentReference>,
    /// Reaction-specific configuration properties
    pub properties: HashMap<String, serde_json::Value>,
}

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
