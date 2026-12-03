// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `Management`: the handle that submits requests to the driver.

use super::*;

impl Management {
    pub(crate) fn persistent(&self) -> bool {
        self.guarantees.durable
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
        let guarantees = provider.guarantees();
        guarantees.validate()?;
        let store = provider.open(&instance_id).await?;
        let current = match store.load().await {
            Ok(current) => current,
            Err(error) => return Err(close_failed_restore(store.as_ref(), error).await),
        };
        if let Err(error) = normalize_for_store(current.desired.clone(), guarantees) {
            let error = error.context("invalid persisted desired configuration");
            return Err(close_failed_restore(store.as_ref(), error).await);
        }
        let (desired, desired_rx) = watch::channel(current.clone());
        let (status, status_rx) = watch::channel(ManagementStatus {
            revision: current.revision,
            persistent: guarantees.durable,
            reconciling: true,
            error: None,
            applied: false,
            topology_converged: false,
            resource_errors: BTreeMap::new(),
        });
        let confirmed = Arc::new(AtomicBool::new(true));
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
            applied: DesiredInstance::default().topology,
            pending_realization: None,
            pending_bindings: Vec::new(),
            pending_deprovision: BTreeSet::new(),
            pending_cleanup_target: None,
            pending_activation_guard: None,
            current,
            desired,
            status,
            confirmed: confirmed.clone(),
            transition: None,
        };
        let (commands, receive) = mpsc::channel(32);
        let task = tokio::spawn(async move { driver.run(receive).await });
        let management = Self {
            commands,
            desired: desired_rx,
            status: status_rx,
            task: tokio::sync::Mutex::new(ManagementTask::new(task)),
            graph,
            running,
            confirmed,
            guarantees,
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

    pub(crate) async fn apply(
        &self,
        expected: u64,
        request: String,
        desired: DesiredInstance,
    ) -> Result<AcceptanceReceipt> {
        self.apply_configuration(
            expected,
            request,
            ConfigurationRequest {
                desired: Some(desired),
                additions: Vec::new(),
            },
        )
        .await
    }

    pub(crate) async fn apply_configuration(
        &self,
        expected: u64,
        request: String,
        input: ConfigurationRequest,
    ) -> Result<AcceptanceReceipt> {
        self.accept(expected, request, AuthoringOperation::Definitions(input))
            .await
    }

    pub(crate) async fn accept(
        &self,
        expected: u64,
        request: String,
        operation: AuthoringOperation,
    ) -> Result<AcceptanceReceipt> {
        anyhow::ensure!(
            !request.is_empty() && request.len() <= 1024,
            "request ID must contain 1..=1024 bytes"
        );
        self.request(|reply| Command::Accept {
            expected,
            request,
            operation,
            activation: self.graph.startup_cancellation(),
            reply,
        })
        .await
    }

    pub(crate) async fn accept_auto(
        &self,
        operation: AuthoringOperation,
    ) -> Result<AcceptanceReceipt> {
        self.accept_with(None, None, operation).await
    }

    /// Accept against the current revision and a fresh request ID unless the
    /// caller supplies them.
    pub(crate) async fn accept_with(
        &self,
        expected: Option<u64>,
        request: Option<String>,
        operation: AuthoringOperation,
    ) -> Result<AcceptanceReceipt> {
        if let Some(request) = &request {
            anyhow::ensure!(
                !request.is_empty() && request.len() <= 1024,
                "request ID must contain 1..=1024 bytes"
            );
        }
        self.request(|reply| Command::AcceptAuto {
            expected,
            request,
            operation,
            activation: self.graph.startup_cancellation(),
            reply,
        })
        .await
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
                "accepted query rebuilding failed: {:?}",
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
    pub(crate) async fn restore_snapshot(
        &self,
        name: String,
        expected: u64,
        request: String,
    ) -> Result<AcceptanceReceipt> {
        self.request(|reply| Command::RestoreSnapshot {
            name,
            expected,
            request,
            reply,
        })
        .await
    }

    pub(crate) async fn create_component(
        &self,
        expected: u64,
        request: String,
        definition: ComponentDefinition,
    ) -> Result<AcceptanceReceipt> {
        self.apply_configuration(
            expected,
            request,
            ConfigurationRequest::adding([NewComponentDefinition::Component(definition)]),
        )
        .await
    }

    pub(crate) async fn create_query(
        &self,
        expected: u64,
        request: String,
        definition: super::super::QueryDefinition,
    ) -> Result<AcceptanceReceipt> {
        self.apply_configuration(
            expected,
            request,
            ConfigurationRequest::adding([NewComponentDefinition::Query(definition)]),
        )
        .await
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
        self.task.lock().await.close(&self.commands, true).await
    }

    pub(crate) async fn close_with_outcome(
        &self,
        confirm_cleanup: bool,
    ) -> (crate::ShutdownCompletion, Result<()>) {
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
