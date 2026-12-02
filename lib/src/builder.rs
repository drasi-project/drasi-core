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

//! Fluent builders for DrasiLib and its components.
//!
//! This module provides the builder pattern for constructing DrasiLib instances
//! and their components in a type-safe, ergonomic way.
//!
//! # Overview
//!
//! - [`DrasiLibBuilder`] - Main builder for creating a DrasiLib instance
//! - [`Query`] - Builder for query configurations
//!
//! # Components
//!
//! Sources, transformers and reactions are graph components: built-in
//! [`crate::application`] components, plugin components loaded through the
//! Host SDK, or components assembled in process with [`crate::computation::v1`].
//! Add them with `with_components()` or `with_component_batch_factory()`.
//! DrasiLib assigns component UUIDs unless the instance opts into external
//! IDs with `with_allow_external_component_ids(true)`; that immutable policy
//! also applies to run-time additions and batches.
//!
//! # Examples
//!
//! ## Basic Query Declaration
//!
//! ```no_run
//! use drasi_lib::{DrasiLib, Query};
//!
//! # async fn example() -> Result<(), Box<dyn std::error::Error>> {
//! let core = DrasiLib::builder()
//!     .with_id("my-server")
//!     .with_query(
//!         Query::cypher(drasi_lib::ComponentName::try_new("my-query")?)
//!             .query("MATCH (n:Person) RETURN n")
//!             .from_input_by_name(drasi_lib::ComponentName::try_new("events")?)
//!             .build()?
//!     )
//!     .build()
//!     .await?;
//!
//! core.start().await?;
//! # Ok(())
//! # }
//! ```

use std::collections::HashMap;
use std::sync::Arc;

use crate::config::DispatchMode;
use crate::config::{
    DrasiLibConfig, QueryConfig, QueryInputConfig, QueryJoinConfig, QueryLanguage,
    QueryResultConfig,
};
use crate::error::{DrasiError, Result};
use crate::indexes::ComputationIndexProvider;
use crate::lib_core::DrasiLib;
use crate::{ComponentId, ComponentName};
use drasi_contracts::PortId;
use drasi_core::models::SourceMiddlewareConfig;

// ============================================================================
// DrasiLibBuilder
// ============================================================================

/// Fluent builder for creating DrasiLib instances.
///
/// Use `DrasiLib::builder()` to get started.
///
/// # Components
///
/// Graph components receive library-assigned UUIDs by default. Preconstructed
/// components with caller-chosen UUIDs require explicit external-ID opt-in. No
/// constructor, configuration record or runtime call can change that
/// creation-time policy.
///
/// # Example
///
/// ```no_run
/// use drasi_lib::{DrasiLib, Query};
///
/// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
/// let core = DrasiLib::builder()
///     .with_id("my-server")
///     .with_query(
///         Query::cypher(drasi_lib::ComponentName::try_new("my-query")?)
///             .query("MATCH (n) RETURN n")
///             .from_input_by_name(drasi_lib::ComponentName::try_new("my-source")?)
///             .build()?
///     )
///     .build()
///     .await?;
/// # Ok(())
/// # }
/// ```
pub struct DrasiLibBuilder {
    management: Option<crate::management::ManagementOptions>,
    telemetry: crate::observability::TelemetryOptions,
    component_logging: Option<crate::observability::ComponentLogRuntime>,
    allow_external_component_ids: bool,
    server_id: Option<String>,
    priority_queue_capacity: Option<usize>,
    dispatch_buffer_capacity: Option<usize>,
    activation_timeout_secs: Option<u64>,
    startup_timeout_secs: Option<u64>,
    shutdown_timeout_secs: Option<u64>,
    construction_timeout_secs: Option<u64>,
    resource_construction_timeout_secs: Option<u64>,
    cleanup_timeout_secs: Option<u64>,
    feedback_shutdown: bool,
    query_configs: Vec<QueryConfig>,
    query_factory: Option<Arc<dyn crate::computation::v1::ComponentFactory>>,
    #[cfg(feature = "test-support")]
    query_test_controls: Vec<(ComponentName, crate::test_support::QueryTestControl)>,
    index_providers: HashMap<String, Arc<dyn ComputationIndexProvider>>,
    default_recovery_policy: Option<crate::RecoveryPolicy>,
    default_index_backend: Option<crate::indexes::StorageBackendRef>,
    component_batches: Vec<crate::computation::v1::ComponentBatch>,
    component_batch_factories: Vec<crate::computation::components::ComponentBatchDeclaration>,
}

impl Default for DrasiLibBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl DrasiLibBuilder {
    /// Permit externally assigned component UUIDs and preconstructed objects.
    /// The default is false and the policy cannot change after `build`.
    pub fn with_allow_external_component_ids(mut self, allow: bool) -> Self {
        self.allow_external_component_ids = allow;
        self
    }

    /// Select the implementation used by query creation and replacement.
    /// The factory must support query authoring; execution failures never fall
    /// back to another implementation.
    pub fn with_query_factory(
        mut self,
        factory: Arc<dyn crate::computation::v1::ComponentFactory>,
    ) -> Self {
        self.query_factory = Some(factory);
        self
    }

    pub fn with_management(mut self, options: crate::management::ManagementOptions) -> Self {
        self.management = Some(options);
        self
    }

    pub fn with_component_factories(
        mut self,
        factories: crate::computation::v1::FactoryRegistry,
    ) -> Self {
        self.management
            .get_or_insert_with(Default::default)
            .factories = factories;
        self
    }

    pub fn with_configuration_store(
        mut self,
        store: Arc<dyn crate::management::ConfigurationStore>,
    ) -> Self {
        self.management.get_or_insert_with(Default::default).store = Some(store);
        self
    }

    pub fn with_management_resources(
        mut self,
        resources: Arc<dyn crate::management::ManagementResourceResolver>,
    ) -> Self {
        self.management
            .get_or_insert_with(Default::default)
            .resources = resources;
        self
    }

    /// Add components and their connections to the instance graph.
    pub fn with_components(mut self, components: crate::computation::v1::ComponentBatch) -> Self {
        self.component_batches.push(components);
        self
    }

    /// Declare graph components with library-owned UUIDs in the same initial
    /// acceptance batch as builder queries. The callback supplies metadata
    /// and deferred factories, not already constructed component objects.
    /// Persistent instances instead accept definitions after restoration.
    pub fn with_component_batch_factory(
        mut self,
        declare: impl FnOnce(
                &mut crate::computation::v1::ComponentIds,
            )
                -> crate::computation::v1::GraphResult<crate::computation::v1::ComponentBatch>
            + Send
            + 'static,
    ) -> Self {
        self.component_batch_factories.push(Box::new(declare));
        self
    }

    /// Create a new builder with default values.
    pub fn new() -> Self {
        Self {
            management: None,
            telemetry: crate::observability::TelemetryOptions::default(),
            component_logging: None,
            allow_external_component_ids: false,
            server_id: None,
            priority_queue_capacity: None,
            dispatch_buffer_capacity: None,
            activation_timeout_secs: None,
            startup_timeout_secs: None,
            shutdown_timeout_secs: None,
            construction_timeout_secs: None,
            resource_construction_timeout_secs: None,
            cleanup_timeout_secs: None,
            feedback_shutdown: false,
            query_configs: Vec::new(),
            query_factory: None,
            #[cfg(feature = "test-support")]
            query_test_controls: Vec::new(),
            index_providers: HashMap::new(),
            default_recovery_policy: None,
            default_index_backend: None,
            component_batches: Vec::new(),
            component_batch_factories: Vec::new(),
        }
    }

    /// Configure new trace/metric collection independently of ordinary logging.
    ///
    /// Defaults to `TelemetryProfile::Basic`; pass `TelemetryProfile::Off` to
    /// disable traces and metrics. Without `with_metric_context`, metrics go to
    /// the current `metrics` recorder; install it before `build()`.
    pub fn with_telemetry(
        mut self,
        settings: impl Into<crate::observability::TelemetryOptions>,
    ) -> Self {
        self.telemetry = settings.into();
        self
    }

    /// Use host-composed capture instead of installing the default subscriber.
    /// Attach this runtime's layer to the host subscriber before building.
    pub fn with_component_logging(
        mut self,
        logging: crate::observability::ComponentLogRuntime,
    ) -> Self {
        self.component_logging = Some(logging);
        self
    }

    /// Set the server ID.
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.server_id = Some(id.into());
        self
    }

    /// Set the default priority queue capacity for components.
    pub fn with_priority_queue_capacity(mut self, capacity: usize) -> Self {
        self.priority_queue_capacity = Some(capacity);
        self
    }

    /// Set the default dispatch buffer capacity for components.
    pub fn with_dispatch_buffer_capacity(mut self, capacity: usize) -> Self {
        self.dispatch_buffer_capacity = Some(capacity);
        self
    }

    /// Register a named index provider for query storage.
    ///
    /// Index providers are static-only plugins: the host constructs the
    /// provider from a provider plugin's factory (for example
    /// `drasi_index_rocksdb::computation::plugin()`, through the Host SDK's
    /// provider registry) or directly, and registers it here under a name. A
    /// query selects it by that name through its `storage_backend`
    /// ([`crate::indexes::StorageBackendRef::Named`]). Each query uses its own
    /// namespace of the provider, scoped by instance, graph and query.
    ///
    /// Without a provider, queries keep their storage in memory.
    ///
    /// # Example
    /// ```no_run
    /// use drasi_index_rocksdb::{
    ///     computation::RocksDbComputationProvider, RocksDbMemoryBudget, RocksIndexOptions,
    /// };
    /// use drasi_lib::DrasiLib;
    /// use std::sync::Arc;
    ///
    /// # async fn example() -> anyhow::Result<()> {
    /// let budget = RocksDbMemoryBudget::from_total_budget_bytes(512 << 20)?;
    /// let provider = RocksDbComputationProvider::new(
    ///     "/data/drasi",
    ///     RocksIndexOptions::new(false, false, budget),
    /// );
    /// let core = DrasiLib::builder()
    ///     .with_index_provider("rocks", Arc::new(provider))
    ///     .build()
    ///     .await?;
    /// # core.shutdown().await?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn with_index_provider(
        mut self,
        name: impl Into<String>,
        provider: Arc<dyn ComputationIndexProvider>,
    ) -> Self {
        self.index_providers.insert(name.into(), provider);
        self
    }

    /// Register an index provider and make it the default backend for queries
    /// that do not specify a `storage_backend`.
    ///
    /// This is equivalent to [`with_index_provider`](Self::with_index_provider)
    /// followed by marking that named provider as the default: every query whose
    /// `storage_backend` is `None` uses this provider instead of in-memory
    /// indexes. Queries may still opt out per-query by setting an
    /// explicit `storage_backend` (e.g. an inline `Memory` backend).
    ///
    /// Calling this more than once replaces the default with the most recent name.
    ///
    /// # Example
    /// ```no_run
    /// use drasi_index_rocksdb::{
    ///     computation::RocksDbComputationProvider, RocksDbMemoryBudget, RocksIndexOptions,
    /// };
    /// use drasi_lib::DrasiLib;
    /// use std::sync::Arc;
    ///
    /// # async fn example() -> anyhow::Result<()> {
    /// let budget = RocksDbMemoryBudget::from_total_budget_bytes(512 << 20)?;
    /// let provider = RocksDbComputationProvider::new(
    ///     "/data/drasi",
    ///     RocksIndexOptions::new(false, false, budget),
    /// );
    /// let core = DrasiLib::builder()
    ///     .with_default_index_provider("rocks", Arc::new(provider))
    ///     .build()
    ///     .await?;
    /// // All queries without an explicit storage_backend now persist to RocksDB.
    /// # core.shutdown().await?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn with_default_index_provider(
        mut self,
        name: impl Into<String>,
        provider: Arc<dyn ComputationIndexProvider>,
    ) -> Self {
        let name = name.into();
        self.index_providers.insert(name.clone(), provider);
        self.default_index_backend = Some(crate::indexes::StorageBackendRef::Named(name));
        self
    }

    /// Set the global default recovery policy for all queries.
    ///
    /// Per-query `QueryConfig::recovery_policy` overrides this.
    /// If neither is set, defaults to [`RecoveryPolicy::Strict`](crate::RecoveryPolicy::Strict).
    pub fn with_default_recovery_policy(mut self, policy: crate::RecoveryPolicy) -> Self {
        self.default_recovery_policy = Some(policy);
        self
    }

    /// Bound each component's activation, including input/start/output binding.
    /// Defaults to 300 seconds; zero or an unrepresentable deadline fails build.
    pub fn with_activation_timeout_secs(mut self, seconds: u64) -> Self {
        self.activation_timeout_secs = Some(seconds);
        self
    }

    /// Bound the whole instance startup operation. Defaults to 600 seconds.
    pub fn with_startup_timeout_secs(mut self, seconds: u64) -> Self {
        self.startup_timeout_secs = Some(seconds);
        self
    }

    /// Bound stop and shutdown waits without abandoning unfinished work. Defaults to 60 seconds.
    pub fn with_shutdown_timeout_secs(mut self, seconds: u64) -> Self {
        self.shutdown_timeout_secs = Some(seconds);
        self
    }

    /// Bound each component construction/configuration callback. Defaults to five seconds.
    pub fn with_construction_timeout_secs(mut self, seconds: u64) -> Self {
        self.construction_timeout_secs = Some(seconds);
        self
    }

    /// Bound each resource constructor. Defaults to thirty seconds.
    pub fn with_resource_construction_timeout_secs(mut self, seconds: u64) -> Self {
        self.resource_construction_timeout_secs = Some(seconds);
        self
    }

    /// Bound each owner's cleanup separately from the total shutdown budget. Defaults to five seconds.
    pub fn with_cleanup_timeout_secs(mut self, seconds: u64) -> Self {
        self.cleanup_timeout_secs = Some(seconds);
        self
    }

    /// Fence external admission and drain finite same-graph feedback before
    /// whole-graph stop. Callbacks use `SourceAdmission::feedback`; wakeups not
    /// yet admitted remain pending. Deadlocked or infinite feedback fails within
    /// the cleanup budget without acknowledging unfinished input.
    pub fn with_feedback_shutdown(mut self, enabled: bool) -> Self {
        self.feedback_shutdown = enabled;
        self
    }

    /// Add a query configuration.
    pub fn with_query(mut self, config: QueryConfig) -> Self {
        self.query_configs.push(config);
        self
    }

    /// Attach a deterministic physical clock and output frontier to a builder query.
    ///
    /// Requires `test-support`. Controls do not change query identities, source
    /// timestamps, logical evaluation clocks or queries without a control.
    #[cfg(feature = "test-support")]
    pub fn with_query_test_control_by_name(
        mut self,
        query_name: ComponentName,
        control: crate::test_support::QueryTestControl,
    ) -> Self {
        self.query_test_controls.push((query_name, control));
        self
    }

    /// Build the DrasiLib instance.
    ///
    /// This validates the configuration, creates all components, and initializes the server.
    /// After building, you can call `start()` to begin processing.
    pub async fn build(self) -> Result<DrasiLib> {
        let mut builder = self;
        let management = builder.management.take().unwrap_or_default();
        if management
            .store
            .as_ref()
            .is_some_and(|store| store.guarantees().requires_reconstructible_definitions)
            && (!builder.query_configs.is_empty()
                || !builder.component_batches.is_empty()
                || !builder.component_batch_factories.is_empty())
        {
            return Err(DrasiError::invalid_config(
                "persistent instances restore authoritative definitions; add reconstructible components through apply_desired_state instead of preconstructed builder objects",
            ));
        }
        let batches = std::mem::take(&mut builder.component_batches);
        crate::computation::instance::build_instance(
            move |batches| Box::pin(builder.build_inner(management, batches)),
            batches,
        )
        .await
    }

    async fn build_inner(
        self,
        management: crate::management::ManagementOptions,
        batches: Vec<Arc<crate::computation::instance::PendingComponents>>,
    ) -> Result<DrasiLib> {
        if !self.query_configs.is_empty() && self.query_factory.is_none() {
            let cause = crate::computation::v1::QueryFactoryNotRegistered;
            return Err(DrasiError::invalid_config(cause.to_string()).with_cause(cause));
        }
        #[cfg(feature = "test-support")]
        let test_controls = {
            let mut controls = std::collections::BTreeMap::new();
            for (id, control) in self.query_test_controls {
                if !self.query_configs.iter().any(|query| query.name == id) {
                    return Err(DrasiError::invalid_config(format!(
                        "test control references unknown builder query '{id}'"
                    )));
                }
                if controls.insert(id.clone(), control).is_some() {
                    return Err(DrasiError::invalid_config(format!(
                        "duplicate test control for query '{id}'"
                    )));
                }
            }
            for control in controls.values() {
                control.bind()?;
            }
            controls
        };
        // Build the configuration
        let config = DrasiLibConfig {
            id: self.server_id.unwrap_or_else(|| "drasi-lib".to_string()),
            allow_external_component_ids: self.allow_external_component_ids,
            priority_queue_capacity: self.priority_queue_capacity,
            dispatch_buffer_capacity: self.dispatch_buffer_capacity,
            activation_timeout_secs: self.activation_timeout_secs,
            startup_timeout_secs: self.startup_timeout_secs,
            shutdown_timeout_secs: self.shutdown_timeout_secs,
            construction_timeout_secs: self.construction_timeout_secs,
            resource_construction_timeout_secs: self.resource_construction_timeout_secs,
            cleanup_timeout_secs: self.cleanup_timeout_secs,
            feedback_shutdown: self.feedback_shutdown,
            queries: self.query_configs.clone(),
        };

        // Query validation belongs to graph realization, after node declaration.
        let mut validation_config = config.clone();
        validation_config.queries.clear();
        validation_config
            .validate()
            .map_err(|e| DrasiError::validation(e.to_string()))?;

        // A default must name a registered provider.
        let index_providers =
            crate::indexes::IndexProviders::new(self.index_providers, self.default_index_backend)
                .map_err(|error| DrasiError::validation(error.to_string()))?;

        let runtime_config = Arc::new(crate::config::RuntimeConfig::new(
            config,
            index_providers,
            self.default_recovery_policy,
        ));
        let telemetry = self
            .telemetry
            .resolve("__drasi_lib_runtime__", Some(&runtime_config.id))
            .map_err(|error| {
                DrasiError::invalid_config("invalid telemetry settings").with_cause(error)
            })?;
        let logging = match self.component_logging {
            Some(runtime) if runtime.is_closed() => {
                return Err(DrasiError::invalid_state("component logging is closed")
                    .with_cause(crate::observability::LoggingError::Closed));
            }
            Some(runtime) => runtime,
            None => crate::observability::init_default_subscriber().map_err(|error| {
                DrasiError::invalid_state("automatic component logging failed").with_cause(error)
            })?,
        };
        crate::computation::runtime::build(
            runtime_config,
            crate::computation::runtime::InitialDeclarations {
                graph_batches: batches,
                graph_factories: self.component_batch_factories,
            },
            crate::observability::RuntimeObservability {
                logging: Some(logging),
                telemetry,
            },
            self.query_factory,
            management,
            #[cfg(feature = "test-support")]
            test_controls,
        )
        .await
    }
}

// ============================================================================
// Query Builder
// ============================================================================

/// Fluent builder for query configurations.
///
/// Use `Query::cypher()` or `Query::gql()` to get started.
///
/// # Example
///
/// ```no_run
/// use drasi_lib::Query;
///
/// let query_config = Query::cypher(drasi_lib::ComponentName::try_new("my-query")?)
///     .query("MATCH (n:Person) RETURN n.name, n.age")
///     .from_input_by_name(drasi_lib::ComponentName::try_new("my-source")?)
///     .auto_start(true)
///     .build()?;
/// # Ok::<(), anyhow::Error>(())
/// ```
pub struct Query {
    id: Option<crate::config::ComponentId>,
    name: ComponentName,
    query: String,
    query_language: QueryLanguage,
    inputs: Vec<QueryInputConfig>,
    result: QueryResultConfig,
    middleware: Vec<SourceMiddlewareConfig>,
    auto_start: bool,
    joins: Option<Vec<QueryJoinConfig>>,
    enable_bootstrap: bool,
    priority_queue_capacity: Option<usize>,
    dispatch_buffer_capacity: Option<usize>,
    dispatch_mode: Option<DispatchMode>,
    storage_backend: Option<crate::indexes::StorageBackendRef>,
    recovery_policy: Option<crate::RecoveryPolicy>,
    outbox_capacity: usize,
    bootstrap_timeout_secs: u64,
    bootstrap_provider: Option<crate::config::ComponentReference>,
}

impl Query {
    /// Create a new Cypher query builder.
    pub fn cypher(name: ComponentName) -> Self {
        Self {
            id: None,
            name,
            query: String::new(),
            query_language: QueryLanguage::Cypher,
            inputs: Vec::new(),
            result: QueryResultConfig::default(),
            middleware: Vec::new(),
            auto_start: true,
            joins: None,
            enable_bootstrap: true,
            priority_queue_capacity: None,
            dispatch_buffer_capacity: None,
            dispatch_mode: None,
            storage_backend: None,
            recovery_policy: None,
            outbox_capacity: crate::query_results::DEFAULT_OUTBOX_CAPACITY,
            bootstrap_timeout_secs: 300,
            bootstrap_provider: None,
        }
    }

    /// Create a new GQL (ISO/IEC 39075:2024) query builder.
    pub fn gql(name: ComponentName) -> Self {
        Self {
            id: None,
            name,
            query: String::new(),
            query_language: QueryLanguage::GQL,
            inputs: Vec::new(),
            result: QueryResultConfig::default(),
            middleware: Vec::new(),
            auto_start: true,
            joins: None,
            enable_bootstrap: true,
            priority_queue_capacity: None,
            dispatch_buffer_capacity: None,
            dispatch_mode: None,
            storage_backend: None,
            recovery_policy: None,
            outbox_capacity: crate::query_results::DEFAULT_OUTBOX_CAPACITY,
            bootstrap_timeout_secs: 300,
            bootstrap_provider: None,
        }
    }

    /// Choose an external identity. Admission requires instance opt-in.
    pub fn with_id(mut self, id: crate::config::ComponentId) -> Self {
        self.id = Some(id);
        self
    }

    /// Set the query string.
    pub fn query(mut self, query: impl Into<String>) -> Self {
        self.query = query.into();
        self
    }

    /// Consume an upstream component's primary output.
    ///
    /// The component may be a source, another query or a transformer. Buffered
    /// same-timestamp events are grouped by the order inputs are added, then
    /// ordered by sequence within each input. This merge policy can affect
    /// intermediate join results; it is not arrival ordering. The queue does not
    /// wait for other inputs or reorder events already processed.
    pub fn from_input_by_name(mut self, component: ComponentName) -> Self {
        self.inputs.push(QueryInputConfig::by_name(component));
        self
    }

    pub fn from_input_by_id(self, component: ComponentId) -> Self {
        self.with_input(QueryInputConfig::by_id(component))
    }

    /// Consume a named output port of an upstream component.
    pub fn from_input_port_by_name(mut self, component: ComponentName, port: PortId) -> Self {
        self.inputs
            .push(QueryInputConfig::by_name(component).with_port(port));
        self
    }

    pub fn from_input_port_by_id(self, component: ComponentId, port: PortId) -> Self {
        self.with_input(QueryInputConfig::by_id(component).with_port(port))
    }

    /// Consume an upstream component with a middleware pipeline.
    ///
    /// The pipeline is a list of middleware names (strings) that will be applied to
    /// data from this input before it reaches the query.
    /// Input ordering follows the same merge policy as [`Self::from_input_by_name`].
    pub fn from_input_with_pipeline_by_name(
        mut self,
        component: ComponentName,
        pipeline: Vec<String>,
    ) -> Self {
        self.inputs
            .push(QueryInputConfig::by_name(component).with_pipeline(pipeline));
        self
    }

    pub fn from_input_with_pipeline_by_id(
        self,
        component: ComponentId,
        pipeline: Vec<String>,
    ) -> Self {
        self.with_input(QueryInputConfig::by_id(component).with_pipeline(pipeline))
    }

    /// Consume a fully specified input binding.
    pub fn with_input(mut self, input: QueryInputConfig) -> Self {
        self.inputs.push(input);
        self
    }

    /// Set the label of published result nodes. The output schema is unchanged.
    pub fn with_result_label(mut self, label: impl Into<String>) -> Self {
        self.result.label = Some(label.into());
        self
    }

    /// Add middleware to the query.
    pub fn with_middleware(mut self, middleware: SourceMiddlewareConfig) -> Self {
        self.middleware.push(middleware);
        self
    }

    /// Set whether the query should auto-start.
    pub fn auto_start(mut self, auto_start: bool) -> Self {
        self.auto_start = auto_start;
        self
    }

    /// Set the join configuration.
    pub fn with_joins(mut self, joins: Vec<QueryJoinConfig>) -> Self {
        self.joins = Some(joins);
        self
    }

    /// Enable or disable bootstrap.
    pub fn enable_bootstrap(mut self, enable: bool) -> Self {
        self.enable_bootstrap = enable;
        self
    }

    /// Bootstrap only from the given local bootstrap provider component.
    /// The query never asks its inputs for bootstrap data.
    pub fn with_bootstrap_provider(mut self, provider: crate::config::ComponentReference) -> Self {
        self.bootstrap_provider = Some(provider);
        self
    }

    /// Set the priority queue capacity.
    pub fn with_priority_queue_capacity(mut self, capacity: usize) -> Self {
        self.priority_queue_capacity = Some(capacity);
        self
    }

    /// Set the dispatch buffer capacity.
    pub fn with_dispatch_buffer_capacity(mut self, capacity: usize) -> Self {
        self.dispatch_buffer_capacity = Some(capacity);
        self
    }

    /// Set the dispatch mode.
    pub fn with_dispatch_mode(mut self, mode: DispatchMode) -> Self {
        self.dispatch_mode = Some(mode);
        self
    }

    /// Set the storage backend reference.
    pub fn with_storage_backend(mut self, backend: crate::indexes::StorageBackendRef) -> Self {
        self.storage_backend = Some(backend);
        self
    }

    /// Set the recovery policy. Applies only to queries with a persistent
    /// storage backend. See [`RecoveryPolicy`](crate::RecoveryPolicy).
    pub fn with_recovery_policy(mut self, policy: crate::RecoveryPolicy) -> Self {
        self.recovery_policy = Some(policy);
        self
    }

    /// Set the outbox capacity (number of recent QueryResult emissions retained).
    /// Default: 1000.
    pub fn with_outbox_capacity(mut self, capacity: usize) -> Self {
        self.outbox_capacity = capacity;
        self
    }

    /// Set the bootstrap timeout in seconds.
    /// This controls how long `fetch_snapshot` / `fetch_outbox` will wait for
    /// the query to finish bootstrapping before returning `FetchError::TimedOut`.
    /// Default: 300 (5 minutes).
    pub fn with_bootstrap_timeout_secs(mut self, secs: u64) -> Self {
        self.bootstrap_timeout_secs = secs;
        self
    }

    /// Build the query configuration.
    pub fn build(self) -> anyhow::Result<QueryConfig> {
        Ok(QueryConfig {
            id: self.id,
            name: self.name,
            query: self.query,
            query_language: self.query_language,
            inputs: self.inputs,
            result: self.result,
            middleware: self.middleware,
            auto_start: self.auto_start,
            joins: self.joins,
            enable_bootstrap: self.enable_bootstrap,
            priority_queue_capacity: self.priority_queue_capacity,
            dispatch_buffer_capacity: self.dispatch_buffer_capacity,
            dispatch_mode: self.dispatch_mode,
            storage_backend: self.storage_backend,
            recovery_policy: self.recovery_policy,
            outbox_capacity: self.outbox_capacity,
            bootstrap_timeout_secs: self.bootstrap_timeout_secs,
            bootstrap_provider: self.bootstrap_provider,
        })
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::creation::BuilderFixtures;
    use crate::DrasiLib;

    // ==========================================================================
    // Query Builder Tests
    // ==========================================================================

    #[test]
    fn test_query_builder_cypher() {
        let config = Query::cypher(
            drasi_core_types::ComponentName::try_new("test-query").expect("fixture component name"),
        )
        .query("MATCH (n) RETURN n")
        .from_input_by_name(
            drasi_core_types::ComponentName::try_new("source1").expect("fixture component name"),
        )
        .auto_start(false)
        .build()
        .unwrap();

        assert!(config.id.is_none());
        assert_eq!(
            config.name,
            drasi_core_types::ComponentName::try_new("test-query").expect("fixture component name")
        );
        assert_eq!(config.query, "MATCH (n) RETURN n");
        assert_eq!(config.query_language, QueryLanguage::Cypher);
        assert!(!config.auto_start);
        assert_eq!(config.inputs.len(), 1);
        assert_eq!(
            config.inputs[0].component.as_name().unwrap().as_str(),
            "source1"
        );
    }

    #[test]
    fn test_query_builder_gql() {
        let config = Query::gql(
            drasi_core_types::ComponentName::try_new("test-query").expect("fixture component name"),
        )
        .query("MATCH (n:Person) RETURN n.name")
        .from_input_by_name(
            drasi_core_types::ComponentName::try_new("source1").expect("fixture component name"),
        )
        .build()
        .unwrap();

        assert_eq!(config.query_language, QueryLanguage::GQL);
    }

    #[test]
    fn test_query_builder_multiple_sources() {
        let config = Query::cypher(
            drasi_core_types::ComponentName::try_new("test-query").expect("fixture component name"),
        )
        .query("MATCH (n) RETURN n")
        .from_input_by_name(
            drasi_core_types::ComponentName::try_new("source1").expect("fixture component name"),
        )
        .from_input_by_name(
            drasi_core_types::ComponentName::try_new("source2").expect("fixture component name"),
        )
        .build()
        .unwrap();

        assert_eq!(config.inputs.len(), 2);
    }

    #[tokio::test]
    async fn test_drasi_lib_builder_empty() {
        let core = DrasiLibBuilder::new()
            .with_query_factory(crate::computation::v1::test_query_factory())
            .build()
            .await
            .unwrap();

        assert!(!core.is_running().await);
    }

    #[tokio::test]
    async fn test_drasi_lib_builder_with_id() {
        let core = DrasiLibBuilder::new()
            .with_query_factory(crate::computation::v1::test_query_factory())
            .with_id("test-server")
            .build()
            .await
            .unwrap();

        assert_eq!(core.get_config().id, "test-server");
    }

    #[tokio::test]
    async fn test_drasi_lib_builder_with_query_no_source() {
        // Test builder with query configuration that has no source subscriptions
        // In the instance-based approach, sources are added after build()
        let core = DrasiLibBuilder::new()
            .with_query_factory(
                crate::computation::v1::test_query_factory(),
            )
            .with_id("test-server")
            .with_query(
                Query::cypher(drasi_core_types::ComponentName::try_new("query1").expect("fixture component name"))
                    .query("MATCH (n) RETURN n")
                    // No from_input() call - query has no source subscriptions
                    .auto_start(false)
                    .build().unwrap(),
            )
            .build()
            .await
            .unwrap();

        let queries = core.list_queries().await.unwrap();
        assert_eq!(queries.len(), 1);
    }

    // ==========================================================================
    // DrasiLib Builder Integration Tests (from builder_tests.rs)
    // ==========================================================================

    #[tokio::test]
    async fn test_builder_creates_initialized_server() {
        let core = DrasiLib::builder()
            .with_query_factory(crate::computation::v1::test_query_factory())
            .with_id("builder-test")
            .build()
            .await;

        assert!(core.is_ok(), "Builder should create initialized server");
        let core = core.unwrap();
        assert!(
            core.state_guard.is_initialized(),
            "Server should be initialized"
        );
    }

    #[tokio::test]
    async fn test_builder_with_query() {
        // In the instance-based approach, sources and reactions are added as instances
        // after the builder creates the core. Here we just test query config addition.
        // Source must be registered before a query can reference it
        let core = DrasiLib::builder()
            .with_query_factory(crate::computation::v1::test_query_factory())
            .with_id("complex-server")
            .with_graph_source("source1")
            .with_query(
                Query::cypher(
                    drasi_core_types::ComponentName::try_new("query1")
                        .expect("fixture component name"),
                )
                .query("MATCH (n) RETURN n")
                .from_input_by_name(
                    drasi_core_types::ComponentName::try_new("source1")
                        .expect("fixture component name"),
                )
                .build()
                .unwrap(),
            )
            .build()
            .await;

        assert!(core.is_ok(), "Builder with query should succeed");
        let core = core.unwrap();
        assert!(core.state_guard.is_initialized());
        assert_eq!(core.config.queries.len(), 1);
    }

    // ==========================================================================
    // DrasiLibBuilder Unit Tests
    // ==========================================================================

    #[test]
    fn test_builder_with_id_sets_id() {
        let builder = DrasiLibBuilder::new()
            .with_query_factory(crate::computation::v1::test_query_factory())
            .with_id("my-server");
        assert_eq!(builder.server_id, Some("my-server".to_string()));
    }

    #[test]
    fn test_builder_with_id_accepts_string() {
        let builder = DrasiLibBuilder::new()
            .with_query_factory(crate::computation::v1::test_query_factory())
            .with_id(String::from("owned-id"));
        assert_eq!(builder.server_id, Some("owned-id".to_string()));
    }

    #[test]
    fn test_builder_with_priority_queue_capacity() {
        let builder = DrasiLibBuilder::new()
            .with_query_factory(crate::computation::v1::test_query_factory())
            .with_priority_queue_capacity(50000);
        assert_eq!(builder.priority_queue_capacity, Some(50000));
    }

    #[test]
    fn test_builder_with_dispatch_buffer_capacity() {
        let builder = DrasiLibBuilder::new()
            .with_query_factory(crate::computation::v1::test_query_factory())
            .with_dispatch_buffer_capacity(2000);
        assert_eq!(builder.dispatch_buffer_capacity, Some(2000));
    }

    #[test]
    fn test_builder_with_query_adds_to_list() {
        let q = Query::cypher(
            drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        )
        .query("MATCH (n) RETURN n")
        .build()
        .unwrap();
        let builder = DrasiLibBuilder::new()
            .with_query_factory(crate::computation::v1::test_query_factory())
            .with_query(q);
        assert_eq!(builder.query_configs.len(), 1);
        assert!(builder.query_configs[0].id.is_none());
        assert_eq!(
            builder.query_configs[0].name,
            drasi_core_types::ComponentName::try_new("q1").expect("fixture component name")
        );
    }

    #[test]
    fn test_builder_with_multiple_queries() {
        let q1 = Query::cypher(
            drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        )
        .query("MATCH (a) RETURN a")
        .build()
        .unwrap();
        let q2 = Query::gql(
            drasi_core_types::ComponentName::try_new("q2").expect("fixture component name"),
        )
        .query("MATCH (b) RETURN b")
        .build()
        .unwrap();
        let builder = DrasiLibBuilder::new()
            .with_query_factory(crate::computation::v1::test_query_factory())
            .with_query(q1)
            .with_query(q2);
        assert_eq!(builder.query_configs.len(), 2);
        assert!(builder.query_configs.iter().all(|query| query.id.is_none()));
        assert_eq!(
            builder.query_configs[0].name,
            drasi_core_types::ComponentName::try_new("q1").expect("fixture component name")
        );
        assert_eq!(
            builder.query_configs[1].name,
            drasi_core_types::ComponentName::try_new("q2").expect("fixture component name")
        );
    }

    #[test]
    fn test_builder_default_values() {
        let builder =
            DrasiLibBuilder::new().with_query_factory(crate::computation::v1::test_query_factory());
        assert_eq!(builder.server_id, None);
        assert_eq!(builder.priority_queue_capacity, None);
        assert_eq!(builder.dispatch_buffer_capacity, None);
        assert!(builder.query_configs.is_empty());
        assert!(builder.index_providers.is_empty());
        assert!(builder.default_index_backend.is_none());
    }

    #[test]
    fn test_builder_fluent_chaining() {
        let q = Query::cypher(
            drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        )
        .query("MATCH (n) RETURN n")
        .build()
        .unwrap();

        let builder = DrasiLibBuilder::new()
            .with_query_factory(crate::computation::v1::test_query_factory())
            .with_id("chained")
            .with_priority_queue_capacity(20000)
            .with_dispatch_buffer_capacity(3000)
            .with_index_provider(
                "mem",
                Arc::new(drasi_core::computation::InMemoryComputationProvider),
            )
            .with_query(q);

        assert_eq!(builder.server_id, Some("chained".to_string()));
        assert_eq!(builder.priority_queue_capacity, Some(20000));
        assert_eq!(builder.dispatch_buffer_capacity, Some(3000));
        assert_eq!(builder.index_providers.len(), 1);
        assert_eq!(builder.query_configs.len(), 1);
    }

    #[tokio::test]
    async fn test_builder_default_id_when_none_set() {
        let core = DrasiLibBuilder::new()
            .with_query_factory(crate::computation::v1::test_query_factory())
            .build()
            .await
            .unwrap();
        assert_eq!(core.get_config().id, "drasi-lib");
    }

    #[tokio::test]
    async fn test_builder_query_named_unknown_provider_errors() {
        use crate::indexes::config::StorageBackendRef;

        let query = Query::cypher(
            drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
        )
        .query("MATCH (n) RETURN n")
        .with_storage_backend(StorageBackendRef::Named("nope".to_string()))
        .build()
        .unwrap();
        let result = DrasiLibBuilder::new()
            .with_query_factory(crate::computation::v1::test_query_factory())
            .with_query(query)
            .build()
            .await;
        {
            use crate::computation::v1::{GraphError, RealizationState};
            use crate::indexes::UnknownIndexProvider;

            let core = result.expect("builder should admit the query node");
            let handle = core
                .component_by_name(
                    &drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
                )
                .expect("declared query");
            let err =
                tokio::time::timeout(std::time::Duration::from_secs(5), handle.wait_created())
                    .await
                    .expect("query creation should settle")
                    .expect_err("unknown index provider should fail query creation");
            let GraphError::Reported { cause } = err else {
                panic!("expected a recorded creation failure: {err:?}");
            };
            let GraphError::Creation {
                component, source, ..
            } = cause.underlying()
            else {
                panic!("unexpected creation failure: {cause:?}");
            };
            assert_eq!(component, handle.id());
            assert!(
                matches!(source.downcast_ref::<UnknownIndexProvider>(),
                        Some(UnknownIndexProvider { name }) if name == "nope"),
                "unexpected backend failure: {source:?}"
            );
            assert_eq!(
                handle.observed().expect("retained query node").realization,
                RealizationState::CreationFailed
            );
            let assigned = core
                .get_query_config_by_name(
                    &drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
                )
                .await
                .unwrap();
            let expected = core.get_config().queries[0]
                .clone()
                .with_assigned_id(handle.id().clone());
            assert_eq!(assigned, expected);
            assert!(core
                .computation_control()
                .unwrap()
                .desired_snapshot()
                .nodes
                .iter()
                .any(|node| node.descriptor.id() == handle.id()));
            core.shutdown().await.unwrap();
        }
    }

    #[tokio::test]
    async fn test_builder_query_named_provider_creates_query() {
        use crate::indexes::config::StorageBackendRef;

        let query = Query::cypher(
            drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
        )
        .query("MATCH (n) RETURN n")
        .with_storage_backend(StorageBackendRef::Named("mem".to_string()))
        .build()
        .unwrap();
        let core = DrasiLibBuilder::new()
            .with_query_factory(crate::computation::v1::test_query_factory())
            .with_index_provider(
                "mem",
                Arc::new(drasi_core::computation::InMemoryComputationProvider),
            )
            .with_query(query)
            .build()
            .await
            .expect("named index provider should resolve");
        let handle = core
            .component_by_name(
                &drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
            )
            .expect("declared query");
        tokio::time::timeout(std::time::Duration::from_secs(5), handle.wait_created())
            .await
            .expect("query creation should settle")
            .expect("query over a named index provider should be created");
        core.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn test_with_default_index_provider_sets_default_backend() {
        // A query with no explicit storage_backend resolves to the default
        // provider injected via with_default_index_provider.
        let core = DrasiLibBuilder::new()
            .with_query_factory(crate::computation::v1::test_query_factory())
            .with_default_index_provider(
                "rocks",
                Arc::new(drasi_core::computation::InMemoryComputationProvider),
            )
            .with_query(
                Query::cypher(
                    drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
                )
                .query("MATCH (n) RETURN n")
                .build()
                .unwrap(),
            )
            .build()
            .await
            .expect("build with default index provider should succeed");

        match core.config.index_providers.default_backend() {
            Some(crate::indexes::StorageBackendRef::Named(name)) => assert_eq!(name, "rocks"),
            other => panic!("expected default Named(\"rocks\"), got {other:?}"),
        }
        core.shutdown().await.unwrap();
    }

    #[test]
    fn test_query_cypher_sets_name_and_language_without_adopting_an_id() {
        let q = Query::cypher(
            drasi_core_types::ComponentName::try_new("cypher-q").expect("fixture component name"),
        );
        assert!(q.id.is_none());
        assert_eq!(
            q.name,
            drasi_core_types::ComponentName::try_new("cypher-q").expect("fixture component name")
        );
        assert_eq!(q.query_language, QueryLanguage::Cypher);
    }

    #[test]
    fn test_query_gql_sets_name_and_language_without_adopting_an_id() {
        let q = Query::gql(
            drasi_core_types::ComponentName::try_new("gql-q").expect("fixture component name"),
        );
        assert!(q.id.is_none());
        assert_eq!(
            q.name,
            drasi_core_types::ComponentName::try_new("gql-q").expect("fixture component name")
        );
        assert_eq!(q.query_language, QueryLanguage::GQL);
    }

    #[test]
    fn test_query_from_source_adds_source() {
        let q = Query::cypher(
            drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
        )
        .from_input_by_name(
            drasi_core_types::ComponentName::try_new("src1").expect("fixture component name"),
        );
        assert_eq!(q.inputs.len(), 1);
        assert_eq!(q.inputs[0].component.as_name().unwrap().as_str(), "src1");
    }

    #[test]
    fn test_query_from_source_chaining() {
        let q = Query::cypher(
            drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
        )
        .from_input_by_name(
            drasi_core_types::ComponentName::try_new("src1").expect("fixture component name"),
        )
        .from_input_by_name(
            drasi_core_types::ComponentName::try_new("src2").expect("fixture component name"),
        )
        .from_input_by_name(
            drasi_core_types::ComponentName::try_new("src3").expect("fixture component name"),
        );
        assert_eq!(q.inputs.len(), 3);
        assert_eq!(q.inputs[0].component.as_name().unwrap().as_str(), "src1");
        assert_eq!(q.inputs[1].component.as_name().unwrap().as_str(), "src2");
        assert_eq!(q.inputs[2].component.as_name().unwrap().as_str(), "src3");
    }

    #[test]
    fn test_query_auto_start_default_true() {
        let q = Query::cypher(
            drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
        );
        assert!(q.auto_start);
    }

    #[test]
    fn test_query_auto_start_false() {
        let q = Query::cypher(
            drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
        )
        .auto_start(false);
        assert!(!q.auto_start);
    }

    #[test]
    fn test_query_enable_bootstrap_default_true() {
        let q = Query::cypher(
            drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
        );
        assert!(q.enable_bootstrap);
    }

    #[test]
    fn test_query_enable_bootstrap_false() {
        let q = Query::cypher(
            drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
        )
        .enable_bootstrap(false);
        assert!(!q.enable_bootstrap);
    }

    #[test]
    fn test_query_with_dispatch_mode_broadcast() {
        let q = Query::cypher(
            drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
        )
        .with_dispatch_mode(DispatchMode::Broadcast);
        assert_eq!(q.dispatch_mode, Some(DispatchMode::Broadcast));
    }

    #[test]
    fn test_query_with_dispatch_mode_channel() {
        let q = Query::cypher(
            drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
        )
        .with_dispatch_mode(DispatchMode::Channel);
        assert_eq!(q.dispatch_mode, Some(DispatchMode::Channel));
    }

    #[test]
    fn test_query_dispatch_mode_default_none() {
        let q = Query::cypher(
            drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
        );
        assert_eq!(q.dispatch_mode, None);
    }

    #[test]
    fn test_query_with_priority_queue_capacity() {
        let q = Query::cypher(
            drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
        )
        .with_priority_queue_capacity(50000);
        assert_eq!(q.priority_queue_capacity, Some(50000));
    }

    #[test]
    fn test_query_priority_queue_capacity_default_none() {
        let q = Query::cypher(
            drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
        );
        assert_eq!(q.priority_queue_capacity, None);
    }

    #[test]
    fn test_query_with_dispatch_buffer_capacity() {
        let q = Query::cypher(
            drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
        )
        .with_dispatch_buffer_capacity(5000);
        assert_eq!(q.dispatch_buffer_capacity, Some(5000));
    }

    #[test]
    fn test_query_dispatch_buffer_capacity_default_none() {
        let q = Query::cypher(
            drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
        );
        assert_eq!(q.dispatch_buffer_capacity, None);
    }

    #[test]
    fn test_query_build_propagates_all_fields() {
        let config = Query::cypher(
            drasi_core_types::ComponentName::try_new("full-query").expect("fixture component name"),
        )
        .query("MATCH (n:Person) RETURN n.name")
        .from_input_by_name(
            drasi_core_types::ComponentName::try_new("source-a").expect("fixture component name"),
        )
        .from_input_by_name(
            drasi_core_types::ComponentName::try_new("source-b").expect("fixture component name"),
        )
        .auto_start(false)
        .enable_bootstrap(false)
        .with_priority_queue_capacity(50000)
        .with_dispatch_buffer_capacity(2500)
        .with_dispatch_mode(DispatchMode::Broadcast)
        .build()
        .unwrap();

        assert!(config.id.is_none());
        assert_eq!(
            config.name,
            drasi_core_types::ComponentName::try_new("full-query").expect("fixture component name")
        );
        assert_eq!(config.query, "MATCH (n:Person) RETURN n.name");
        assert_eq!(config.query_language, QueryLanguage::Cypher);
        assert_eq!(config.inputs.len(), 2);
        assert_eq!(
            config.inputs[0].component.as_name().unwrap().as_str(),
            "source-a"
        );
        assert_eq!(
            config.inputs[1].component.as_name().unwrap().as_str(),
            "source-b"
        );
        assert!(!config.auto_start);
        assert!(!config.enable_bootstrap);
        assert_eq!(config.priority_queue_capacity, Some(50000));
        assert_eq!(config.dispatch_buffer_capacity, Some(2500));
        assert_eq!(config.dispatch_mode, Some(DispatchMode::Broadcast));
        assert!(config.joins.is_none());
        assert!(config.middleware.is_empty());
        assert!(config.storage_backend.is_none());
    }

    #[test]
    fn test_query_build_gql_propagates_language() {
        let config = Query::gql(
            drasi_core_types::ComponentName::try_new("gql-full").expect("fixture component name"),
        )
        .query("MATCH (n) RETURN n")
        .from_input_by_name(
            drasi_core_types::ComponentName::try_new("src").expect("fixture component name"),
        )
        .build()
        .unwrap();

        assert!(config.id.is_none());
        assert_eq!(
            config.name,
            drasi_core_types::ComponentName::try_new("gql-full").expect("fixture component name")
        );
        assert_eq!(config.query_language, QueryLanguage::GQL);
        assert_eq!(config.query, "MATCH (n) RETURN n");
        assert_eq!(config.inputs.len(), 1);
        // Verify defaults are preserved through build
        assert!(config.auto_start);
        assert!(config.enable_bootstrap);
    }

    #[test]
    fn test_query_build_defaults() {
        let config = Query::cypher(
            drasi_core_types::ComponentName::try_new("defaults-only")
                .expect("fixture component name"),
        )
        .build()
        .unwrap();

        assert!(config.id.is_none());
        assert_eq!(
            config.name,
            drasi_core_types::ComponentName::try_new("defaults-only")
                .expect("fixture component name")
        );
        assert_eq!(config.query, "");
        assert_eq!(config.query_language, QueryLanguage::Cypher);
        assert!(config.inputs.is_empty());
        assert!(config.middleware.is_empty());
        assert!(config.auto_start);
        assert!(config.joins.is_none());
        assert!(config.enable_bootstrap);
        assert_eq!(config.priority_queue_capacity, None);
        assert_eq!(config.dispatch_buffer_capacity, None);
        assert_eq!(config.dispatch_mode, None);
        assert!(config.storage_backend.is_none());
    }
}
