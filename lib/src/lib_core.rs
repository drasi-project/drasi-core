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

use anyhow::Result;
use log::{info, warn};
use std::sync::Arc;
use tokio::sync::RwLock;

use crate::component_events::ComponentEventBroadcastReceiver;
use crate::component_graph::ComponentGraphView;
use crate::config::{DrasiLibConfig, RuntimeConfig};
use crate::error::DrasiError;
use crate::observability::ComponentLogRegistry;
use drasi_core::middleware::MiddlewareTypeRegistry;
use inspection::InspectionApi;
use state_guard::StateGuard;

pub(crate) mod component_ops;
pub(crate) mod inspection;
mod ops;
pub(crate) mod state_guard;

/// Whether all instance-owned shutdown cleanup has been confirmed complete.
///
/// Completion is independent of the shutdown result: an error can remain after
/// every owner has finished cleanup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownCompletion {
    /// Cleanup remains owned, or its completion could not be confirmed.
    Incomplete,
    /// Graph, resource, adapter and worker cleanup finished, and any owned
    /// configuration storage acknowledged close and its driver was joined.
    Complete,
}

/// Authoritative cleanup completion paired with the original shutdown result.
///
/// A completed outcome can contain an error, such as a joined management-driver
/// panic after configuration storage successfully closed. Callers must inspect
/// both fields rather than treating completion as success.
#[derive(Debug)]
#[must_use = "inspect both cleanup completion and the shutdown result"]
pub struct ShutdownOutcome {
    /// Whether every instance-owned cleanup boundary has completed.
    pub completion: ShutdownCompletion,
    /// The shutdown result, preserving its original typed failure causes.
    pub result: crate::error::Result<()>,
}

/// An embedded Drasi instance: one graph runtime with its sources, continuous
/// queries, reactions and other components.
///
/// Create one with [`DrasiLib::builder`]. Sources bring changes into the graph,
/// queries (Cypher or GQL) evaluate them continuously, and reactions deliver
/// the result changes; plugins and the built-in [`crate::application`]
/// components supply sources and reactions, and the query plugin's factory
/// supplies the query evaluator. The instance is the root of its component
/// graph and keeps its accepted configuration in a configuration store (see
/// [`crate::management`]).
///
/// # Lifecycle
///
/// [`DrasiLibBuilder::build`](crate::DrasiLibBuilder::build) returns an
/// initialized, stopped instance. [`start`](Self::start) starts every
/// component whose lifecycle policy has auto-start; [`stop`](Self::stop) stops
/// them and allows a later `start`; [`shutdown`](Self::shutdown) releases the
/// instance for good. Each component also has its own status
/// ([`ComponentStatus`](crate::ComponentStatus)) and can be started and stopped
/// on its own.
///
/// # Concurrency
///
/// `DrasiLib` is `Clone`; all clones share one instance. Its methods may be
/// called concurrently from any task. Instance lifecycle operations
/// (`start`, `stop`, `shutdown`) are serialized with each other.
///
/// # Examples
///
/// ## Builder Pattern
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
/// // `factories` registers the query plugin's `drasi.continuous-model/query` kind and
/// // `resources` resolves the query's store, for example both through the
/// // Host SDK.
/// let core = DrasiLib::builder()
///     .with_id("my-server")
///     .with_component_factories(factories)
///     .with_management_resources(resources)
///     .with_application_component("events", |context: ApplicationContext| {
///         let capacity = NonZeroUsize::new(64).expect("nonzero");
///         let (source, _input) = ApplicationSource::channel_for(&context, capacity)?;
///         Ok(ConstructedComponent::source(Box::new(source)))
///     })
///     .with_definition_yaml(
///         r#"
/// version: 1
/// sources:
///   events: {kind: drasi.source/application}
/// continuousModels:
///   my-query:
///     kind: drasi.continuous-model/query
///     inputs: [events]
///     config: {query: "MATCH (n:Person) RETURN n.name, n.age"}
/// "#,
///     )
///     .build()
///     .await?;
///
/// // Start all auto-start components
/// core.start().await?;
///
/// // List and inspect components
/// let sources = core.list_sources().await?;
/// let queries = core.list_continuous_models().await?;
///
/// // Stop server
/// core.stop().await?;
/// # core.shutdown().await?;
/// # Ok(())
/// # }
/// ```
///
/// ## Dynamic Runtime Configuration
///
/// ```no_run
/// use drasi_lib::{DrasiLib, Query};
///
/// # async fn example(
/// #     query_factory: std::sync::Arc<dyn drasi_lib::graph::ComponentFactory>,
/// #     new_source: drasi_lib::graph::ComponentBatch,
/// # ) -> Result<(), Box<dyn std::error::Error>> {
/// let core = DrasiLib::builder()
///     .with_id("dynamic-server")
///     .with_query_factory(query_factory)
///     .with_allow_external_component_ids(true)
///     .build()
///     .await?;
///
/// core.start().await?;
///
/// // Add components at runtime; `new_source` declares a source named "new-source"
/// core.add_components(new_source).await?;
///
/// core.add_continuous_model(
///     Query::cypher(drasi_lib::ComponentName::try_new("new-query")?)
///         .query("MATCH (n) RETURN n")
///         .with_input_by_name(drasi_lib::ComponentName::try_new("new-source")?)
///         .auto_start(true)
///         .build()
/// ).await?;
///
/// // Start/stop individual components
/// core.stop_continuous_model_by_name(&drasi_lib::ComponentName::try_new("new-query")?).await?;
/// core.start_continuous_model_by_name(&drasi_lib::ComponentName::try_new("new-query")?).await?;
///
/// // Remove components
/// core.remove_continuous_model_by_name(&drasi_lib::ComponentName::try_new("new-query")?).await?;
/// core.remove_source_by_name(&drasi_lib::ComponentName::try_new("new-source")?).await?;
/// # core.shutdown().await?;
/// # Ok(())
/// # }
/// ```
///
/// ## Restart Behavior
///
/// When you call `stop()` and then `start()` again, only components with `auto_start=true`
/// are started. Components that were started individually (with `auto_start=false`)
/// remain stopped:
///
/// ```no_run
/// # use drasi_lib::DrasiLib;
/// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
/// # let core = DrasiLib::builder().build().await?;
/// core.start().await?;
/// // ... only auto_start=true components are running ...
///
/// core.stop().await?;
/// // ... all components stopped ...
///
/// core.start().await?;
/// // ... only auto_start=true components restarted ...
/// # Ok(())
/// # }
/// ```
pub struct DrasiLib {
    pub(crate) config: Arc<RuntimeConfig>,
    observability: crate::observability::RuntimeObservability,
    pub(crate) running: Arc<RwLock<bool>>,
    pub(crate) is_shutdown: Arc<std::sync::atomic::AtomicBool>,
    pub(crate) state_guard: StateGuard,
    // Inspection API for querying server state
    pub(crate) inspection: InspectionApi,
    // Middleware registry for source middleware
    pub(crate) middleware_registry: Arc<MiddlewareTypeRegistry>,
    // Component log registry for live log streaming
    pub(crate) log_registry: Arc<ComponentLogRegistry>,
    pub(crate) instance_graph: Arc<crate::graph::instance::InstanceGraph>,
    pub(crate) graph_runtime: Arc<crate::graph::runtime::Runtime>,
    pub(crate) management: Arc<std::sync::OnceLock<crate::management::Management>>,
    /// What seeding did, the constructors of application components and the
    /// host's provider registry; set when the instance initializes.
    configuration: Arc<std::sync::OnceLock<ConfigurationContext>>,
}

/// What an instance keeps from its builder for configuration management.
#[derive(Clone)]
struct ConfigurationContext {
    outcome: crate::management::SeedOutcome,
    applications: crate::application::ApplicationComponents,
    providers: crate::definition::ProviderRegistry,
}

impl Clone for DrasiLib {
    fn clone(&self) -> Self {
        Self {
            config: Arc::clone(&self.config),
            observability: self.observability.clone(),
            running: Arc::clone(&self.running),
            is_shutdown: Arc::clone(&self.is_shutdown),
            state_guard: self.state_guard.clone(),
            inspection: self.inspection.clone(),
            middleware_registry: Arc::clone(&self.middleware_registry),
            log_registry: Arc::clone(&self.log_registry),
            instance_graph: self.instance_graph.clone(),
            graph_runtime: self.graph_runtime.clone(),
            management: self.management.clone(),
            configuration: self.configuration.clone(),
        }
    }
}

impl DrasiLib {
    /// What [`crate::DrasiLibBuilder::build`] did with the instance's
    /// configuration: seeded it from the builder's definition, used the
    /// configuration its store already held, or had no definition.
    pub fn seed_outcome(&self) -> crate::management::SeedOutcome {
        self.configuration
            .get()
            .map_or(crate::management::SeedOutcome::NoDefinition, |context| {
                context.outcome
            })
    }

    /// The registry of the provider factories the host offers, which
    /// DrasiLib reads each time it compiles a definition. Factories
    /// registered in it, or in the registry the host gave the builder, are
    /// visible to the next compile.
    pub fn provider_registry(&self) -> crate::definition::ProviderRegistry {
        self.configuration
            .get()
            .map(|context| context.providers.clone())
            .unwrap_or_default()
    }

    /// Supplies the constructor of the application component `name`, for a
    /// definition that adds it, or to replace the constructor DrasiLib calls
    /// the next time it creates or recreates the component.
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is not a valid component name or the
    /// instance is not initialized.
    pub fn supply_application_component(
        &self,
        name: &str,
        constructor: impl crate::application::ApplicationConstructor,
    ) -> crate::error::Result<()> {
        crate::ComponentName::try_new(name).map_err(|error| {
            DrasiError::invalid_config(format!("invalid application component name: {error}"))
        })?;
        let context = self
            .configuration
            .get()
            .ok_or_else(|| DrasiError::invalid_state("the instance is not initialized"))?;
        context
            .applications
            .insert(name.to_owned(), Arc::new(constructor));
        Ok(())
    }

    /// Returns whether this instance accepts caller-assigned component UUIDs and
    /// already constructed component objects.
    ///
    /// The policy is set with
    /// [`DrasiLibBuilder::with_allow_external_component_ids`](crate::DrasiLibBuilder::with_allow_external_component_ids)
    /// and cannot change after the instance is built.
    pub fn allow_external_component_ids(&self) -> bool {
        self.config.allow_external_component_ids
    }

    // ============================================================================
    // Construction and Initialization
    // ============================================================================

    /// Subscribes to every component event of this instance.
    ///
    /// The receiver gets a copy of each [`ComponentEvent`](crate::ComponentEvent)
    /// (status changes, additions and removals) of every component, translated
    /// from the graph's registry publications as they happen. It is a bounded
    /// broadcast receiver: a receiver that falls behind gets
    /// `RecvError::Lagged` and misses the overwritten events. Events published
    /// before the call are not replayed; read them with
    /// [`ComponentGraphView::all_events`].
    pub fn subscribe_all_component_events(&self) -> ComponentEventBroadcastReceiver {
        self.graph_runtime.event_sender().subscribe()
    }

    #[cfg(test)]
    pub(crate) fn new_with_middleware(
        config: Arc<RuntimeConfig>,
        middleware_registry: Arc<MiddlewareTypeRegistry>,
    ) -> Self {
        Self::new_with_observability(config, middleware_registry, Default::default())
    }

    pub(crate) fn new_with_observability(
        config: Arc<RuntimeConfig>,
        middleware_registry: Arc<MiddlewareTypeRegistry>,
        observability: crate::observability::RuntimeObservability,
    ) -> Self {
        let log_registry = observability
            .logging
            .as_ref()
            .map(crate::observability::ComponentLogRuntime::registry)
            .unwrap_or_else(crate::observability::get_or_init_global_registry);
        let instance_id = config.id.clone();
        let instance_graph = Arc::new(crate::graph::instance::InstanceGraph::new(instance_id));
        let graph_runtime = crate::graph::runtime::Runtime::new(
            config.clone(),
            middleware_registry.clone(),
            log_registry.clone(),
            observability.clone(),
        );
        let state_guard = StateGuard::new();

        let inspection =
            InspectionApi::new(graph_runtime.clone(), state_guard.clone(), config.clone());

        Self {
            config,
            observability,
            running: Arc::new(RwLock::new(false)),
            is_shutdown: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            state_guard,
            inspection,
            middleware_registry,
            log_registry,
            instance_graph,
            graph_runtime,
            management: Arc::new(std::sync::OnceLock::new()),
            configuration: Arc::new(std::sync::OnceLock::new()),
        }
    }

    /// Returns the instance's telemetry settings and its graph's telemetry scope.
    ///
    /// The settings are fixed when the instance is built
    /// ([`DrasiLibBuilder::with_telemetry`](crate::DrasiLibBuilder::with_telemetry)).
    pub fn telemetry(&self) -> &crate::observability::GraphTelemetry {
        &self.observability.telemetry
    }

    /// Returns the component logging runtime that captures this instance's logs.
    ///
    /// Use it to flush captured logs or to shut logging down with the
    /// application. [`shutdown`](Self::shutdown) does not stop it, because the
    /// runtime may be shared with other instances. It is `None` only for
    /// instances built without logging, which the public builder never does.
    pub fn component_logging(&self) -> Option<&crate::observability::ComponentLogRuntime> {
        self.observability.logging.as_ref()
    }

    /// Internal initialization - performs one-time setup
    /// This is called internally by builder and config loaders
    #[cfg(test)]
    pub(crate) async fn initialize(&mut self) -> Result<()> {
        self.initialize_with_management(crate::management::ManagementOptions::default())
            .await
    }

    pub(crate) async fn initialize_with_management(
        &mut self,
        options: crate::management::ManagementOptions,
    ) -> Result<()> {
        let already_initialized = self.state_guard.is_initialized();
        if already_initialized {
            info!("Server already initialized, skipping initialization");
            return Ok(());
        }

        info!("Initializing drasi-lib");

        self.graph_runtime.initialize(&self.instance_graph).await?;

        let _ = self.configuration.set(ConfigurationContext {
            outcome: options.outcome,
            applications: options.applications.clone(),
            providers: options.temporary.providers.clone(),
        });
        let management = crate::management::Management::open(
            self.config.id.clone(),
            self.instance_graph.clone(),
            self.running.clone(),
            self.is_shutdown.clone(),
            self.graph_runtime.clone(),
            options,
        )
        .await?;
        self.management.set(management).map_err(|_| {
            DrasiError::invalid_state("configuration ownership already initialized")
        })?;
        self.graph_runtime
            .attach_configuration_owner(Arc::downgrade(&self.management))?;
        self.instance_graph
            .get()
            .await?
            .control()
            .protect_configuration();

        self.state_guard.mark_initialized();
        info!("drasi-lib initialized successfully");
        Ok(())
    }

    // ============================================================================
    // Lifecycle Operations (start/stop)
    // ============================================================================

    /// Starts the instance and every component whose lifecycle policy has auto-start.
    ///
    /// First the stored configuration's environment and parameter references
    /// are resolved with the current environment and the parameter values of
    /// this run ([`DrasiLibBuilder::with_parameters`](crate::DrasiLibBuilder::with_parameters)).
    /// A value that differs from the stored one is assessed as an apply
    /// would assess it, then stored and applied before anything starts.
    ///
    /// Components with `auto_start = false` stay stopped, also after a restart.
    /// Every eligible component is attempted. A component whose producer must
    /// be running (for example a reaction whose query is stopped) waits for it
    /// and starts when it starts. After the graph components start, managed
    /// configuration is reconciled. The whole operation is bounded by the
    /// startup timeout
    /// ([`DrasiLibBuilder::with_startup_timeout_ms`](crate::DrasiLibBuilder::with_startup_timeout_ms)).
    ///
    /// The startup runs as an instance-owned task: cancelling this future
    /// stops waiting but does not abandon the startup, and a later
    /// [`stop`](Self::stop) or [`shutdown`](Self::shutdown) interrupts and joins it.
    ///
    /// # Errors
    ///
    /// * [`DrasiError::InvalidState`] if the instance has been shut down, is
    ///   already running, or a previous stop did not finish (call `stop` or
    ///   `shutdown` again first).
    /// * [`DrasiError::InvalidConfig`] if a reference does not resolve, or the
    ///   values this start resolves make a change that is refused; the error
    ///   names each field and its reference.
    /// * An error with a [`crate::error::PartialStartError`] cause when a
    ///   component or managed resource failed to start or the deadline expired.
    ///   For managed components its cause is an
    ///   [`OperationFailures`](crate::error::OperationFailures) that keeps each
    ///   failed component's and resource's typed cause. Independent components
    ///   may already be running: `is_running()` stays true and `stop()` and
    ///   `shutdown()` remain available. Stop before retrying `start()`.
    ///
    /// Valid declarations waiting for missing dependencies are not startup errors.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
    /// let core = DrasiLib::builder()
    ///     .with_id("my-server")
    ///     .build()
    ///     .await?;
    ///
    /// // Start server and all auto-start components
    /// core.start().await?;
    ///
    /// assert!(core.is_running().await);
    /// # Ok(())
    /// # }
    /// ```
    pub async fn start(&self) -> crate::error::Result<()> {
        let mut cancellation = self.instance_graph.startup_cancellation();
        let deadline = self.lifecycle_deadline(
            "startup",
            self.config.startup_timeout_ms,
            crate::graph::DEFAULT_STARTUP_TIMEOUT,
        )?;
        // Every start uses the current values of the configuration's
        // references; configuration management resolves them first.
        if let Some(management) = self.management.get() {
            if !*self.running.read().await
                && !self.is_shutdown.load(std::sync::atomic::Ordering::Acquire)
            {
                deadline
                    .wait(
                        "resolving configuration references",
                        false,
                        management.resolve_for_start(),
                    )
                    .await
                    .map_err(anyhow::Error::from)?
                    .map_err(DrasiError::invalid_config_cause)?;
            }
        }
        let lifecycle = deadline
            .wait(
                "waiting for lifecycle access",
                false,
                self.instance_graph.lifecycle.clone().lock_owned(),
            )
            .await
            .map_err(anyhow::Error::from)?;
        // Reject start after permanent shutdown
        if self.is_shutdown.load(std::sync::atomic::Ordering::Acquire) {
            return Err(DrasiError::invalid_state(
                "Server has been shut down and cannot be restarted",
            ));
        }
        if lifecycle.stop_incomplete {
            return Err(DrasiError::invalid_state(
                "Previous stop requires cleanup; retry stop or shutdown before starting",
            ));
        }

        // Check preconditions under a brief read lock, then release before heavy work.
        {
            let running = self.running.read().await;
            if *running {
                warn!("Server is already running");
                return Err(DrasiError::invalid_state("Server is already running"));
            }
        }

        if !self.state_guard.is_initialized() {
            return Err(DrasiError::invalid_state(
                "Server must be initialized before starting",
            ));
        }

        deadline
            .wait(
                "joining prior startup",
                false,
                self.instance_graph.join_startup(),
            )
            .await
            .map_err(anyhow::Error::from)??;
        *self.running.write().await = true;
        let (reply, result) = tokio::sync::oneshot::channel();
        let core = self.clone();
        let work_deadline = deadline.clone();
        let work_cancellation = cancellation.clone();
        self.instance_graph
            .spawn_startup(tracing::Instrument::in_current_span(async move {
                let owner = core.config.id.clone();
                let work = async move {
                    cancellation
                        .run(core.start_accepted(lifecycle, work_deadline, work_cancellation))
                        .await
                        .unwrap_or_else(|cause| {
                            Err(DrasiError::Internal(
                                crate::error::PartialStartError { cause }.into(),
                            ))
                        })
                };
                let result = futures::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(work))
                    .await
                    .unwrap_or_else(|payload| {
                        Err(DrasiError::Internal(
                            crate::error::PartialStartError {
                                cause: crate::graph::GraphError::Driver {
                                    graph: Arc::from(owner),
                                    run_epoch: 0,
                                    source: crate::graph::ComponentPanic::new(anyhow::anyhow!(
                                        "startup: {}",
                                        crate::graph::bounded_panic_message(payload),
                                    ))
                                    .into(),
                                }
                                .into(),
                            }
                            .into(),
                        ))
                    });
                if let Err(Err(error)) = reply.send(result) {
                    warn!(
                        "Owned instance startup failed after its caller stopped waiting: {error:#}"
                    );
                }
            }))?;
        deadline
            .wait("observing instance startup", true, result)
            .await
            .map_err(|cause| {
                DrasiError::Internal(
                    crate::error::PartialStartError {
                        cause: cause.into(),
                    }
                    .into(),
                )
            })?
            .map_err(anyhow::Error::from)?
    }

    async fn start_accepted(
        &self,
        mut lifecycle: tokio::sync::OwnedMutexGuard<crate::graph::instance::InstanceLifecycle>,
        deadline: crate::graph::OperationDeadline,
        cancellation: crate::graph::instance::StartupCancellation,
    ) -> crate::error::Result<()> {
        info!("Starting drasi-lib");

        // Start all configured components (no lock held during this await)
        deadline
            .wait(
                "starting components",
                true,
                self.start_parallel_components(),
            )
            .await
            .map_err(anyhow::Error::from)
            .and_then(|result| result)
            .map_err(|cause| {
                DrasiError::Internal(crate::error::PartialStartError { cause }.into())
            })?;

        lifecycle.stop_incomplete = false;
        drop(lifecycle);
        if let Some(management) = self.management.get() {
            let report = deadline
                .wait(
                    "reconciling managed components",
                    true,
                    management.reconcile_for_startup(cancellation),
                )
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result)
                .map_err(|cause| {
                    DrasiError::Internal(crate::error::PartialStartError { cause }.into())
                })?;
            // The configuration is known and reconciled: orphaned data is
            // pruned in the background, never delaying the start (7.2).
            management.start_pruning();
            if !report.converged() {
                let publication = self.graph_control()?.registry_snapshot();
                let failures = Self::startup_failures(&publication, report.error.as_deref());
                if !failures.is_empty() {
                    return Err(DrasiError::Internal(
                        crate::error::PartialStartError {
                            cause: crate::error::OperationFailures::new(
                                "managed components did not all become ready",
                                failures,
                            )
                            .into(),
                        }
                        .into(),
                    ));
                }
            }
        }
        info!("drasi-lib started successfully");

        Ok(())
    }

    /// Typed causes of an unconverged managed startup, in a stable order:
    /// failed auto-start components, failed resources, then the reconcile error
    /// when no component or resource failure explains it.
    fn startup_failures(
        publication: &crate::graph::GraphRegistrySnapshot,
        reconcile_error: Option<&str>,
    ) -> Vec<anyhow::Error> {
        let mut failures: Vec<anyhow::Error> = Vec::new();
        for (id, node) in &publication.observed.components {
            let Some(failure) = &node.failure else {
                continue;
            };
            if !publication
                .desired
                .lifecycle_policies
                .get(id)
                .is_some_and(|policy| policy.auto_start)
            {
                continue;
            }
            let name = publication
                .desired
                .nodes
                .iter()
                .find(|node| node.descriptor.id() == id)
                .map(|node| format!("'{}' ({id})", node.name))
                .unwrap_or_else(|| id.to_string());
            failures.push(
                anyhow::Error::new(crate::graph::GraphError::Reported {
                    cause: failure.cause.clone(),
                })
                .context(format!(
                    "starting managed component {name} failed during {:?}",
                    failure.phase
                )),
            );
        }
        for (id, resource) in &publication.observed.resources {
            if let Some(failure) = &resource.failure {
                failures.push(
                    anyhow::Error::new(crate::graph::GraphError::Reported {
                        cause: failure.cause.clone(),
                    })
                    .context(format!("starting managed resource {id}")),
                );
            }
        }
        if failures.is_empty() {
            if let Some(error) = reconcile_error {
                failures.push(anyhow::anyhow!("reconciling managed components: {error}"));
            }
        }
        failures
    }

    /// Stops the instance and every running component.
    ///
    /// Stopping interrupts an unfinished [`start`](Self::start) and joins it
    /// first. On the next `start()`, only components with `auto_start = true`
    /// are started again. The operation is bounded by the shutdown timeout
    /// ([`DrasiLibBuilder::with_shutdown_timeout_ms`](crate::DrasiLibBuilder::with_shutdown_timeout_ms)).
    ///
    /// # Errors
    ///
    /// * [`DrasiError::InvalidState`] if the instance is already stopped.
    /// * An error when a component fails to stop. Every other component is
    ///   still stopped and the instance reports itself stopped, but `stop()`
    ///   may be called again to retry the components that did not stop.
    /// * An error when the deadline expires. Unfinished work and the running
    ///   flag remain owned; retry `stop()` or `shutdown()` before restarting.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
    /// # let core = DrasiLib::builder().build().await?;
    /// # core.start().await?;
    /// // Stop server and all running components
    /// core.stop().await?;
    ///
    /// assert!(!core.is_running().await);
    ///
    /// // Only auto_start=true components will be restarted
    /// core.start().await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn stop(&self) -> crate::error::Result<()> {
        let deadline = self.lifecycle_deadline(
            "stop",
            self.config.shutdown_timeout_ms,
            crate::graph::DEFAULT_SHUTDOWN_TIMEOUT,
        )?;
        self.instance_graph.interrupt_startup();
        let mut lifecycle = deadline
            .wait(
                "waiting for lifecycle access",
                false,
                self.instance_graph.lifecycle.lock(),
            )
            .await
            .map_err(anyhow::Error::from)?;
        deadline
            .wait(
                "joining interrupted startup",
                true,
                self.instance_graph.join_startup(),
            )
            .await
            .map_err(anyhow::Error::from)??;
        self.stop_unlocked(&mut lifecycle, &deadline).await
    }

    async fn stop_unlocked(
        &self,
        lifecycle: &mut crate::graph::instance::InstanceLifecycle,
        deadline: &crate::graph::OperationDeadline,
    ) -> crate::error::Result<()> {
        // Check precondition under a brief read lock, then release before heavy work.
        {
            let running = self.running.read().await;
            if !*running && !lifecycle.stop_incomplete {
                warn!("Server is already stopped");
                return Err(DrasiError::invalid_state("Server is already stopped"));
            }
        }

        info!("Stopping drasi-lib");

        // Stop all components (no lock held during this await).
        // A cancelled or timed-out wait must still require cleanup on retry.
        lifecycle.stop_incomplete = true;
        let result = deadline
            .wait("stopping components", true, self.graph_runtime.stop_all())
            .await
            .map_err(anyhow::Error::from)?;

        // Brief write lock to clear the flag
        *self.running.write().await = false;
        lifecycle.stop_incomplete = result.is_err();

        match result {
            Ok(()) => {
                info!("drasi-lib stopped successfully");
                Ok(())
            }
            Err(e) => {
                warn!(
                    "drasi-lib stopped with errors; stop() again to retry: {chain_e}",
                    chain_e = drasi_contracts::ErrorChain(&e)
                );
                Err(DrasiError::Internal(e))
            }
        }
    }

    /// Shuts the instance down permanently and releases its resources.
    ///
    /// Unlike [`stop()`](Self::stop), which allows the instance to be restarted,
    /// `shutdown()` performs a full teardown: it stops all components, awaits
    /// graph-owned tasks, and releases the state store handles held by
    /// queries. After `shutdown()`, the instance cannot
    /// be restarted — create a new `DrasiLib` instance instead.
    ///
    /// Releasing the index handles is non-destructive: on-disk data is left intact,
    /// but persistent backends that hold an exclusive OS resource (notably RocksDB,
    /// which takes a process-exclusive lock on its data directory) free it here rather
    /// than only when the whole `DrasiLib` value is dropped. This lets a new `DrasiLib`
    /// reopen the same path — and recover the prior state — within the same process.
    ///
    /// Shutdown also closes the configuration store. This method is
    /// idempotent: calling it again retries any incomplete cleanup. Use
    /// [`shutdown_with_outcome()`](Self::shutdown_with_outcome) to distinguish
    /// unfinished cleanup from errors remaining after cleanup completed.
    ///
    /// # Errors
    ///
    /// Returns an error with an [`OperationFailures`](crate::error::OperationFailures)
    /// cause when graph, adapter or configuration-store cleanup failed or could
    /// not be confirmed before the shutdown timeout. A failure that a retry
    /// cannot change (every cause a returned, non-retryable cleanup failure)
    /// still closes configuration storage and is reported again on every
    /// later call.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
    /// let core = DrasiLib::builder().build().await?;
    /// core.start().await?;
    /// // ... use the server ...
    /// core.shutdown().await?; // full teardown, no restart possible
    /// # Ok(())
    /// # }
    /// ```
    pub async fn shutdown(&self) -> crate::error::Result<()> {
        self.shutdown_with_outcome().await.result
    }

    /// Shuts the instance down permanently and reports cleanup completion
    /// independently of errors.
    ///
    /// This performs the same teardown as [`shutdown()`](Self::shutdown), with
    /// the same overall deadline and typed failure causes. Completion requires
    /// actual graph/resource disposal, pending-adapter cleanup, worker joins,
    /// configuration-store close acknowledgement and the management-driver join.
    /// Unknown or interrupted cleanup is [`ShutdownCompletion::Incomplete`].
    ///
    /// [`ShutdownCompletion::Complete`] does not imply success: a driver can
    /// fail after its owned cleanup completed. Completed phases are not torn down
    /// again on retry. Error retention follows the existing shutdown behavior;
    /// callers needing a history across attempts should retain earlier errors.
    pub async fn shutdown_with_outcome(&self) -> ShutdownOutcome {
        let mut completion = ShutdownCompletion::Incomplete;
        let result = self.shutdown_inner(&mut completion).await;
        ShutdownOutcome { completion, result }
    }

    async fn shutdown_inner(
        &self,
        completion: &mut ShutdownCompletion,
    ) -> crate::error::Result<()> {
        let deadline = self.lifecycle_deadline(
            "shutdown",
            self.config.shutdown_timeout_ms,
            crate::graph::DEFAULT_SHUTDOWN_TIMEOUT,
        )?;
        self.is_shutdown
            .store(true, std::sync::atomic::Ordering::Release);
        self.instance_graph.request_shutdown();
        let _lifecycle = deadline
            .wait(
                "waiting for lifecycle access",
                true,
                self.instance_graph.lifecycle.lock(),
            )
            .await
            .map_err(anyhow::Error::from)?;

        let mut failures = Vec::new();
        let graph_shutdown = deadline
            .wait(
                "joining graph cleanup",
                true,
                self.instance_graph.shutdown(),
            )
            .await
            .map_err(anyhow::Error::from)?;
        if let Err(error) = graph_shutdown {
            failures.push(error.context("shutting down computation graph"));
        }
        let runtime_shutdown = match deadline
            .wait(
                "cleaning up instance adapters",
                true,
                self.graph_runtime.shutdown(),
            )
            .await
        {
            Ok(result) => result,
            Err(error) => {
                failures.push(error.into());
                return Err(DrasiError::Internal(
                    crate::error::OperationFailures::new("instance shutdown incomplete", failures)
                        .into(),
                ));
            }
        };
        *self.running.write().await = false;
        if let Err(error) = runtime_shutdown {
            failures.push(error.context("shutting down instance adapters"));
        }
        let processing_complete = match deadline
            .wait("confirming instance cleanup", true, async {
                let graph = self.instance_graph.shutdown_completion().await?;
                let adapters = self.graph_runtime.shutdown_completion().await;
                Ok::<_, anyhow::Error>(
                    graph == ShutdownCompletion::Complete
                        && adapters == ShutdownCompletion::Complete,
                )
            })
            .await
        {
            Ok(Ok(complete)) => complete,
            Ok(Err(error)) => {
                failures.push(error.context("confirming instance cleanup"));
                false
            }
            Err(error) => {
                failures.push(anyhow::Error::from(error));
                false
            }
        };
        drop(_lifecycle);
        // Store ownership must outlive every unfinished processing owner. A
        // terminal failure leaves none: retrying cannot change it, so release
        // configuration ownership too and keep reporting the failure; dropping
        // the last handle then releases the runtime and its state stores.
        let terminal = !failures.is_empty()
            && failures
                .iter()
                .all(crate::graph::instance::shutdown_failure_is_terminal);
        if processing_complete || terminal {
            if let Some(management) = self.management.get() {
                match deadline
                    .wait(
                        "closing configuration storage",
                        true,
                        // A terminal failure can never confirm cleanup; release anyway.
                        management.close_with_outcome(processing_complete),
                    )
                    .await
                {
                    Ok((closed, result)) => {
                        if processing_complete {
                            *completion = closed;
                        }
                        if let Err(error) = result {
                            failures.push(error.context("closing configuration store"));
                        }
                    }
                    Err(error) => {
                        failures.push(
                            anyhow::Error::from(error).context("closing configuration store"),
                        );
                    }
                }
            } else if processing_complete {
                *completion = ShutdownCompletion::Complete;
            }
        } else if failures.is_empty() {
            failures.push(
                DrasiError::invalid_state("Instance shutdown cleanup remains unconfirmed").into(),
            );
        }
        if !failures.is_empty() {
            return Err(DrasiError::Internal(
                crate::error::OperationFailures::new("instance shutdown failed", failures).into(),
            ));
        }

        info!("drasi-lib shut down permanently");
        Ok(())
    }

    fn lifecycle_deadline(
        &self,
        operation: &'static str,
        milliseconds: Option<u64>,
        default: std::time::Duration,
    ) -> crate::error::Result<crate::graph::OperationDeadline> {
        Ok(crate::graph::OperationDeadline::new(
            self.config.id.as_str(),
            operation,
            milliseconds.map_or(default, std::time::Duration::from_millis),
        )
        .map_err(anyhow::Error::from)?)
    }

    // ============================================================================
    // Handle Access (for advanced usage)
    // ============================================================================

    /// Returns the component log registry that captures this instance's logs.
    ///
    /// The registry keeps a bounded history of each component's log messages
    /// and streams new ones to subscribers. Hosts use it to serve log streams
    /// and to route plugin logs into the same registry as in-process
    /// components.
    pub fn log_registry(&self) -> Arc<ComponentLogRegistry> {
        Arc::clone(&self.log_registry)
    }

    /// Returns a read-only view of the component graph and its event history.
    ///
    /// The view holds a weak reference to the runtime. Lifecycle and membership
    /// changes go through this instance's methods or
    /// [`graph_control`](Self::graph_control), never through the view.
    pub fn component_graph(&self) -> ComponentGraphView {
        ComponentGraphView::from_runtime(&self.graph_runtime, &self.running)
    }

    // ============================================================================
    // Configuration Snapshot
    // ============================================================================

    /// Returns the instance configuration with the current continuous models.
    ///
    /// The result holds the instance settings and every continuous model's
    /// configuration: a Continuous Query declared in DrasiLib's query form in
    /// that form, and every other continuous model as the entry a definition
    /// writes for it ([`export_definition`](Self::export_definition)). A
    /// continuous model the program supplied as an object has no entry and
    /// is not listed. Sources and reactions are not part of it: use
    /// [`list_sources`](Self::list_sources),
    /// [`list_reactions`](Self::list_reactions) or
    /// [`snapshot_configuration`](Self::snapshot_configuration) for them.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or the graph state
    /// or stored configuration cannot be read, and
    /// [`DrasiError::InvalidConfig`](crate::DrasiError::InvalidConfig) when a
    /// continuous model's stored configuration cannot be written as a
    /// definition entry, such as one whose kind is not registered.
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let config = core.current_config().await?;
    /// println!("Server has {} continuous models", config.continuous_models.len());
    /// # Ok(())
    /// # }
    /// ```
    pub async fn current_config(&self) -> crate::error::Result<DrasiLibConfig> {
        let mut config = self.inspection.current_config().await?;
        for model in self.list_continuous_models().await? {
            if config
                .continuous_models
                .iter()
                .any(|known| known.name() == &model.name)
            {
                continue;
            }
            // A definition has no entry for an object the program supplied
            // or a component outside the author's configuration; any other
            // failure to read an entry is returned.
            if let crate::definition::ComponentExport::Entry(entry) =
                self.export_component(&model.id)?
            {
                config.continuous_models.push(
                    crate::config::ContinuousModelEntry {
                        name: model.name,
                        entry,
                    }
                    .into(),
                );
            }
        }
        Ok(config)
    }

    /// Captures a point-in-time configuration snapshot of all components.
    ///
    /// The snapshot is captured from a single graph registry publication,
    /// so topology, status and properties are consistent with each other.
    ///
    /// # Use Cases
    ///
    /// - **Persistence:** Serialize the snapshot and store it for later recovery
    /// - **Debugging:** Inspect the full configuration state of a running instance
    /// - **Migration:** Export configuration from one instance to recreate on another
    ///
    /// # Important
    ///
    /// Captured source and reaction properties do not make them reconstructible:
    /// rebuilding them needs the matching component factories. Configurations
    /// may contain secrets; store snapshots as privileged data.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::InvalidState`] if the instance is not initialized,
    /// or an error if the graph state cannot be read.
    ///
    /// # Example
    ///
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let snapshot = core.snapshot_configuration().await?;
    /// println!("Instance {} has {} sources, {} continuous models, {} reactions",
    ///     snapshot.instance_id,
    ///     snapshot.sources.len(),
    ///     snapshot.continuous_models.len(),
    ///     snapshot.reactions.len(),
    /// );
    ///
    /// // Serialize for storage
    /// let json = serde_json::to_string_pretty(&snapshot)?;
    /// std::fs::write("config-snapshot.json", &json)?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn snapshot_configuration(
        &self,
    ) -> crate::error::Result<crate::config::snapshot::ConfigurationSnapshot> {
        self.state_guard.require_initialized()?;
        Ok(self.graph_runtime.configuration_snapshot().await?)
    }

    // ============================================================================
    // Builder and Config File Loading
    // ============================================================================

    /// Returns a builder for a new `DrasiLib` instance.
    ///
    /// The builder seeds the instance from a graph definition, adds builder
    /// queries and graph components (sources, continuous models and reactions,
    /// through `with_components()`) and sets instance options.
    ///
    /// # Example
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
    /// // `factories` registers the query plugin's `drasi.continuous-model/query` kind and
    /// // `resources` resolves the query's store, for example both through the
    /// // Host SDK.
    /// let core = DrasiLib::builder()
    ///     .with_id("my-server")
    ///     .with_component_factories(factories)
    ///     .with_management_resources(resources)
    ///     .with_application_component("events", |context: ApplicationContext| {
    ///         let capacity = NonZeroUsize::new(64).expect("nonzero");
    ///         let (source, _input) = ApplicationSource::channel_for(&context, capacity)?;
    ///         Ok(ConstructedComponent::source(Box::new(source)))
    ///     })
    ///     .with_definition_yaml(
    ///         r#"
    /// version: 1
    /// sources:
    ///   events: {kind: drasi.source/application}
    /// continuousModels:
    ///   my-query:
    ///     kind: drasi.continuous-model/query
    ///     inputs: [events]
    ///     config: {query: "MATCH (n) RETURN n"}
    /// "#,
    ///     )
    ///     .build()
    ///     .await?;
    ///
    /// core.start().await?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn builder() -> crate::builder::DrasiLibBuilder {
        crate::builder::DrasiLibBuilder::new()
    }

    // ============================================================================
    // Server Status
    // ============================================================================

    /// Returns whether the instance is running.
    ///
    /// It is `true` from the time `start()` is accepted until `stop()` or
    /// `shutdown()` completes, also when some components failed to start. It
    /// does not mean every component is ready.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
    /// let core = DrasiLib::builder().build().await?;
    ///
    /// assert!(!core.is_running().await); // Not started yet
    ///
    /// core.start().await?;
    /// assert!(core.is_running().await); // Now running
    ///
    /// core.stop().await?;
    /// assert!(!core.is_running().await); // Stopped again
    /// # Ok(())
    /// # }
    /// ```
    pub async fn is_running(&self) -> bool {
        *self.running.read().await
    }

    /// Returns the immutable runtime configuration the instance was built with.
    ///
    /// It holds the instance settings the builder was given: the instance ID,
    /// the state stores and the deadlines. For the graph's configuration,
    /// use [`snapshot_configuration()`](Self::snapshot_configuration).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
    /// let core = DrasiLib::builder()
    ///     .with_id("my-server")
    ///     .build()
    ///     .await?;
    ///
    /// let config = core.config();
    /// println!("Server ID: {}", config.id);
    /// println!("Startup deadline: {:?} ms", config.startup_timeout_ms);
    /// # Ok(())
    /// # }
    /// ```
    pub fn config(&self) -> &RuntimeConfig {
        &self.config
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests;
