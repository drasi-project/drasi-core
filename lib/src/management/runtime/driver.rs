// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The management driver task: it owns the configuration store and applies accepted definitions to the instance graph.

use super::*;

/// Ceilings of the retry delay while a dropped instance's cleanup keeps failing.
const CLEANUP_RETRY_INITIAL: std::time::Duration = std::time::Duration::from_secs(1);
const CLEANUP_RETRY_MAX: std::time::Duration = std::time::Duration::from_secs(30);
/// Ceilings of the delay before each of the graph's own retries of a failed
/// component; the delay grows with the retries it has made.
const OWN_RETRY_INITIAL: std::time::Duration = std::time::Duration::from_millis(100);
const OWN_RETRY_MAX: std::time::Duration = std::time::Duration::from_secs(10);

/// The components for which a retry of the graph's own is still to come
/// ([`crate::graph::ObservedGraph::own_retry_due`]), each with the count of
/// the retries the graph made and the time of its failure.
fn own_retries_due(
    observed: &crate::graph::ObservedGraph,
) -> BTreeMap<ComponentId, (u32, chrono::DateTime<chrono::Utc>)> {
    observed
        .components
        .iter()
        .filter(|(_, component)| observed.own_retry_due(component))
        .filter_map(|(id, component)| {
            component
                .failure
                .as_ref()
                .map(|failure| (id.clone(), (component.retries, failure.timestamp)))
        })
        .collect()
}

pub(super) struct Driver {
    pub(super) instance_id: String,
    pub(super) graph: Arc<InstanceGraph>,
    pub(super) running: Arc<RwLock<bool>>,
    pub(super) shutdown: Arc<AtomicBool>,
    pub(super) factories: FactoryRegistry,
    pub(super) resolver: Arc<dyn ManagementResourceResolver>,
    pub(super) runtime: Arc<crate::graph::runtime::Runtime>,
    pub(super) store: Arc<dyn ConfigurationSession>,
    pub(super) guarantees: StoreFacts,
    /// What the configuration store provides and requires (5.5).
    pub(super) configuration_claims: drasi_contracts::InstanceClaims,
    /// The declarations factories gave at check point 1, reused while the
    /// values they were asked with are unchanged.
    pub(super) declarations: crate::definition::Declarations,
    pub(super) current: CommittedConfiguration,
    pub(super) applied: DesiredTopology,
    pub(super) pending_realization: Option<PendingRealization>,
    pub(super) pending_bindings: Vec<Arc<crate::graph::instance::PendingComponents>>,
    pub(super) pending_deprovision: BTreeSet<ComponentId>,
    /// Deleted components a committed reconciliation of this process erased,
    /// whose erasure the store has not yet recorded complete.
    pub(super) erased: BTreeSet<ComponentId>,
    /// Deleted components whose erasure was pending when this process
    /// opened the store, before it built anything.
    pub(super) reopened_erasures: BTreeSet<ComponentId>,
    pub(super) pending_cleanup_target: Option<DesiredInstance>,
    pub(super) pending_activation_guard: Option<crate::graph::instance::StartupCancellation>,
    pub(super) desired: watch::Sender<CommittedConfiguration>,
    pub(super) registered: watch::Sender<FactoryRegistry>,
    pub(super) status: watch::Sender<ManagementStatus>,
    pub(super) confirmed: Arc<AtomicBool>,
    pub(super) transition: Option<super::super::transitions::PreparedRecoveryTransition>,
    /// The parameter values of this run; never stored.
    pub(super) parameters: BTreeMap<String, serde_json::Value>,
    pub(super) temporary: super::super::temporary::TemporaryStores,
    pub(super) application_stores: super::ApplicationStores,
    /// The constructors of application components the program supplies.
    pub(super) applications: crate::application::ApplicationComponents,
    /// The host that runs the child instances of isolation groups (4.6).
    pub(super) isolation: Option<Arc<dyn crate::management::isolation::IsolationHost>>,
    /// Whether a new component without an `id` gets a predictable ID (7.2).
    pub(super) predictable_component_ids: bool,
    /// The configuration the isolation groups last applied, in this run.
    pub(super) isolated_applied: Option<DesiredInstance>,
    /// The hosts the builder declared that add components of their own
    /// (4.7).
    pub(super) host_owners: BTreeSet<String>,
}

pub(super) struct PendingRealization {
    pub(super) desired: DesiredTopology,
    /// Removed components whose state this reconciliation erases. The erase
    /// intent stays pending until the reconciliation commits, so a retry
    /// after a failed attempt still erases.
    pub(super) deprovision: BTreeSet<ComponentId>,
    pub(super) request: BoxFuture<'static, GraphResult<ReconciliationReport>>,
    pub(super) bindings: Vec<Arc<crate::graph::instance::PendingComponents>>,
}

impl Driver {
    /// What this process contributes to the environment (5.5): its
    /// configuration store, temporary directory, child instances and the
    /// application objects the program supplies.
    pub(super) fn host_facts(&self) -> crate::definition::HostFacts {
        let mut host = crate::definition::HostFacts::new()
            .with_configuration_store(self.configuration_claims.clone())
            .with_child_instances(self.isolation.is_some())
            .with_predictable_component_ids(self.predictable_component_ids)
            .with_application_components(self.applications.names())
            .with_application_snapshot_inputs(self.applications.snapshot_inputs());
        if let Some(area) = &self.temporary.area {
            host = host.with_temporary_directory(area.directory());
        }
        for (name, claims) in self.resolver.application_stores() {
            host = host.with_application_store(name, claims);
        }
        for (name, provider) in self.application_stores.iter() {
            host = host.with_application_store(
                name.clone(),
                crate::graph::state_store_claims(provider.as_ref()),
            );
        }
        host
    }

    pub(super) fn unconfirmed(&self, error: &anyhow::Error) {
        self.confirmed.store(false, Ordering::Release);
        self.status.send_modify(|status| {
            status.reconciling = false;
            status.error = Some(format!(
                "configuration state could not be confirmed: {chain_error}",
                chain_error = drasi_contracts::ErrorChain(error)
            ));
            status.topology_converged = false;
        });
    }

    pub(super) fn validate_committed(&self, committed: &CommittedConfiguration) -> Result<()> {
        let validation: Result<()> =
            (|| {
                anyhow::ensure!(
                    committed.revision >= self.current.revision,
                    "configuration store regressed its committed revision"
                );
                anyhow::ensure!(
                    committed.revision != self.current.revision
                        || committed.desired == self.current.desired,
                    "configuration store changed desired state without advancing its revision"
                );
                normalize_for_store(committed.desired.clone(), self.guarantees)
                    .context("invalid persisted desired configuration")?;
                let mut updating = BTreeSet::new();
                let mut operations = BTreeSet::new();
                for pending in &committed.pending_updates {
                    pending.validate(&committed.desired)?;
                    anyhow::ensure!(
                        updating.insert(pending.component_id.clone())
                            && operations.insert(pending.operation_id.clone()),
                        "configuration store duplicated an accepted update"
                    );
                    if committed.revision == self.current.revision {
                        anyhow::ensure!(self.current.pending_updates.contains(pending),
                        "configuration store changed update intent without advancing its revision");
                    }
                }
                Ok(())
            })();
        if let Err(error) = validation {
            self.unconfirmed(&error);
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn adopt_committed(&mut self, committed: CommittedConfiguration) -> Result<()> {
        self.validate_committed(&committed)?;
        let changed = self.current.desired != committed.desired
            || self.current.revision != committed.revision;
        if let Some(transition) = self.transition.take() {
            if changed {
                transition.retire();
            } else {
                transition.resume();
            }
        }
        self.current = committed;
        // An accepted erasure is executed by the reconciliation that removes
        // its component, also after a restart; one this process executed
        // waits only for its completion to be recorded.
        let pending: BTreeSet<ComponentId> = self
            .current
            .pending_directives
            .iter()
            .filter(|directive| directive.action == crate::management::DirectiveAction::Erase)
            .map(|directive| directive.component_id.clone())
            .collect();
        self.erased.retain(|id| pending.contains(id));
        self.pending_deprovision
            .extend(pending.into_iter().filter(|id| !self.erased.contains(id)));
        self.desired.send_replace(self.current.clone());
        let was_confirmed = self.confirmed.swap(true, Ordering::AcqRel);
        if changed || !was_confirmed {
            self.pending();
        }
        Ok(())
    }

    pub(super) async fn refresh_committed(&mut self) -> Result<()> {
        let committed = match self.store.load().await {
            Ok(committed) => committed,
            Err(error) => {
                self.unconfirmed(&error);
                return Err(error.context("configuration state could not be confirmed"));
            }
        };
        self.validate_committed(&committed)?;
        let completed: Vec<_> = self
            .current
            .pending_updates
            .iter()
            .filter(|old| {
                !committed.pending_updates.iter().any(|pending| {
                    pending.component_id == old.component_id
                        && pending.operation_id == old.operation_id
                })
            })
            .map(crate::management::AcceptedComponentUpdate::completion)
            .collect();
        if !completed.is_empty() {
            anyhow::ensure!(
                committed.revision >= self.current.revision,
                "configuration completion regressed its revision"
            );
            self.graph
                .get()
                .await?
                .control()
                .management_control()
                .confirm_updates(completed)
                .await?;
        }
        if let Some(target) = self.pending_cleanup_target.take() {
            if target != committed.desired {
                self.pending_deprovision.clear();
                for pending in std::mem::take(&mut self.pending_bindings) {
                    pending.cleanup().await?;
                }
            }
        }
        self.adopt_committed(committed)
    }

    /// Removes this run's temporary content, once nothing uses it.
    fn remove_temporary(&self) {
        if let Some(area) = &self.temporary.area {
            if let Err(error) = area.remove() {
                log::warn!("{}", drasi_contracts::ErrorChain(&error));
            }
        }
    }

    pub(super) fn pending(&self) {
        self.status.send_replace(ManagementStatus {
            revision: self.current.revision,
            persistent: self.guarantees.persistent,
            reconciling: true,
            error: None,
            applied: false,
            topology_converged: false,
            resource_errors: BTreeMap::new(),
        });
    }

    /// Commits `desired` as the request `request`: every accepted request,
    /// whichever API it arrived through, ends here (7.1). It checks the
    /// request ID and revision, validates the transition, plans component
    /// updates, computes the configuration change with its plans and
    /// `directives` ([`super::super::configuration_change`]) and passes it to
    /// the store's `commit`, which journals it with the new state.
    pub(super) async fn commit_prepared(
        &mut self,
        expected: u64,
        request: String,
        desired: DesiredInstance,
        creation: Option<AcceptedComponentCreation>,
        directives: Vec<ChangeDirective>,
        owner: Option<String>,
        given: &BTreeMap<ComponentId, AcceptedPlan>,
    ) -> Result<AcceptanceReceipt> {
        anyhow::ensure!(
            !request.is_empty() && request.len() <= 1024,
            "request ID must contain 1..=1024 bytes"
        );
        anyhow::ensure!(
            !self.shutdown.load(Ordering::Acquire),
            "instance is shut down"
        );
        self.settle_realization().await?;
        let graph = self.graph.clone();
        let _lifecycle = graph.lifecycle.lock().await;
        if !self.confirmed.load(Ordering::Acquire) {
            self.refresh_committed().await?;
        }
        let prior_receipt = self.store.receipt(&request).await?;
        if prior_receipt
            .as_ref()
            .is_some_and(|receipt| receipt.creation != creation)
        {
            return Err(ManagementError::RequestConflict.into());
        }
        let retry = prior_receipt.is_some();
        let mut provided = BTreeMap::new();
        let mut external = BTreeMap::new();
        for pending in &self.pending_bindings {
            provided.extend(pending.resources().await?);
            external.extend(pending.external_bindings().await?);
        }
        if !retry {
            let publication = self.graph.get().await?.control().registry_snapshot();
            for node in &desired.topology.components {
                if let ComponentConstruction::External { binding } = &node.construction {
                    let current = self
                        .current
                        .desired
                        .topology
                        .components
                        .iter()
                        .find(|current| current.descriptor.id() == node.descriptor.id());
                    let live = current.is_some_and(|current| {
                        current.construction == node.construction
                            && current.descriptor == node.descriptor
                            && current.role == node.role
                    }) && publication
                        .desired
                        .component_by_id(node.descriptor.id())
                        .is_some();
                    anyhow::ensure!(
                        live || external
                            .get(binding)
                            .is_some_and(|descriptor| descriptor == &node.descriptor),
                        "opaque component {} is unavailable for reconstruction",
                        node.descriptor.id()
                    );
                }
            }
        }
        let retire = directives.contains(&ChangeDirective::Retire);
        let mut required_transition = None;
        let (updates, change) = match &prior_receipt {
            Some(receipt) => (receipt.updates()?, receipt.change.clone()),
            None => {
                if expected != self.current.revision {
                    return Err(ManagementError::RevisionConflict {
                        expected,
                        actual: self.current.revision,
                    }
                    .into());
                }
                let (updates, required) = self
                    .assess_transition(&desired, &request, &directives, given)
                    .await?;
                required_transition = required;
                let change = super::super::configuration_change(
                    &self.current,
                    &desired,
                    &request,
                    &updates,
                    directives,
                )?
                .map(|change| ConfigurationChange { owner, ..change });
                (updates, change)
            }
        };
        let control = graph.get().await?.control();
        let allow_pending = if retire && !retry {
            let required = required_transition.as_ref().ok_or_else(|| {
                anyhow::anyhow!(
                    "`retire`: the request retires no recovery domain; retiring one needs a stopped instance and a request that removes the whole domain"
                )
            })?;
            let authorization = super::super::transitions::RecoveryRetirementAuthorization::retire(
                self.current.revision,
                required,
            );
            authorization.validate_removed(&desired.topology)?;
            authorization.validate_transition(
                self.guarantees.persistent,
                self.current.revision,
                &self.current.desired.topology,
                Some(required),
            )?;
            true
        } else {
            false
        };
        self.protect(&control, &desired).await?;
        let admission =
            check_instance_ownership(&control, &self.applied, &desired).and_then(|()| {
                anyhow::ensure!(
                    super::super::declarations::identities(&desired)
                        .iter()
                        .all(|node| node.id.as_str() != self.instance_id),
                    "instance identity is reserved"
                );
                Ok(())
            });
        if let Err(error) = admission {
            self.protect(&control, &self.current.desired).await?;
            return Err(error);
        }
        // A newer update of a component replaces the one it holds for its
        // next start, which is complete once the newer one is accepted (7.3).
        let superseded: Vec<_> = self
            .current
            .pending_updates
            .iter()
            .filter(|pending| {
                !retry
                    && updates
                        .iter()
                        .any(|update| update.component_id == pending.component_id)
            })
            .map(crate::management::AcceptedComponentUpdate::completion)
            .collect();
        if !superseded.is_empty() {
            let result = self
                .store
                .complete_updates(self.current.revision, &superseded)
                .await;
            self.refresh_committed().await?;
            result?;
        }
        if let Some(required) = required_transition {
            match required
                .prepare(&control, &self.current.desired.topology, allow_pending)
                .await
            {
                Ok(transition) => self.transition = Some(transition),
                Err(error) => {
                    self.protect(&control, &self.current.desired).await?;
                    return Err(error);
                }
            }
        }
        let result = self
            .store
            .commit(
                expected,
                &request,
                &desired,
                creation.as_ref(),
                change.as_ref(),
            )
            .await;
        // Also resolves a backend error after a commit: never roll memory
        // backward or assume an uncertain commit was a rejection.
        let committed = match self.store.load().await {
            Ok(committed) => committed,
            Err(error) => {
                self.unconfirmed(&error);
                return Err(error.context("configuration state could not be confirmed"));
            }
        };
        if let Ok(receipt) = &result {
            if receipt.request_id != request
                || receipt.creation != creation
                || receipt.change != change
                || receipt.durable != self.guarantees.persistent
                || receipt.revision > committed.revision
                || receipt.revision == committed.revision && committed.desired != desired
                || !retry
                    && updates
                        .iter()
                        .any(|update| !committed.pending_updates.contains(update))
            {
                let error = anyhow::anyhow!(
                    "configuration store receipt does not confirm the committed definition"
                );
                self.unconfirmed(&error);
                return Err(error);
            }
        }
        self.adopt_committed(committed)?;
        self.protect(&control, &self.current.desired).await?;
        if result.is_ok() {
            self.pending();
        }
        result
    }

    /// The component updates of a request to `desired`, and the recovery
    /// transition it needs, if any.
    ///
    /// When the request changes a recovery domain the resolver protects, it
    /// is accepted as planned component updates, additions and removals if
    /// those are all it changes there ([`Self::accepted_domain_changes`]);
    /// otherwise, while the instance is stopped and applied, it needs a
    /// verified-drain transition that retires and reconstructs the domain
    /// (or abandons it under the `retire` directive), whose resources are
    /// then not live updates.
    pub(super) async fn assess_transition(
        &mut self,
        desired: &DesiredInstance,
        request: &str,
        directives: &[ChangeDirective],
        given: &BTreeMap<ComponentId, AcceptedPlan>,
    ) -> Result<(
        Vec<crate::management::AcceptedComponentUpdate>,
        Option<RecoveryTransitionRequired>,
    )> {
        if let Err(error) = self
            .resolver
            .validate_transition(&self.current.desired.topology, &desired.topology)
        {
            let Some(required) = error.downcast_ref::<RecoveryTransitionRequired>() else {
                return Err(error);
            };
            let mut reason = None;
            if !directives.contains(&ChangeDirective::Retire) {
                match self
                    .accepted_domain_changes(desired, request, directives, given)
                    .await
                {
                    Ok(updates) => return Ok((updates, None)),
                    Err(error) => reason = Some(error),
                }
            }
            let precondition = if *self.running.read().await {
                Some("the instance is running; a verified drain needs it stopped")
            } else if !equivalent(
                &self.applied,
                &self.local_share(&self.current.desired)?.topology,
            )? {
                Some("the graph does not yet run the accepted configuration")
            } else {
                None
            };
            if let Some(precondition) = precondition {
                let refusal = match reason {
                    Some(reason) => format!("{precondition}, and {reason:#}"),
                    None => precondition.to_owned(),
                };
                return Err(error.context(refusal));
            }
            let required = required.clone();
            let updates = self
                .plan_updates(desired, request, Some(&required), directives, given)
                .await?;
            return Ok((updates, Some(required)));
        }
        let updates = self
            .plan_updates(desired, request, None, directives, given)
            .await?;
        Ok((updates, None))
    }

    pub(super) fn protect<'a>(
        &self,
        control: &'a GraphControl,
        desired: &DesiredInstance,
    ) -> impl std::future::Future<Output = Result<()>> + Send + 'a {
        let components = self
            .applied
            .components
            .iter()
            .chain(&desired.topology.components)
            .map(|node| node.descriptor.id().clone())
            .collect();
        let resources = self
            .applied
            .resources
            .iter()
            .chain(&desired.topology.resources)
            .map(|resource| resource.id.clone())
            .collect();
        async move {
            control.protect_components(components, resources).await?;
            Ok(())
        }
    }

    pub(super) async fn settle_realization(&mut self) -> Result<Option<ReconciliationReport>> {
        let Some(pending) = self.pending_realization.as_mut() else {
            return Ok(None);
        };
        let result = pending.request.as_mut().await;
        let pending = self
            .pending_realization
            .take()
            .context("owned reconciliation")?;
        if result.as_ref().is_ok_and(|report| report.committed) {
            self.applied = pending.desired;
            self.pending_deprovision
                .retain(|id| !pending.deprovision.contains(id));
            self.erased.extend(pending.deprovision.iter().cloned());
        }
        let mut cleanup = Vec::new();
        for binding in pending.bindings {
            if let Err(error) = binding.cleanup().await {
                cleanup.push(error.into());
            }
        }
        if cleanup.is_empty() {
            result.map(Some).map_err(Into::into)
        } else {
            if let Err(error) = result {
                cleanup.insert(0, error.into());
            }
            Err(OperationFailures::new("accepted component cleanup failed", cleanup).into())
        }
    }

    pub(super) fn effective_factories(
        &self,
    ) -> impl std::future::Future<Output = Result<FactoryRegistry>> + Send + 'static {
        let publication = self
            .runtime
            .control()
            .map(|control| control.registry_snapshot());
        let mut factories = self.factories.clone();
        let pending_bindings = self.pending_bindings.clone();
        async move {
            let publication = publication?;
            let mut published = FactoryRegistry::default();
            for specification in publication.desired.specifications.values() {
                if published.get(&specification.implementation).is_none() {
                    if let Some(factory) = publication.factory(&specification.implementation) {
                        published.register(factory)?;
                    }
                }
            }
            factories.merge(published)?;
            for pending in pending_bindings {
                let batch = pending.lock().await?;
                let batch = batch
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("component batch was already submitted"))?;
                factories.merge(batch.bindings.factories.clone())?;
            }
            Ok(factories)
        }
    }

    pub(super) async fn realize(
        &mut self,
        configuration: &DesiredInstance,
        lifecycle: tokio::sync::OwnedMutexGuard<crate::graph::instance::InstanceLifecycle>,
    ) -> ManagementStatus {
        let mut status = ManagementStatus {
            revision: self.current.revision,
            persistent: self.guarantees.persistent,
            reconciling: false,
            applied: false,
            topology_converged: false,
            error: None,
            resource_errors: BTreeMap::new(),
        };
        let full = configuration;
        let result: Result<()> = async {
            // The graph runs the instance's own share; each isolation group
            // runs its share in its child instance (4.6). The children go
            // first: a link they stop using is removed while its other end
            // still runs here, and a link they start using waits for its
            // other end here. A rebuild that crosses into a child from
            // another instance follows last, once its producer was rebuilt
            // (7.3).
            let local = self.local_share(full)?;
            let transition = self.transition(full);
            let crossing = self.crossing_rebuilds(full);
            let isolated = self
                .push_shares(
                    transition.as_ref().unwrap_or(full),
                    transition.is_none(),
                    false,
                )
                .await;
            let configuration = &local;
            let handle = self.graph.get().await?;
            let public_control = handle.control();
            self.protect(&public_control, configuration).await?;
            check_instance_ownership(&public_control, &self.applied, configuration)?;
            let control = public_control.management_control();
            let actual = control.desired_snapshot();
            let old = actual.select(GraphSelection::All)?;
            let observed = control.observed();
            let mut pending_resources = BTreeMap::new();
            for pending in &self.pending_bindings {
                pending_resources.extend(pending.resources().await?);
            }
            let factories = self.effective_factories().await?;
            let mut topology = configuration.topology.clone();
            topology.awaiting = crate::management::awaited_parts(configuration);
            let mut compiled = ComponentBatch {
                definition: topology,
                bindings: TopologyBindings {
                    factories: factories.clone(),
                    deferred_management_validation: true,
                    defer_activation: true,
                    ..Default::default()
                },
            };
            compiled.definition.resolve_required_relationships();
            let owners = std::mem::take(&mut self.pending_bindings);
            for pending in &owners {
                let pending = pending.take().await?;
                compiled.bindings.merge(pending.bindings)?;
            }
            let desired = &compiled.definition;
            let updates = self.update_bindings(desired).await?;
            let id = &desired.graph_id;
            let mut bindings = compiled.bindings;
            let mut changed_resources = control.retired_resources().await?;
            for resource in &desired.resources {
                let current_resource = observed.resources.get(&resource.id);
                let needs_resource = old.resources.iter().find(|prior| prior.id == resource.id)
                    != Some(resource)
                    || old.resource_configurations.get(&resource.id)
                        != desired.resource_configurations.get(&resource.id)
                    || old.resource_dependencies.get(&resource.id)
                        != desired.resource_dependencies.get(&resource.id)
                    || current_resource.is_none_or(|state| {
                        state.realization != ResourceRealization::Created || state.failure.is_some()
                    });
                if needs_resource {
                    changed_resources.insert(resource.id.clone());
                }
            }
            old.include_resource_dependents(&mut changed_resources);
            desired.include_resource_dependents(&mut changed_resources);
            for resource in &desired.resources {
                if !changed_resources.contains(&resource.id) {
                    continue;
                }
                if bindings.resources.contains_key(&resource.id)
                    || bindings.resource_constructors.contains_key(&resource.id)
                {
                    continue;
                }
                let Some(configuration) = desired.resource_configurations.get(&resource.id) else {
                    // Process-local resources carry their constructors/bindings.
                    continue;
                };
                bindings.resource_constructors.insert(
                    resource.id.clone(),
                    Arc::new(ManagedResource {
                        resolver: self.resolver.clone(),
                        instance_id: self.instance_id.clone(),
                        graph_id: id.clone(),
                        specification: resource.clone(),
                        entry: configuration.clone(),
                        temporary: Some(self.temporary.clone()),
                        graph: Some(super::GraphObjects {
                            inspector: control.inspector(),
                            journal: super::super::ConfigurationJournal::new(
                                self.store.clone(),
                                self.desired.subscribe(),
                                self.guarantees.persistent,
                            ),
                        }),
                        application_stores: Some(self.application_stores.clone()),
                    }),
                );
            }
            let request_control = control.clone();
            let current_bindings = control.registry_snapshot();
            bindings.resources.retain(|id, supplied| {
                !current_bindings
                    .resource(id)
                    .is_ok_and(|current| current.same_shared_instance(supplied))
            });
            let previous = self.applied.clone();
            let next = desired.clone();
            let running = *self.running.read().await;
            let cancellation = self
                .pending_activation_guard
                .take()
                .unwrap_or_else(|| self.graph.startup_cancellation());
            // A failed owner-update drain retains successful-start evidence,
            // including manual starts with auto_start disabled.
            let activation = desired
                .components
                .iter()
                .filter(|node| {
                    let id = node.descriptor.id();
                    observed.components.get(id).map_or(
                        running && node.lifecycle.auto_start,
                        |state| {
                            matches!(
                                state.lifecycle,
                                ComponentLifecycle::Running | ComponentLifecycle::Starting
                            )
                            // The reconciliation retries it, and starts it
                            // again as it was asked to run.
                            || state.retried_by_reconciliation()
                                && (state.lifecycle_requested
                                    || running && node.lifecycle.auto_start)
                            // The object that did not take its update is
                            // built anew, and the new object runs as the
                            // component was asked to run.
                            || state.update_failed()
                                && updates.get(id).is_some_and(|update| {
                                    update.plan.mode == crate::graph::ComponentUpdateMode::Recreate
                                })
                                && (state.lifecycle_requested
                                    || running && node.lifecycle.auto_start)
                            || state.failure.is_none()
                                && (state.started
                                    && !state.lifecycle_requested
                                    && !current_bindings.activation_is_deferred(id)
                                    || running
                                        && node.lifecycle.auto_start
                                        && !state.lifecycle_requested
                                    || state.lifecycle_requested
                                        && !current_bindings.activation_is_deferred(id)
                                        && matches!(
                                            state.realization,
                                            RealizationState::Pending
                                                | RealizationState::Creating
                                                | RealizationState::Blocked
                                        ))
                        },
                    )
                })
                .map(|node| (node.descriptor.id().clone(), cancellation.clone()))
                .collect();
            // A component configured again is no longer being removed.
            let configured = |id: &ComponentId| {
                desired
                    .components
                    .iter()
                    .any(|node| node.descriptor.id() == id)
            };
            self.pending_deprovision.retain(|id| !configured(id));
            self.erased.retain(|id| !configured(id));
            self.reopened_erasures.retain(|id| !configured(id));
            let delete_owned_resources = self
                .runtime
                .prepare_owned_resource_deletion(&self.pending_deprovision)
                .await?;
            self.pending_realization = Some(PendingRealization {
                desired: next.clone(),
                deprovision: self.pending_deprovision.clone(),
                bindings: owners,
                request: Box::pin(async move {
                    request_control
                        .reconcile_components(
                            previous,
                            next,
                            bindings,
                            activation,
                            delete_owned_resources,
                            updates,
                        )
                        .await
                }),
            });
            // Accepted graph work remains owned even if stop interrupts this
            // wait. Do not keep the instance gate across constructors/startup.
            drop(lifecycle);
            let report = self
                .settle_realization()
                .await?
                .context("submitted reconciliation")?;
            status.resource_errors = resource_errors(&control.observed(), desired);
            if report.committed {
                status.applied = true;
                self.runtime.forget_removed_logs(&current_bindings).await?;
            } else {
                anyhow::bail!("component transition did not commit: {:?}", report.failures);
            }
            self.finish_ready_updates().await?;
            self.finish_directives().await?;
            self.protect(&public_control, configuration).await?;
            let last = if transition.is_some() || crossing {
                self.push_shares(full, true, true).await
            } else {
                Ok(())
            };
            isolated.and(last)?;
            self.finish_isolated(full).await?;
            let observed = control.observed();
            status.resource_errors = resource_errors(&observed, desired);
            status.topology_converged = status.resource_errors.is_empty()
                && self.current.pending_updates.is_empty()
                && graph_converged(desired, &observed, *self.running.read().await);
            Ok(())
        }
        .await;
        if let Err(error) = result {
            status.error = Some(drasi_contracts::ErrorChain(&error).to_string());
            status.topology_converged = false;
        }
        status
    }

    /// Resolves the references of the stored configuration with the values
    /// of this run, before the instance starts (3.10).
    ///
    /// When every value is unchanged nothing happens. Otherwise the new
    /// values are assessed as an apply would assess them: each changed
    /// component through its factory's update plan. An accepted change is
    /// stored, as a new revision whose references are unchanged, and applied
    /// before the start continues; a refused one refuses the start, naming
    /// the fields and their references.
    pub(super) async fn resolve_for_start(&mut self) -> Result<()> {
        anyhow::ensure!(
            !self.shutdown.load(Ordering::Acquire),
            "instance is shut down"
        );
        fn resolve(
            desired: &DesiredInstance,
            parameters: &BTreeMap<String, serde_json::Value>,
        ) -> Result<super::super::references::Resolution> {
            super::super::references::resolve(desired, parameters).map_err(|error| {
                anyhow::Error::new(error)
                    .context("the configuration's references do not resolve for this start")
            })
        }
        // Unchanged values need neither the store nor the graph.
        if resolve(&self.current.desired, &self.parameters)?
            .changed
            .is_empty()
        {
            return Ok(());
        }
        self.settle_realization().await?;
        self.refresh_committed().await?;
        let resolution = resolve(&self.current.desired, &self.parameters)?;
        if resolution.changed.is_empty() {
            return Ok(());
        }
        let fields = resolution
            .changed
            .iter()
            .map(|site| {
                format!(
                    "{} (`{}`)",
                    site.location(&self.current.desired.topology),
                    site.expression
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        let refused = |error: anyhow::Error| {
            error.context(format!(
                "this start resolves new values for {fields}, and the change they make is refused"
            ))
        };
        for proposed in &resolution.desired.topology.components {
            let ComponentConstruction::Factory(specification) = &proposed.construction else {
                continue;
            };
            let unchanged = self
                .current
                .desired
                .topology
                .components
                .iter()
                .any(|current| current == proposed);
            if let (false, Some(factory)) =
                (unchanged, self.factories.get(&specification.implementation))
            {
                factory.validate(specification).map_err(refused)?;
            }
        }
        let request = self.store.new_request_id().await?;
        self.commit_prepared(
            self.current.revision,
            request,
            resolution.desired,
            None,
            Vec::new(),
            None,
            &BTreeMap::new(),
        )
        .await
        .map_err(refused)?;
        let status = self.reconcile().await.map_err(refused)?;
        match status.error {
            Some(error) => Err(refused(anyhow::anyhow!(error))),
            None => Ok(()),
        }
    }

    pub(super) async fn reconcile(&mut self) -> Result<ManagementStatus> {
        self.reconcile_cancellable(self.graph.startup_cancellation())
            .await
    }

    pub(super) async fn reconcile_cancellable(
        &mut self,
        mut cancellation: crate::graph::instance::StartupCancellation,
    ) -> Result<ManagementStatus> {
        let result = cancellation
            .run(self.reconcile_active())
            .await
            .and_then(|result| result);
        if let Err(error) = &result {
            self.status.send_modify(|status| {
                status.reconciling = false;
                status.topology_converged = false;
                status.error = Some(drasi_contracts::ErrorChain(error).to_string());
            });
        }
        result
    }

    pub(super) async fn reconcile_active(&mut self) -> Result<ManagementStatus> {
        loop {
            anyhow::ensure!(
                !self.shutdown.load(Ordering::Acquire),
                "instance is shut down"
            );
            self.settle_realization().await?;
            self.refresh_committed().await?;
            let normalized = self.normalize_desired(self.current.desired.clone())?;
            if normalized != self.current.desired {
                let request = self.store.new_request_id().await?;
                // Binding names is a configuration write, not an in-memory restore
                // shortcut. Confirm this write before compiling any constructors.
                if let Err(error) = self
                    .commit_prepared(
                        self.current.revision,
                        request,
                        normalized.clone(),
                        None,
                        Vec::new(),
                        None,
                        &BTreeMap::new(),
                    )
                    .await
                {
                    if !self.confirmed.load(Ordering::Acquire) || self.current.desired != normalized
                    {
                        return Err(error);
                    }
                }
            }
            let graph = self.graph.clone();
            let lifecycle = graph.lifecycle.clone().lock_owned().await;
            self.refresh_committed().await?;
            if let Some(restored) = self.unbuilt_erasures().await? {
                let erasures = self.pending_deprovision.clone();
                let status = self.realize(&restored, lifecycle).await;
                self.pending_deprovision.extend(erasures);
                if status.error.is_some() {
                    self.status.send_replace(status.clone());
                    return Ok(status);
                }
                self.reopened_erasures.clear();
                continue;
            }
            self.reopened_erasures.clear();
            let desired = self.current.desired.clone();
            let status = self.realize(&desired, lifecycle).await;
            self.status.send_replace(status.clone());
            if status.error.is_some()
                || self.normalize_desired(self.current.desired.clone())? == self.current.desired
            {
                return Ok(status);
            }
        }
    }

    pub(super) async fn run(&mut self, mut receive: mpsc::Receiver<Command>) {
        let mut observations = self
            .graph
            .get()
            .await
            .ok()
            .map(|handle| handle.control().update_observations());
        // The graph's own retries (`spec/component_state.qnt`, RETRY_LIMIT):
        // while a failed component has a retry of the graph's own to come,
        // the driver reconciles again after a delay, and the controller
        // retries it. Each failure is retried once: a reconciliation that
        // did not retry it leaves the same failure, which is not retried
        // again.
        let mut own_retries = observations.clone();
        let mut own_retry: Option<std::pin::Pin<Box<tokio::time::Sleep>>> = None;
        let mut own_retries_made = BTreeMap::new();
        loop {
            let command = tokio::select! {
                command = receive.recv() => command,
                changed = async {
                    match &mut own_retries {
                        Some(own_retries) => own_retries.changed().await,
                        None => std::future::pending().await,
                    }
                }, if own_retry.is_none() => {
                    match changed {
                        Err(_) => own_retries = None,
                        Ok(()) => {
                            let due = own_retries
                                .as_ref()
                                .map(|own_retries| own_retries_due(&own_retries.borrow()))
                                .unwrap_or_default();
                            if !due.is_empty() && due != own_retries_made {
                                let attempt = due.values().map(|(retries, _)| *retries).min().unwrap_or(0);
                                own_retry = Some(Box::pin(tokio::time::sleep(
                                    drasi_contracts::runtime::reconnect::delay(
                                        OWN_RETRY_INITIAL,
                                        OWN_RETRY_MAX,
                                        attempt,
                                        None,
                                    ),
                                )));
                            }
                        }
                    }
                    continue;
                }
                () = async {
                    match &mut own_retry {
                        Some(delay) => delay.await,
                        None => std::future::pending().await,
                    }
                }, if own_retry.is_some() => {
                    own_retry = None;
                    let due = own_retries
                        .as_ref()
                        .map(|own_retries| own_retries_due(&own_retries.borrow()))
                        .unwrap_or_default();
                    if !due.is_empty()
                        && due != own_retries_made
                        && !self.shutdown.load(Ordering::Acquire)
                    {
                        own_retries_made = due;
                        if let Err(error) = self.reconcile().await {
                            self.status.send_modify(|status| {
                                status.reconciling = false;
                                status.error =
                                    Some(drasi_contracts::ErrorChain(&error).to_string());
                            });
                        }
                    }
                    continue;
                }
                changed = async {
                    match &mut observations {
                        Some(observations) => observations.changed().await,
                        None => std::future::pending().await,
                    }
                }, if !self.current.pending_updates.is_empty() => {
                    if changed.is_err() { observations = None; }
                    if let Err(error) = self.finish_ready_updates().await {
                        self.status.send_modify(|status| {
                            status.error = Some(format!(
                                "accepted update completion is pending: {}",
                                drasi_contracts::ErrorChain(&error)
                            ));
                            status.topology_converged = false;
                        });
                    }
                    continue;
                }
            };
            let Some(command) = command else { break };
            match command {
                Command::NewRequestId(reply) => {
                    let result = if self.shutdown.load(Ordering::Acquire) {
                        Err(ManagementError::Closed.into())
                    } else if !self.confirmed.load(Ordering::Acquire) {
                        Err(ManagementError::ConfigurationUnconfirmed.into())
                    } else {
                        self.store.new_request_id().await
                    };
                    let _ = reply.send(result);
                }
                Command::Accept {
                    expected,
                    request,
                    operation,
                    activation,
                    reply,
                } => {
                    let previous = self.current.revision;
                    let result = self.accept(expected, request, operation).await;
                    let accepted = result.is_ok() || self.current.revision != previous;
                    let _ = reply.send(result);
                    if accepted {
                        self.pending_activation_guard = Some(activation);
                        if let Err(error) = self.reconcile().await {
                            log::error!(
                                "Accepted configuration is pending reconciliation: {error}"
                            );
                            self.status.send_modify(|status| {
                                status.reconciling = false;
                                status.error =
                                    Some(drasi_contracts::ErrorChain(&error).to_string());
                            });
                        }
                    }
                }
                Command::AcceptAuto {
                    expected,
                    request,
                    operation,
                    activation,
                    reply,
                } => {
                    let previous = self.current.revision;
                    let result = async {
                        // Obtaining an ID may expire older receipts: a
                        // request without one waits until acceptance is
                        // confirmed, as the store's IDs do.
                        anyhow::ensure!(
                            request.is_some() || self.confirmed.load(Ordering::Acquire),
                            ManagementError::ConfigurationUnconfirmed
                        );
                        self.refresh_committed().await?;
                        let request = match request {
                            Some(request) => request,
                            None => self.store.new_request_id().await?,
                        };
                        let expected = expected.unwrap_or(self.current.revision);
                        // What waits before and after the request
                        // (`lib/spec/graph_topology.qnt`, V1); a replay
                        // changes nothing, so it makes and clears nothing.
                        let was = crate::management::findings(&self.current.desired);
                        let receipt = self.accept(expected, request, operation).await?;
                        let findings = crate::management::Findings::from_waits(
                            was,
                            crate::management::findings(&self.current.desired),
                        );
                        Ok((receipt, findings))
                    }
                    .await;
                    let accepted = result.is_ok() || self.current.revision != previous;
                    let _ = reply.send(result);
                    if accepted {
                        self.pending_activation_guard = Some(activation);
                        if let Err(error) = self.reconcile().await {
                            self.status.send_modify(|status| {
                                status.reconciling = false;
                                status.error =
                                    Some(drasi_contracts::ErrorChain(&error).to_string());
                            });
                        }
                    }
                }
                Command::RestoreSnapshot {
                    name,
                    expected,
                    request,
                    reply,
                } => {
                    let previous = self.current.revision;
                    let was = crate::management::findings(&self.current.desired);
                    let snapshot = self.store.load_snapshot(&name).await;
                    let result = match snapshot {
                        Ok(Some(snapshot)) => {
                            // Check point 1 (5.5): the restored state is a
                            // whole proposed state like any other.
                            match normalize_for_store(snapshot.desired, self.guarantees).and_then(
                                |desired| {
                                    self.check_configuration(&desired)?;
                                    Ok(desired)
                                },
                            ) {
                                Ok(desired) => {
                                    self.commit_prepared(
                                        expected,
                                        request,
                                        desired,
                                        None,
                                        Vec::new(),
                                        None,
                                        &BTreeMap::new(),
                                    )
                                    .await
                                }
                                Err(error) => Err(error),
                            }
                        }
                        Ok(None) => Err(anyhow::anyhow!("configuration snapshot does not exist")),
                        Err(error) => Err(error),
                    }
                    .map(|receipt| {
                        let findings = crate::management::Findings::from_waits(
                            was,
                            crate::management::findings(&self.current.desired),
                        );
                        (receipt, findings)
                    });
                    let accepted = result.is_ok() || self.current.revision != previous;
                    let _ = reply.send(result);
                    if accepted {
                        if let Err(error) = self.reconcile().await {
                            self.status.send_modify(|status| {
                                status.reconciling = false;
                                status.error =
                                    Some(drasi_contracts::ErrorChain(&error).to_string());
                            });
                        }
                    }
                }
                Command::Preview {
                    request,
                    expected,
                    request_id,
                    reply,
                } => {
                    let _ = reply.send(self.preview(request, expected, request_id).await);
                }
                Command::Reconcile(cancellation, reply) => {
                    let _ = reply.send(self.reconcile_cancellable(cancellation).await);
                }
                Command::ResolveForStart(reply) => {
                    let _ = reply.send(self.resolve_for_start().await);
                }
                Command::Register(factory, reply) => {
                    let result = if self.shutdown.load(Ordering::Acquire) {
                        Err(ManagementError::Closed.into())
                    } else if self
                        .factories
                        .get(&factory.descriptor().implementation)
                        .is_some_and(|registered| Arc::ptr_eq(registered, &factory))
                    {
                        Ok(())
                    } else {
                        self.factories
                            .register(factory)
                            .map_err(anyhow::Error::from)
                    };
                    let registered = result.is_ok();
                    if registered {
                        self.registered.send_replace(self.factories.clone());
                    }
                    let _ = reply.send(result);
                    if registered {
                        if let Err(error) = self.reconcile().await {
                            log::error!("New factory registered, but desired-state reconciliation failed: {error}");
                            self.status.send_modify(|status| {
                                status.reconciling = false;
                                status.error =
                                    Some(drasi_contracts::ErrorChain(&error).to_string());
                            });
                        }
                    }
                }
                Command::ConfigurationChanges(after, reply) => {
                    let result = self.store.configuration_changes(after).await;
                    let _ = reply.send(result);
                }
                Command::Receipt(id, reply) => {
                    let result = self.store.receipt(&id).await;
                    let _ = reply.send(result);
                }
                Command::Snapshot(name, reply) => {
                    let result = self.store.snapshot(&name).await;
                    let _ = reply.send(result);
                }
                Command::LoadSnapshot(name, reply) => {
                    let result = self.store.load_snapshot(&name).await;
                    let _ = reply.send(result);
                }
                Command::ListSnapshots(after, limit, reply) => {
                    let result = self.store.list_snapshots(after.as_deref(), limit).await;
                    let _ = reply.send(result);
                }
                Command::DeleteSnapshot(name, expected, reply) => {
                    let result = self.store.delete_snapshot(&name, expected).await;
                    let _ = reply.send(result);
                }
                Command::Close {
                    reply,
                    confirm_cleanup,
                } => {
                    let result = async {
                        if confirm_cleanup && self.shutdown.load(Ordering::Acquire) {
                            // Earlier admitted commands may have retained owners
                            // after the shutdown caller's processing check.
                            let graph = self.graph.shutdown_completion().await?;
                            let adapters = self.runtime.shutdown_completion().await;
                            anyhow::ensure!(
                                graph == crate::ShutdownCompletion::Complete
                                    && adapters == crate::ShutdownCompletion::Complete,
                                crate::DrasiError::invalid_state(
                                    "Instance shutdown cleanup remains unconfirmed"
                                )
                            );
                        }
                        self.store.close().await
                    }
                    .await;
                    let closed = result.is_ok();
                    if closed {
                        self.remove_temporary();
                    }
                    let _ = reply.send(result);
                    if closed {
                        return;
                    }
                }
            }
        }
        // Unbounded: the store stays owned until cleanup succeeds.
        for attempt in 0u32.. {
            let retry_delay = drasi_contracts::runtime::reconnect::delay(
                CLEANUP_RETRY_INITIAL,
                CLEANUP_RETRY_MAX,
                attempt,
                None,
            );
            match self.graph.shutdown().await {
                Ok(_) => match self.store.close().await {
                    Ok(()) => {
                        self.remove_temporary();
                        break;
                    }
                    Err(error) => log::error!(
                        "Closing dropped configuration session failed; ownership retained, retry in {retry_delay:?}: {chain_error}", chain_error = drasi_contracts::ErrorChain(&error)
                    ),
                },
                Err(error) => log::error!(
                    "Dropped managed instance retains store ownership until cleanup succeeds; retry in {retry_delay:?}: {chain_error}", chain_error = drasi_contracts::ErrorChain(&error)
                ),
            }
            tokio::time::sleep(retry_delay).await;
        }
    }
}
