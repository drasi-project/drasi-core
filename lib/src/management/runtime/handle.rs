// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `Management`: the handle that submits requests to the driver.

use super::*;

/// A query input update made by the refresh itself never triggers another.
fn refreshes_query_inputs(operation: &AuthoringOperation) -> bool {
    !matches!(operation, AuthoringOperation::QueryUpdate { .. })
}

impl Management {
    pub(crate) fn persistent(&self) -> bool {
        self.guarantees.persistent
    }

    pub(crate) async fn open(
        instance_id: String,
        graph: Arc<InstanceGraph>,
        running: Arc<RwLock<bool>>,
        shutdown: Arc<AtomicBool>,
        runtime: Arc<crate::graph::runtime::Runtime>,
        mut options: ManagementOptions,
    ) -> Result<Self> {
        if let Some(factory) = runtime.query_factory() {
            options.factories.select_query_factory(factory)?;
        }
        let provider = options
            .store
            .unwrap_or_else(|| Arc::new(super::super::memory::MemoryConfigStore::default()));
        let configuration_claims = provider.capabilities();
        let guarantees = StoreFacts::of(&configuration_claims);
        let owns_configuration = guarantees.persistent
            || !matches!(
                options.outcome,
                crate::management::SeedOutcome::NoDefinition
            );
        let store = match options.session.take() {
            Some(session) => session,
            None => provider.open(&instance_id).await?,
        };
        let loaded = match options.committed.take() {
            Some(committed) => Ok(committed),
            None => store.load().await,
        };
        let current = match loaded {
            Ok(current) => current,
            Err(error) => return Err(close_failed_restore(store.as_ref(), error).await),
        };
        if let Err(error) = normalize_for_store(current.desired.clone(), guarantees) {
            let error = error.context("invalid persisted desired configuration");
            return Err(close_failed_restore(store.as_ref(), error).await);
        }
        let (desired, desired_rx) = watch::channel(current.clone());
        let (registered, factories) = watch::channel(options.factories.clone());
        let definitions = DefinitionContext {
            instance_id: instance_id.clone(),
            providers: options.temporary.providers.clone(),
            parameters: options.parameters.clone(),
            host_owners: options.host_owners.clone(),
        };
        let (status, status_rx) = watch::channel(ManagementStatus {
            revision: current.revision,
            persistent: guarantees.persistent,
            reconciling: true,
            error: None,
            applied: false,
            topology_converged: false,
            resource_errors: BTreeMap::new(),
        });
        let confirmed = Arc::new(AtomicBool::new(true));
        let reopened: BTreeSet<ComponentId> = current
            .pending_directives
            .iter()
            .filter(|directive| directive.action == crate::management::DirectiveAction::Erase)
            .map(|directive| directive.component_id.clone())
            .collect();
        let pruning_resolver = options.resources.clone();
        let pruning_stores = options.application_stores.clone();
        let mut driver = Driver {
            instance_id,
            graph: graph.clone(),
            running: running.clone(),
            shutdown,
            factories: options.factories,
            resolver: options.resources,
            runtime,
            store,
            guarantees,
            configuration_claims,
            declarations: Default::default(),
            applied: DesiredInstance::default().topology,
            pending_realization: None,
            pending_bindings: Vec::new(),
            pending_deprovision: reopened.clone(),
            erased: BTreeSet::new(),
            reopened_erasures: reopened,
            pending_cleanup_target: None,
            pending_activation_guard: None,
            current,
            desired,
            registered,
            status,
            confirmed: confirmed.clone(),
            transition: None,
            parameters: options.parameters,
            temporary: options.temporary,
            application_stores: options.application_stores,
            applications: options.applications,
            isolation: options.isolation,
            predictable_component_ids: options.predictable_component_ids,
            isolated_applied: None,
            host_owners: options.host_owners,
        };
        let pruner = Arc::new(super::super::pruning::Pruner::new(
            super::super::pruning::PruningContext {
                instance_id: driver.instance_id.clone(),
                graph: graph.clone(),
                desired: desired_rx.clone(),
                management: status_rx.clone(),
                running: running.clone(),
                resolver: pruning_resolver,
                application_stores: pruning_stores,
                providers: definitions.providers.clone(),
                owns_configuration,
            },
        ));
        // Check point 2 at each build (5.5).
        if let Err(error) = crate::management::creation::install(
            &driver.runtime,
            crate::management::creation::ManagedCreationCheck {
                factories: driver.factories.clone(),
                providers: driver.temporary.providers.clone(),
                host: driver.host_facts(),
                desired: desired_rx.clone(),
            },
        ) {
            return Err(close_failed_restore(driver.store.as_ref(), error).await);
        }
        let weak_runtime = Arc::downgrade(&driver.runtime);
        let (commands, receive) = mpsc::channel(32);
        let task = tokio::spawn(async move { driver.run(receive).await });
        let management = Self {
            commands,
            desired: desired_rx,
            factories,
            definitions,
            status: status_rx,
            task: tokio::sync::Mutex::new(ManagementTask::new(task)),
            graph,
            running,
            confirmed,
            guarantees,
            runtime: weak_runtime,
            pruner,
        };
        // Declarations and failures are visible on return, without requiring
        // successful component realization to open a persisted instance.
        if let Err(error) = management.reconcile().await {
            return Err(match management.close().await {
                Ok(()) => error,
                Err(cleanup) => error.context(crate::error::OperationFailures::new(
                    "configuration restore cleanup also failed",
                    vec![cleanup],
                )),
            });
        }
        Ok(management)
    }

    pub(super) async fn request<T>(
        &self,
        command: impl FnOnce(oneshot::Sender<Result<T>>) -> Command,
    ) -> Result<T> {
        let (send, receive) = oneshot::channel();
        self.commands
            .send(command(send))
            .await
            .map_err(|_| ManagementError::Closed)?;
        receive
            .await
            .context("management operation interrupted; resolve request ID before retrying")?
    }

    pub(crate) fn accept(
        &self,
        expected: u64,
        request: String,
        operation: AuthoringOperation,
    ) -> BoxFuture<'_, Result<AcceptanceReceipt>> {
        Box::pin(async move {
            anyhow::ensure!(
                !request.is_empty() && request.len() <= 1024,
                "request ID must contain 1..=1024 bytes"
            );
            let refresh = refreshes_query_inputs(&operation);
            let receipt = self
                .request(|reply| Command::Accept {
                    expected,
                    request,
                    operation,
                    activation: self.graph.startup_cancellation(),
                    reply,
                })
                .await?;
            if refresh {
                // The request is accepted; a query that cannot bind yet keeps waiting.
                if let Err(error) = self.refresh_query_inputs(receipt.revision).await {
                    log::warn!(
                        "waiting query inputs were not bound: {chain_error}",
                        chain_error = drasi_contracts::ErrorChain(&error)
                    );
                }
            }
            Ok(receipt)
        })
    }

    pub(crate) async fn accept_auto(
        &self,
        operation: AuthoringOperation,
    ) -> Result<AcceptanceReceipt> {
        self.accept_with(None, None, operation).await
    }

    /// Accept against the current revision and a fresh request ID unless the
    /// caller supplies them.
    // Boxed: the query input refresh submits its own updates through this
    // handle, so the future type is recursive.
    pub(crate) fn accept_with(
        &self,
        expected: Option<u64>,
        request: Option<String>,
        operation: AuthoringOperation,
    ) -> BoxFuture<'_, Result<AcceptanceReceipt>> {
        Box::pin(async move {
            self.accept_found(expected, request, operation)
                .await
                .map(|(receipt, _)| receipt)
        })
    }

    /// As [`Self::accept_with`], with what waits before and after the
    /// request (`lib/spec/graph_topology.qnt`, V1).
    pub(crate) fn accept_found(
        &self,
        expected: Option<u64>,
        request: Option<String>,
        operation: AuthoringOperation,
    ) -> BoxFuture<'_, Result<(AcceptanceReceipt, super::super::Findings)>> {
        Box::pin(async move {
            if let Some(request) = &request {
                anyhow::ensure!(
                    !request.is_empty() && request.len() <= 1024,
                    "request ID must contain 1..=1024 bytes"
                );
            }
            let refresh = refreshes_query_inputs(&operation);
            let (receipt, findings) = self
                .request(|reply| Command::AcceptAuto {
                    expected,
                    request,
                    operation,
                    activation: self.graph.startup_cancellation(),
                    reply,
                })
                .await?;
            if refresh {
                // The request is accepted; a query that cannot bind yet keeps waiting.
                if let Err(error) = self.refresh_query_inputs(receipt.revision).await {
                    log::warn!(
                        "waiting query inputs were not bound: {chain_error}",
                        chain_error = drasi_contracts::ErrorChain(&error)
                    );
                }
            }
            Ok((receipt, findings))
        })
    }

    /// Binds the inputs of queries declared through the query adapter that
    /// wait for a component this revision may have added or named. The
    /// refresh runs after the revision is applied, outside the driver, and
    /// only when some query waits.
    async fn refresh_query_inputs(&self, revision: u64) -> Result<()> {
        let Some(runtime) = self.runtime.upgrade() else {
            return Ok(());
        };
        if !runtime.has_pending_query_inputs()? {
            return Ok(());
        }
        let mut status = self.status.clone();
        loop {
            let current = status.borrow_and_update().clone();
            if current.revision >= revision && !current.reconciling {
                if current.error.is_some() || !current.applied {
                    return Ok(());
                }
                break;
            }
            tokio::select! {
                changed = status.changed() => { changed?; },
                _ = self.commands.closed() => return Err(ManagementError::Closed.into()),
            }
        }
        runtime.refresh_pending_query_inputs().await
    }

    pub(crate) async fn wait_declared(&self, id: &ComponentId) -> Result<()> {
        let control = self.graph.get().await?.control();
        let mut publications = control.subscribe_registry();
        let mut status = self.status.clone();
        loop {
            if publications
                .borrow_and_update()
                .desired
                .component_by_id(id)
                .is_some()
            {
                return Ok(());
            }
            let current = status.borrow_and_update().clone();
            if !current.reconciling {
                if let Some(error) = current.error {
                    anyhow::bail!("accepted component {id} could not be declared: {error}");
                }
                anyhow::ensure!(
                    super::super::declarations::identities(&self.desired.borrow().desired)
                        .iter()
                        .any(|entry| &entry.id == id),
                    "accepted component {id} was removed before declaration"
                );
            }
            tokio::select! {
                changed = publications.changed() => { changed?; },
                changed = status.changed() => { changed?; },
            }
        }
    }

    /// Follows the management status as the driver publishes it. Read the
    /// status itself through [`Self::status`], which also counts a revision
    /// accepted after the last publication.
    pub(crate) fn status_updates(&self) -> watch::Receiver<ManagementStatus> {
        self.status.clone()
    }

    /// Follows the committed configuration, with the accepted updates that
    /// are still pending, as the driver confirms it.
    pub(crate) fn committed_updates(&self) -> watch::Receiver<CommittedConfiguration> {
        self.desired.clone()
    }

    pub(crate) async fn wait_applied(&self, revision: u64) -> Result<ManagementStatus> {
        let mut status = self.status.clone();
        loop {
            let current = status.borrow_and_update().clone();
            if current.revision >= revision && !current.reconciling {
                anyhow::ensure!(
                    current.error.is_none() && current.applied,
                    "accepted configuration could not be realized: {:?}",
                    current.error
                );
                return Ok(current);
            }
            tokio::select! {
                changed = status.changed() => { changed?; },
                _ = self.commands.closed() => return Err(ManagementError::Closed.into()),
            }
        }
    }

    pub(crate) async fn wait_updates(&self, updates: &[AcceptedComponentUpdate]) -> Result<()> {
        let mut desired = self.desired.clone();
        let mut status = self.status.clone();
        let mut observed = self.graph.get().await?.control().subscribe_observed();
        loop {
            let pending = desired
                .borrow_and_update()
                .pending_updates
                .iter()
                .any(|pending| {
                    updates.iter().any(|update| {
                        update.component_id == pending.component_id
                            && update.operation_id == pending.operation_id
                    })
                });
            if !pending {
                return Ok(());
            }
            for update in updates {
                if let Some(failure) = observed
                    .borrow_and_update()
                    .components
                    .get(&update.component_id)
                    .and_then(|node| node.failure.clone())
                {
                    return Err(GraphError::Reported {
                        cause: failure.cause,
                    }
                    .into());
                }
            }
            let current = status.borrow_and_update().clone();
            anyhow::ensure!(
                current.error.is_none(),
                "accepted update failed: {:?}",
                current.error
            );
            tokio::select! {
                changed = desired.changed() => { changed?; },
                changed = status.changed() => { changed?; },
                changed = observed.changed() => { changed?; },
                _ = self.commands.closed() => return Err(ManagementError::Closed.into()),
            }
        }
    }
    /// Accepts a definition request (8.2) against `expected`, or the current
    /// revision, under `request`, or a fresh request ID.
    pub(crate) async fn apply_definition(
        &self,
        request: super::super::DefinitionRequest,
        expected: Option<u64>,
        request_id: Option<String>,
    ) -> Result<(AcceptanceReceipt, super::super::Findings)> {
        self.accept_found(
            expected,
            request_id,
            AuthoringOperation::Definition(request),
        )
        .await
    }

    /// The change a definition request would make, committing nothing.
    pub(crate) async fn preview_definition(
        &self,
        request: super::super::DefinitionRequest,
        expected: Option<u64>,
        request_id: Option<String>,
    ) -> Result<super::Previewed> {
        self.request(|reply| Command::Preview {
            request,
            expected,
            request_id,
            reply,
        })
        .await
    }

    pub(crate) async fn restore_snapshot(
        &self,
        name: String,
        expected: u64,
        request: String,
    ) -> Result<(AcceptanceReceipt, super::super::Findings)> {
        self.request(|reply| Command::RestoreSnapshot {
            name,
            expected,
            request,
            reply,
        })
        .await
    }

    /// The registered component factories and what else a definition is
    /// compiled, normalized and exported against.
    pub(crate) fn definition_context(&self) -> (FactoryRegistry, DefinitionContext) {
        (self.factories.borrow().clone(), self.definitions.clone())
    }

    pub(crate) fn configuration(&self) -> Result<CommittedConfiguration> {
        anyhow::ensure!(
            self.confirmed.load(Ordering::Acquire),
            ManagementError::ConfigurationUnconfirmed
        );
        Ok(self.desired.borrow().clone())
    }
    pub(crate) async fn status(&self) -> Result<ManagementStatus> {
        let mut status = self.status.borrow().clone();
        let desired = self.desired.borrow().clone();
        if status.revision != desired.revision {
            status.revision = desired.revision;
            status.reconciling = true;
            status.error = None;
            status.applied = false;
        }
        let running = *self.running.read().await;
        let handle = self.graph.get().await?;
        let actual = observed_definition(&handle.control(), &desired.desired)?;
        status.resource_errors = resource_errors(
            &handle.observed(),
            actual.as_ref().unwrap_or(&desired.desired.topology),
        );
        status.topology_converged = status.applied
            && status.error.is_none()
            && desired.pending_updates.is_empty()
            && status.resource_errors.is_empty()
            && actual
                .as_ref()
                .is_some_and(|definition| graph_converged(definition, &handle.observed(), running));
        let latest = self.desired.borrow().revision;
        if latest != desired.revision {
            status.revision = latest;
            status.reconciling = true;
            status.topology_converged = false;
        }
        if !self.confirmed.load(Ordering::Acquire) {
            status
                .error
                .get_or_insert_with(|| ManagementError::ConfigurationUnconfirmed.to_string());
            status.topology_converged = false;
        }
        Ok(status)
    }
    pub(crate) async fn reconcile(&self) -> Result<ManagementStatus> {
        self.request(|reply| Command::Reconcile(self.graph.startup_cancellation(), reply))
            .await
    }
    /// Resolves the stored configuration's references with the values of
    /// this run before the instance starts; see `Driver::resolve_for_start`.
    pub(crate) async fn resolve_for_start(&self) -> Result<()> {
        self.request(Command::ResolveForStart).await
    }

    pub(crate) async fn reconcile_for_startup(
        &self,
        mut cancellation: crate::graph::instance::StartupCancellation,
    ) -> Result<ManagementStatus> {
        let control = self.graph.get().await?.control();
        let initial = control.registry_snapshot();
        let desired = self.configuration()?.desired.topology;
        // The native startup sweep leaves stopped constructions to management.
        // Join their reconciled generations under this startup's activation intent.
        let interrupted: BTreeSet<_> = desired
            .components
            .iter()
            .filter(|node| {
                node.lifecycle.auto_start
                    && initial
                        .observed
                        .components
                        .get(node.descriptor.id())
                        .is_some_and(|state| {
                            state.realization == RealizationState::CreationFailed
                                && state.failure.is_none()
                        })
            })
            .map(|node| node.descriptor.id().clone())
            .collect();
        let status = self
            .request(|reply| Command::Reconcile(cancellation.clone(), reply))
            .await?;
        if interrupted.is_empty() || status.error.is_some() {
            return Ok(status);
        }
        let current = control.registry_snapshot();
        let members: BTreeMap<_, _> = current
            .observed
            .components
            .iter()
            .filter(|(id, _)| {
                interrupted.contains(*id)
                    && current
                        .desired
                        .lifecycle_policies
                        .get(*id)
                        .is_some_and(|policy| policy.auto_start)
            })
            .map(|(id, node)| (id.clone(), node.generation))
            .collect();
        if members.is_empty() {
            return self.status().await;
        }
        let report = cancellation.run(control.start_members(members)).await??;
        crate::graph::runtime::accept_waiting_start(report, &control.observed())?;
        self.status().await
    }
    pub(crate) async fn register(&self, factory: Arc<dyn ComponentFactory>) -> Result<()> {
        self.request(|reply| Command::Register(factory, reply))
            .await
    }
    /// The journaled configuration changes after `after_revision`.
    pub(crate) async fn configuration_changes(
        &self,
        after_revision: u64,
    ) -> Result<Vec<ConfigurationChange>> {
        self.request(|reply| Command::ConfigurationChanges(after_revision, reply))
            .await
    }
    /// Accepts `desired` with one-time `directives`.
    pub(crate) async fn apply_directed(
        &self,
        expected: u64,
        request: String,
        desired: DesiredInstance,
        directives: Vec<ChangeDirective>,
        plans: BTreeMap<ComponentId, AcceptedPlan>,
    ) -> Result<AcceptanceReceipt> {
        self.accept(
            expected,
            request,
            AuthoringOperation::Directed {
                input: ConfigurationRequest {
                    desired: Some(desired),
                    additions: Vec::new(),
                },
                directives,
                plans,
            },
        )
        .await
    }
    pub(crate) async fn receipt(&self, id: String) -> Result<Option<AcceptanceReceipt>> {
        valid_name(&id)?;
        self.request(|reply| Command::Receipt(id, reply)).await
    }
    pub(crate) async fn new_request_id(&self) -> Result<String> {
        self.request(Command::NewRequestId).await
    }
    pub(crate) async fn list_snapshots(
        &self,
        after: Option<String>,
        limit: std::num::NonZeroUsize,
    ) -> Result<Vec<ConfigurationSnapshotSummary>> {
        if let Some(after) = &after {
            valid_name(after)?;
        }
        self.request(|reply| Command::ListSnapshots(after, limit, reply))
            .await
    }
    pub(crate) async fn delete_snapshot(&self, name: String, expected: u64) -> Result<bool> {
        valid_name(&name)?;
        self.request(|reply| Command::DeleteSnapshot(name, expected, reply))
            .await
    }
    pub(crate) async fn snapshot(&self, name: String) -> Result<CommittedConfiguration> {
        valid_name(&name)?;
        self.request(|reply| Command::Snapshot(name, reply)).await
    }
    pub(crate) async fn load_snapshot(
        &self,
        name: String,
    ) -> Result<Option<CommittedConfiguration>> {
        valid_name(&name)?;
        self.request(|reply| Command::LoadSnapshot(name, reply))
            .await
    }
    pub(crate) async fn close(&self) -> Result<()> {
        self.pruner.halt().await;
        self.task.lock().await.close(&self.commands, true).await
    }

    /// Starts this start's orphan inventory and pruning in the background.
    pub(crate) fn start_pruning(&self) {
        self.pruner.start();
    }

    #[cfg(test)]
    pub(crate) fn pruner(&self) -> &Arc<super::super::pruning::Pruner> {
        &self.pruner
    }

    /// The orphan pruning of the latest start.
    pub(crate) fn pruning(&self) -> watch::Receiver<crate::management::PruningStatus> {
        self.pruner.status()
    }

    pub(crate) async fn close_with_outcome(
        &self,
        confirm_cleanup: bool,
    ) -> (crate::ShutdownCompletion, Result<()>) {
        self.pruner.halt().await;
        let mut task = self.task.lock().await;
        let result = task.close(&self.commands, confirm_cleanup).await;
        let completion =
            if task.close_acknowledged && matches!(&task.close, CloseProgress::Complete(_)) {
                crate::ShutdownCompletion::Complete
            } else {
                crate::ShutdownCompletion::Incomplete
            };
        (completion, result)
    }
}
