// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `Management`: the handle that submits requests to the driver.

use super::*;

impl Management {
    pub(crate) async fn open(
        instance_id: String,
        graph: Arc<InstanceGraph>,
        running: Arc<RwLock<bool>>,
        shutdown: Arc<AtomicBool>,
        runtime: Arc<crate::graph::runtime::Runtime>,
        mut options: ManagementOptions,
    ) -> Result<Self> {
        let provider = options
            .store
            .unwrap_or_else(|| Arc::new(super::super::memory::MemoryConfigStore::default()));
        let persistent = provider.is_persistent();
        let owns_configuration = persistent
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
        let stored = match loaded {
            Ok(stored) => stored,
            Err(error) => return Err(close_failed_restore(store.as_ref(), error).await),
        };
        // Before anything is built, started or pruned (rule 56).
        let stored = match super::put_back_what_is_open(store.as_ref(), stored).await {
            Ok(stored) => stored,
            Err(error) => return Err(close_failed_restore(store.as_ref(), error).await),
        };
        let store = Arc::new(KeepingSession::new(store, persistent));
        let mut current = stored.clone();
        current.desired = match normalize_for_store(current.desired, persistent) {
            Ok(desired) => desired,
            Err(error) => {
                let error = error.context("invalid persisted desired configuration");
                return Err(close_failed_restore(store.as_ref(), error).await);
            }
        };
        let (desired, desired_rx) = watch::channel(current.clone());
        let control = graph.get().await?.control();
        // The graph has no component yet, so the first plan of each one has its switch (A13).
        let flow = &control.registry_snapshot().flow;
        flow.begins_with(current.switched_off.clone());
        let inspector = control.inspector();
        options.program.opened(crate::application::Instance {
            journal: crate::application::ConfigurationJournal {
                store: Arc::downgrade(&(store.clone() as Arc<dyn ConfigurationSession>)),
                committed: desired_rx.clone(),
                graph_id: inspector.topology().graph_id.to_string(),
            },
            inspector,
        });
        let (types, component_types) = watch::channel(options.component_types.clone());
        let definitions = DefinitionContext {
            instance_id: instance_id.clone(),
            providers: options.temporary.providers.clone(),
            parameters: options.parameters.clone(),
            host_owners: options.host_owners.clone(),
        };
        let (status, status_rx) = watch::channel(ManagementStatus {
            revision: current.revision,
            open_change: None,
            persistence: store.persistence(),
            reconciling: true,
            error: None,
            applied: false,
            waits_for_a_clean_up: false,
            waiting: BTreeSet::new(),
            erasing: BTreeSet::new(),
            topology_converged: false,
            resource_errors: BTreeMap::new(),
        });
        let confirmed = Arc::new(AtomicBool::new(true));
        // An earlier program can have built what it has, and what is still to be erased. There was
        // none when this one has stored the first configuration.
        if !matches!(
            options.outcome,
            crate::management::SeedOutcome::Seeded { .. }
        ) {
            let nodes = current.for_the_graph().topology.components.iter();
            let had = nodes.map(|node| node.descriptor.id());
            let erased = current.pending_directives.iter();
            let had = had.chain(erased.map(|directive| &directive.component_id));
            let control = graph.get().await?.control();
            control.were_built_before(had.cloned());
        }
        let pruning_resolver = options.resources.clone();
        let pruning_stores = options.application_stores.clone();
        let basis = Basis {
            instance_id,
            graph: graph.clone(),
            component_types: options.component_types,
            resolver: options.resources,
            runtime,
            persistence: store.persistence(),
            stored: Arc::new(stored),
            current: Arc::new(current),
            applied: Arc::new(DesiredInstance::default().topology),
            supplied: options.supplied,
            parameters: options.parameters,
            temporary: options.temporary,
            application_stores: options.application_stores,
            isolation: options.isolation,
            host_owners: options.host_owners,
            left: BTreeSet::new(),
            losing_their_store: BTreeSet::new(),
            has_values_to_store: false,
            value_updates: BTreeMap::new(),
        };
        let pruner = Arc::new(super::super::pruning::Pruner::new(
            super::super::pruning::PruningContext {
                instance_id: basis.instance_id.clone(),
                graph: graph.clone(),
                desired: desired_rx.clone(),
                running: running.clone(),
                resolver: pruning_resolver,
                application_stores: pruning_stores,
                providers: definitions.providers.clone(),
                owns_configuration,
            },
        ));
        let driver = Box::new(Driver {
            published: watch::Sender::new(Arc::new(basis.clone())),
            component_types: types,
            basis,
            running: running.clone(),
            shutdown,
            store,
            pending_realization: None,
            erasures: Erasures::default(),
            at_once: BTreeSet::new(),
            ways: None,
            waiting: BTreeSet::new(),
            pending_activation_guard: None,
            desired,
            status,
            confirmed: confirmed.clone(),
            isolated_applied: None,
            is_matched: false,
            open: None,
            look_at: None,
            in_the_graph: None,
            owed: BTreeSet::new(),
            again: None,
            tries: 0,
            values_are_due: false,
        });
        // Check point 2 at each build (5.5).
        if let Err(error) = crate::management::creation::install(
            &driver.basis.runtime,
            crate::management::creation::ManagedCreationCheck {
                component_types: component_types.clone(),
                providers: driver.basis.temporary.providers.clone(),
                host: driver.basis.host_facts(),
                desired: desired_rx.clone(),
            },
        ) {
            return Err(close_failed_restore(driver.store.as_ref(), error).await);
        }
        let (commands, receive) = mpsc::channel(32);
        let task = tokio::spawn(driver.run(receive));
        let management = Self {
            commands,
            desired: desired_rx,
            component_types,
            definitions,
            status: status_rx,
            task: tokio::sync::Mutex::new(ManagementTask::new(task)),
            graph,
            running,
            confirmed,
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
        let (send, mut receive) = oneshot::channel();
        self.commands
            .send(command(send))
            .await
            .map_err(|_| ManagementError::Closed)?;
        crate::answer::of(&self.commands, &mut receive)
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
            self.request(|reply| Command::Accept {
                expected,
                request,
                operation,
                activation: self.graph.startup_cancellation(),
                reply,
            })
            .await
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
    pub(crate) fn accept_with(
        &self,
        expected: Option<u64>,
        request: Option<String>,
        operation: AuthoringOperation,
    ) -> BoxFuture<'_, Result<AcceptanceReceipt>> {
        Box::pin(async move {
            self.accept_found(expected, request, operation, RequestMode::default())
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
        mode: RequestMode,
    ) -> BoxFuture<'_, Result<(AcceptanceReceipt, super::super::Findings)>> {
        Box::pin(async move {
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
                mode,
                activation: self.graph.startup_cancellation(),
                reply,
            })
            .await
        })
    }

    #[cfg(test)]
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

    /// Follows the committed configuration in the form that is used, with the
    /// accepted updates that are still pending, as the driver confirms it. The updates of an
    /// open change are not among them: the graph carries them out as one step.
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

    /// Accepts a definition request (8.2) against `expected`, or the current
    /// revision, under `request`, or a fresh request ID. An all-or-nothing request is
    /// answered at its acceptance, as any other is, and its change is open from then on.
    pub(crate) async fn apply_definition(
        &self,
        request: super::super::DefinitionRequest,
        expected: Option<u64>,
        request_id: Option<String>,
        mode: RequestMode,
    ) -> Result<(AcceptanceReceipt, super::super::Findings)> {
        self.accept_found(
            expected,
            request_id,
            AuthoringOperation::Definition(request),
            mode,
        )
        .await
    }

    /// The change a definition request would make, committing nothing.
    pub(crate) async fn preview_definition(
        &self,
        request: super::super::DefinitionRequest,
        expected: Option<u64>,
        request_id: Option<String>,
        mode: RequestMode,
    ) -> Result<super::Previewed> {
        self.request(|reply| Command::Preview {
            request,
            expected,
            request_id,
            mode,
            reply,
        })
        .await
    }

    /// Accepts the snapshot `name` against the revision `expected`, or against the current one.
    pub(crate) async fn restore_snapshot(
        &self,
        name: String,
        expected: Option<u64>,
        request: String,
        mode: RequestMode,
    ) -> Result<(AcceptanceReceipt, super::super::Findings)> {
        self.request(|reply| Command::RestoreSnapshot {
            name,
            expected,
            request,
            mode,
            reply,
        })
        .await
    }

    /// Withdraws the open all-or-nothing change `revision`: the configuration from before it
    /// is put back. Gives the revision that did so.
    ///
    /// # Errors
    ///
    /// Returns [`ManagementError::ChangeNotOpen`] when `revision` is not the open change, and
    /// the error of the store when it did not take the put-back. The driver then writes it
    /// again by itself.
    pub(crate) async fn withdraw(&self, revision: u64) -> Result<u64> {
        self.request(|reply| Command::Withdraw(revision, reply))
            .await
    }

    /// The registered component types, with those of the objects that the program supplied,
    /// and what else a definition is compiled, normalized and exported against.
    pub(crate) fn definition_context(&self) -> (ComponentTypeRegistry, DefinitionContext) {
        (
            self.component_types.borrow().clone(),
            self.definitions.clone(),
        )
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
        // The driver has it there before it publishes the revision that ends the keeping.
        status.persistence = self.status.borrow().persistence;
        if status.revision != desired.revision {
            status.revision = desired.revision;
            // The graph has nothing to do for a change that is only accepted.
            if desired.open_change().is_none() {
                status.reconciling = true;
                status.error = None;
                status.applied = false;
            }
        }
        status.open_change = desired.open_change().map(|open| open.revision);
        let configuration = desired.for_the_graph();
        let running = *self.running.read().await;
        let handle = self.graph.get().await?;
        let actual = observed_definition(&handle.control(), configuration)?;
        status.resource_errors = resource_errors(
            &handle.observed(),
            actual.as_ref().unwrap_or(&configuration.topology),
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
    /// Has the graph make the retry of one component that was asked for
    /// ([`GraphControl::request_retry`]), also while it applies an open change.
    pub(crate) async fn retry(&self) -> Result<ManagementStatus> {
        self.request(Command::Retry).await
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
        let configuration = self.configuration()?;
        let desired = &configuration.for_the_graph().topology;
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
        // A component that failed and gets a new object has the failure of the old one until
        // the exchange, and that is no answer to this start.
        cancellation.run(control.failed_are_switched()).await??;
        let status = match status.error {
            None => self.status_of_a_start().await?,
            Some(_) => status,
        };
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
            return self.status_of_a_start().await;
        }
        let report = cancellation.run(control.start_members(members)).await??;
        crate::graph::runtime::accept_waiting_start(report, &control.observed())?;
        self.status_of_a_start().await
    }

    /// The status for a start whose own reconcile went well. While the driver works on an open
    /// change it tries a step that did not go again, and the error of that step is no answer
    /// to a start.
    async fn status_of_a_start(&self) -> Result<ManagementStatus> {
        let mut status = self.status().await?;
        if status.open_change.is_some() || status.reconciling {
            status.error = None;
        }
        Ok(status)
    }
    /// The journaled configuration changes after `after_revision`.
    pub(crate) async fn configuration_changes(
        &self,
        after_revision: u64,
    ) -> Result<Vec<ConfigurationChange>> {
        self.request(|reply| Command::ConfigurationChanges(after_revision, reply))
            .await
    }
    /// Accepts `desired` with one-time `directives`. Those in `at_once` stop at once for it.
    pub(crate) async fn apply_directed(
        &self,
        expected: u64,
        request: String,
        desired: DesiredInstance,
        directives: Vec<ChangeDirective>,
        at_once: BTreeSet<ComponentId>,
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
                at_once,
            },
        )
        .await
    }
    /// Keeps the switch of a component in the store, and then gives it to the graph.
    pub(crate) async fn set_switch(
        &self,
        component: ComponentId,
        command: drasi_graph_runner::Command,
    ) -> Result<()> {
        self.request(|reply| Command::SetSwitch {
            component,
            command,
            reply,
        })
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
        // No snapshot can have such a name.
        if valid_name(&name).is_err() {
            return Ok(None);
        }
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
