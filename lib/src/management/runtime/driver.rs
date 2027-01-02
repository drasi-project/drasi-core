// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The management driver task: it owns the configuration store and applies accepted definitions to the instance graph.

use futures::{stream::FuturesUnordered, StreamExt as _};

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
/// the retries the graph made and the time of its failure; None for the count of a removal that
/// only the store of the graph held up, because it is no retry. So is each whose object is still to
/// get one of `updates`: its change has ended before that, at a time limit. One that works and
/// was given the update is still to answer, and no pass helps it.
///
/// The third value is the update for which the component is to get another object. A pass leaves
/// the retry out for the exchange with that one, and it is due again when that does not come.
fn own_retries_due(
    publication: &crate::graph::GraphRegistrySnapshot,
    updates: &[AcceptedComponentUpdate],
) -> BTreeMap<ComponentId, (Option<u32>, chrono::DateTime<chrono::Utc>, Option<Arc<str>>)> {
    use crate::graph::LifecycleState::{Blocked, Disposing, Failed, Running, Stopped, Stopping};
    let observed = &publication.observed;
    let is_left = |update: &&AcceptedComponentUpdate| {
        let component = observed.components.get(&update.component_id);
        let can_get_it = component.is_some_and(|component| match component.state() {
            Stopped | Blocked | Failed | Running => true,
            Stopping => component.clean_up_failed(),
            // The state after this one is published too.
            _ => false,
        });
        let object = publication.new_objects.get(&update.component_id);
        let to_answer = publication.to_answer.get(&update.component_id);
        can_get_it
            && object.is_none_or(|object| object.switches_to.is_none())
            && to_answer.is_none_or(|given| **given != *update.operation_id)
            && crate::lib_core::api::goes_on_with(publication, update)
    };
    let left = updates.iter().filter(is_left);
    let left: BTreeSet<_> = left.map(|update| &update.component_id).collect();
    // A removal that nothing holds up any more: the store of the graph has failed, and the failure
    // of the clean-up with it (LG4). It is so since the graph began anew.
    let can_leave = |component: &crate::graph::ObservedComponent| {
        let leaves = component.state() == Disposing && component.failure.is_none();
        observed.began_anew.filter(|_| leaves)
    };
    let is_due = |component| observed.own_retry_due(component) || can_leave(component).is_some();
    observed
        .components
        .iter()
        .filter(|(id, component)| is_due(component) || left.contains(id))
        .map(|(id, component)| {
            let can_leave = can_leave(component);
            let failed = component.failure.as_ref().map(|failure| failure.timestamp);
            let since = failed.or(can_leave).unwrap_or(component.transition_time);
            let retries = can_leave.is_none().then_some(component.retries);
            let object = publication
                .new_objects
                .get(id)
                .filter(|object| object.under_way);
            let comes = object.and_then(|object| object.switches_to.clone());
            (id.clone(), (retries, since, comes))
        })
        .collect()
}

pub(super) struct Driver {
    /// The configuration that is used, and what a request is planned against.
    pub(super) basis: Basis,
    /// The same, as a read sees it while a turn has the driver ([`Self::publish`]).
    pub(super) published: watch::Sender<Arc<Basis>>,
    /// The component types of the basis, for who must not hold the graph.
    pub(super) component_types: watch::Sender<ComponentTypeRegistry>,
    pub(super) running: Arc<RwLock<bool>>,
    pub(super) shutdown: Arc<AtomicBool>,
    /// The store of the host until the keeping ends, and then the configuration in memory. Each
    /// reader of the configuration has this one.
    pub(super) store: Arc<KeepingSession>,
    pub(super) pending_realization: Option<PendingRealization>,
    /// The components that the graph gets only to erase what they have left.
    pub(super) erasures: Erasures,
    /// The components whose last change says that it stops at once (P5), as long as the graph
    /// has something of that change to do. It also holds for each reader that loses one of them.
    pub(super) at_once: BTreeSet<ComponentId>,
    /// How the change that is being accepted stops the components that it changes, until it is
    /// known whether the store has the change.
    pub(super) ways: Option<Ways>,
    /// The components that wait for a removal whose clean-up failed for good, as the last pass
    /// of the graph said ([`ManagementStatus::waiting`]).
    pub(super) waiting: BTreeSet<ComponentId>,
    pub(super) pending_activation_guard: Option<crate::graph::instance::StartupCancellation>,
    pub(super) desired: watch::Sender<CommittedConfiguration>,
    pub(super) status: watch::Sender<ManagementStatus>,
    pub(super) confirmed: Arc<AtomicBool>,
    /// The configuration the isolation groups last applied, in this run.
    pub(super) isolated_applied: Option<DesiredInstance>,
    /// Whether [`Self::match_with_plugins`] has run in this program.
    pub(super) is_matched: bool,
    /// The all-or-nothing change that is open.
    pub(super) open: Option<OpenState>,
    /// When the driver looks by itself whether a change is open: at the end of the time limit
    /// of an all-or-nothing request that is being accepted, or whose acceptance the store did
    /// not confirm, and at once after a put-back that was written on the way to other work.
    pub(super) look_at: Option<tokio::time::Instant>,
    /// The all-or-nothing change that the graph has. It can still go back from one when the
    /// next is open.
    pub(super) in_the_graph: Option<super::open_change::InTheGraph>,
    /// The operations of a put-back that the graph has still to carry out. It has its own
    /// updates for them, so they are not among those that it is given.
    pub(super) owed: BTreeSet<String>,
    /// When a step of the open change that did not go can be taken again, and how often it was
    /// tried.
    pub(super) again: Option<tokio::time::Instant>,
    pub(super) tries: u32,
    /// Values of references are looked up when the graph takes a configuration again.
    pub(super) values_are_due: bool,
}

/// How a change stops the components that it changes (P5).
pub(super) struct Ways {
    pub(super) at_once: BTreeSet<ComponentId>,
    drain: BTreeSet<ComponentId>,
}

/// What a request makes of the configuration.
#[derive(Default)]
pub(super) struct Proposal {
    pub(super) desired: DesiredInstance,
    pub(super) creation: Option<AcceptedComponentCreation>,
    pub(super) directives: Vec<ChangeDirective>,
    pub(super) owner: Option<String>,
    pub(super) mode: RequestMode,
    /// The parent of a child instance says for each component how it stops, and not for the
    /// request: these stop at once.
    pub(super) at_once: Option<BTreeSet<ComponentId>>,
    /// Whether it stores values of references that are used already
    /// ([`Basis::has_values_to_store`]).
    pub(super) stores_values: bool,
    /// Whether the instance keeps its configuration on disk no longer from its acceptance on
    /// ([`Basis::ends_the_keeping`]).
    pub(super) ends_the_keeping: bool,
}

pub(super) struct PendingRealization {
    pub(super) desired: DesiredTopology,
    pub(super) request: BoxFuture<'static, GraphResult<ReconciliationReport>>,
}

/// `configuration` as the graph gets it, with the component types that it can use.
pub(super) fn compiled(
    configuration: &DesiredInstance,
    component_types: ComponentTypeRegistry,
) -> (DesiredTopology, TopologyBindings) {
    let mut topology = configuration.topology.clone();
    topology.awaiting = crate::management::awaited_parts(configuration);
    topology.beginnings = crate::management::beginnings::of(configuration);
    topology.log = crate::management::log_of(configuration.graph.as_ref());
    topology.resolve_required_relationships();
    let bindings = TopologyBindings {
        component_types,
        deferred_management_validation: true,
        defer_activation: true,
        ..Default::default()
    };
    (topology, bindings)
}

/// Whether the graph can take the same configuration later.
fn is_only_early(error: &anyhow::Error) -> bool {
    let error = error.downcast_ref::<GraphError>();
    error.is_some_and(GraphError::is_only_early)
}

/// An error when a part of the change came too early, before or after the commit.
pub(super) fn all_in_time(report: &ReconciliationReport) -> Result<()> {
    let mut causes = report.failures.iter().map(|failure| &failure.cause);
    match causes.find(|cause| cause.is_only_early()).cloned() {
        Some(cause) => Err(GraphError::Reported { cause }.into()),
        None => Ok(()),
    }
}

impl Driver {
    /// Shows the basis to the reads that are answered while a turn has the driver.
    fn publish(&self) {
        self.published.send_replace(Arc::new(self.basis.clone()));
        self.component_types
            .send_replace(self.basis.component_types.clone());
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
                    committed.revision >= self.basis.stored.revision,
                    "configuration store regressed its committed revision"
                );
                anyhow::ensure!(
                    committed.revision != self.basis.stored.revision
                        || committed.desired == self.basis.stored.desired,
                    "configuration store changed desired state without advancing its revision"
                );
                normalize_for_store(committed.desired.clone(), self.basis.keeps())
                    .context("invalid persisted desired configuration")?;
                let mut updating = BTreeSet::new();
                let mut operations = BTreeSet::new();
                for pending in &committed.pending_updates {
                    // An open change leaves the updates from before it as they are.
                    let open = committed.open_change();
                    match (pending.validate(&committed.desired), open) {
                        (Err(_), Some(open)) => pending.validate(&open.previous)?,
                        (validated, _) => validated?,
                    }
                    anyhow::ensure!(
                        (updating.insert(pending.component_id.clone())
                            || open.is_some()
                            || self.owed.contains(&pending.operation_id))
                            && operations.insert(pending.operation_id.clone()),
                        "configuration store duplicated an accepted update"
                    );
                    if committed.revision == self.basis.stored.revision {
                        anyhow::ensure!(self.basis.stored.pending_updates.contains(pending),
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
        let changed = self.basis.stored.revision != committed.revision;
        let mut ways = self.ways.take().filter(|_| changed);
        let is_open = committed.open_change().is_some();
        let was_open = self.basis.current.open_change().is_some();
        let (opens, is_put_back) = (is_open && !was_open, was_open && !is_open && changed);
        let ends = was_open && !is_open && !changed;
        let mut of_the_open_change = None;
        if opens {
            of_the_open_change = ways.take();
        } else if ends {
            // What the change removes goes now.
            ways = self.open.as_mut().and_then(|open| open.ways.take());
        }
        if let Some(ways) = ways {
            self.takes_over(ways);
        }
        let desired = match changed && !is_put_back {
            // The new configuration was made from the form that was used, so it is the form
            // that is used now.
            true => Some(normalize_for_store(
                committed.desired.clone(),
                self.basis.keeps(),
            )?),
            false => None,
        };
        if ends || changed && !is_open && !is_put_back {
            self.drop_replaced_value_updates(&committed);
        }
        let over = self.basis.current.open_change();
        if let Some(over) = over.filter(|_| ends || is_put_back) {
            let revision = over.revision;
            self.is_over(revision, is_put_back);
        }
        if ends && std::mem::take(&mut self.basis.has_values_to_store) {
            // The configuration of the change has the values from before that start.
            self.values_are_due = true;
        }
        let pending_updates = self.updates_in_use(&committed);
        let current = Arc::make_mut(&mut self.basis.current);
        let before = current.open.take();
        match (desired, before) {
            (Some(desired), _) if opens => {
                let previous = std::mem::replace(&mut current.desired, desired);
                current.open = Some(Box::new(crate::management::OpenChange {
                    revision: committed.revision,
                    previous,
                }));
            }
            (Some(desired), _) => {
                let losing =
                    crate::definition::losing_a_store_in_memory(&current.desired, &desired);
                self.basis.losing_their_store.extend(losing);
                current.desired = desired;
                self.basis.has_values_to_store = false;
            }
            (None, Some(before)) if is_put_back => current.desired = before.previous,
            (None, before) => current.open = before.filter(|_| is_open),
        }
        current.revision = committed.revision;
        self.basis.losing_their_store.retain(|id| {
            let mut updates = pending_updates.iter();
            updates.any(|update| &update.component_id == id)
        });
        current.pending_updates = pending_updates;
        if is_open {
            // What the open change asks for is not done yet.
            let still = &committed.pending_directives;
            current.pending_directives.retain(|it| still.contains(it));
        } else {
            let directives = committed.pending_directives.iter();
            let directives = directives.filter(|it| !self.owed.contains(&it.operation_id));
            current.pending_directives = directives.cloned().collect();
        }
        if opens || !is_open {
            self.opened(&committed, of_the_open_change);
        }
        self.basis.stored = Arc::new(committed);
        self.publish();
        self.desired
            .send_replace(self.basis.current.as_ref().clone());
        let was_confirmed = self.confirmed.swap(true, Ordering::AcqRel);
        if (opens || is_put_back) && was_confirmed {
            // The graph has the configuration from before the change, and goes on as it is.
            let revision = self.basis.current.revision;
            self.status.send_modify(|status| {
                status.revision = revision;
                status.open_change = is_open.then_some(revision);
                if is_put_back {
                    // The put-back is written, so an error about writing it is over, and the
                    // reconcile of the adopted revision is still to come.
                    status.reconciling = true;
                    status.error = None;
                }
            });
        } else if changed || ends || !was_confirmed {
            self.pending();
        }
        Ok(())
    }

    /// The last change of a component says how it stops.
    fn takes_over(&mut self, ways: Ways) {
        self.at_once.retain(|id| !ways.drain.contains(id));
        self.at_once.extend(ways.at_once);
    }

    /// Forgets the updates of values that a new revision replaces: it changes the component
    /// again, plans its update, or removes it.
    fn drop_replaced_value_updates(&mut self, committed: &CommittedConfiguration) {
        if self.basis.value_updates.is_empty() {
            return;
        }
        let goes_on = |update: &AcceptedComponentUpdate| {
            let proposed = &update.proposed;
            let mut components = committed.desired.topology.components.iter();
            let mut planned = committed.pending_updates.iter();
            let stays = components.any(|it| {
                matches!(&it.construction, ComponentConstruction::Factory(it) if it == proposed)
            });
            stays && !planned.any(|it| it.component_id == update.component_id)
        };
        let updates = self.basis.current.pending_updates.iter();
        let kept: BTreeSet<&String> = updates
            .filter(|update| goes_on(update))
            .map(|update| &update.operation_id)
            .collect();
        self.basis.value_updates.retain(|id, _| kept.contains(id));
    }

    /// Takes updates of values that the graph has completed out of what it has still to do.
    pub(super) fn forget_value_updates(
        &mut self,
        completed: &[crate::management::ComponentUpdateCompletion],
    ) {
        for completed in completed {
            self.basis.value_updates.remove(&completed.operation_id);
        }
        let current = Arc::make_mut(&mut self.basis.current);
        current.pending_updates.retain(|update| {
            let mut completed = completed.iter();
            !completed.any(|completed| completed.operation_id == update.operation_id)
        });
        self.publish();
        self.desired
            .send_replace(self.basis.current.as_ref().clone());
    }

    /// What the graph has still to update when the store has `committed`: the incomplete
    /// updates there, each from the recipe that was used when it was planned (the journal has
    /// the stored form of that recipe), without those of an open change, and the updates that
    /// only this process knows.
    fn updates_in_use(&self, committed: &CommittedConfiguration) -> Vec<AcceptedComponentUpdate> {
        let in_use = |update: &AcceptedComponentUpdate| {
            let mut known = self.basis.current.pending_updates.iter();
            if let Some(known) = known.find(|it| it.operation_id == update.operation_id) {
                return known.clone();
            }
            let mut update = update.clone();
            let mut components = self.basis.current.desired.topology.components.iter();
            let used = components.find(|it| it.descriptor.id() == &update.component_id);
            if let Some(ComponentConstruction::Factory(used)) = used.map(|it| &it.construction) {
                update.current = used.clone();
            }
            update
        };
        let values = &self.basis.value_updates;
        let known = &self.basis.current.pending_updates;
        let is_open = committed.open_change().is_some();
        let stored = committed.pending_updates.iter().filter(|update| {
            let is_known = known
                .iter()
                .any(|it| it.operation_id == update.operation_id);
            let mut replaced = values.values().flatten();
            (is_known || !is_open)
                && !self.owed.contains(&update.operation_id)
                && !replaced.any(|it| it.operation_id == update.operation_id)
        });
        let mut updates: Vec<_> = stored.map(in_use).collect();
        let of_values = known.iter();
        updates.extend(
            of_values
                .filter(|update| values.contains_key(&update.operation_id))
                .cloned(),
        );
        updates.sort_by(|left, right| left.component_id.cmp(&right.component_id));
        updates
    }

    pub(super) async fn refresh_committed(&mut self) -> Result<()> {
        let is_putting_back = self.is_putting_back();
        if is_putting_back {
            // The store has to have the put-back first; its first cause counts.
            let reason = drasi_contracts::configuration_change::PutBackReason::TimeLimit;
            if let Err(error) = Box::pin(self.put_back(reason)).await {
                // The change is known to be open still, or nothing is known.
                anyhow::ensure!(self.confirmed.load(Ordering::Acquire), error);
            }
        }
        let committed = match self.store.load().await {
            Ok(committed) => committed,
            Err(error) => {
                self.unconfirmed(&error);
                return Err(error.context("configuration state could not be confirmed"));
            }
        };
        self.validate_committed(&committed)?;
        // An update is recorded as complete without a new revision. One that is gone with a new
        // revision was replaced, or it is void because its change was put back.
        let is_recorded = committed.revision == self.basis.stored.revision;
        let completed: Vec<_> = self
            .basis
            .current
            .pending_updates
            .iter()
            .filter(|old| is_recorded && !self.basis.value_updates.contains_key(&old.operation_id))
            .filter(|old| {
                !committed.pending_updates.iter().any(|pending| {
                    pending.component_id == old.component_id
                        && pending.operation_id == old.operation_id
                })
            })
            .map(crate::management::AcceptedComponentUpdate::completion)
            .collect();
        if !completed.is_empty() {
            self.basis
                .graph
                .get()
                .await?
                .control()
                .management_control()
                .confirm_updates(completed)
                .await?;
        }
        self.adopt_committed(committed)?;
        if is_putting_back && self.open.is_none() {
            // The graph goes on with the configuration that is accepted again.
            self.look_at = Some(tokio::time::Instant::now());
        }
        Ok(())
    }

    /// Removes this run's temporary content, once nothing uses it.
    fn remove_temporary(&self) {
        if let Some(area) = &self.basis.temporary.area {
            if let Err(error) = area.remove() {
                log::warn!("{}", drasi_contracts::ErrorChain(&error));
            }
        }
    }

    pub(super) fn pending(&self) {
        self.status.send_replace(ManagementStatus {
            revision: self.basis.current.revision,
            open_change: self.basis.current.open_change().map(|open| open.revision),
            persistence: self.basis.persistence,
            reconciling: true,
            error: None,
            applied: false,
            waits_for_a_clean_up: false,
            waiting: BTreeSet::new(),
            erasing: BTreeSet::new(),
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
        proposal: Proposal,
    ) -> Result<AcceptanceReceipt> {
        let Proposal {
            mut desired,
            creation,
            directives,
            owner,
            mode,
            at_once,
            stores_values,
            ends_the_keeping,
        } = proposal;
        anyhow::ensure!(
            !request.is_empty() && request.len() <= 1024,
            "request ID must contain 1..=1024 bytes"
        );
        anyhow::ensure!(
            !self.shutdown.load(Ordering::Acquire),
            "instance is shut down"
        );
        self.settle_realization().await?;
        let _lifecycle = self.access_to_the_instance().await?;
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
        if let Some(receipt) = &prior_receipt {
            super::prepare::has_the_mode(receipt, mode)?;
        }
        let retry = prior_receipt.is_some();
        if !retry {
            for node in &desired.topology.components {
                anyhow::ensure!(
                    !matches!(node.construction, ComponentConstruction::External { .. }),
                    "opaque component {} is unavailable for reconstruction",
                    node.descriptor.id()
                );
            }
        }
        self.basis
            .gives_the_beginnings(&mut desired, &directives, retry);
        let change = match &prior_receipt {
            Some(receipt) => receipt.change.clone(),
            None => {
                if expected != self.basis.current.revision {
                    return Err(ManagementError::RevisionConflict {
                        expected,
                        actual: self.basis.current.revision,
                    }
                    .into());
                }
                // Also a request that changes nothing (rule 53).
                if let Some(open) = self.basis.current.open_change() {
                    let revision = open.revision;
                    return Err(ManagementError::ChangeInProgress { revision }.into());
                }
                let updates = self
                    .basis
                    .plan_updates(&desired, &request, &directives)
                    .await?
                    .updates;
                let change = match stores_values && self.basis.stored.desired != desired {
                    true => Some(crate::management::journal::change_between(
                        &self.basis.stored,
                        &desired,
                        &request,
                        &updates,
                        directives,
                    )?),
                    false => self
                        .basis
                        .change_to(&desired, &request, &updates, directives)?,
                };
                change.map(|change| ConfigurationChange {
                    owner,
                    mode: mode.change_mode(),
                    ..change
                })
            }
        };
        let control = self.basis.graph.get().await?.control();
        check_instance_ownership(&control, &self.what_the_graph_can_have(), &desired)?;
        anyhow::ensure!(
            super::super::declarations::identities(&desired)
                .iter()
                .all(|node| node.id.as_str() != self.basis.instance_id),
            "instance identity is reserved"
        );
        // A request that changes nothing leaves the stored form as it is.
        let desired = match &change {
            None if desired == self.basis.current.desired => self.basis.stored.desired.clone(),
            _ => desired,
        };
        let accepted = match &change {
            Some(change) if !retry => crate::management::journal::accepted_updates(change)?,
            _ => Vec::new(),
        };
        self.look_at = match (&change, mode.all_or_nothing) {
            (Some(_), Some(limit)) if !retry => Some(super::open_change::end_of(limit)),
            _ => None,
        };
        let accepts = change.as_ref().filter(|_| !retry);
        self.ways = accepts.map(|change| {
            let stops_at_once = |id: &ComponentId| match &at_once {
                Some(at_once) => at_once.contains(id),
                None => mode.stop == ChangeStop::StopAtOnce,
            };
            let changed = self.basis.changed_by(change).into_iter();
            let (at_once, drain) = changed.partition(stops_at_once);
            Ways { at_once, drain }
        });
        let (creation_of, change_of) = (creation.as_ref(), change.as_ref());
        let result = if ends_the_keeping && !retry {
            // The store is confirmed, so it has everything from before this request. It gets
            // no write for the request: until this returns nothing has changed anywhere, and
            // then every reader of the configuration has the one in memory.
            let store = self.store.clone();
            let ended = store.commit_and_end(expected, &request, &desired, creation_of, change_of);
            ended.await
        } else {
            let store = &self.store;
            let written = store.commit(expected, &request, &desired, creation_of, change_of);
            written.await
        };
        self.takes_over_the_persistence();
        // Also resolves a backend error after a commit: never roll memory
        // backward or assume an uncertain commit was a rejection.
        let committed = match self.store.load().await {
            Ok(committed) => committed,
            Err(error) => {
                self.unconfirmed(&error);
                if self.look_at.is_some() {
                    // A change that can be open is prepared as soon as the store says so.
                    self.tries_again();
                }
                return Err(error.context("configuration state could not be confirmed"));
            }
        };
        if let Ok(receipt) = &result {
            // One from before the keeping ended says how it was accepted then.
            let first = prior_receipt.as_ref().map(|receipt| receipt.durable);
            let is_durable = first.unwrap_or(self.basis.keeps());
            if receipt.request_id != request
                || receipt.creation != creation
                || receipt.change != change
                || receipt.durable != is_durable
                || receipt.revision > committed.revision
                || receipt.revision == committed.revision && committed.desired != desired
                || accepted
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
        if result.is_ok() && self.open.is_none() {
            self.pending();
        }
        result
    }

    /// Takes over where the store keeps the configuration now. The status has it before the new
    /// revision is published, so nobody reads that revision as one that is kept. The status
    /// tells it with the revision.
    fn takes_over_the_persistence(&mut self) {
        let persistence = self.store.persistence();
        self.basis.persistence = persistence;
        self.status.send_if_modified(|status| {
            status.persistence = persistence;
            false
        });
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
        if let Some(report) = result.as_ref().ok().filter(|report| report.committed) {
            // What waits is not carried out yet, so the next reconcile gives it again.
            let has = report.has.as_deref().unwrap_or(&pending.desired).clone();
            let ours = [&*self.basis.applied, &pending.desired];
            let applied = what_is_ours(has, ours);
            self.basis.applied = Arc::new(applied);
            self.publish();
        }
        result.map(Some).map_err(Into::into)
    }

    /// Releases each object that the program supplied and that no component has any more: one
    /// of a request that was refused or repeated, and one of a component that is gone, which
    /// the graph never built when the object is still here. An answer of the store that did
    /// not come leaves them, until it is known what the configuration is.
    pub(super) fn release_objects(&mut self) {
        if self.basis.supplied.is_empty() || !self.confirmed.load(Ordering::Acquire) {
            return;
        }
        let current = &self.basis.current;
        let previous = current.open_change().map(|open| &open.previous.topology);
        let pending = self.pending_realization.as_ref();
        let topologies = [&current.desired.topology, &*self.basis.applied]
            .into_iter()
            .chain(previous)
            .chain(pending.map(|pending| &pending.desired));
        let components = topologies.flat_map(|topology| &topology.components);
        let used: BTreeSet<ImplementationIdentity> = components
            .filter_map(|component| match &component.construction {
                ComponentConstruction::Factory(it) => Some(it.implementation.clone()),
                ComponentConstruction::External { .. } => None,
            })
            .collect();
        if self.basis.release_other_objects(&used) {
            self.publish();
        }
    }

    pub(super) fn effective_types(
        &self,
    ) -> impl std::future::Future<Output = Result<ComponentTypeRegistry>> + Send + 'static {
        let publication = self
            .basis
            .runtime
            .control()
            .map(|control| control.registry_snapshot());
        let mut component_types = self.basis.component_types.clone();
        async move {
            let publication = publication?;
            let mut published = ComponentTypeRegistry::default();
            for specification in publication.desired.specifications.values() {
                if published.get(&specification.implementation).is_none() {
                    if let Some(component_type) =
                        publication.component_type(&specification.implementation)
                    {
                        published.insert(component_type)?;
                    }
                }
            }
            component_types.merge(published)?;
            Ok(component_types)
        }
    }

    /// Adds to `bindings` how each resource of `desired` is made that the graph does not have,
    /// or that a change of its recipe reaches. The graph has `old` and `observed`.
    pub(super) fn bind_resources(
        &self,
        desired: &DesiredTopology,
        old: &DesiredTopology,
        observed: &ObservedGraph,
        bindings: &mut TopologyBindings,
    ) {
        let mut changed_resources = BTreeSet::new();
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
                    resolver: self.basis.resolver.clone(),
                    instance_id: self.basis.instance_id.clone(),
                    graph_id: desired.graph_id.clone(),
                    specification: resource.clone(),
                    entry: configuration.clone(),
                    temporary: Some(self.basis.temporary.clone()),
                    application_stores: Some(self.basis.application_stores.clone()),
                }),
            );
        }
    }

    /// Gives the graph the configuration, and beside it what it gets only to erase, with those
    /// that `comes` names. The second value says that the next pass goes on at once: without
    /// removals that failed for good, or with a component that the configuration has again.
    pub(super) async fn realize(
        &mut self,
        configuration: &DesiredInstance,
        comes: &BTreeSet<ComponentId>,
        lifecycle: tokio::sync::OwnedMutexGuard<crate::graph::instance::InstanceLifecycle>,
    ) -> (ManagementStatus, bool) {
        // This is the look that was to come later. One that comes too early again says so.
        self.again = None;
        let mut goes_on = false;
        let mut status = ManagementStatus {
            revision: self.basis.current.revision,
            open_change: self.basis.current.open_change().map(|open| open.revision),
            persistence: self.basis.persistence,
            reconciling: false,
            applied: false,
            waits_for_a_clean_up: false,
            waiting: BTreeSet::new(),
            erasing: BTreeSet::new(),
            topology_converged: false,
            error: None,
            resource_errors: BTreeMap::new(),
        };
        let was = self.status.borrow().clone();
        if !was.applied {
            // It can take two passes, and the graph is Changing between them (P12).
            self.status.send_modify(|status| status.reconciling = true);
        }
        let full = configuration;
        let result: Result<()> = async {
            // The graph runs the instance's own share; each isolation group
            // runs its share in its child instance (4.6). The children go
            // first: a link they stop using is removed while its other end
            // still runs here, and a link they start using waits for its
            // other end here.
            let local = self.local_share(full)?;
            let transition = self.transition(full);
            let isolated = self
                .push_shares(transition.as_ref().unwrap_or(full), transition.is_none())
                .await;
            let configuration = &local;
            let handle = self.basis.graph.get().await?;
            let public_control = handle.control();
            // The published state read below shows what was asked before.
            public_control.caught_up().await?;
            check_instance_ownership(
                &public_control,
                &self.what_the_graph_can_have(),
                configuration,
            )?;
            let control = public_control.management_control();
            let actual = control.desired_snapshot();
            let old = actual.select(GraphSelection::All)?;
            let observed = control.observed();
            let component_types = self.effective_types().await?;
            let (desired, mut bindings) = compiled(configuration, component_types);
            let desired = &desired;
            let next = self.with_erasures(desired, comes)?;
            // The graph erases what it has. An open erase of another one has a step of its own.
            let mut leaves = self.to_erase();
            leaves.retain(|id| old.has_component(id) && !next.has_component(id));
            let updates = self.update_bindings(desired).await?;
            self.bind_resources(&next, &old, &observed, &mut bindings);
            let request_control = control.clone();
            let at_once = self.at_once.clone();
            let current_bindings = control.registry_snapshot();
            let previous = self.basis.applied.as_ref().clone();
            let activation = self
                .pending_activation_guard
                .take()
                .unwrap_or_else(|| self.basis.graph.startup_cancellation());
            self.pending_realization = Some(PendingRealization {
                desired: next.clone(),
                request: Box::pin(async move {
                    request_control
                        .reconcile_cutting(
                            [previous, next],
                            bindings,
                            Some(activation),
                            leaves,
                            updates,
                            at_once,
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
            let in_time = all_in_time(&report);
            if report.committed {
                status.waiting = report.waiting;
                // What the graph gets only to erase is no part of the configuration.
                status.waiting.retain(|id| desired.has_component(id));
                self.waiting.clone_from(&status.waiting);
                goes_on = report.brings_them_next;
                self.has_made_the_pass(comes, &control);
                status.applied = status.waiting.is_empty();
                status.waits_for_a_clean_up = !status.applied;
                self.basis
                    .runtime
                    .forget_removed_logs(&current_bindings)
                    .await?;
            } else if report.waits_for_a_clean_up() {
                // The failure is at its component, and the graph says what comes next.
                log::debug!("The change waits for a clean-up: {:?}", report.failures);
                goes_on = report.goes_on_without_them;
                // What was carried out before still is, when only an erase has failed.
                status.applied = was.applied && was.revision == status.revision;
                status.waits_for_a_clean_up = true;
                return Ok(());
            } else {
                in_time?;
                anyhow::bail!("component transition did not commit: {:?}", report.failures);
            }
            self.finish_ready_updates().await?;
            self.finish_directives().await?;
            self.forget_what_has_stopped();
            let last = if transition.is_some() {
                self.push_shares(full, true).await
            } else {
                Ok(())
            };
            isolated.and(last)?;
            self.finish_isolated(full).await?;
            // An object could not take its settings yet, for one.
            in_time?;
            // The status of this pass shows what the pass asked the controller to do.
            public_control.caught_up().await?;
            let observed = control.observed();
            status.resource_errors = resource_errors(&observed, desired);
            status.topology_converged = status.resource_errors.is_empty()
                && self.basis.current.pending_updates.is_empty()
                && graph_converged(desired, &observed, *self.running.read().await);
            Ok(())
        }
        .await;
        status.erasing = self.erasing();
        match result {
            // The change is accepted, so the graph looks at it again (P12). That has an end: each
            // time something was under way, and a hook has its limit.
            Err(error) if is_only_early(&error) => {
                log::info!("The graph looks at the configuration again: {error:#}");
                status.reconciling = true;
                self.tries_again();
                return (status, goes_on);
            }
            Err(error) => {
                status.error = Some(drasi_contracts::ErrorChain(&error).to_string());
                status.topology_converged = false;
            }
            Ok(()) => {}
        }
        if self.open.is_none() {
            self.tries = 0;
        }
        (status, goes_on)
    }

    /// A pass has committed: only a component with an update or a directive that is still to be
    /// done can be stopped for its change, and one that waits for the removal of another one. A
    /// change of a resource gives its users no update.
    fn forget_what_has_stopped(&mut self) {
        let current = &self.basis.current;
        let updates = current.pending_updates.iter().map(|it| &it.component_id);
        let directives = current.pending_directives.iter();
        let directives = directives.map(|it| &it.component_id);
        let to_do: BTreeSet<&ComponentId> = updates.chain(directives).collect();
        self.at_once
            .retain(|id| to_do.contains(id) || self.waiting.contains(id));
    }

    /// Resolves the references of the stored configuration with the values
    /// of this run, before the instance starts (3.10).
    ///
    /// When every value is unchanged nothing happens. Otherwise the new
    /// values are assessed as an apply would assess them: each changed
    /// component through its component type's update plan. An accepted change is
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
        if self.is_between() {
            self.values_are_due = true;
            return Ok(());
        }
        // Unchanged values need neither the store nor the graph.
        let used = |driver: &Self| {
            let used = driver.basis.current.for_the_graph();
            resolve(used, &driver.basis.parameters)
        };
        if used(self)?.changed.is_empty() && !self.basis.has_values_to_store {
            return Ok(());
        }
        self.settle_realization().await?;
        self.refresh_committed().await?;
        let resolution = used(self)?;
        let is_open = self.basis.current.open_change().is_some();
        let stores_values = self.basis.has_values_to_store && !is_open;
        if resolution.changed.is_empty() && !stores_values {
            return Ok(());
        }
        let fields = resolution
            .changed
            .iter()
            .map(|site| {
                format!(
                    "{} (`{}`)",
                    site.location(&self.basis.current.for_the_graph().topology),
                    site.expression
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        let values = match fields.is_empty() {
            true => "stores the values that an earlier start found".to_owned(),
            false => format!("resolves new values for {fields}"),
        };
        let refused = |error: anyhow::Error| {
            error.context(format!(
                "this start {values}, and the change they make is refused"
            ))
        };
        if is_open {
            let values = Box::pin(self.use_values(resolution.desired));
            values.await.map_err(refused)?;
        } else {
            let request = self.store.new_request_id().await?;
            let proposal = Proposal {
                desired: resolution.desired,
                stores_values,
                ..Proposal::default()
            };
            self.commit_prepared(self.basis.current.revision, request, proposal)
                .await
                .map_err(refused)?;
        }
        let activation = self.basis.graph.startup_cancellation();
        let status = self.reconcile_cancellable(activation).await;
        match status.map_err(refused)?.error {
            Some(error) => Err(refused(anyhow::anyhow!(error))),
            None => Ok(()),
        }
    }

    /// Uses `desired`, the configuration from before the open change with other values of its
    /// references, and stores nothing: the store takes only the put-back now.
    async fn use_values(&mut self, desired: DesiredInstance) -> Result<()> {
        let desired = normalize_for_store(desired, self.basis.keeps())?;
        let mut before = self.basis.clone();
        let current = Arc::make_mut(&mut before.current);
        if let Some(open) = current.open.take() {
            current.desired = open.previous;
        }
        let request = uuid::Uuid::new_v4().to_string();
        let updates = before.plan_updates(&desired, &request, &[]).await?.updates;
        let current = Arc::make_mut(&mut self.basis.current);
        for update in updates {
            let mut pending = current.pending_updates.iter();
            let earlier = pending.position(|it| it.component_id == update.component_id);
            let earlier = earlier.map(|index| current.pending_updates.remove(index).completion());
            // An earlier one of values gives its place on.
            let values = &mut self.basis.value_updates;
            let in_the_store = earlier.and_then(|earlier| {
                let its = values.remove(&earlier.operation_id);
                its.unwrap_or(Some(earlier))
            });
            values.insert(update.operation_id.clone(), in_the_store);
            current.pending_updates.push(update);
        }
        if let Some(open) = &mut current.open {
            open.previous = desired;
        }
        self.basis.has_values_to_store = true;
        self.publish();
        self.desired
            .send_replace(self.basis.current.as_ref().clone());
        Ok(())
    }

    /// Has the graph follow the configuration. What was accepted is carried out also when the
    /// instance stops meanwhile (`stop` in `lib/spec/drasilib_unit.qnt`).
    pub(super) async fn reconcile(&mut self) -> Result<ManagementStatus> {
        loop {
            let activation = self.basis.graph.startup_cancellation();
            match self.reconcile_cancellable(activation).await {
                Err(error) if self.is_interrupted(&error) => {}
                result => return result,
            }
        }
    }

    /// [`Self::reconcile`] for a start of the instance, which ends with an error when a stop
    /// interrupts it. The next turn has the graph follow the configuration then
    /// ([`Self::act_on_open_change`]).
    pub(super) async fn reconcile_cancellable(
        &mut self,
        mut cancellation: crate::graph::instance::StartupCancellation,
    ) -> Result<ManagementStatus> {
        let result = cancellation
            .run(self.reconcile_active())
            .await
            .and_then(|result| result);
        if let Err(error) = &result {
            let is_interrupted = self.is_interrupted(error);
            if is_interrupted {
                self.again = Some(tokio::time::Instant::now());
            }
            let text = drasi_contracts::ErrorChain(error).to_string();
            self.status.send_modify(|status| {
                status.reconciling = is_interrupted;
                status.topology_converged = false;
                status.error = (!is_interrupted).then_some(text);
            });
        }
        result
    }

    /// Whether a stop of the instance has ended the pass. After a shutdown there is no other.
    fn is_interrupted(&self, error: &anyhow::Error) -> bool {
        error.is::<crate::graph::StartupSupersededError>() && !self.shutdown.load(Ordering::Acquire)
    }

    pub(super) async fn reconcile_active(&mut self) -> Result<ManagementStatus> {
        loop {
            anyhow::ensure!(
                !self.shutdown.load(Ordering::Acquire),
                "instance is shut down"
            );
            if self.is_between() {
                // It is done when the change has ended or the graph has gone back.
                let status = self.status.borrow().clone();
                return Ok(ManagementStatus {
                    error: None,
                    ..status
                });
            }
            match self.settle_realization().await {
                // An earlier pass came too early, and this one looks again.
                Err(error) if is_only_early(&error) => {}
                settled => drop(settled?),
            }
            self.refresh_committed().await?;
            self.match_with_plugins().await?;
            let lifecycle = self.access_to_the_instance().await?;
            self.refresh_committed().await?;
            let comes = self.what_comes().await?;
            let desired = self.basis.current.for_the_graph().clone();
            let (status, goes_on) = self.realize(&desired, &comes, lifecycle).await;
            self.release_objects();
            if let Some(error) = status.error.as_ref().filter(|_| !comes.is_empty()) {
                // The configuration does not wait for what the graph cannot take.
                log::error!("The graph cannot erase what was left outside: {error}");
                self.erasures.tried.extend(comes);
                continue;
            }
            if goes_on {
                continue;
            }
            self.status.send_replace(status.clone());
            return Ok(status);
        }
    }

    /// Matches the components again whose plugin was not installed in an earlier program when
    /// a part that they use changed (T4), once, before this program builds the first object.
    /// The matched form is used and not stored: it says the same configuration, so it is no
    /// change (`lib/spec/drasilib_unit.qnt`, U1 and U2).
    async fn match_with_plugins(&mut self) -> Result<()> {
        if std::mem::replace(&mut self.is_matched, true) {
            return Ok(());
        }
        let mut current = self.basis.current.as_ref().clone();
        current.desired = self.matched_or_as_it_is(current.desired).await?;
        if let Some(open) = &mut current.open {
            open.previous = self.matched_or_as_it_is(open.previous.clone()).await?;
        }
        if current != *self.basis.current {
            self.basis.current = Arc::new(current);
            self.publish();
            self.desired
                .send_replace(self.basis.current.as_ref().clone());
        }
        Ok(())
    }

    /// `desired`, with its components matched with the plugins of this program. What cannot
    /// be matched stays as it is: its build says why.
    async fn matched_or_as_it_is(&mut self, desired: DesiredInstance) -> Result<DesiredInstance> {
        let control = self.basis.graph.get().await?.control();
        let mut ids = ComponentIds::for_request(control.allows_external_component_ids(), None);
        match self
            .basis
            .matched_with_plugins(&desired, &control, &mut ids)
        {
            Ok(matched) => Ok(matched),
            Err(error) => {
                log::warn!("The components are not matched again with their plugins: {error:#}");
                Ok(desired)
            }
        }
    }

    /// The configuration of a snapshot, in the form that this program uses. A snapshot has the
    /// form that was stored, as an open finds it.
    async fn snapshot_in_use(
        &mut self,
        desired: DesiredInstance,
        is_all_or_nothing: bool,
    ) -> Result<DesiredInstance> {
        let desired = normalize_for_store(desired, self.basis.keeps())?;
        let desired = self.matched_or_as_it_is(desired).await?;
        // Check point 1 (5.5): the restored state is a whole proposed state like any other.
        self.basis.check_configuration(&desired)?;
        if is_all_or_nothing {
            let control = self.basis.graph.get().await?.control();
            let issues = self.basis.refused_as_all_or_nothing(&desired, &control);
            if !issues.is_empty() {
                return Err(crate::definition::DefinitionError { issues }.into());
            }
        }
        Ok(desired)
    }

    /// Has the graph follow the configuration that was accepted. What an all-or-nothing change
    /// asks for has its own turns ([`Self::next_step`]), and while the graph is between two
    /// configurations it gets the accepted one after them.
    pub(super) async fn follow_accepted(&mut self) {
        let has_followed = self.open.is_some() && !self.status.borrow().reconciling;
        if has_followed || self.is_between() {
            self.pending_activation_guard = None;
            return;
        }
        if let Err(error) = self.reconcile().await {
            log::error!("Accepted configuration is pending reconciliation: {error}");
            self.not_followed(&error);
        }
    }

    pub(super) fn not_followed(&self, error: &anyhow::Error) {
        self.status.send_modify(|status| {
            status.reconciling = false;
            status.error = Some(drasi_contracts::ErrorChain(error).to_string());
        });
    }

    /// Accepts `operation` against the revision `expected`, answers, and has the graph
    /// follow it.
    pub(super) async fn carry_out(
        &mut self,
        expected: u64,
        request: String,
        operation: AuthoringOperation,
        activation: crate::graph::instance::StartupCancellation,
        reply: oneshot::Sender<Result<AcceptanceReceipt>>,
    ) {
        let previous = self.basis.current.revision;
        let result = self
            .accept(expected, request, operation, RequestMode::default())
            .await;
        let accepted = result.is_ok() || self.basis.current.revision != previous;
        let _ = reply.send(result);
        if accepted {
            self.pending_activation_guard = Some(activation);
            self.follow_accepted().await;
        }
    }

    /// As [`Self::carry_out`], against the current revision and with a new request ID when
    /// none is given. The answer says too what then waits.
    pub(super) async fn carry_out_found(
        &mut self,
        expected: Option<u64>,
        request: Option<String>,
        operation: AuthoringOperation,
        mode: RequestMode,
        activation: crate::graph::instance::StartupCancellation,
        reply: oneshot::Sender<Result<(AcceptanceReceipt, crate::management::Findings)>>,
    ) {
        let previous = self.basis.current.revision;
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
                // The store gets no write for a request that ends the keeping.
                None if self.would_end_the_keeping(&operation, mode) => {
                    self.store.request_id_in_memory()
                }
                None => self.store.new_request_id().await?,
            };
            let expected = expected.unwrap_or(self.basis.current.revision);
            // What waits before and after the request
            // (`lib/spec/graph_topology.qnt`, V1); a replay
            // changes nothing, so it makes and clears nothing.
            let was = self.basis.waits_of(&self.basis.current.desired);
            let receipt = self.accept(expected, request, operation, mode).await?;
            let findings = crate::management::Findings::from_waits(
                was,
                self.basis.waits_of(&self.basis.current.desired),
                self.basis.warnings_of(&self.basis.current.desired),
            );
            Ok((receipt, findings))
        }
        .await;
        let accepted = result.is_ok() || self.basis.current.revision != previous;
        let _ = reply.send(result);
        if accepted {
            self.pending_activation_guard = Some(activation);
            self.follow_accepted().await;
        }
    }

    fn would_end_the_keeping(&self, operation: &AuthoringOperation, mode: RequestMode) -> bool {
        let AuthoringOperation::Definition(request) = operation else {
            return false;
        };
        // The acceptance gives the refusal.
        matches!(self.basis.ends_the_keeping(request, mode), Ok(true))
    }

    /// The revision that a request is for: the one that it names, or what is there in its turn
    /// (T1). The change that was there when it was sent can have been put back since.
    async fn revision_for(&mut self, named: Option<u64>) -> Result<u64> {
        if named.is_none() && !self.confirmed.load(Ordering::Acquire) {
            self.refresh_committed().await?;
        }
        Ok(named.unwrap_or(self.basis.current.revision))
    }

    pub(super) async fn restore_snapshot(
        &mut self,
        name: String,
        expected: Option<u64>,
        request: String,
        mode: RequestMode,
        reply: oneshot::Sender<Result<(AcceptanceReceipt, crate::management::Findings)>>,
    ) {
        let previous = self.basis.current.revision;
        let expected = match self.revision_for(expected).await {
            Ok(expected) => expected,
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        let was = self.basis.waits_of(&self.basis.current.desired);
        let snapshot = self.store.load_snapshot(&name).await;
        // A repeated request gets its receipt, whatever the graph has now.
        let receipt = self.store.receipt(&request).await;
        let is_new = !receipt.is_ok_and(|receipt| receipt.is_some());
        let is_all_or_nothing = is_new && mode.all_or_nothing.is_some();
        let result = match snapshot {
            Ok(Some(snapshot)) => match self
                .snapshot_in_use(snapshot.desired, is_all_or_nothing)
                .await
            {
                Ok(desired) => {
                    let proposal = Proposal {
                        desired,
                        mode,
                        ..Proposal::default()
                    };
                    self.commit_prepared(expected, request, proposal).await
                }
                Err(error) => Err(error),
            },
            Ok(None) => Err(anyhow::anyhow!("configuration snapshot does not exist")),
            Err(error) => Err(error),
        };
        let will_wait = self.basis.waits_of(&self.basis.current.desired);
        let warnings = self.basis.warnings_of(&self.basis.current.desired);
        let result = result.map(|receipt| {
            let findings = crate::management::Findings::from_waits(was, will_wait, warnings);
            (receipt, findings)
        });
        let accepted = result.is_ok() || self.basis.current.revision != previous;
        let _ = reply.send(result);
        if accepted {
            self.follow_accepted().await;
        }
    }

    /// The change that `request` would make, against the configuration as the store
    /// confirms it.
    pub(super) async fn preview(
        &mut self,
        request: &crate::management::DefinitionRequest,
        expected: Option<u64>,
        request_id: &str,
        mode: RequestMode,
    ) -> Result<super::Previewed> {
        anyhow::ensure!(
            !self.shutdown.load(Ordering::Acquire),
            ManagementError::Closed
        );
        self.settle_realization().await?;
        self.refresh_committed().await?;
        let Some(object) = request.object() else {
            return self
                .basis
                .preview(request, expected, request_id, mode)
                .await;
        };
        let mut basis = self.basis.clone();
        basis.take_object(object)?;
        basis.preview(request, expected, request_id, mode).await
    }

    pub(super) async fn new_request_id(&mut self) -> Result<String> {
        anyhow::ensure!(
            !self.shutdown.load(Ordering::Acquire),
            ManagementError::Closed
        );
        anyhow::ensure!(
            self.confirmed.load(Ordering::Acquire),
            ManagementError::ConfigurationUnconfirmed
        );
        self.store.new_request_id().await
    }

    /// Closes the store; with `confirm_cleanup`, only once the clean-up of a shutdown is
    /// complete.
    pub(super) async fn close(&mut self, confirm_cleanup: bool) -> Result<()> {
        if confirm_cleanup && self.shutdown.load(Ordering::Acquire) {
            // Earlier admitted commands may have retained owners
            // after the shutdown caller's processing check.
            let graph = self.basis.graph.shutdown_completion().await?;
            let adapters = self.basis.runtime.shutdown_completion().await;
            anyhow::ensure!(
                graph == crate::ShutdownCompletion::Complete
                    && adapters == crate::ShutdownCompletion::Complete,
                crate::DrasiError::invalid_state("Instance shutdown cleanup remains unconfirmed")
            );
        }
        self.store.close().await?;
        self.remove_temporary();
        // One whose component still waited: the graph never had it.
        for object in &self.basis.supplied {
            object.release();
        }
        Ok(())
    }

    /// Waits until no start and no stop of the instance goes on. A start waits for each component
    /// whose update the store has not as complete yet, so the driver records those meanwhile.
    async fn access_to_the_instance(
        &mut self,
    ) -> Result<tokio::sync::OwnedMutexGuard<crate::graph::instance::InstanceLifecycle>> {
        let graph = self.basis.graph.clone();
        let mut publications = graph.get().await?.control().subscribe_registry();
        publications.mark_changed();
        let mut ends = std::pin::pin!(graph.lifecycle.clone().lock_owned());
        loop {
            tokio::select! {
                biased;
                lifecycle = &mut ends => return Ok(lifecycle),
                Ok(()) = publications.changed(), if self.has_updates_to_complete() => {
                    self.complete_updates().await;
                }
            }
        }
    }

    fn has_updates_to_complete(&self) -> bool {
        let pending = &self.basis.current.pending_updates;
        !pending.is_empty() && !self.is_putting_back() && !self.is_between()
    }

    /// Records the updates that the graph has completed since the last turn.
    async fn complete_updates(&mut self) {
        if let Err(error) = self.finish_ready_updates().await {
            self.status.send_modify(|status| {
                status.error = Some(format!(
                    "accepted update completion is pending: {}",
                    drasi_contracts::ErrorChain(&error)
                ));
                status.topology_converged = false;
            });
        }
    }

    /// Serves the commands of the handle until it closes the driver, or until every handle
    /// is dropped. One turn at a time has the driver: a command that changes something, a
    /// retry of the graph's own, or the completion of an update. While it goes on, the loop
    /// answers the commands that only read and keeps the others in the order of arrival
    /// ([`Reads::serve`]).
    pub(super) async fn run(self: Box<Self>, mut receive: mpsc::Receiver<Command>) {
        let mut driver = self;
        let graph = driver.basis.graph.get().await.ok();
        let mut publications = graph.map(|handle| handle.control().subscribe_registry());
        let mut observations = publications.clone();
        // The graph's own retries (`spec/component_state.qnt`, RETRY_LIMIT):
        // while a failed component has a retry of the graph's own to come,
        // the driver reconciles again after a delay, and the controller
        // retries it. Each failure is retried once: a reconciliation that
        // did not retry it leaves the same failure, which is not retried
        // again. One that waited for a new object is due again when that
        // does not come ([`own_retries_due`]).
        let mut own_retries = publications.clone();
        let mut own_retry: Option<std::pin::Pin<Box<tokio::time::Sleep>>> = None;
        let mut own_retries_made = BTreeMap::new();
        let answers = Reads {
            store: driver.store.clone(),
            basis: driver.published.subscribe(),
            shutdown: driver.shutdown.clone(),
            confirmed: driver.confirmed.clone(),
            switches: Arc::default(),
        };
        let mut reads = FuturesUnordered::<Read>::new();
        let mut waiting = VecDeque::<Turn>::new();
        let mut is_open = true;
        loop {
            let due = driver.open_change_due().filter(|_| is_open);
            let turn = if due.is_some_and(|due| due <= tokio::time::Instant::now()) {
                Turn::new(|mut driver| async move {
                    driver.act_on_open_change().await;
                    Some(driver)
                })
            } else if let Some(step) = driver.next_step().filter(|_| is_open) {
                Turn::new(|mut driver| async move {
                    driver.take_step(step).await;
                    Some(driver)
                })
            } else if let Some(turn) = waiting.pop_front() {
                turn
            } else if !is_open {
                break;
            } else if driver.an_erase_is_due() {
                Turn::new(|mut driver| async move {
                    if let Err(error) = driver.reconcile().await {
                        driver.not_followed(&error);
                    }
                    Some(driver)
                })
            } else {
                tokio::select! {
                    command = receive.recv() => match command {
                        None => {
                            is_open = false;
                            continue;
                        }
                        Some(command) => match answers.serve(command, false) {
                            Served::Now(read) => {
                                reads.push(read);
                                continue;
                            }
                            Served::InTurn(turn) => turn,
                        },
                    },
                    Some(turn) = reads.next() => {
                        waiting.extend(turn);
                        continue;
                    }
                    () = async {
                        match due {
                            Some(due) => Box::pin(tokio::time::sleep_until(due)).await,
                            None => std::future::pending().await,
                        }
                    } => continue,
                    answer = driver.answer_of_the_graph(), if driver.waits_for_an_answer() => {
                        Turn::new(|mut driver| async move {
                            driver.is_answered(answer).await;
                            Some(driver)
                        })
                    }
                    changed = async {
                        match &mut publications {
                            Some(publications) => publications.changed().await,
                            None => std::future::pending().await,
                        }
                    }, if driver.follows_the_graph() || driver.waits_for_an_erase() => {
                        if changed.is_err() { publications = None; }
                        continue;
                    }
                    changed = async {
                        match &mut own_retries {
                            Some(own_retries) => own_retries.changed().await,
                            None => std::future::pending().await,
                        }
                    }, if own_retry.is_none() => {
                        match changed {
                            Err(_) => own_retries = None,
                            Ok(()) => {
                                let pending = &driver.basis.current.pending_updates;
                                let due = own_retries
                                    .as_ref()
                                    .map(|own_retries| own_retries_due(&own_retries.borrow(), pending))
                                    .unwrap_or_default();
                                if !due.is_empty() && due != own_retries_made {
                                    let attempt = due.values().filter_map(|(retries, ..)| *retries).min().unwrap_or(0);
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
                        let pending = &driver.basis.current.pending_updates;
                        let due = own_retries
                            .as_ref()
                            .map(|own_retries| own_retries_due(&own_retries.borrow(), pending))
                            .unwrap_or_default();
                        if due.is_empty()
                            || due == own_retries_made
                            || driver.shutdown.load(Ordering::Acquire)
                        {
                            continue;
                        }
                        own_retries_made = due;
                        if let Some(pass) = driver.pass_between() {
                            tokio::spawn(async move {
                                if let Err(error) = pass.await {
                                    log::warn!("The graph did not try again: {error:#}");
                                }
                            });
                            continue;
                        }
                        Turn::new(|mut driver| async move {
                            if let Err(error) = driver.reconcile().await {
                                driver.not_followed(&error);
                            }
                            Some(driver)
                        })
                    }
                    changed = async {
                        match &mut observations {
                            Some(observations) => observations.changed().await,
                            None => std::future::pending().await,
                        }
                    }, if driver.has_updates_to_complete() => {
                        if changed.is_err() { observations = None; }
                        Turn::new(|mut driver| async move {
                            driver.complete_updates().await;
                            Some(driver)
                        })
                    }
                }
            };
            if turn.closes && !reads.is_empty() {
                // The reads that came before are answered from the open store, and what is
                // left of them has its turn before the close.
                waiting.push_front(turn);
                while let Some(turn) = reads.next().await {
                    turn.into_iter().for_each(|turn| waiting.push_front(turn));
                }
                continue;
            }
            // A command that comes after a close waits for its end: a closed store answers
            // nothing.
            let closes = turn.closes;
            let mut work = turn.begin(driver);
            driver = loop {
                tokio::select! {
                    ended = &mut work => match ended {
                        Some(driver) => break driver,
                        None => return,
                    },
                    Some(turn) = reads.next() => waiting.extend(turn),
                    command = receive.recv(), if is_open && !closes => match command {
                        None => is_open = false,
                        Some(command) => match answers.serve(command, true) {
                            Served::Now(read) => reads.push(read),
                            Served::InTurn(turn) => waiting.push_back(turn),
                        },
                    },
                }
            };
            driver.publish();
        }
        // Nobody waits for these answers any more, and a read keeps the store open.
        drop(reads);
        // Unbounded: the store stays owned until cleanup succeeds.
        for attempt in 0u32.. {
            let retry_delay = drasi_contracts::runtime::reconnect::delay(
                CLEANUP_RETRY_INITIAL,
                CLEANUP_RETRY_MAX,
                attempt,
                None,
            );
            match driver.basis.graph.shutdown().await {
                Ok(_) => match driver.store.close().await {
                    Ok(()) => {
                        driver.remove_temporary();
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
