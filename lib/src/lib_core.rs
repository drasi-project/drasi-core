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

use crate::config::RuntimeConfig;
use crate::error::DrasiError;
use crate::observability::ComponentLogRegistry;
use state_guard::StateGuard;

pub(crate) mod api;
#[cfg(test)]
mod inspection {
    mod tests;
}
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
/// components supply sources and reactions, and the query plugin's component type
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
/// instance for good. Each component also has its own state
/// ([`ComponentInfo::state`](crate::status::ComponentInfo::state)) and can be started and
/// stopped on its own.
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
/// use drasi_lib::{contract::{Change, Node}, DrasiLib, Entry, Query};
/// use drasi_continuous_model_query::continuous_query::ContinuousQuery;
///
/// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
/// let core = DrasiLib::builder()
///     .with_id("my-server")
///     .with_component::<ContinuousQuery>()
///     .with_source("orders", Entry::program_input())
///     .with_continuous_model(
///         "big-orders",
///         Query::cypher("MATCH (o:Order) WHERE o.total > 100 RETURN o.total AS total")
///             .input("orders"),
///     )
///     .build()
///     .await?;
/// core.start().await?;
/// core.settled(core.configuration()?.revision).await?;
///
/// let order = Node::new("Order", "7").set("total", 150);
/// core.input("orders")?.send(Change::insert(order)).await?;
/// # core.shutdown().await.result?;
/// # Ok(())
/// # }
/// ```
///
/// ## Dynamic Runtime Configuration
///
/// ```no_run
/// use drasi_lib::{contract::Component, DrasiLib, Entry, Query};
///
/// # async fn example<Orders: Component>(
/// #     plugins: &dyn drasi_lib::PluginSet,
/// #     orders: Orders,
/// # ) -> Result<(), Box<dyn std::error::Error>> {
/// // `plugins` has the query plugin's `drasi.continuous-model/query` kind.
/// let core = DrasiLib::builder()
///     .with_id("dynamic-server")
///     .with_plugins(plugins)
///     .build()
///     .await?;
///
/// core.start().await?;
///
/// // Add components at runtime. `orders` is a source that the program has built:
/// // DrasiLib initializes and starts it, and disposes it at the end.
/// core.add_source("new-source", Entry::object(orders)).await?;
///
/// core.add_continuous_model(
///     "new-query",
///     Query::cypher("MATCH (n) RETURN n")
///         .input("new-source")
///         .auto_start(true),
/// )
/// .await?;
///
/// // Start/stop individual components
/// core.stop_component("new-query").await?;
/// core.start_component("new-query").await?;
///
/// // Remove components
/// core.remove_component("new-query").await?;
/// core.remove_component("new-source").await?;
/// # core.shutdown().await.result?;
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
    pub(crate) running: Arc<RwLock<bool>>,
    pub(crate) is_shutdown: Arc<std::sync::atomic::AtomicBool>,
    pub(crate) state_guard: StateGuard,
    // Inspection API for querying server state
    // Component log registry for live log streaming
    pub(crate) log_registry: Arc<ComponentLogRegistry>,
    pub(crate) instance_graph: Arc<crate::graph::instance::InstanceGraph>,
    pub(crate) graph_runtime: Arc<crate::graph::runtime::Runtime>,
    pub(crate) management: Arc<std::sync::OnceLock<crate::management::Management>>,
    /// What seeding did and what the program gave for its own components; set
    /// when the instance initializes.
    configuration: Arc<std::sync::OnceLock<ConfigurationContext>>,
}

/// What an instance keeps from its builder for configuration management.
#[derive(Clone)]
struct ConfigurationContext {
    outcome: crate::management::SeedOutcome,
    program: crate::application::Program,
}

impl Clone for DrasiLib {
    fn clone(&self) -> Self {
        Self {
            config: Arc::clone(&self.config),
            running: Arc::clone(&self.running),
            is_shutdown: Arc::clone(&self.is_shutdown),
            state_guard: self.state_guard.clone(),
            log_registry: Arc::clone(&self.log_registry),
            instance_graph: self.instance_graph.clone(),
            graph_runtime: self.graph_runtime.clone(),
            management: self.management.clone(),
            configuration: self.configuration.clone(),
        }
    }
}

/// The causes for which a start of the instance is not complete, as one error.
fn not_ready(failures: Vec<anyhow::Error>) -> anyhow::Error {
    crate::error::OperationFailures::new("components did not all become ready", failures).into()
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

    // ============================================================================
    // Construction and Initialization
    // ============================================================================

    pub(crate) fn new_with_observability(
        config: Arc<RuntimeConfig>,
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
            log_registry.clone(),
            observability,
        );
        let state_guard = StateGuard::new();

        Self {
            config,
            running: Arc::new(RwLock::new(false)),
            is_shutdown: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            state_guard,
            log_registry,
            instance_graph,
            graph_runtime,
            management: Arc::new(std::sync::OnceLock::new()),
            configuration: Arc::new(std::sync::OnceLock::new()),
        }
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
            program: options.program.clone(),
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
    /// Components with `auto_start = false` stay stopped, also after a restart. One that could
    /// not be created is tried again, as every other one, and rests then.
    /// Every eligible component is attempted. A component whose producer must
    /// be running (for example a reaction whose query is stopped) waits for it
    /// and starts when it starts. After the graph components start, managed
    /// configuration is reconciled. The whole operation is bounded by the
    /// startup timeout
    /// (`startupTimeoutMs` of the `instance` section of the definition).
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
    ///   component or a managed resource is failed when the start ends, or the
    ///   deadline expired. It names each failed component, also one with
    ///   `auto_start = false`, and none that only waits. A start ends no failure: a
    ///   component that failed earlier stays failed until
    ///   [`start_component`](Self::start_component) or
    ///   [`retry_component`](Self::retry_component). A failure that can pass is
    ///   tried again first, within the retry limit, and a failed creation also
    ///   when that limit is used up.
    ///   For managed components its cause is an
    ///   [`OperationFailures`](crate::error::OperationFailures) that keeps each
    ///   failed component's and resource's typed cause. Independent components
    ///   may already be running: `status().running` stays true and `stop()` and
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
    /// assert!(core.status().await?.running);
    /// # Ok(())
    /// # }
    /// ```
    pub async fn start(&self) -> crate::error::Result<()> {
        match self.start_instance().await {
            Err(error) => {
                let failed = self.failed_components(&error).await;
                if failed.is_empty() {
                    Err(error)
                } else {
                    Err(DrasiError::PartialStart {
                        failed,
                        cause: error.into(),
                    })
                }
            }
            Ok(()) => Ok(()),
        }
    }

    /// The names of the components with a failure on record, or that are
    /// Stopped after a start that failed in the start report that `error`
    /// carries. The state alone does not say it: a component that fails is in
    /// Stopping before it is Failed.
    async fn failed_components(&self, error: &DrasiError) -> Vec<String> {
        // A start that was refused has started nothing.
        if !matches!(error, DrasiError::Internal(cause) if cause.is::<crate::error::PartialStartError>())
        {
            return Vec::new();
        }
        let mut reported = std::collections::BTreeSet::new();
        let mut next: Option<&(dyn std::error::Error + 'static)> = Some(error);
        while let Some(current) = next {
            if let Some(crate::graph::LifecycleReportError::Start(report)) =
                current.downcast_ref::<crate::graph::LifecycleReportError>()
            {
                reported.extend(
                    report
                        .components
                        .iter()
                        .filter(|(_, outcome)| {
                            matches!(outcome, crate::graph::StartOutcome::StartFailed(_))
                        })
                        .map(|(id, _)| id.clone()),
                );
            }
            next = current.source();
        }
        let Ok(control) = self.graph_runtime.control() else {
            return Vec::new();
        };
        let mut erasing = std::collections::BTreeSet::new();
        if let Some(management) = self.management.get() {
            if let Ok(status) = management.status().await {
                erasing = status.erasing;
            }
        }
        let snapshot = control.registry_snapshot();
        snapshot
            .desired
            .nodes
            .iter()
            // What the graph has only to erase is no component of the configuration.
            .filter(|node| !erasing.contains(node.descriptor.id()))
            .filter(|node| {
                let id = node.descriptor.id();
                let component = snapshot.observed.components.get(id);
                let failed = component.is_some_and(|component| {
                    component.failure.is_some()
                        || reported.contains(id)
                            && component.state() == crate::graph::LifecycleState::Stopped
                });
                failed && crate::graph::runtime::Runtime::public_role(node).is_some()
            })
            .map(|node| node.name.to_string())
            .collect()
    }

    async fn start_instance(&self) -> crate::error::Result<()> {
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
        // A stop that told of a failure is over when every component is at rest.
        if lifecycle.stop_incomplete && self.graph_runtime.stop_is_due() {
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

        let partial = |cause: anyhow::Error| {
            DrasiError::Internal(crate::error::PartialStartError { cause }.into())
        };
        // Start all configured components (no lock held during this await).
        // A component that fails ends nothing: the start goes on with the rest.
        let started = deadline
            .wait(
                "starting components",
                true,
                self.start_parallel_components(),
            )
            .await
            .map_err(|error| partial(error.into()))?;

        lifecycle.stop_incomplete = false;
        drop(lifecycle);
        let Some(management) = self.management.get() else {
            return started.map_err(partial);
        };
        let control = self.graph_control()?;
        // The graph tries again what failed and can pass, and the start answers with the end.
        let mut again: std::collections::BTreeSet<_> = {
            let publication = control.registry_snapshot();
            let components = publication.observed.components.iter();
            let failed = components.filter(|(_, component)| component.failure.is_some());
            failed.map(|(id, _)| id.clone()).collect()
        };
        let mut not_started: Vec<_> = started.err().into_iter().collect();
        let reconciled = deadline
            .wait(
                "reconciling managed components",
                true,
                management.reconcile_for_startup(cancellation),
            )
            .await
            .map_err(|error| partial(error.into()))?;
        let report = match reconciled {
            Ok(report) => Some(report),
            Err(error) => {
                // The starts after the reconciliation failed. Every other error ends the start:
                // a later stop, or a graph that is gone.
                let is_of_a_start = error.is::<crate::graph::LifecycleReportError>();
                not_started.push(error);
                if !is_of_a_start {
                    return Err(partial(not_ready(not_started)));
                }
                None
            }
        };
        // The configuration is known and reconciled: orphaned data is
        // pruned in the background, never delaying the start (7.2).
        management.start_pruning();
        let of_the_starts = not_started
            .iter()
            .filter_map(crate::graph::runtime::not_started);
        again.extend(of_the_starts.flatten());
        deadline
            .wait(
                "starting components again",
                true,
                self.graph_runtime.have_an_end(&again),
            )
            .await
            .map_err(|error| partial(error.into()))?
            .map_err(partial)?;

        let publication = control.registry_snapshot();
        // A component that runs or waits now is no failure of the start, and one with a failure
        // on record is told with that one. A stop can have taken a start back meanwhile.
        not_started.retain(|error| {
            let Some(components) = crate::graph::runtime::not_started(error) else {
                return true;
            };
            let mut components = components
                .iter()
                .filter_map(|id| publication.observed.components.get(id));
            components.any(|component| {
                component.failure.is_none()
                    && component.state() == crate::graph::LifecycleState::Stopped
            })
        });
        let mut failures = Self::startup_failures(&publication, report.as_ref());
        failures.append(&mut not_started);
        if !failures.is_empty() {
            return Err(partial(not_ready(failures)));
        }
        info!("drasi-lib started successfully");

        Ok(())
    }

    /// Typed causes of a startup that left something failed, in a stable
    /// order: the failed components, and after a reconciliation that did not
    /// converge the failed resources, then the reconcile error when no
    /// component or resource failure explains it.
    fn startup_failures(
        publication: &crate::graph::GraphRegistrySnapshot,
        report: Option<&crate::management::ManagementStatus>,
    ) -> Vec<anyhow::Error> {
        let mut failures: Vec<anyhow::Error> = Vec::new();
        for (id, node) in &publication.observed.components {
            // What the graph has only to erase is no component of the configuration.
            if report.is_some_and(|report| report.erasing.contains(id)) {
                continue;
            }
            // Why it did not get its new object says more than why the old one failed.
            let not_built = publication.new_objects.get(id);
            let not_built = not_built.and_then(|object| object.not_built.as_ref());
            let Some(failure) = node
                .failure
                .as_ref()
                .map(|failure| not_built.unwrap_or(failure))
            else {
                continue;
            };
            let name = publication
                .desired
                .nodes
                .iter()
                .find(|node| node.descriptor.id() == id)
                .map(|node| format!("'{}' ({id})", node.name))
                .unwrap_or_else(|| id.to_string());
            let is_final = publication.desired.has_a_supplied_object(id)
                && (node.is_damaged() || node.is_failed_creation());
            let way_out = match is_final {
                true => format!(
                    ", and the program supplied its object; {}",
                    crate::application::supplied::ADD_AGAIN
                ),
                false => String::new(),
            };
            failures.push(
                anyhow::Error::new(crate::graph::GraphError::Reported {
                    cause: failure.cause.clone(),
                })
                .context(format!(
                    "starting managed component {name} failed during {:?}{way_out}",
                    failure.phase
                )),
            );
        }
        let Some(report) = report.filter(|report| !report.converged()) else {
            return failures;
        };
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
            if let Some(error) = &report.error {
                failures.push(anyhow::anyhow!("reconciling managed components: {error}"));
            }
        }
        failures
    }

    /// Stops the instance and every running component.
    ///
    /// A component that has failed stays failed, with its cause.
    ///
    /// Stopping interrupts an unfinished [`start`](Self::start) and joins it
    /// first. A change that was accepted before is carried out all the same. On
    /// the next `start()`, only components with `auto_start = true`
    /// are started again. The operation is bounded by the shutdown timeout
    /// (`shutdownTimeoutMs` of the `instance` section of the definition).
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
    /// assert!(!core.status().await?.running);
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
    /// idempotent: calling it again retries any incomplete cleanup.
    ///
    /// The outcome says whether every cleanup completed
    /// ([`ShutdownOutcome::completion`]: actual graph and resource disposal,
    /// adapter cleanup, worker joins, the configuration store's close and
    /// the management driver's join; unknown or interrupted cleanup is
    /// [`ShutdownCompletion::Incomplete`]) and what failed
    /// ([`ShutdownOutcome::result`]). A completed cleanup does not mean
    /// success: a driver can fail after its cleanup completed. Completed
    /// phases are not torn down again on a retry.
    ///
    /// # Errors
    ///
    /// The result holds an error with an [`OperationFailures`](crate::error::OperationFailures)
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
    /// core.shutdown().await.result?; // full teardown, no restart possible
    /// # Ok(())
    /// # }
    /// ```
    pub async fn shutdown(&self) -> ShutdownOutcome {
        let mut completion = ShutdownCompletion::Incomplete;
        let result = self.shutdown_inner(&mut completion).await;
        if let Some(context) = self.configuration.get() {
            context.program.close();
        }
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
        self.instance_graph.request_shutdown(&deadline);
        let _lifecycle = deadline
            .wait(
                "waiting for lifecycle access",
                true,
                self.instance_graph.lifecycle.lock(),
            )
            .await
            .map_err(anyhow::Error::from)?;

        let mut failures = Vec::new();
        // Each part of it counts in the one limit and says itself what the limit cut.
        if let Err(error) = self.instance_graph.shutdown_until(&deadline).await {
            failures.push(error.context("shutting down computation graph"));
        }
        let runtime_shutdown = match deadline
            .wait(
                "cleaning up instance adapters",
                true,
                self.graph_runtime.shutdown(&deadline),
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
    // Builder and Config File Loading
    // ============================================================================

    /// Returns a builder for a new `DrasiLib` instance.
    ///
    /// The builder seeds the instance from a graph definition (sources,
    /// continuous models and reactions) and sets instance options.
    ///
    /// # Example
    /// ```no_run
    /// use drasi_lib::{contract::{Change, Node}, DrasiLib, Entry, Query};
    /// use drasi_continuous_model_query::continuous_query::ContinuousQuery;
    ///
    /// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
    /// let core = DrasiLib::builder()
    ///     .with_id("my-server")
    ///     .with_component::<ContinuousQuery>()
    ///     .with_source("orders", Entry::program_input())
    ///     .with_continuous_model(
    ///         "big-orders",
    ///         Query::cypher("MATCH (o:Order) WHERE o.total > 100 RETURN o.total AS total")
    ///             .input("orders"),
    ///     )
    ///     .build()
    ///     .await?;
    /// core.start().await?;
    /// core.settled(core.configuration()?.revision).await?;
    ///
    /// let order = Node::new("Order", "7").set("total", 150);
    /// core.input("orders")?.send(Change::insert(order)).await?;
    /// # core.shutdown().await.result?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn builder() -> crate::builder::DrasiLibBuilder {
        crate::builder::DrasiLibBuilder::new()
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests;
