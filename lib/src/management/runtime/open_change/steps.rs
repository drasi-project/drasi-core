// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The steps of an open change that the driver and the graph take together. The graph takes
//! a call at once and does the work in its own loop, and each publication of its registry
//! says how far it is ([`crate::graph::GraphRegistrySnapshot::open_change`]). So no turn
//! waits for that work: [`Driver::next_step`] says what is due now, and the loop of the
//! driver gives each step a turn of its own.
//!
//! The store is always first. It has the begin of the apply before the graph applies
//! anything, the end before the graph lets the old objects go, and the put-back before the
//! graph goes back.

use std::borrow::Cow;

use tokio::task::JoinHandle;

use super::*;
use crate::definition::losing_a_store_in_memory;

/// The change that the graph has, or that it was given and has still to take.
pub(in crate::management::runtime) struct InTheGraph {
    revision: u64,
    /// The configuration of the change.
    pub(in crate::management::runtime) topology: Arc<DesiredTopology>,
    /// The answer of the graph, until it is there.
    taken: Option<JoinHandle<GraphResult<()>>>,
    way: Way,
}

/// Where the change of the graph goes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    /// It is open in the store too.
    Open,
    /// The store has its end.
    Ends,
    /// The store has its put-back.
    GoesBack { is_asked: bool },
}

/// What is due for an open change.
pub(in crate::management::runtime) enum Step {
    /// The graph gets the configuration that was accepted before the change.
    Follow,
    /// The graph gets the change, to prepare it.
    Give,
    /// All is prepared.
    Begin,
    /// A component failed the change.
    Fail(PutBackReason),
    /// No component of the change has a step left.
    End,
    /// The store has the end, so the graph ends the change too.
    LetGo,
    /// The store has the put-back, so the graph goes back.
    GoBack,
    /// The graph has gone back.
    IsBack,
}

/// What the graph is given: the configuration, how it is made, and the updates.
type ToGive = (
    GraphControl,
    DesiredTopology,
    TopologyBindings,
    BTreeMap<ComponentId, ComponentUpdateExecution>,
);

impl Driver {
    /// Whether the graph is on its way between two configurations, so that it takes none
    /// from the driver: from the begin of an apply until the change has ended or is put back.
    pub(in crate::management::runtime) fn is_between(&self) -> bool {
        let applies = self.open.as_ref().is_some_and(|open| open.has_begun);
        let mut given = self.in_the_graph.iter();
        given.any(|it| it.way != Way::Open || applies)
    }

    /// While the graph is between two configurations: has it try again what failed, with the
    /// configuration that it has and no other. It is not a part of a turn, because it ends
    /// only when what is tried again has ended.
    pub(in crate::management::runtime) fn pass_between(
        &self,
    ) -> Option<impl std::future::Future<Output = Result<()>> + Send + 'static> {
        if !self.is_between() {
            return None;
        }
        let graph = self.basis.graph.clone();
        let applied = self.basis.applied.as_ref().clone();
        Some(async move {
            let control = graph.get().await?.control().management_control();
            let bindings = TopologyBindings {
                deferred_management_validation: true,
                defer_activation: true,
                ..Default::default()
            };
            let activation = Some(graph.startup_cancellation());
            let pass = control.tries_again_between(applied, bindings, activation);
            let report = pass.await?;
            // Each failure is at its component, and the graph tells one that fails the change.
            if !report.failures.is_empty() {
                log::debug!("What failed was tried again: {:?}", report.failures);
            }
            Ok(())
        })
    }

    /// Whether a publication of the graph can make a step due.
    pub(in crate::management::runtime) fn follows_the_graph(&self) -> bool {
        self.in_the_graph.is_some()
    }

    pub(in crate::management::runtime) fn waits_for_an_answer(&self) -> bool {
        let given = self.in_the_graph.as_ref();
        given.is_some_and(|it| it.taken.is_some())
    }

    /// The answer of the graph to the change that it was given.
    pub(in crate::management::runtime) async fn answer_of_the_graph(&mut self) -> GraphResult<()> {
        let given = self.in_the_graph.as_mut();
        let Some(taken) = given.and_then(|it| it.taken.as_mut()) else {
            return std::future::pending().await;
        };
        let answer = taken.await;
        if let Some(it) = &mut self.in_the_graph {
            it.taken = None;
        }
        answer.unwrap_or_else(|error| {
            Err(GraphError::internal_cause(
                "the change was not opened",
                anyhow::Error::new(error),
            ))
        })
    }

    /// What is due now for an open change. A step that did not go is due again later
    /// ([`Self::tries_again`]), and a shutdown leaves the change as it is.
    pub(in crate::management::runtime) fn next_step(&self) -> Option<Step> {
        if self.shutdown.load(Ordering::Acquire) || self.again.is_some() {
            return None;
        }
        let open = self
            .open
            .as_ref()
            .filter(|open| open.putting_back.is_none());
        let is_prepared = open.is_some_and(|open| !open.has_begun);
        let Some(given) = &self.in_the_graph else {
            return match (is_prepared, self.status.borrow().reconciling) {
                (true, true) => Some(Step::Follow),
                (true, false) => Some(Step::Give),
                (false, _) => None,
            };
        };
        if given.taken.is_some() {
            return None;
        }
        let publication = self.basis.runtime.control().ok()?.registry_snapshot();
        let told = publication.open_change.as_ref();
        match (given.way, told) {
            (Way::GoesBack { .. }, None) => Some(Step::IsBack),
            (Way::GoesBack { is_asked }, Some(_)) => (!is_asked).then_some(Step::GoBack),
            // A failure that the graph tells now is one of the component, and not of the
            // change.
            (Way::Ends, Some(_)) => Some(Step::LetGo),
            (Way::Open, Some(told)) => {
                let open = open?;
                match (&told.failure, told.phase) {
                    (Some(failure), _) => Some(Step::Fail(failure.reason())),
                    (None, _) if is_prepared && self.status.borrow().reconciling => {
                        Some(Step::Follow)
                    }
                    (None, OpenChangePhase::Prepared) if !open.has_begun => Some(Step::Begin),
                    (None, OpenChangePhase::Applied) if open.has_begun => Some(Step::End),
                    _ => None,
                }
            }
            (Way::Open | Way::Ends, None) => None,
        }
    }

    /// Takes `step`, and has it tried again later when it did not go.
    pub(in crate::management::runtime) async fn take_step(&mut self, step: Step) {
        let taken = match step {
            Step::Follow => {
                self.follow_accepted().await;
                Ok(())
            }
            Step::Give => self.gives_the_change().await,
            Step::Begin => self.begins_the_apply().await,
            // It writes the put-back again by itself.
            Step::Fail(reason) => {
                let _ = self.put_back(reason).await;
                Ok(())
            }
            Step::End => self.ends_the_change().await,
            Step::LetGo => self.lets_go().await,
            Step::GoBack => self.goes_back().await,
            Step::IsBack => self.is_back().await,
        };
        match taken {
            Ok(()) => self.goes_on(),
            Err(error) => {
                self.tries_again();
                let error = error.context(
                    "a step of the all-or-nothing change did not go, and it is tried again",
                );
                log::warn!("{}", drasi_contracts::ErrorChain(&error));
                self.status.send_modify(|status| {
                    status.error = Some(drasi_contracts::ErrorChain(&error).to_string());
                });
            }
        }
    }

    pub(in crate::management::runtime) fn tries_again(&mut self) {
        let delay = drasi_contracts::runtime::reconnect::delay(
            WRITE_RETRY_INITIAL,
            WRITE_RETRY_MAX,
            self.tries,
            None,
        );
        self.tries = self.tries.saturating_add(1);
        self.again = Some(Instant::now() + delay);
    }

    /// The step that did not go before has gone, so its error is over.
    fn goes_on(&mut self) {
        if std::mem::take(&mut self.tries) > 0 && self.open.is_some() {
            self.status.send_modify(|status| status.error = None);
        }
    }

    /// The updates of the open entry that the store does not have as complete. Those of an
    /// earlier change are in what the graph has still to do.
    fn updates_of_the_change(&self) -> Vec<&AcceptedComponentUpdate> {
        let known = &self.basis.current.pending_updates;
        let stored = self.basis.stored.pending_updates.iter();
        let of_the_change = stored.filter(|update| {
            let mut known = known.iter();
            !known.any(|it| it.operation_id == update.operation_id)
                && !self.owed.contains(&update.operation_id)
        });
        // An update of values can have taken the place of an earlier one.
        let replaced = |update: &&AcceptedComponentUpdate| {
            let mut replaced = self.basis.value_updates.values().flatten();
            replaced.any(|it| it.operation_id == update.operation_id)
        };
        of_the_change.filter(|update| !replaced(update)).collect()
    }

    /// Gives the graph the change, which it prepares beside the running objects: the types,
    /// the bindings and the resources are those of the configuration of the change.
    async fn gives_the_change(&mut self) -> Result<()> {
        self.settle_realization().await?;
        // The change can change a resource of one that the graph has only to erase.
        if !self.erasing().is_empty() {
            if let Err(error) = self.reconcile().await {
                self.not_followed(&error);
            }
        }
        let current = self.basis.current.clone();
        let Some(open) = current.open_change() else {
            return Ok(());
        };
        let revision = open.revision;
        self.in_the_graph = Some(InTheGraph {
            revision,
            topology: Arc::new(current.desired.topology.clone()),
            taken: None,
            way: Way::Open,
        });
        let graph = self.basis.graph.clone();
        let types = self.effective_types();
        let given = async {
            let control = graph.get().await?.control();
            anyhow::Ok((control, types.await?))
        };
        let given = given.await;
        let change = given.and_then(|(control, types)| self.change_to_give(control, types));
        let (control, desired, bindings, updates) = match change {
            Ok(change) => change,
            Err(error) => {
                self.in_the_graph = None;
                self.is_not_taken(&error).await;
                return Ok(());
            }
        };
        let previous = self.basis.applied.as_ref().clone();
        let ways = self.open.as_ref().and_then(|open| open.ways.as_ref());
        let at_once = ways.is_some_and(|ways| !ways.at_once.is_empty());
        let (accepted, _) = compiled(current.for_the_graph(), ComponentTypeRegistry::default());
        let opens = async move {
            let before = [previous, accepted];
            control
                .open_change(revision, before, desired, bindings, updates, at_once)
                .await
        };
        if let Some(it) = &mut self.in_the_graph {
            it.taken = Some(tokio::spawn(opens));
        }
        Ok(())
    }

    /// The configuration of the open change with its bindings and its updates, for `control`.
    fn change_to_give(
        &self,
        control: GraphControl,
        types: ComponentTypeRegistry,
    ) -> Result<ToGive> {
        let current = &self.basis.current;
        check_instance_ownership(&control, &self.basis.applied, &current.desired)?;
        let control = control.management_control();
        let (definition, mut bindings) = compiled(&current.desired, types);
        let publication = control.registry_snapshot();
        let had = publication.desired.select(GraphSelection::All)?;
        self.bind_resources(&definition, &had, &publication.observed, &mut bindings);
        let losing = losing_a_store_in_memory(current.for_the_graph(), &current.desired);
        let updates = self.executions(&definition, self.updates_of_the_change(), &losing)?;
        Ok((control, definition, bindings, updates))
    }

    /// The graph has answered.
    pub(in crate::management::runtime) async fn is_answered(&mut self, answer: GraphResult<()>) {
        let Err(error) = answer else {
            self.goes_on();
            return;
        };
        let is_early = error.is_only_early();
        let error = anyhow::Error::new(error);
        let is_open = self
            .in_the_graph
            .as_ref()
            .is_some_and(|it| it.way == Way::Open);
        if !is_open {
            // It goes back already.
            return;
        }
        if is_early && !self.graph_has_a_change() {
            log::debug!("The graph is given the change again later: {error:#}");
            self.in_the_graph = None;
            self.tries_again();
            return;
        }
        self.is_not_taken(&error).await;
    }

    fn graph_has_a_change(&self) -> bool {
        let control = self.basis.runtime.control();
        control.is_ok_and(|control| control.registry_snapshot().open_change.is_some())
    }

    /// The graph cannot prepare the change, so it is put back. When the graph has its nodes
    /// already it goes back too.
    async fn is_not_taken(&mut self, error: &anyhow::Error) {
        if self
            .open
            .as_ref()
            .is_none_or(|open| open.putting_back.is_some())
        {
            return;
        }
        let cause = drasi_contracts::ErrorChain(error).to_string();
        log::error!("The graph cannot prepare the all-or-nothing change: {cause}");
        let current = &self.basis.current;
        let before = &current.for_the_graph().topology.components;
        let mut after = current.desired.topology.components.iter();
        let changed = after.find(|component| !before.contains(component));
        let component = changed.map(|component| component.name.to_string());
        let component = component.unwrap_or_default();
        let _ = self
            .put_back(PutBackReason::Failed { component, cause })
            .await;
    }

    /// All is prepared. The store has it first that the apply has begun: the updates of the
    /// open entry are complete there. While the change is open that says no more than this.
    async fn begins_the_apply(&mut self) -> Result<()> {
        if !self.confirmed.load(Ordering::Acquire) {
            self.refresh_committed().await?;
        }
        let updates = self.updates_of_the_change().into_iter();
        let begun: Vec<_> = updates.map(AcceptedComponentUpdate::completion).collect();
        if !begun.is_empty() {
            let revision = self.basis.current.revision;
            let written = self.store.complete_updates(revision, &begun).await;
            // It also finds a write whose answer was lost.
            self.refresh_committed().await?;
            if !self.updates_of_the_change().is_empty() {
                written?;
                anyhow::bail!("the store did not confirm the begin of the apply");
            }
        }
        let control = self.basis.graph.get().await?.control().management_control();
        // The graph knows which components are to run. This guard takes their starts back.
        let cancellation = self.basis.graph.startup_cancellation();
        control.apply_change(Some(cancellation)).await?;
        if let Some(open) = &mut self.open {
            open.has_begun = true;
        }
        Ok(())
    }

    /// The change is applied, so the store ends it (rule 34). It is open until the store has
    /// that.
    async fn ends_the_change(&mut self) -> Result<()> {
        if !self.confirmed.load(Ordering::Acquire) {
            self.refresh_committed().await?;
        }
        let Some(revision) = self.open.as_ref().map(|open| open.revision) else {
            return Ok(());
        };
        let committed = match self.store.end_change(revision).await {
            Ok(committed) => committed,
            Err(error) => {
                // The store can have it, and only its answer is lost.
                let stored = self.store.load().await;
                let stored = stored.inspect_err(|error| self.unconfirmed(error))?;
                anyhow::ensure!(stored.open_change().is_none(), error);
                stored
            }
        };
        self.adopt_committed(committed)
    }

    /// The store has the end, so the objects from before the change go. The next reconcile
    /// removes what the change removes.
    async fn lets_go(&mut self) -> Result<()> {
        let control = self.basis.graph.get().await?.control().management_control();
        control.end_change().await?;
        if let Some(ended) = &self.in_the_graph {
            let applied = self.what_the_graph_has(&control, &ended.topology)?;
            self.basis.applied = Arc::new(applied);
        }
        self.in_the_graph = None;
        self.catches_up().await;
        Ok(())
    }

    /// All that the graph can have from this driver: what was applied last, and what an
    /// all-or-nothing change has brought, also while that goes back.
    pub(in crate::management::runtime) fn what_the_graph_can_have(
        &self,
    ) -> Cow<'_, DesiredTopology> {
        let applied = &*self.basis.applied;
        let Some(change) = &self.in_the_graph else {
            return Cow::Borrowed(applied);
        };
        let (mut all, parts) = (applied.clone(), &change.topology);
        all.components.extend(parts.components.iter().cloned());
        all.resources.extend(parts.resources.iter().cloned());
        Cow::Owned(all)
    }

    /// What the graph has of the configuration that was applied last and of `after`, that of
    /// the change that ended.
    fn what_the_graph_has(
        &self,
        control: &GraphControl,
        after: &DesiredTopology,
    ) -> Result<DesiredTopology> {
        let graph = control.desired_snapshot().select(GraphSelection::All)?;
        Ok(what_is_ours(graph, [&self.basis.applied, after]))
    }

    async fn goes_back(&mut self) -> Result<()> {
        let control = self.basis.graph.get().await?.control().management_control();
        let asked = control.put_back_change().await;
        // The graph can have gone back by itself.
        if self.graph_has_a_change() {
            asked?;
        }
        if let Some(it) = &mut self.in_the_graph {
            it.way = Way::GoesBack { is_asked: true };
        }
        Ok(())
    }

    /// The graph has gone back, so what the put-back asked of it is done. An erase is open still
    /// when the component has not left, or when no object of it was told.
    async fn is_back(&mut self) -> Result<()> {
        if !self.confirmed.load(Ordering::Acquire) {
            self.refresh_committed().await?;
        }
        let control = self.basis.graph.get().await?.control().management_control();
        let directives = self.basis.stored.pending_directives.iter();
        let open = directives.filter(|it| !is_erased(&control, &it.component_id));
        let open: BTreeSet<_> = open.map(|it| it.operation_id.clone()).collect();
        self.owed.retain(|operation| !open.contains(operation));
        let done = self.owed_in_the_store();
        if !done.is_empty() {
            let revision = self.basis.current.revision;
            let written = self.store.complete_updates(revision, &done).await;
            self.refresh_committed().await?;
            if !self.owed_in_the_store().is_empty() {
                written?;
                anyhow::bail!("the store did not confirm the put-back");
            }
        }
        self.owed.clear();
        if let Some(given) = &self.in_the_graph {
            let applied = self.what_the_graph_has(&control, &given.topology)?;
            self.basis.applied = Arc::new(applied);
        }
        self.in_the_graph = None;
        self.catches_up().await;
        Ok(())
    }

    /// What the graph did for the put-back and the store does not have as complete.
    fn owed_in_the_store(&self) -> Vec<ComponentUpdateCompletion> {
        let stored = &self.basis.stored;
        let updates = stored.pending_updates.iter();
        let updates = updates.filter(|update| self.owed.contains(&update.operation_id));
        let directives = stored.pending_directives.iter();
        let directives = directives.filter(|it| self.owed.contains(&it.operation_id));
        updates
            .map(AcceptedComponentUpdate::completion)
            .chain(directives.map(AcceptedDirective::completion))
            .collect()
    }

    /// The graph takes configurations again, so it gets what was due meanwhile.
    async fn catches_up(&mut self) {
        if std::mem::take(&mut self.values_are_due) {
            if let Err(error) = self.resolve_for_start().await {
                log::error!("The new values are not used: {error:#}");
                self.not_followed(&error);
            }
        }
        if self.status.borrow().reconciling {
            self.follow_accepted().await;
        }
    }

    /// The store has the end of the open change `revision`, or its put-back.
    pub(in crate::management::runtime) fn is_over(&mut self, revision: u64, is_put_back: bool) {
        let given = self.in_the_graph.as_mut();
        if let Some(it) = given.filter(|it| it.revision == revision) {
            it.way = match is_put_back {
                true => Way::GoesBack { is_asked: false },
                false => Way::Ends,
            };
        }
        self.again = None;
    }
}
