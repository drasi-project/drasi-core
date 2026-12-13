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

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

use super::QueryInputConfig;
use crate::indexes::StorageBackendRef;
use crate::RecoveryPolicy;
pub use drasi_contracts::{
    ComponentId, ComponentName, ComponentReference, QueryJoinConfig, QueryJoinKeyConfig,
    QueryResultConfig,
};
use drasi_core::models::SourceMiddlewareConfig;

/// How a query routes its live results to result subscribers.
///
/// It affects memory usage, throughput and fanout behavior. A query's inputs
/// always backpressure; this mode applies only to its outbound results.
///
/// # Modes
///
/// ## Broadcast Mode
///
/// Uses a single shared channel with multiple receivers (1-to-N fanout):
///
/// ```text
/// Query → [Broadcast Channel] → Subscriber 1
///                             → Subscriber 2
///                             → Subscriber 3
/// ```
///
/// **Advantages**:
/// - Lower memory usage (one copy of each result)
/// - Better for high-fanout scenarios (many subscribers)
///
/// **Disadvantages**:
/// - A lagging subscriber misses results and must recover from the outbox
///
/// ## Channel Mode (Default)
///
/// Uses dedicated channels per subscriber (1-to-1):
///
/// ```text
/// Query → [Channel 1] → Subscriber 1
///       → [Channel 2] → Subscriber 2
/// ```
///
/// **Advantages**:
/// - Subscribers process independently
/// - Backpressure instead of loss
///
/// **Disadvantages**:
/// - Higher memory usage (one buffer per subscriber)
///
/// # Configuration
///
/// ```yaml
/// queries:
///   - name: my_query
///     query: "MATCH (n) RETURN n"
///     inputs: [data_source]
///     dispatchMode: broadcast  # or channel (default)
/// ```
///
/// ```no_run
/// use drasi_lib::{DispatchMode, DrasiLib, Query};
///
/// # async fn example(
/// #     query_factory: std::sync::Arc<dyn drasi_lib::graph::ComponentFactory>,
/// # ) -> Result<(), Box<dyn std::error::Error>> {
/// let core = DrasiLib::builder()
///     .with_query_factory(query_factory)
///     .with_query(
///         Query::cypher(drasi_lib::ComponentName::try_new("active_orders")?)
///             .query("MATCH (o:Order) WHERE o.status = 'active' RETURN o")
///             .with_input_by_name(drasi_lib::ComponentName::try_new("orders_db")?)
///             .with_dispatch_mode(DispatchMode::Channel)
///             .build()
///     )
///     .build()
///     .await?;
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum DispatchMode {
    /// Broadcast mode: single channel with multiple receivers (1-to-N fanout)
    Broadcast,
    /// Channel mode: dedicated channel per subscriber (1-to-1)
    #[default]
    Channel,
}

/// Query language for continuous queries
///
/// Drasi supports two query languages for continuous query processing:
///
/// # Query Languages
///
/// - **Cypher**: Default graph query language with pattern matching
/// - **GQL**: ISO/IEC 39075 graph query language, not GraphQL
///
/// # Default Behavior
///
/// If not specified, queries default to `QueryLanguage::Cypher`.
///
/// # Examples
///
/// ## Using Cypher (Default)
///
/// ```yaml
/// queries:
///   - name: active_orders
///     query: "MATCH (o:Order) WHERE o.status = 'active' RETURN o"
///     queryLanguage: cypher  # Optional, this is the default
///     inputs: [orders_db]
/// ```
///
/// ## Using GQL
///
/// ```yaml
/// queries:
///   - name: user_data
///     query: |
///       MATCH (u:User)
///       WHERE u.status = 'active'
///       RETURN u.id, u.name, u.email
///     queryLanguage: gql
///     inputs: [users_db]
/// ```
///
/// # Important Limitations
///
/// **Unsupported Clauses**: ORDER BY, LIMIT, and SKIP clauses are not supported in continuous
/// queries as they conflict with incremental result computation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub enum QueryLanguage {
    /// openCypher (the default).
    #[default]
    Cypher,
    /// ISO GQL.
    Gql,
}

/// The configuration of a DrasiLib instance: its settings and declared queries.
///
/// The builder produces it; [`crate::DrasiLib::current_config`] returns the
/// current one.
///
/// # Components
///
/// drasi-lib has no awareness of which plugins exist. Sources and reactions
/// are graph components added through component batches or the management
/// API; this configuration describes instance settings and queries.
///
/// # Configuration Structure
///
/// A typical configuration has these sections:
///
/// 1. **id**: Instance identifier (optional; default `drasi-lib`, as for the
///    builder)
/// 2. **priorityQueueCapacity**: Default capacity of query input queues (optional)
/// 3. **dispatchBufferCapacity**: Default capacity of query result buffers (optional)
/// 4. the timeouts, in milliseconds (`activationTimeoutMs`, `startupTimeoutMs`,
///    `shutdownTimeoutMs`, `constructionTimeoutMs`,
///    `resourceConstructionTimeoutMs`, `cleanupTimeoutMs`; optional)
/// 5. **queries**: Continuous queries to process data
///
/// Keys are camelCase; unknown keys are refused.
///
/// # Capacity Settings
///
/// - **priorityQueueCapacity**: Default capacity of each query's timestamp-ordered
///   input queue. Higher values buffer more events but consume more memory.
///   Default: 10000
///
/// - **dispatchBufferCapacity**: Default capacity of each query's result dispatch
///   buffer. Higher values improve throughput under load but consume more memory.
///   Default: 1000
///
/// Individual queries can override these defaults by setting their own capacity values.
///
/// # Thread Safety
///
/// This struct is `Clone` and can be safely shared across threads.
///
/// # Usage
///
/// Use `DrasiLib::builder()` to create instances:
///
/// ```no_run
/// use drasi_lib::application::{ApplicationContext, ApplicationSource};
/// use drasi_lib::graph::{ConstructedComponent, FactoryRegistry};
/// use drasi_lib::management::ManagementResourceResolver;
/// use drasi_lib::DrasiLib;
/// use std::{num::NonZeroUsize, sync::Arc};
///
/// # async fn example(
/// #     factories: FactoryRegistry,
/// #     resources: Arc<dyn ManagementResourceResolver>,
/// # ) -> Result<(), Box<dyn std::error::Error>> {
/// // `factories` registers the query plugin's `drasi.query/indexed` kind and
/// // `resources` resolves the query's store, for example both through the
/// // Host SDK.
/// let core = DrasiLib::builder()
///     .with_id("my-server")
///     .with_component_factories(factories)
///     .with_management_resources(resources)
///     .with_application_component("my-source", |context: ApplicationContext| {
///         let capacity = NonZeroUsize::new(64).expect("nonzero");
///         let (source, _input) = ApplicationSource::channel_for(&context, capacity)?;
///         Ok(ConstructedComponent::source(Box::new(source)))
///     })
///     .with_definition_yaml(
///         r#"
/// version: 1
/// sources:
///   my-source: {kind: application}
/// transformers:
///   my-query:
///     kind: drasi.query/indexed
///     inputs: [my-source]
///     config: {query: "MATCH (n) RETURN n"}
/// "#,
///     )
///     .build()
///     .await?;
/// # Ok(())
/// # }
/// ```
///
/// # Validation
///
/// Call [`validate()`](DrasiLibConfig::validate) to check the timeouts, the
/// uniqueness of query IDs and names, and each query's declarations.
/// Components are validated when they are added.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DrasiLibConfig {
    /// Identifier of this DrasiLib instance (default: `drasi-lib`).
    #[serde(default = "default_instance_id")]
    pub id: String,
    /// Permit caller-assigned UUIDs and preconstructed objects. Immutable after construction.
    #[serde(default)]
    pub allow_external_component_ids: bool,
    /// Default input queue capacity of queries (default: 10000 if not specified).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority_queue_capacity: Option<usize>,
    /// Default result dispatch buffer capacity of queries (default: 1000 if not specified).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_buffer_capacity: Option<usize>,
    /// Per-component activation deadline in milliseconds (default: 300000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activation_timeout_ms: Option<u64>,
    /// Overall startup deadline in milliseconds, including lifecycle admission
    /// and managed reconciliation (default: 600000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup_timeout_ms: Option<u64>,
    /// Overall stop/shutdown deadline in milliseconds; unfinished work remains
    /// owned (default: 60000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shutdown_timeout_ms: Option<u64>,
    /// Per-component construction/configuration deadline in milliseconds
    /// (default: 5000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub construction_timeout_ms: Option<u64>,
    /// Per-resource construction deadline in milliseconds (default: 30000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_construction_timeout_ms: Option<u64>,
    /// Per-owner cleanup deadline in milliseconds, independent of the overall
    /// shutdown budget (default: 5000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleanup_timeout_ms: Option<u64>,
    /// Coordinate a finite same-graph feedback drain before whole-graph stop.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub feedback_shutdown: bool,
    /// Query declarations.
    #[serde(default)]
    pub queries: Vec<QueryConfig>,
}

impl Default for DrasiLibConfig {
    fn default() -> Self {
        Self {
            id: default_instance_id(),
            allow_external_component_ids: false,
            priority_queue_capacity: None,
            dispatch_buffer_capacity: None,
            activation_timeout_ms: None,
            startup_timeout_ms: None,
            shutdown_timeout_ms: None,
            construction_timeout_ms: None,
            resource_construction_timeout_ms: None,
            cleanup_timeout_ms: None,
            feedback_shutdown: false,
            queries: Vec::new(),
        }
    }
}

// Each query configuration type shares these fields; the invocations below
// carry each type's own documentation.
macro_rules! query_configuration {
    ($(#[$meta:meta])* $name:ident, $input:ty { $($identity:tt)* }) => {
$(#[$meta])*
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct $name {
    $($identity)*
    /// Query string (Cypher or GQL depending on query_language)
    pub query: String,
    /// Query language to use (default: Cypher)
    #[serde(default)]
    pub query_language: QueryLanguage,
    /// Middleware configurations for this query
    #[serde(default)]
    pub middleware: Vec<SourceMiddlewareConfig>,
    /// Upstream component inputs with optional ports, label interests and middleware pipelines
    #[serde(default)]
    pub inputs: Vec<$input>,
    /// Result publication options
    #[serde(default, skip_serializing_if = "QueryResultConfig::is_default")]
    pub result: QueryResultConfig,
    /// Optional synthetic joins for the query
    #[serde(skip_serializing_if = "Option::is_none")]
    pub joins: Option<Vec<QueryJoinConfig>>,
    /// Whether to enable bootstrap (default: true)
    #[serde(default = "default_enable_bootstrap")]
    pub enable_bootstrap: bool,
    /// Priority queue capacity for this query (default: server global, or 10000 if not specified)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority_queue_capacity: Option<usize>,
    /// Dispatch buffer capacity for this query (default: server global, or 1000 if not specified)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_buffer_capacity: Option<usize>,
    /// Dispatch mode for this query (default: Channel)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_mode: Option<DispatchMode>,
    /// Storage backend for this query (default: in-memory)
    /// Can reference a named backend or provide inline configuration
    #[serde(skip_serializing_if = "Option::is_none")]
    pub storage_backend: Option<StorageBackendRef>,
    /// Recovery policy when a source cannot honor a requested resume position.
    /// `None` inherits the global default (itself defaulting to `Strict`).
    /// See [`RecoveryPolicy`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_policy: Option<RecoveryPolicy>,
    /// Maximum number of recent QueryResult emissions retained in the outbox ring buffer.
    /// Reactions use this buffer for gap recovery via `fetch_outbox`.
    /// Default: 1000. Minimum: 1 (values below 1 are clamped to 1).
    #[serde(default = "default_outbox_capacity")]
    pub outbox_capacity: usize,
    /// Maximum time in milliseconds that `fetch_snapshot` / `fetch_outbox` will
    /// wait for the query to finish bootstrapping before returning
    /// `FetchError::TimedOut`. Default: 300000 (5 minutes).
    #[serde(default = "default_bootstrap_timeout_ms")]
    pub bootstrap_timeout_ms: u64,
}
    };
}

query_configuration!(
/// The declaration of a continuous query.
///
/// `QueryConfig` defines a continuous query that processes data changes from sources
/// and emits incremental result updates. Queries subscribe to one or more sources and
/// maintain materialized views that update automatically as data changes.
///
/// This is authoring input: `name` is required and `id` is optional. Only instances
/// constructed with `allowExternalComponentIds` accept a supplied UUID. Accepted
/// configurations use [`AssignedQueryConfig`]. Input strings select names, even
/// when UUID-shaped; `{"id":"UUID"}` selects an identity. Resolution replaces a
/// name with the selected UUID once, so rename cannot retarget a connection.
///
/// # Query Languages
///
/// Queries can be written in either:
/// - **Cypher**: Default graph pattern matching language
/// - **GQL**: ISO/IEC 39075 graph query language, not GraphQL
///
/// **Important**: ORDER BY, LIMIT, and SKIP clauses are not supported in continuous
/// queries as they conflict with incremental result computation.
///
/// # Bootstrap Processing
///
/// - **enableBootstrap**: Controls whether the query processes initial data (default: true)
/// - **priorityQueueCapacity**: Capacity of the live-event inbox during bootstrap
///
/// During bootstrap, events are buffered to maintain ordering while initial data loads.
/// After bootstrap completes, queries switch to incremental processing mode.
///
/// # Synthetic Joins
///
/// Queries can define synthetic relationships between node types from different sources
/// via the `joins` field. This creates virtual edges based on property equality without
/// requiring physical relationships in the source data.
///
/// # Configuration Fields
///
/// - **name**: Required, case-sensitive name; reactions and other components select the query by it
/// - **id**: Optional UUID, accepted only by instances constructed with `allowExternalComponentIds`
/// - **query**: Query string in specified language
/// - **queryLanguage**: Cypher or GQL (default: Cypher)
/// - **inputs**: Ordered upstream components, each a name or an object with `component`, optional `port`, and optional label/pipeline mappings
/// - **result**: Optional result options; `result.label` names published result nodes
/// - **autoStart**: Start automatically (default: true)
/// - **joins**: Optional synthetic join definitions
/// - **enableBootstrap**: Process initial data (default: true)
/// - **priorityQueueCapacity**: Out-of-order event queue size (overrides global)
/// - **dispatchBufferCapacity**: Output buffer size (overrides global)
/// - **dispatchMode**: `broadcast` or `channel` routing
/// - **storageBackend**, **recoveryPolicy**, **outboxCapacity**,
///   **bootstrapTimeoutMs** (milliseconds) and **bootstrapProvider**: see the fields
///
/// Keys are camelCase; unknown keys are refused.
///
/// # Examples
///
/// ## Basic Cypher Query
///
/// ```yaml
/// queries:
///   - name: active_orders
///     query: "MATCH (o:Order) WHERE o.status = 'active' RETURN o"
///     queryLanguage: cypher  # Optional, this is default
///     inputs:
///       - orders_db
///     autoStart: true
///     enableBootstrap: true
/// ```
///
/// ## Query with Multiple Sources
///
/// ```yaml
/// queries:
///   - name: order_customer_join
///     query: |
///       MATCH (o:Order)-[:BELONGS_TO]->(c:Customer)
///       WHERE o.status = 'active'
///       RETURN o, c
///     inputs:
///       - orders_db
///       - customers_db
/// ```
///
/// ## Query with Synthetic Joins
///
/// ```yaml
/// queries:
///   - name: synthetic_join_query
///     query: |
///       MATCH (o:Order)-[:CUSTOMER]->(c:Customer)
///       RETURN o.id, c.name
///     inputs:
///       - orders_db
///       - customers_db
///     joins:
///       - id: CUSTOMER              # Relationship type in query
///         keys:
///           - label: Order
///             property: customer_id
///           - label: Customer
///             property: id
/// ```
///
/// ## High-Throughput Query
///
/// ```yaml
/// queries:
///   - name: high_volume_processing
///     query: "MATCH (n:Event) WHERE n.timestamp > timestamp() - 60000 RETURN n"
///     inputs:
///       - event_stream
///     priorityQueueCapacity: 100000  # Large queue for many out-of-order events
///     dispatchBufferCapacity: 10000  # Large output buffer
/// ```
///
/// ## GQL Query
///
/// ```yaml
/// queries:
///   - name: gql_users
///     query: |
///       MATCH (u:User)
///       WHERE u.status = 'active'
///       RETURN u.id, u.name, u.email
///     queryLanguage: gql
///     inputs:
///       - users_db
/// ```
QueryConfig, QueryInputConfig {
    /// Omit for DrasiLib-owned creation. Explicit UUIDs require instance opt-in.
    #[serde(default)]
    pub id: Option<ComponentId>,
    /// Graph-owned, case-sensitive name.
    pub name: ComponentName,
    /// Whether the query starts with the instance (default: true).
    #[serde(default = "default_auto_start")]
    pub auto_start: bool,
    /// Local bootstrap provider component. When set, the query bootstraps only
    /// from this provider and never asks its inputs. Requires enabled bootstrap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bootstrap_provider: Option<ComponentReference>,
});

query_configuration!(
/// An accepted query declaration with its assigned UUID.
///
/// It has the fields of [`QueryConfig`], with a required `id`.
AssignedQueryConfig, QueryInputConfig {
    /// Required accepted identity. Missing and null IDs are invalid.
    pub id: ComponentId,
    /// Graph-owned, case-sensitive name.
    pub name: ComponentName,
    /// Whether the query starts with the instance (default: true).
    #[serde(default = "default_auto_start")]
    pub auto_start: bool,
    /// Local bootstrap provider component. When set, the query bootstraps only
    /// from this provider and never asks its inputs. Requires enabled bootstrap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bootstrap_provider: Option<ComponentReference>,
});

query_configuration!(
/// A query's settings without the declaration's identity, name and auto-start.
QuerySettings, QueryInputConfig {
    /// Local bootstrap provider component. When set, the query bootstraps only
    /// from this provider and never asks its inputs. Requires enabled bootstrap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bootstrap_provider: Option<ComponentReference>,
});

query_configuration!(
/// A query configuration whose inputs and bootstrap provider are resolved to
/// component UUIDs, as the query factory receives it.
ResolvedQueryConfig, drasi_contracts::QueryInputConfig {
    /// The query's UUID.
    pub id: ComponentId,
    /// Limits on the source transactions the query accepts, if any.
    #[serde(default)]
    pub source_transactions: Option<drasi_contracts::SourceTransactionLimits>,
    /// Local bootstrap provider component.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bootstrap_provider: Option<ComponentId>,
});

macro_rules! query_configuration_methods {
    ($name:ident) => {
        impl $name {
            /// Query settings without the enclosing declaration's identity or lifecycle.
            pub fn into_settings(self) -> QuerySettings {
                QuerySettings {
                    query: self.query,
                    query_language: self.query_language,
                    middleware: self.middleware,
                    inputs: self.inputs,
                    result: self.result,
                    joins: self.joins,
                    enable_bootstrap: self.enable_bootstrap,
                    priority_queue_capacity: self.priority_queue_capacity,
                    dispatch_buffer_capacity: self.dispatch_buffer_capacity,
                    dispatch_mode: self.dispatch_mode,
                    storage_backend: self.storage_backend,
                    recovery_policy: self.recovery_policy,
                    outbox_capacity: self.outbox_capacity,
                    bootstrap_timeout_ms: self.bootstrap_timeout_ms,
                    bootstrap_provider: self.bootstrap_provider,
                }
            }

            /// Reject malformed input and result declarations before any component is created.
            pub fn validate_declarations(&self) -> crate::error::Result<()> {
                self.check_declarations()
                    .map_err(crate::DrasiError::invalid_config_cause)
            }

            fn check_declarations(&self) -> Result<()> {
                let mut components = HashSet::new();
                for input in &self.inputs {
                    input
                        .validate()
                        .with_context(|| format!("Query '{}'", self.name))?;
                    if input
                        .component
                        .as_name()
                        .is_some_and(|name| name == &self.name)
                    {
                        anyhow::bail!(
                            "Query '{}' cannot consume its own output as input '{}'",
                            self.name,
                            input.component
                        );
                    }
                    if !components.insert(serde_json::to_string(&input.component)?) {
                        anyhow::bail!(
                            "Query '{}' declares input '{}' more than once",
                            self.name,
                            input.component
                        );
                    }
                }
                if let Some(provider) = &self.bootstrap_provider {
                    if !self.enable_bootstrap {
                        anyhow::bail!(
                            "Query '{}' declares bootstrap provider '{provider}' but bootstrap is disabled",
                            self.name
                        );
                    }
                    if self
                        .inputs
                        .iter()
                        .any(|input| &input.component == provider)
                    {
                        anyhow::bail!(
                            "Query '{}' bootstrap provider '{provider}' is also a data input",
                            self.name
                        );
                    }
                }
                self.result
                    .validate()
                    .with_context(|| format!("Query '{}'", self.name))
            }
        }
    };
}

query_configuration_methods!(QueryConfig);
query_configuration_methods!(AssignedQueryConfig);

impl QueryConfig {
    /// Assign configuration data; admission authority remains with DrasiLib.
    pub fn with_assigned_id(self, id: ComponentId) -> AssignedQueryConfig {
        let name = self.name.clone();
        let auto_start = self.auto_start;
        self.into_settings().with_identity(id, name, auto_start)
    }
}

impl QuerySettings {
    pub fn with_identity(
        self,
        id: ComponentId,
        name: ComponentName,
        auto_start: bool,
    ) -> AssignedQueryConfig {
        AssignedQueryConfig {
            id,
            name,
            auto_start,
            query: self.query,
            query_language: self.query_language,
            middleware: self.middleware,
            inputs: self.inputs,
            result: self.result,
            joins: self.joins,
            enable_bootstrap: self.enable_bootstrap,
            priority_queue_capacity: self.priority_queue_capacity,
            dispatch_buffer_capacity: self.dispatch_buffer_capacity,
            dispatch_mode: self.dispatch_mode,
            storage_backend: self.storage_backend,
            recovery_policy: self.recovery_policy,
            outbox_capacity: self.outbox_capacity,
            bootstrap_timeout_ms: self.bootstrap_timeout_ms,
            bootstrap_provider: self.bootstrap_provider,
        }
    }
}

impl AssignedQueryConfig {
    /// Resolve the execution representation only after every input is ID-bound.
    /// Names and lifecycle policy remain with the graph-owned declaration.
    pub fn into_resolved(self) -> crate::error::Result<ResolvedQueryConfig> {
        Ok(ResolvedQueryConfig {
            id: self.id,
            source_transactions: None,
            query: self.query,
            query_language: self.query_language,
            middleware: self.middleware,
            inputs: self
                .inputs
                .iter()
                .map(QueryInputConfig::to_execution_input)
                .collect::<crate::error::Result<_>>()?,
            result: self.result,
            joins: self.joins,
            enable_bootstrap: self.enable_bootstrap,
            priority_queue_capacity: self.priority_queue_capacity,
            dispatch_buffer_capacity: self.dispatch_buffer_capacity,
            dispatch_mode: self.dispatch_mode,
            storage_backend: self.storage_backend,
            recovery_policy: self.recovery_policy,
            outbox_capacity: self.outbox_capacity,
            bootstrap_timeout_ms: self.bootstrap_timeout_ms,
            bootstrap_provider: self
                .bootstrap_provider
                .as_ref()
                .map(|provider| {
                    provider
                        .as_id()
                        .cloned()
                        .ok_or_else(|| anyhow::anyhow!("unresolved {provider}"))
                })
                .transpose()?,
        })
    }

    /// Retain the current UUID when preparing an explicit update request.
    pub fn into_authoring(self) -> QueryConfig {
        QueryConfig {
            id: Some(self.id),
            name: self.name,
            auto_start: self.auto_start,
            query: self.query,
            query_language: self.query_language,
            middleware: self.middleware,
            inputs: self.inputs,
            result: self.result,
            joins: self.joins,
            enable_bootstrap: self.enable_bootstrap,
            priority_queue_capacity: self.priority_queue_capacity,
            dispatch_buffer_capacity: self.dispatch_buffer_capacity,
            dispatch_mode: self.dispatch_mode,
            storage_backend: self.storage_backend,
            recovery_policy: self.recovery_policy,
            outbox_capacity: self.outbox_capacity,
            bootstrap_timeout_ms: self.bootstrap_timeout_ms,
            bootstrap_provider: self.bootstrap_provider,
        }
    }
}

impl ResolvedQueryConfig {
    pub fn execution_settings(&self) -> drasi_contracts::QueryExecutionSettings {
        drasi_contracts::QueryExecutionSettings {
            joins: self.joins.clone().unwrap_or_default(),
            middleware: self.middleware.clone(),
            inputs: self.inputs.clone(),
            result: self.result.clone(),
            source_transactions: self.source_transactions,
        }
    }

    /// Attach metadata obtained from the same authoritative graph publication.
    pub fn into_assigned(self, name: ComponentName, auto_start: bool) -> AssignedQueryConfig {
        AssignedQueryConfig {
            id: self.id,
            name,
            auto_start,
            query: self.query,
            query_language: self.query_language,
            middleware: self.middleware,
            inputs: self
                .inputs
                .into_iter()
                .map(QueryInputConfig::from_execution)
                .collect(),
            result: self.result,
            joins: self.joins,
            enable_bootstrap: self.enable_bootstrap,
            priority_queue_capacity: self.priority_queue_capacity,
            dispatch_buffer_capacity: self.dispatch_buffer_capacity,
            dispatch_mode: self.dispatch_mode,
            storage_backend: self.storage_backend,
            recovery_policy: self.recovery_policy,
            outbox_capacity: self.outbox_capacity,
            bootstrap_timeout_ms: self.bootstrap_timeout_ms,
            bootstrap_provider: self.bootstrap_provider.map(ComponentReference::by_id),
        }
    }
}

impl DrasiLibConfig {
    /// Checks the configuration's consistency.
    ///
    /// It checks that every timeout is positive and representable, that query
    /// IDs and names are unique, and each query's declarations (for example
    /// a bootstrap provider requires enabled bootstrap). Components are
    /// validated when they are added, since DrasiLib does not know plugin
    /// configurations.
    ///
    /// # Errors
    ///
    /// Returns [`crate::DrasiError::InvalidConfig`] describing the first problem.
    pub fn validate(&self) -> crate::error::Result<()> {
        self.check()
            .map_err(crate::DrasiError::invalid_config_cause)
    }

    fn check(&self) -> Result<()> {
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
        ] {
            if let Some(milliseconds) = value {
                anyhow::ensure!(
                    milliseconds > 0
                        && std::time::Instant::now()
                            .checked_add(std::time::Duration::from_millis(milliseconds))
                            .is_some(),
                    "{name} must be positive and representable"
                );
            }
        }
        // Validate unique query ids
        let mut query_ids = std::collections::HashSet::new();
        let mut query_names = std::collections::HashSet::new();
        for query in &self.queries {
            if let Some(id) = &query.id {
                if !query_ids.insert(id) {
                    return Err(anyhow::anyhow!("Duplicate query id: '{id}'"));
                }
            }
            if !query_names.insert(&query.name) {
                return Err(anyhow::anyhow!("Duplicate query name: '{}'", query.name));
            }
        }

        for query in &self.queries {
            query.check_declarations()?;
        }

        Ok(())
    }
}

/// The default instance identifier, `drasi-lib`, for a deserialized
/// configuration and the builder alike.
pub(crate) fn default_instance_id() -> String {
    "drasi-lib".to_string()
}

fn default_auto_start() -> bool {
    true
}

fn default_enable_bootstrap() -> bool {
    true
}

fn default_outbox_capacity() -> usize {
    crate::query_results::DEFAULT_OUTBOX_CAPACITY
}

fn default_bootstrap_timeout_ms() -> u64 {
    300_000
}

#[cfg(test)]
mod tests {
    use crate::schema::{
        normalize_table_label, GraphSchema, NodeSchema, PropertySchema, PropertyType, SourceSchema,
    };
    use std::collections::BTreeSet;

    #[test]
    fn btreeset_sources_maintains_sorted_order_and_deduplication() {
        let mut graph = GraphSchema::default();
        let schema = SourceSchema {
            nodes: vec![NodeSchema {
                label: "Item".to_string(),
                properties: Vec::new(),
            }],
            relations: Vec::new(),
        };

        graph.merge_source_schema(
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000027f")
                .expect("fixture UUID"),
            &schema,
        );
        graph.merge_source_schema(
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000280")
                .expect("fixture UUID"),
            &schema,
        );
        graph.merge_source_schema(
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000281")
                .expect("fixture UUID"),
            &schema,
        );
        graph.merge_source_schema(
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000280")
                .expect("fixture UUID"),
            &schema,
        ); // duplicate

        let item = graph.nodes.get("Item").unwrap();
        let sources: Vec<_> = item.sources.iter().cloned().collect();
        assert_eq!(
            sources,
            vec![
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000027f")
                    .expect("fixture UUID"),
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000280")
                    .expect("fixture UUID"),
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000281")
                    .expect("fixture UUID"),
            ]
        );
    }

    #[test]
    fn normalize_table_label_strips_schema_prefix() {
        assert_eq!(normalize_table_label("public.users"), "users");
        assert_eq!(normalize_table_label("dbo.orders"), "orders");
        assert_eq!(normalize_table_label("customers"), "customers");
    }

    #[test]
    fn merge_source_schema_combines_properties() {
        let mut graph = GraphSchema::default();

        let schema_a = SourceSchema {
            nodes: vec![NodeSchema {
                label: "Sensor".to_string(),
                properties: vec![PropertySchema::new("temperature")],
            }],
            relations: Vec::new(),
        };
        let schema_b = SourceSchema {
            nodes: vec![NodeSchema {
                label: "Sensor".to_string(),
                properties: vec![
                    PropertySchema {
                        name: "temperature".to_string(),
                        data_type: Some(PropertyType::Float),
                        description: None,
                    },
                    PropertySchema::new("humidity"),
                ],
            }],
            relations: Vec::new(),
        };

        graph.merge_source_schema(
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e3")
                .expect("fixture UUID"),
            &schema_a,
        );
        graph.merge_source_schema(
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e4")
                .expect("fixture UUID"),
            &schema_b,
        );

        let sensor = graph.nodes.get("Sensor").unwrap();
        assert_eq!(
            sensor.sources,
            BTreeSet::from([
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e3")
                    .expect("fixture UUID"),
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e4")
                    .expect("fixture UUID"),
            ])
        );
        assert_eq!(sensor.properties.len(), 2);

        // temperature should have gotten the type from src-b
        let temp = sensor
            .properties
            .iter()
            .find(|p| p.name == "temperature")
            .unwrap();
        assert_eq!(temp.data_type, Some(PropertyType::Float));
    }
}
