// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! DrasiLib's change API: every change of the graph is a definition sent
//! with [`DrasiLib::apply`] or one of its shortcuts; operations on one
//! component, the reads beside them and the wait for a change to settle.
//!
//! Each method is a thin layer over the configuration owner and the graph:
//! it changes no behavior that the design models define.

mod graph;
pub(crate) mod state;

use std::collections::BTreeMap;
use std::future::{Future, IntoFuture};
use std::pin::Pin;
use std::sync::Arc;

use drasi_contracts::contract::{
    graph_side::{ReadOutPort, ReadPorts},
    Loss,
};
use drasi_graph_runner::{Command, Doing, RunnerError};

use crate::application::{self, supplied::ADD_AGAIN, ProgramInput, ResultsView};
use crate::builder::{Beside, Entry, IntoEntry, WrittenEntry};
use crate::definition::{
    ComponentEntry, DefinitionError, ExportOptions, GraphDefinition, RoleSection,
};
use crate::error::{DrasiError, Result};
use crate::graph::{
    ComponentConstruction, ComponentId, FailurePhase, GraphError, GraphRegistrySnapshot,
    LifecycleState, ObservedComponent, StartOutcome,
};
use crate::lib_core::DrasiLib;
use crate::management::request::{Action, RequestKind, RequestOptions};
use crate::management::{
    AcceptanceReceipt, AcceptedComponentUpdate, ApplyMode, ApplyOutcome, ChangeRequest,
    CommittedConfiguration, ConfigurationSnapshotSummary, DefinitionRequest, ManagementError,
    ManagementStatus, Preview, Request, RequestMode, Validation,
};
use crate::status::{
    Cause, ChangeEnd, ChangeStatus, ComponentFilter, ComponentInfo, ComponentMetrics, Fix, Flow,
    InstanceStatus, LogSelector, Settled, Started,
};
use crate::ComponentRole;

pub(crate) use state::{graph_state, is_changing, stalled};

type Boxed<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;

impl<'a> IntoFuture for ChangeRequest<'a, ApplyOutcome> {
    type Output = Result<ApplyOutcome>;
    type IntoFuture = Boxed<'a, ApplyOutcome>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            let request_id = self.options.request_id.clone();
            self.lib
                .carry_out(self.action, self.options)
                .await
                .map_err(|error| error.answer_for(request_id.as_deref()))
        })
    }
}

impl<'a> IntoFuture for ChangeRequest<'a, Preview> {
    type Output = Result<Preview>;
    type IntoFuture = Boxed<'a, Preview>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            let request_id = self.options.request_id.clone();
            let whole = match &self.action {
                Action::Request(request) if self.options.mode != Some(ApplyMode::Merge) => {
                    match &request.kind {
                        RequestKind::Replace(definition) => Some(definition.clone()),
                        _ => None,
                    }
                }
                _ => None,
            };
            let preview = async {
                let previewed = self.lib.preview_action(self.action, self.options).await?;
                let normal_form = whole
                    .map(|definition| self.lib.normal_form(&definition))
                    .transpose()?;
                Ok(Preview {
                    change: previewed.change,
                    findings: previewed.findings,
                    loses: previewed.loses,
                    normal_form,
                    ends_persistence: previewed.ends_persistence,
                })
            };
            preview
                .await
                .map_err(|error: DrasiError| error.answer_for(request_id.as_deref()))
        })
    }
}

impl<'a> IntoFuture for ChangeRequest<'a, ResultsView> {
    type Output = Result<ResultsView>;
    type IntoFuture = Boxed<'a, ResultsView>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            let request_id = self.options.request_id.clone();
            let name = match &self.action {
                Action::Add { name, .. } => name.clone(),
                _ => String::new(),
            };
            self.lib
                .carry_out(self.action, self.options)
                .await
                .map_err(|error| error.answer_for(request_id.as_deref()))?;
            self.lib.results_view(&name)
        })
    }
}

impl DrasiLib {
    /// Sends a request that changes the graph: a full definition (a
    /// [`GraphDefinition`] converts into one), a partial definition
    /// ([`Request::merge`]), a host's change, a snapshot's configuration or
    /// making values permanent. Options are chained on the request, which
    /// `.await` sends:
    ///
    /// ```no_run
    /// # use drasi_lib::{DrasiLib, management::Request, definition::GraphDefinition};
    /// # async fn example(lib: &DrasiLib, definition: GraphDefinition, part: GraphDefinition) -> drasi_lib::Result<()> {
    /// let outcome = lib.apply(definition).expected_revision(7).await?;
    /// lib.settled(outcome.revision).await?;
    /// lib.apply(Request::merge(part).remove("audit")).await?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// It returns when the change is checked and stored, and [`Self::settled`]
    /// waits for its end. A change is best effort unless the request says
    /// otherwise: the graph carries it out one component at a time, a
    /// component that fails stays failed, and nothing is put back.
    ///
    /// With [`ChangeRequest::all_or_nothing`] the change is applied whole
    /// within a time limit, or the configuration from before it is put back:
    ///
    /// ```no_run
    /// # use std::time::Duration;
    /// # use drasi_lib::{status::ChangeEnd, DrasiLib, definition::GraphDefinition};
    /// # async fn example(core: &DrasiLib, definition: GraphDefinition) -> drasi_lib::Result<()> {
    /// let change = core.apply(definition).all_or_nothing(Duration::from_secs(60)).await?;
    /// match core.settled(change.revision).await?.ended {
    ///     ChangeEnd::Applied => println!("in use"),
    ///     ChangeEnd::PutBack { revision, reason } => println!("back as before, at {revision}: {reason}"),
    ///     ChangeEnd::Replaced { by } => println!("a later change took its place: {by}"),
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// [`DrasiError::Refused`] with every fault at its place, when the
    /// definition is refused; [`DrasiError::RevisionConflict`] when the
    /// configuration is not at the expected revision;
    /// [`DrasiError::RequestConflict`] when the request ID was used for
    /// another request; [`DrasiError::NotFound`] when a removal or a
    /// snapshot names nothing; [`DrasiError::ChangeInProgress`] while an
    /// all-or-nothing change is open, which [`Self::withdraw`] can end;
    /// [`DrasiError::ShutDown`] after shutdown;
    /// [`DrasiError::Store`] when the configuration store fails.
    pub fn apply(&self, request: impl Into<Request>) -> ChangeRequest<'_, ApplyOutcome> {
        ChangeRequest::new(self, Action::Request(request.into()))
    }

    /// What [`Self::apply`] would do with the request, with the same
    /// options: the change it would make, which components would lose their
    /// data ([`Preview::loses`]), what a removal would throw away that its
    /// subscribers have not read, and the normal form of a whole definition.
    /// Nothing is stored, and an all-or-nothing request opens nothing: the
    /// preview says what such a request is refused for.
    ///
    /// A mistake that only the plugin finds when it builds the object is not
    /// in the answer: the component fails when it is built.
    ///
    /// # Errors
    ///
    /// As for [`Self::apply`], except that a preview is answered while an
    /// all-or-nothing change is open too, against the configuration with that
    /// change.
    pub fn preview(&self, request: impl Into<Request>) -> ChangeRequest<'_, Preview> {
        ChangeRequest::new(self, Action::Request(request.into()))
    }

    /// Every fault of the full definition `definition`, as data: what the
    /// entries themselves decide, each with its place. A definition that
    /// [`Self::apply`] would refuse is not an error here. For a definition
    /// with no fault, what would wait once it is applied
    /// ([`Validation::will_wait`]): the definition is validated against the
    /// empty graph (`lib/spec/graph_topology.qnt`, V1), so the waits are its
    /// own, and a host's components are not counted.
    ///
    /// A mistake that only the plugin finds when it builds the object is not
    /// in the answer.
    ///
    /// # Errors
    ///
    /// Only when the instance cannot be asked: [`DrasiError::ShutDown`], or
    /// [`DrasiError::Store`] when its configuration cannot be read.
    pub async fn validate(&self, definition: &GraphDefinition) -> Result<Validation> {
        let preview = self
            .preview_action(
                Action::Request(Request::replace(definition.clone())),
                RequestOptions::default(),
            )
            .await;
        match preview {
            Ok(previewed) => Ok(Validation {
                faults: Vec::new(),
                will_wait: previewed.authored,
            }),
            Err(error) => match error.answer() {
                DrasiError::Refused(refused) => Ok(Validation {
                    faults: refused.issues,
                    will_wait: Vec::new(),
                }),
                other => Err(other),
            },
        }
    }

    /// The stored answer to the earlier request `request_id`: its receipt,
    /// or `None` when no request had that ID.
    ///
    /// # Errors
    ///
    /// [`DrasiError::ShutDown`], or [`DrasiError::Store`] when the store
    /// cannot be read.
    pub async fn receipt(&self, request_id: &str) -> Result<Option<AcceptanceReceipt>> {
        self.ready()?;
        self.management()?
            .receipt(request_id.to_owned())
            .await
            .map_err(|error| DrasiError::from(error).answer())
    }

    /// Adds the source `name`: sends `sources: {name: entry}` as a partial
    /// definition.
    ///
    /// # Errors
    ///
    /// [`DrasiError::NameTaken`] when a component of any role has the name;
    /// otherwise as for [`Self::apply`].
    pub fn add_source<W>(
        &self,
        name: impl Into<String>,
        source: impl IntoEntry<W>,
    ) -> ChangeRequest<'_, ApplyOutcome> {
        self.add(RoleSection::Sources, name.into(), source)
    }

    /// Adds the continuous model `name` (a Continuous Query is one, of the
    /// kind `drasi.continuous-model/query`: see [`crate::Query`]): sends
    /// `continuousModels: {name: entry}` as a partial definition.
    ///
    /// # Errors
    ///
    /// As for [`Self::add_source`].
    pub fn add_continuous_model<W>(
        &self,
        name: impl Into<String>,
        model: impl IntoEntry<W>,
    ) -> ChangeRequest<'_, ApplyOutcome> {
        self.add(RoleSection::ContinuousModels, name.into(), model)
    }

    /// Adds the reaction `name`: sends `reactions: {name: entry}` as a
    /// partial definition. An entry from [`crate::application::on_change`] also
    /// has a function of the program.
    ///
    /// Each of the three also takes an object that the program built itself
    /// ([`Entry::object`]), under the same checks. DrasiLib runs its life, so the program
    /// does not start it:
    ///
    /// ```no_run
    /// # use drasi_lib::{contract::Component, Bootstrap, DrasiLib, Entry};
    /// # async fn example<Email: Component>(core: &DrasiLib, email: Email) -> drasi_lib::Result<()> {
    /// let email = Entry::object(email)
    ///     .input("big-orders")
    ///     .bootstrap(Bootstrap::None);
    /// let added = core.add_reaction("email", email).await?;
    /// core.settled(added.revision).await?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// The graph cannot build such an object again. When it fails for good, or when the
    /// program wants another one, the program removes the component and adds it again.
    ///
    /// # Errors
    ///
    /// As for [`Self::add_source`].
    pub fn add_reaction<W>(
        &self,
        name: impl Into<String>,
        reaction: impl IntoEntry<W>,
    ) -> ChangeRequest<'_, ApplyOutcome> {
        self.add(RoleSection::Reactions, name.into(), reaction)
    }

    /// Adds a results view: a reaction, of the kind `drasi.reaction/results-view`, that
    /// keeps the rows of `inputs` as they are now, for the program to read. To stop
    /// reading, remove it with [`Self::remove_component`].
    ///
    /// The answer has no revision. When the request is all-or-nothing, the revision of the
    /// open change is [`InstanceStatus::accepted_revision`]; a host that needs it in the
    /// answer sends the entry with [`Self::apply`].
    ///
    /// # Errors
    ///
    /// As for [`Self::add_source`].
    pub fn add_results_view<I, S>(
        &self,
        name: impl Into<String>,
        inputs: I,
    ) -> ChangeRequest<'_, ResultsView>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let view = Entry::kind(application::VIEW_KIND);
        let view = inputs
            .into_iter()
            .fold(view, |view, input| view.input(input));
        let action = Action::Add {
            section: RoleSection::Reactions,
            name: name.into(),
            entry: view.into_component_entry(),
            beside: None,
        };
        ChangeRequest::new(self, action)
    }

    /// The program's hand on the results view `name`, which the program added or which
    /// the definition has.
    ///
    /// # Errors
    ///
    /// [`DrasiError::NotFound`] when no component has the name, and
    /// [`DrasiError::InvalidState`] when it is of another kind.
    pub fn results_view(&self, name: &str) -> Result<ResultsView> {
        let id = self.programs_own(name, application::VIEW_KIND)?;
        let program = &self.context()?.program;
        Ok(ResultsView::new(name.to_owned(), id, self.weak(), program))
    }

    /// The program's hand on its input `name`, a source of the kind
    /// `drasi.source/application` ([`Entry::program_input`]).
    ///
    /// # Errors
    ///
    /// As for [`Self::results_view`].
    pub fn input(&self, name: &str) -> Result<ProgramInput> {
        let id = self.programs_own(name, application::INPUT_KIND)?;
        Ok(ProgramInput::new(id, self.context()?.program.clone()))
    }

    /// Updates the component `name`: reads its entry from the accepted
    /// configuration at revision `r`, hands it to `edit`, and sends the
    /// result as a one-entry partial definition in its section with the
    /// expected revision `r`. The entry keeps its `id`, so the component is
    /// updated, not replaced. To rename a component, apply a partial
    /// definition ([`Request::merge`]) with its entry under the new name and
    /// the same `id`.
    ///
    /// # Errors
    ///
    /// [`DrasiError::NotFound`] when no component has the name;
    /// [`DrasiError::RevisionConflict`] when the configuration moved after
    /// the read; otherwise as for [`Self::apply`].
    pub fn update_component(
        &self,
        name: impl Into<String>,
        edit: impl FnOnce(Entry) -> Entry + Send + 'static,
    ) -> ChangeRequest<'_, ApplyOutcome> {
        ChangeRequest::new(
            self,
            Action::Update {
                name: name.into(),
                edit: Box::new(edit),
            },
        )
    }

    /// Removes the component `name`, with everything it holds: its stored
    /// state, positions and the external state its plugin owns. It is the
    /// request [`Request::removal`]`(name)`, the partial definition
    /// `remove: [name]`: it gets the answer [`Self::apply`] gives that
    /// request, and [`Self::preview`] of that request shows what it would
    /// do. Like any request it returns when the change is accepted;
    /// [`Self::settled`] waits until the component is gone.
    ///
    /// A component that others read is removed too. It finishes the records that wait for it,
    /// and each of its readers finishes what it had got, is stopped and is Blocked. A reader
    /// starts again when the graph has a component with this name again.
    /// [`Self::needs_fixing`] says so meanwhile. With [`ChangeRequest::stop_at_once`] the
    /// component and its readers end their work at once, and what waits for them is lost.
    ///
    /// # Errors
    ///
    /// [`DrasiError::NotFound`] when no component has the name; otherwise as
    /// for [`Self::apply`].
    pub fn remove_component(&self, name: impl Into<String>) -> ChangeRequest<'_, ApplyOutcome> {
        self.apply(Request::removal(name))
    }

    /// Applies the configuration of the stored snapshot `name` as a full
    /// definition: a new revision, with the checks of any definition.
    ///
    /// A component of the snapshot that was removed and has not left yet stays, with its
    /// object and its data. When its `dispose` has begun it leaves first, and comes as a
    /// new one.
    ///
    /// # Errors
    ///
    /// [`DrasiError::NotFound`] when no snapshot has the name, and [`DrasiError::Store`] when
    /// the store cannot read it; otherwise as for [`Self::apply`].
    pub fn apply_snapshot(&self, name: impl Into<String>) -> ChangeRequest<'_, ApplyOutcome> {
        self.apply(Request::snapshot(name))
    }

    /// Waits until the graph has nothing more to do by itself for the
    /// accepted revision `revision` (the graph is Settled), and says how its
    /// change ended and what needs fixing then.
    ///
    /// Settled does not say that every component runs: a component that
    /// failed and that the graph does not try again is in
    /// [`Settled::needs_fixing`]. An accepted update the graph has not
    /// recorded complete is work it still does, unless a cause of its
    /// component holds it back. Dropping the future withdraws nothing.
    ///
    /// While an all-or-nothing change is open the graph is Changing, so this
    /// waits for the end of that change, also when the store does not take its
    /// put-back at once. [`ChangeEnd::PutBack`] comes from the journal: the
    /// answer is the same in a later process and after later changes, for as
    /// long as the journal keeps the change. After that such a change is
    /// [`ChangeEnd::Replaced`], as every earlier one is.
    ///
    /// # Errors
    ///
    /// [`DrasiError::NotFound`] when `revision` is not accepted yet;
    /// [`DrasiError::Store`] when the accepted configuration could not be
    /// applied; [`DrasiError::ShutDown`] when the instance shuts down.
    pub async fn settled(&self, revision: u64) -> Result<Settled> {
        self.ready()?;
        let management = self.management()?;
        let control = self.graph_runtime.control()?;
        let mut publications = control.subscribe_registry();
        let mut updates = management.status_updates();
        let mut committed = management.committed_updates();
        loop {
            let status = management
                .status()
                .await
                .map_err(|error| DrasiError::from(error).answer())?;
            if status.revision < revision {
                return Err(DrasiError::NotFound {
                    name: format!("revision {revision}"),
                });
            }
            // The rest of the status is about the configuration from before an open change.
            if status.open_change.is_none() && !status.reconciling {
                if let Some(error) = &status.error {
                    return Err(DrasiError::Store(anyhow::anyhow!(
                        "revision {} could not be applied: {error}",
                        status.revision
                    )));
                }
                let publication = publications.borrow_and_update().clone();
                let graph = graph_state(&publication);
                let completing =
                    is_completing(&publication, &status, &committed.borrow_and_update());
                // A change that waits for a request, because a clean-up failed for good, is
                // not applied, and the graph has no step left for it (P12).
                if graph.change == ChangeStatus::Settled && !completing {
                    let put_back = match status.revision > revision {
                        true => self.put_back(revision).await?,
                        false => None,
                    };
                    return Ok(Settled {
                        revision,
                        ended: match put_back {
                            Some(end) => end,
                            None if status.revision > revision => ChangeEnd::Replaced {
                                by: status.revision,
                            },
                            None => ChangeEnd::Applied,
                        },
                        needs_fixing: graph.needs_fixing,
                    });
                }
            }
            tokio::select! {
                changed = publications.changed() => {
                    changed.map_err(|_| DrasiError::ShutDown)?;
                }
                changed = updates.changed() => {
                    changed.map_err(|_| DrasiError::ShutDown)?;
                }
                changed = committed.changed() => {
                    changed.map_err(|_| DrasiError::ShutDown)?;
                }
            }
        }
    }

    /// How the change `revision` was put back, if it was and the journal still has it.
    async fn put_back(&self, revision: u64) -> Result<Option<ChangeEnd>> {
        // The entry that puts a change back is the next one.
        let later = self.management()?.configuration_changes(revision).await;
        let later = match later.map_err(DrasiError::from) {
            Ok(later) => later,
            Err(error) => {
                return match error.downcast_ref::<ManagementError>() {
                    Some(ManagementError::ChangesNotRetained { .. }) => Ok(None),
                    _ => Err(of_the_store(error)),
                };
            }
        };
        let next = later.into_iter().next();
        let next = next.filter(|next| next.reverses == Some(revision));
        Ok(next.and_then(|next| {
            Some(ChangeEnd::PutBack {
                revision: next.revision,
                reason: next.reason?,
            })
        }))
    }

    /// Withdraws the all-or-nothing change `revision`, which is open: the configuration from
    /// before it is put back, as a revision of its own, and this returns that revision. Then
    /// other definitions are accepted again. [`Self::settled`] of `revision` answers
    /// [`ChangeEnd::PutBack`].
    ///
    /// ```no_run
    /// # use std::time::Duration;
    /// # use drasi_lib::{DrasiLib, definition::GraphDefinition};
    /// # async fn example(core: &DrasiLib, definition: GraphDefinition) -> drasi_lib::Result<()> {
    /// let change = core.apply(definition).all_or_nothing(Duration::from_secs(60)).await?;
    /// core.withdraw(change.revision).await?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// [`DrasiError::NoOpenChange`] when `revision` is not the open change: it has ended, it
    /// was best effort, or there is no such revision; [`DrasiError::ShutDown`] after
    /// shutdown; [`DrasiError::Store`] when the configuration store does not take the
    /// put-back. The change is then still withdrawn: DrasiLib writes the put-back again by
    /// itself, and [`Self::settled`] waits for it.
    pub async fn withdraw(&self, revision: u64) -> Result<u64> {
        self.ready()?;
        let withdrawn = self.management()?.withdraw(revision).await;
        withdrawn.map_err(|error| of_the_store(error.into()))
    }

    /// Waits until the work of the graph is done: the data that was pushed is processed as
    /// far as it can be. It returns at the first moment when all of this holds:
    ///
    /// - no component has a record that it can process, or starting data on its way;
    /// - no step, hook or push goes on, and the graph has nothing to do by itself (it is
    ///   Settled), so no all-or-nothing change is open;
    /// - no notice is due.
    ///
    /// A component that cannot process does not hold it: one that is Stopped, Failed or
    /// Blocked, one that waits for an input, and one whose flow is off. Nor does one that is
    /// Running and waits until each of its senders has an object
    /// ([`ComponentInfo::waits_for_the_object_of`]): it can be so for as long as a sender
    /// cannot be built. Neither does what waits for a later Graph Time: a notice that is not
    /// due, or a record that a join holds back for an input that lags.
    ///
    /// For a change of the graph, wait with [`Self::settled`] for its revision first.
    ///
    /// Its price: under a source that never pauses it may never return. The caller sets the
    /// limit of time. Dropping the future ends nothing.
    ///
    /// # Errors
    ///
    /// [`DrasiError::ShutDown`] when the instance shuts down.
    pub async fn idle(&self) -> Result<()> {
        self.ready()?;
        let mut publications = self.graph_runtime.control()?.subscribe_registry();
        let mut updates = self.management()?.status_updates();
        let mut committed = self.management()?.committed_updates();
        let failed = |error| match error {
            RunnerError::Closed => DrasiError::ShutDown,
            error => DrasiError::Internal(error.into()),
        };
        loop {
            let publication = publications.borrow_and_update().clone();
            let flow = &publication.flow;
            let told = match flow.idle().await {
                // The graph begins again with what the store has (L4).
                Err(RunnerError::StoreFailed(_)) => {
                    let changed = publications.changed().await;
                    changed.map_err(|_| DrasiError::ShutDown)?;
                    continue;
                }
                told => told.map_err(failed)?,
            };
            let is_newest = !publications
                .has_changed()
                .map_err(|_| DrasiError::ShutDown)?;
            let goes_on = {
                let status = updates.borrow_and_update();
                status.open_change.is_some()
                    || is_completing(&publication, &status, &committed.borrow_and_update())
            };
            if is_newest
                && !goes_on
                && graph_state(&publication).change == ChangeStatus::Settled
                && flow.has_followed(&publication.observed)
            {
                // The states were read after the look at the flow, so it is looked at again.
                // When nothing was told meanwhile, they are still true.
                if flow.idle().await.is_ok_and(|now| now == told) {
                    return Ok(());
                }
            } else {
                // `changed` returns at once when this publication is not the newest.
                let changed = tokio::select! {
                    changed = publications.changed() => changed,
                    changed = updates.changed() => changed,
                    changed = committed.changed() => changed,
                };
                changed.map_err(|_| DrasiError::ShutDown)?;
            }
        }
    }

    /// Starts the component `name`. It answers [`Started::Running`] when the
    /// component runs, and [`Started::Waiting`] when it is to run and waits
    /// for a part, with the causes when something needs fixing. When the
    /// instance does not run, or is stopped before the start has come to its
    /// end, it answers [`Started::InstanceNotRunning`].
    ///
    /// A program need not read the state first. When the component runs already, the answer is
    /// [`Started::Running`] and nothing is done. When it starts now, the answer is what that
    /// start comes to.
    ///
    /// A component that lost its place at an input while it was stopped was too slow: this
    /// start ends with that failure, and the component is Failed. The next start begins it
    /// again, from all its inputs.
    ///
    /// # Errors
    ///
    /// [`DrasiError::NotFound`] when no component has the name, also when the component
    /// left the graph while the start waited;
    /// [`DrasiError::RequestRefused`] after a failed creation, after its object refused an update
    /// ([`Problem::UpdateRefused`]: that object is not started again, and the fix is
    /// [`Fix::ChangeDefinition`]), and while it stops, is paused for a change or is disposed, with
    /// the fix;
    /// [`DrasiError::OperationFailed`] with the failure
    /// when the component has failed after it began, as one that lost its
    /// place does, and with the reason that a later request stopped the
    /// component when that came before the start had succeeded; the failure
    /// of the start otherwise.
    ///
    /// [`Problem::UpdateRefused`]: crate::status::Problem::UpdateRefused
    pub async fn start_component(&self, name: &str) -> Result<Started> {
        let (id, role, observed) = self.component_state(name)?;
        let state = observed.state();
        if refused_its_update(&observed) {
            return Err(DrasiError::RequestRefused {
                component: name.to_owned(),
                state,
                fix: Fix::ChangeDefinition,
            });
        }
        // A change has paused it, and it goes on by itself.
        if matches!(state, LifecycleState::Quiescing | LifecycleState::Quiesced) {
            return Err(DrasiError::RequestRefused {
                component: name.to_owned(),
                state,
                fix: Fix::NotNeeded,
            });
        }
        self.has_an_object_to_work_with(name, &id, &observed)?;
        let role = role.as_str();
        let fails = |reason: String| {
            let name = crate::ComponentName::try_new(name).map_err(anyhow::Error::from)?;
            let subject = crate::error::OperationSubject::Name(name);
            Err(DrasiError::operation_failed(role, subject, "start", reason))
        };
        let outcome = self.graph_runtime.start_component(&id, role).await;
        let outcome = outcome.map_err(|error| self.refusal(name, error))?;
        match &outcome {
            StartOutcome::InstanceNotRunning => {
                self.ready()?;
                return Ok(Started::InstanceNotRunning);
            }
            StartOutcome::NotRequested => {
                return fails("a later request stopped the component".into())
            }
            // It began, and has failed already, for example because it lost its place at an input
            // while it was stopped (G9).
            StartOutcome::StartFailed(failure) if failure.phase == FailurePhase::Processing => {
                return fails(failure.cause.to_string())
            }
            StartOutcome::StartFailed(failure) => {
                let cause = failure.cause.clone();
                return Err(self.refusal(name, GraphError::Reported { cause }.into()));
            }
            StartOutcome::Started
            | StartOutcome::AlreadyRunning
            | StartOutcome::NotCreated
            | StartOutcome::Blocked { .. } => {}
        }
        self.ready()?;
        let publication = self.graph_runtime.control()?.registry_snapshot();
        let (_, _, observed) = Self::component_at(&publication, name)?;
        // The start has succeeded, whatever a later stop has done since.
        if matches!(
            outcome,
            StartOutcome::Started | StartOutcome::AlreadyRunning
        ) {
            if !publication.observed.instance_runs {
                return Ok(Started::InstanceNotRunning);
            }
            if !observed.to_run {
                return Ok(Started::Running);
            }
        }
        let has_failed = matches!(
            observed.state(),
            LifecycleState::Stopping | LifecycleState::Failed
        );
        if let Some(failure) = observed.failure.as_ref().filter(|_| has_failed) {
            return fails(failure.cause.to_string());
        }
        if observed.state() == LifecycleState::Running {
            return Ok(Started::Running);
        }
        let causes = self
            .needs_fixing()
            .await?
            .into_iter()
            .filter(|cause| cause.holds_back.iter().any(|held| held == name))
            .collect();
        Ok(Started::Waiting(causes))
    }

    /// Stops the component `name`, keeping its object. A component that is at rest, or that is
    /// not built yet, is not to run after it. When it was not to run before, nothing is done.
    ///
    /// # Errors
    ///
    /// [`DrasiError::NotFound`] when no component has the name, also when the component left the
    /// graph while the stop waited;
    /// [`DrasiError::RequestRefused`] after a failed creation (the fix is a retry), and while the
    /// component is disposed; the failure of the stop otherwise.
    pub async fn stop_component(&self, name: &str) -> Result<()> {
        let (id, role, _) = self.component_state(name)?;
        self.graph_runtime
            .stop_component(&id, role.as_str())
            .await
            .map_err(|error| self.refusal(name, error))
    }

    /// Sets the switch of the component `name`: whether data flows through it. It can be set in
    /// every state of the component, also before the component is built, and it has its effect
    /// while the component is Running. The object stays as it is, and a component whose switch is
    /// off keeps its state and its place at its inputs.
    ///
    /// The switch stays as it is set here. A stop, a failure, a new start and a change of the graph
    /// leave it, and so does a snapshot that brings the component back. The configuration store
    /// keeps it, so the next instance on this store begins with it. It is a command and no change
    /// of the graph: it makes no revision, no export and no snapshot has it, and a change that
    /// goes on does not hold it back. When a change puts another component under the name, a
    /// command that comes before that is for the component that is there still.
    ///
    /// [`Flow::Off`] has its effect at once, also while a drain that was asked for here goes
    /// on: the drain ends, and what the component has not processed waits until the switch is
    /// on again. A step that is being committed still counts. While a stop of the component
    /// drains, that drain goes on to its end, and the switch is off when the component runs
    /// again. A drain that goes on when the process ends is over, and the switch is off.
    ///
    /// The switch of a component that runs in an isolation group cannot be set yet.
    ///
    /// ```no_run
    /// # async fn example(core: &drasi_lib::DrasiLib) -> drasi_lib::Result<()> {
    /// use drasi_lib::status::Flow;
    /// core.set_flow("orders", Flow::Drain).await?;
    /// core.set_flow("orders", Flow::On).await?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// [`DrasiError::NotFound`] when no component has the name;
    /// [`DrasiError::InvalidState`] for a component in an isolation group;
    /// [`DrasiError::Store`] when the store does not keep the switch, which is as it was then.
    pub async fn set_flow(&self, name: &str, flow: Flow) -> Result<()> {
        let id = self.component_with_a_switch(name)?;
        let command = match flow {
            Flow::On => Command::Start,
            Flow::Off => Command::Stop,
            Flow::Drain => Command::Drain,
        };
        let set = self.management()?.set_switch(id, command).await;
        set.map_err(|error| match DrasiError::from(error).answer() {
            DrasiError::Internal(error) => DrasiError::Store(error),
            other => other,
        })
    }

    /// The component of this name: the one that the graph has, or one that is accepted and is not
    /// in the graph yet.
    fn component_with_a_switch(&self, name: &str) -> Result<ComponentId> {
        let committed = self.management()?.committed_updates();
        let desired = &committed.borrow().desired;
        let id = match self.component_state(name) {
            Ok((id, ..)) => id,
            Err(error @ DrasiError::NotFound { .. }) => {
                let accepted = crate::management::apply::declared(desired, name);
                accepted.cloned().ok_or(error)?
            }
            Err(error) => return Err(error),
        };
        match crate::management::isolation::group_of(desired, &id) {
            None => Ok(id),
            Some(group) => Err(DrasiError::InvalidState {
                message: format!(
                    "`{name}` runs in the isolation group `{group}`, and its switch cannot be set yet"
                ),
            }),
        }
    }

    /// Builds or starts the component `name` again: after a failed creation
    /// it builds it again, after a failure it starts the same object again,
    /// and after a failed `stop` or `dispose` it calls that hook again. When the object
    /// that its new settings need could not be built ([`Problem::UpdateNotBuilt`]), it
    /// builds that one again; the component can be in any state then. A retry does not say
    /// that the component is to run: one that was stopped is Stopped after it.
    ///
    /// # Errors
    ///
    /// [`DrasiError::NotFound`] when no component has the name;
    /// [`DrasiError::RequestRefused`] when it has no failure to retry, and after its object
    /// refused an update ([`Problem::UpdateRefused`], with [`Fix::ChangeDefinition`]) unless
    /// the object of a later definition could not be built; the failure of the retry
    /// otherwise.
    ///
    /// [`Problem::UpdateNotBuilt`]: crate::status::Problem::UpdateNotBuilt
    /// [`Problem::UpdateRefused`]: crate::status::Problem::UpdateRefused
    pub async fn retry_component(&self, name: &str) -> Result<()> {
        let (id, role, observed) = self.component_state(name)?;
        let state = observed.state();
        self.has_an_object_to_work_with(name, &id, &observed)?;
        let publication = self.graph_runtime.control()?.registry_snapshot();
        let object = publication.new_objects.get(&id);
        let has_failed_object =
            object.is_some_and(|it| it.not_built.is_some() || it.not_disposed.is_some());
        if refused_its_update(&observed) && !has_failed_object {
            return Err(DrasiError::RequestRefused {
                component: name.to_owned(),
                state,
                fix: Fix::ChangeDefinition,
            });
        }
        if !matches!(
            state,
            LifecycleState::CreationFailed | LifecycleState::Failed
        ) && !observed.clean_up_failed()
            && !has_failed_object
        {
            return Err(DrasiError::RequestRefused {
                component: name.to_owned(),
                state,
                fix: Fix::NotNeeded,
            });
        }
        let retried = self.graph_runtime.retry_component(&id, role.as_str()).await;
        match retried {
            Err(error)
                if !matches!(
                    error.downcast_ref::<GraphError>(),
                    Some(GraphError::StartupIncomplete)
                ) =>
            {
                Err(self.refusal(name, error))
            }
            _ => Ok(()),
        }
    }

    /// The entry of the component `name` in the accepted configuration, as
    /// a definition writes it (with its `id`), and its section.
    ///
    /// # Errors
    ///
    /// [`DrasiError::NotFound`] when no component of the configuration has
    /// the name; [`DrasiError::InvalidState`] when the component has no
    /// entry (a supplied object, or one a host owns).
    pub fn component_entry(&self, name: &str) -> Result<(RoleSection, ComponentEntry)> {
        let configuration = self.configuration()?;
        if crate::management::apply::supplied(&configuration.desired).contains(&name.to_owned()) {
            return Err(DrasiError::invalid_state(format!(
                "{name} has no entry: the program supplied its object"
            )));
        }
        let id = crate::management::apply::declared(&configuration.desired, name)
            .cloned()
            .ok_or_else(|| DrasiError::NotFound {
                name: name.to_owned(),
            })?;
        let section = configuration
            .desired
            .topology
            .components
            .iter()
            .find(|component| component.descriptor.id() == &id)
            .map(|component| RoleSection::of(component.role))
            .ok_or_else(|| DrasiError::NotFound {
                name: name.to_owned(),
            })?;
        match self.export_component(&id)? {
            crate::definition::ComponentExport::Entry(mut entry) => {
                entry.id.get_or_insert(id);
                Ok((section, entry))
            }
            crate::definition::ComponentExport::NoEntry(reason) => Err(DrasiError::invalid_state(
                format!("{name} has no entry: {reason}"),
            )),
        }
    }

    /// The accepted configuration: its revision and desired state, in the form that this
    /// program uses. After an open the store can have another form of the same configuration.
    ///
    /// Treat it as privileged: it may hold literal credentials.
    ///
    /// # Errors
    ///
    /// [`DrasiError::Store`] while the store cannot confirm a commit.
    pub fn configuration(&self) -> Result<CommittedConfiguration> {
        self.ready()?;
        let accepted = self.management()?.configuration();
        let mut accepted = accepted.map_err(|error| DrasiError::from(error).answer())?;
        // A switch is set beside the configuration.
        let publication = self.graph_runtime.control()?.registry_snapshot();
        accepted.switched_off = publication.flow.switched_off();
        Ok(accepted)
    }

    /// Stores the accepted configuration as the snapshot `name`.
    ///
    /// # Errors
    ///
    /// [`DrasiError::NameTaken`] when a snapshot has the name;
    /// [`DrasiError::HoldsSuppliedObject`] while the instance holds an object that the
    /// program supplied, also while its component leaves, until it is gone;
    /// [`DrasiError::Store`] when the store fails.
    pub async fn save_snapshot(&self, name: &str) -> Result<ConfigurationSnapshotSummary> {
        self.ready()?;
        let saved = self
            .management()?
            .snapshot(name.to_owned())
            .await
            .map_err(|error| DrasiError::from(error).answer())?;
        Ok(ConfigurationSnapshotSummary {
            name: name.to_owned(),
            revision: saved.revision,
        })
    }

    /// Every stored snapshot, by name.
    ///
    /// # Errors
    ///
    /// [`DrasiError::Store`] when the store fails.
    pub async fn snapshots(&self) -> Result<Vec<ConfigurationSnapshotSummary>> {
        self.ready()?;
        let management = self.management()?;
        let page = std::num::NonZeroUsize::MIN.saturating_add(255);
        let mut all = Vec::new();
        let mut after = None;
        loop {
            let found = management
                .list_snapshots(after.clone(), page)
                .await
                .map_err(|error| DrasiError::from(error).answer())?;
            let full = found.len() == page.get();
            after = found.last().map(|summary| summary.name.clone());
            all.extend(found);
            if !full {
                return Ok(all);
            }
        }
    }

    /// The stored snapshot `name`.
    ///
    /// # Errors
    ///
    /// [`DrasiError::NotFound`] when no snapshot has the name;
    /// [`DrasiError::Store`] when the store fails.
    pub async fn snapshot(&self, name: &str) -> Result<CommittedConfiguration> {
        self.ready()?;
        self.management()?
            .load_snapshot(name.to_owned())
            .await
            .map_err(|error| of_the_store(error.into()))?
            .ok_or_else(|| DrasiError::NotFound {
                name: name.to_owned(),
            })
    }

    /// The stored snapshot `name` as a definition, without applying it.
    ///
    /// # Errors
    ///
    /// [`DrasiError::NotFound`] when no snapshot has the name; the export's
    /// refusal when the snapshot holds what a definition cannot say.
    pub async fn export_snapshot(
        &self,
        name: &str,
        options: ExportOptions,
    ) -> Result<GraphDefinition> {
        let snapshot = self.snapshot(name).await?;
        self.export_desired(&snapshot, options)
    }

    /// Deletes the stored snapshot `name`.
    ///
    /// # Errors
    ///
    /// [`DrasiError::NotFound`] when no snapshot has the name.
    pub async fn delete_snapshot(&self, name: &str) -> Result<()> {
        self.ready()?;
        let management = self.management()?;
        // The store deletes a snapshot only at the revision it captured.
        let revision = self.snapshot(name).await?.revision;
        let deleted = management
            .delete_snapshot(name.to_owned(), revision)
            .await
            .map_err(|error| DrasiError::from(error).answer())?;
        if deleted {
            Ok(())
        } else {
            Err(DrasiError::NotFound {
                name: name.to_owned(),
            })
        }
    }

    /// The instance's status: whether it runs, the accepted and the applied
    /// revision, whether the graph is Changing or Settled, what needs
    /// fixing, how far the store of a logged graph is behind, and where the
    /// configuration is kept.
    ///
    /// # Errors
    ///
    /// [`DrasiError::ShutDown`], or [`DrasiError::Store`] when the
    /// configuration owner cannot be asked.
    pub async fn status(&self) -> Result<InstanceStatus> {
        self.ready()?;
        let running = *self.running.read().await;
        status_of(self.management()?, &self.graph_runtime, running).await
    }

    /// What needs a person or a change from outside: each problem, the
    /// component that has it, every component it holds back and the fix.
    /// A component that is started is never in it.
    ///
    /// # Errors
    ///
    /// As for [`Self::status`].
    pub async fn needs_fixing(&self) -> Result<Vec<Cause>> {
        Ok(self.status().await?.needs_fixing)
    }

    /// Every component the filter admits, as data.
    ///
    /// # Errors
    ///
    /// [`DrasiError::ShutDown`], or an error when the graph cannot be read.
    pub async fn components(&self, filter: ComponentFilter) -> Result<Vec<ComponentInfo>> {
        self.ready()?;
        let owners = self.owners();
        let publication = self.graph_runtime.control()?.registry_snapshot();
        let causes = graph_state(&publication).needs_fixing;
        let component_types = self.management()?.definition_context().0;
        Ok(publication
            .desired
            .nodes
            .iter()
            .filter_map(|node| {
                let role = crate::graph::runtime::Runtime::public_role(node)?;
                filter
                    .admits(role)
                    .then(|| info(&publication, &component_types, &causes, &owners, node, role))
            })
            .collect())
    }

    /// The component `name`, as data.
    ///
    /// # Errors
    ///
    /// [`DrasiError::NotFound`] when no component has the name.
    pub async fn component(&self, name: &str) -> Result<ComponentInfo> {
        self.ready()?;
        let owners = self.owners();
        let publication = self.graph_runtime.control()?.registry_snapshot();
        let causes = graph_state(&publication).needs_fixing;
        let component_types = self.management()?.definition_context().0;
        publication
            .desired
            .nodes
            .iter()
            .find_map(|node| {
                let role = crate::graph::runtime::Runtime::public_role(node)?;
                (node.name.as_str() == name)
                    .then(|| info(&publication, &component_types, &causes, &owners, node, role))
            })
            .ok_or_else(|| DrasiError::NotFound {
                name: name.to_owned(),
            })
    }

    /// The whole graph as one picture: every component with its ports and slots, every
    /// connection with the two ports that it joins, and every resource with who uses it. A
    /// connection that waits is in it, and says so. The instance does not need to be started.
    ///
    /// ```no_run
    /// # async fn example(core: &drasi_lib::DrasiLib) -> drasi_lib::Result<()> {
    /// let graph = core.graph().await?;
    /// for c in &graph.components {
    ///     for p in &c.ports {
    ///         println!("{}.{} {:?} {}", c.name, p.name, p.direction, p.kind);
    ///     }
    /// }
    /// for connection in &graph.connections {
    ///     println!("{connection}"); // orders.refunded -> email.mail: connected
    /// }
    /// for r in &graph.resources {
    ///     println!("{} ({}) used by {:?}", r.name, r.kind, r.used_by);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// When the instance is not initialized or is shut down, or while its configuration
    /// is not confirmed by its store.
    pub async fn graph(&self) -> Result<crate::status::Graph> {
        let desired = self.configuration()?.desired;
        let publication = self.graph_runtime.control()?.registry_snapshot();
        let component_types = self.management()?.definition_context().0;
        Ok(graph::picture(&desired, &publication, &component_types))
    }

    /// What the component `name` gives: the schema of each of its OUT ports that declares
    /// one, by the name of the port. The picture of [`Self::graph`] has the same schemas. It
    /// reads no component, so a component that failed has an answer too.
    ///
    /// # Errors
    ///
    /// [`DrasiError::NotFound`] when no component has the name, and the errors of
    /// [`Self::graph`].
    pub async fn component_schema(
        &self,
        name: &str,
    ) -> Result<BTreeMap<String, crate::definition::PortSchemaEntry>> {
        let desired = self.configuration()?.desired;
        let publication = self.graph_runtime.control()?.registry_snapshot();
        let component_types = self.management()?.definition_context().0;
        graph::schemas(&desired, &publication, &component_types, name).ok_or_else(|| {
            DrasiError::NotFound {
                name: name.to_owned(),
            }
        })
    }

    /// What the graph counts at the ports of the component `name`: where it is at each of
    /// its inputs, and the buffer and each reader of each output port. It shows a slow
    /// reader before that one loses its place. A component that does not run has an answer
    /// too.
    ///
    /// ```no_run
    /// # async fn print(core: &drasi_lib::DrasiLib) -> drasi_lib::Result<()> {
    /// let orders = core.component_metrics("orders").await?;
    /// for port in &orders.outputs {
    ///     println!("{}: {} sent, {} of {} in the buffer", port.name, port.sent, port.held, port.size);
    ///     for reader in &port.readers {
    ///         println!("  {} is {} behind and is {}", reader.name, reader.behind, reader.activity);
    ///     }
    /// }
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// [`DrasiError::NotFound`] when no component has the name.
    pub async fn component_metrics(&self, name: &str) -> Result<ComponentMetrics> {
        let found = self.metrics(|node| node.name.as_str() == name)?.pop();
        found.ok_or_else(|| DrasiError::NotFound {
            name: name.to_owned(),
        })
    }

    /// The same as [`Self::component_metrics`] for every component that
    /// [`Self::components`] gives, read without waiting, for a metrics callback that cannot
    /// await. The counts of one component are of one
    /// moment, and those of two components can be of two.
    ///
    /// # Errors
    ///
    /// [`DrasiError::ShutDown`], or an error when the graph cannot be read.
    pub fn progress_metrics(&self) -> Result<Vec<ComponentMetrics>> {
        self.metrics(|_| true)
    }

    /// Follows the instance's status: the current status first, then a new
    /// one at each change of the graph, of the configuration or of the orphan clean-up
    /// ([`InstanceStatus::orphan_cleanup`]).
    ///
    /// The stream holds the instance weakly: it does not keep the instance,
    /// its runtime or its stores alive, and it ends when the instance shuts
    /// down or its last handle is dropped. When a status cannot be read at
    /// a change (the configuration store does not answer), the stream gives
    /// nothing for that change and waits for the next one; read
    /// [`Self::status`] for the error.
    pub fn watch(&self) -> impl futures::Stream<Item = InstanceStatus> + Send + 'static {
        let weak = self.weak();
        let receivers = self
            .graph_runtime
            .control()
            .ok()
            .zip(self.management().ok())
            .map(|(control, management)| {
                let (status, committed) =
                    (management.status_updates(), management.committed_updates());
                let publications = control.subscribe_registry();
                (publications, status, committed, management.pruning())
            });
        futures::stream::unfold(
            (weak, receivers, true),
            |(weak, receivers, mut first)| async move {
                let (mut publications, mut updates, mut committed, mut pruning) = receivers?;
                loop {
                    if !first {
                        tokio::select! {
                            changed = publications.changed() => changed.ok()?,
                            changed = updates.changed() => changed.ok()?,
                            changed = committed.changed() => changed.ok()?,
                            changed = pruning.changed() => changed.ok()?,
                        }
                    }
                    first = false;
                    let status = {
                        let (management, runtime, running, shut_down) = weak.upgrade()?;
                        if shut_down.load(std::sync::atomic::Ordering::Acquire) {
                            return None;
                        }
                        let running = *running.read().await;
                        status_of(management.get()?, &runtime, running).await
                    };
                    if let Ok(status) = status {
                        let receivers = Some((publications, updates, committed, pruning));
                        return Some((status, (weak, receivers, false)));
                    }
                }
            },
        )
    }

    /// The captured log lines of what `selector` names: those kept first,
    /// then each new one as it is written.
    ///
    /// # Errors
    ///
    /// [`DrasiError::NotFound`] when no component has the name.
    pub async fn logs(
        &self,
        selector: LogSelector,
    ) -> Result<impl futures::Stream<Item = crate::LogMessage> + Send + 'static> {
        use futures::StreamExt as _;
        let components = match selector {
            LogSelector::Component(name) => {
                let (id, role, _) = self.component_state(&name)?;
                vec![(id, role)]
            }
            LogSelector::All => {
                self.ready()?;
                let publication = self.graph_runtime.control()?.registry_snapshot();
                publication
                    .desired
                    .nodes
                    .iter()
                    .filter_map(|node| {
                        crate::graph::runtime::Runtime::public_role(node)
                            .map(|role| (node.descriptor.id().clone(), role))
                    })
                    .collect()
            }
        };
        let mut kept = Vec::new();
        let mut live = Vec::new();
        for (id, role) in components {
            let (lines, receiver) = self
                .subscribe_component_logs_by_id(role, &id)
                .await
                .map_err(DrasiError::answer)?;
            kept.extend(lines);
            live.push(
                futures::stream::unfold(receiver, |mut receiver| async move {
                    loop {
                        match receiver.recv().await {
                            Ok(message) => return Some((message, receiver)),
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                        }
                    }
                })
                .boxed(),
            );
        }
        kept.sort_by_key(|line| line.timestamp);
        Ok(futures::stream::iter(kept).chain(futures::stream::select_all(live)))
    }

    /// The instance's ID.
    pub fn id(&self) -> &str {
        &self.config.id
    }

    /// The instance settings in effect, with the builder's overrides.
    pub fn settings(&self) -> &crate::config::RuntimeConfig {
        &self.config
    }

    // ------------------------------------------------------------------
    // How a request is carried out
    // ------------------------------------------------------------------

    /// The host-owned components of the accepted configuration, with their
    /// owners; empty when the configuration cannot be read.
    fn owners(&self) -> BTreeMap<ComponentId, String> {
        self.configuration()
            .map(|configuration| {
                crate::management::hosted::owned(&configuration.desired)
                    .into_iter()
                    .map(|(id, owner)| (id, owner.to_owned()))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn add<W>(
        &self,
        section: RoleSection,
        name: String,
        component: impl IntoEntry<W>,
    ) -> ChangeRequest<'_, ApplyOutcome> {
        let WrittenEntry { entry, beside } = component.into_entry();
        ChangeRequest::new(
            self,
            Action::Add {
                section,
                name,
                entry,
                beside,
            },
        )
    }

    /// The accepted component `name`, which is of the program's own `kind`.
    fn programs_own(&self, name: &str, kind: &str) -> Result<ComponentId> {
        self.ready()?;
        let desired = self.management()?.configuration()?.desired;
        let id = crate::management::apply::declared(&desired, name);
        let components = desired.topology.components.iter();
        let component = { components }
            .find(|component| Some(component.descriptor.id()) == id)
            .ok_or_else(|| DrasiError::NotFound {
                name: name.to_owned(),
            })?;
        match &component.construction {
            ComponentConstruction::Factory(written) if &*written.implementation.name == kind => {
                Ok(component.descriptor.id().clone())
            }
            _ => Err(DrasiError::invalid_state(format!(
                "`{name}` is not of the kind `{kind}`"
            ))),
        }
    }

    fn context(&self) -> Result<&super::ConfigurationContext> {
        let context = self.configuration.get();
        context.ok_or_else(|| DrasiError::invalid_state("the instance is not initialized"))
    }

    fn weak(&self) -> WeakInstance {
        WeakInstance {
            management: Arc::downgrade(&self.management),
            runtime: Arc::downgrade(&self.graph_runtime),
            running: Arc::downgrade(&self.running),
            shut_down: Arc::downgrade(&self.is_shutdown),
        }
    }

    /// Refuses every request after shutdown.
    pub(crate) fn ready(&self) -> Result<()> {
        if self.is_shutdown.load(std::sync::atomic::Ordering::Acquire) {
            return Err(DrasiError::ShutDown);
        }
        self.state_guard.require_initialized()
    }

    /// The component `name` of the graph: its ID, role and observation.
    fn component_state(
        &self,
        name: &str,
    ) -> Result<(ComponentId, ComponentRole, ObservedComponent)> {
        self.ready()?;
        Self::component_at(&self.graph_runtime.control()?.registry_snapshot(), name)
    }

    /// The same, as this publication has it.
    fn component_at(
        publication: &GraphRegistrySnapshot,
        name: &str,
    ) -> Result<(ComponentId, ComponentRole, ObservedComponent)> {
        let not_found = || DrasiError::NotFound {
            name: name.to_owned(),
        };
        let node = publication
            .desired
            .nodes
            .iter()
            .find(|node| node.name.as_str() == name)
            .ok_or_else(not_found)?;
        let role = crate::graph::runtime::Runtime::public_role(node).ok_or_else(not_found)?;
        let id = node.descriptor.id().clone();
        let observed = publication
            .observed
            .components
            .get(&id)
            .cloned()
            .ok_or_else(not_found)?;
        Ok((id, role, observed))
    }

    /// Refuses a start and a retry of a component that needs another object when the
    /// program supplied the one that it had: the graph cannot build one.
    fn has_an_object_to_work_with(
        &self,
        name: &str,
        id: &ComponentId,
        observed: &ObservedComponent,
    ) -> Result<()> {
        let state = observed.state();
        let needs_another = state == LifecycleState::CreationFailed
            || state == LifecycleState::Failed && observed.is_damaged();
        let publication = self.graph_runtime.control()?.registry_snapshot();
        if needs_another && publication.desired.has_a_supplied_object(id) {
            return Err(DrasiError::RequestRefused {
                component: name.to_owned(),
                state,
                fix: Fix::AddAgain,
            });
        }
        Ok(())
    }

    /// The answer to a failed operation on the component `name`: a request
    /// the graph refuses in the component's state is
    /// [`DrasiError::RequestRefused`].
    fn refusal(&self, name: &str, error: anyhow::Error) -> DrasiError {
        if let Some(GraphError::RequestRefused { state, .. }) = error.downcast_ref::<GraphError>() {
            let clean_up_failed = self
                .component_state(name)
                .is_ok_and(|(_, _, observed)| observed.clean_up_failed());
            return DrasiError::RequestRefused {
                component: name.to_owned(),
                state: *state,
                fix: match state {
                    LifecycleState::CreationFailed => Fix::Retry,
                    _ if clean_up_failed => Fix::Retry,
                    // It can be started when it has stopped.
                    LifecycleState::Stopping => Fix::Start,
                    _ => Fix::NotNeeded,
                },
            };
        }
        if error
            .downcast_ref::<crate::error::ComponentNotFoundError>()
            .is_some()
        {
            return DrasiError::NotFound {
                name: name.to_owned(),
            };
        }
        DrasiError::from(error).answer()
    }

    fn export_desired(
        &self,
        configuration: &CommittedConfiguration,
        options: ExportOptions,
    ) -> Result<GraphDefinition> {
        let (component_types, context) = self.management()?.definition_context();
        let compile =
            crate::definition::CompileContext::new(&component_types, &context.instance_id)
                .with_provider_registry(&context.providers);
        crate::definition::export(&configuration.desired, &compile, options)
            .map_err(|refused| DrasiError::invalid_config(refused.to_string()).with_cause(refused))
    }

    /// Refuses with [`DrasiError::NotFound`] the first name that no
    /// component of the accepted configuration has.
    fn known_names(&self, names: &[String]) -> Result<()> {
        let configuration = self.configuration()?;
        match names
            .iter()
            .find(|name| crate::management::apply::declared(&configuration.desired, name).is_none())
        {
            Some(name) => Err(DrasiError::NotFound { name: name.clone() }),
            None => Ok(()),
        }
    }

    /// What `request` asks the configuration owner for, with the
    /// revision it must be at, as a definition request.
    ///
    /// On a `replay` (a request whose ID already has a stored answer) the
    /// checks against the current configuration are left to the
    /// configuration owner, which answers a replay with the stored answer
    /// and another request with the same ID with a conflict.
    async fn definition_request(
        &self,
        request: Request,
        options: &mut RequestOptions,
        replay: bool,
    ) -> Result<DefinitionRequest> {
        if let Some(problem) = request.problem {
            return Err(DrasiError::Refused(DefinitionError::single(
                "remove", problem,
            )));
        }
        let words = std::mem::take(&mut options.words);
        let merge = options.mode == Some(ApplyMode::Merge);
        Ok(match request.kind {
            RequestKind::Replace(definition) => DefinitionRequest::Apply {
                definition,
                mode: if merge {
                    ApplyMode::Merge
                } else {
                    ApplyMode::Replace
                },
                words,
                removals: Vec::new(),
                object: None,
            },
            RequestKind::Merge { put, remove } if remove.is_empty() => DefinitionRequest::Apply {
                definition: put,
                mode: ApplyMode::Merge,
                words,
                removals: Vec::new(),
                object: None,
            },
            RequestKind::Merge { put, remove } => {
                if !replay {
                    self.known_names(&remove)?;
                }
                DefinitionRequest::Apply {
                    definition: put,
                    mode: ApplyMode::Merge,
                    words,
                    removals: remove,
                    object: None,
                }
            }
            RequestKind::Host(change) => {
                if !words.is_empty() || merge {
                    return Err(DrasiError::invalid_config(
                        "a host's change takes no `replace`, no `begin_again` and no mode",
                    ));
                }
                DefinitionRequest::Host(change)
            }
            RequestKind::MakePermanent(selection) => {
                if merge {
                    return Err(DrasiError::invalid_config(
                        "making values permanent removes parameter declarations nothing uses any more, which a merge never does",
                    ));
                }
                DefinitionRequest::Permanent { selection, words }
            }
            RequestKind::Snapshot(name) => {
                let snapshot = self.snapshot(&name).await?;
                let definition = self.export_desired(
                    &snapshot,
                    ExportOptions {
                        exact: false,
                        authored_ids: true,
                    },
                )?;
                DefinitionRequest::Apply {
                    definition: Box::new(definition),
                    mode: ApplyMode::Replace,
                    words,
                    removals: Vec::new(),
                    object: None,
                }
            }
        })
    }

    /// Refuses the component `name` when the program supplied its object: it has no entry.
    fn may_have_an_entry(
        &self,
        desired: &crate::management::DesiredInstance,
        name: &str,
    ) -> Result<()> {
        let mut components = desired.topology.components.iter();
        match components.find(|component| component.name.as_str() == name) {
            Some(component) if component.construction.is_supplied() => {
                Err(DrasiError::Refused(DefinitionError::single(
                    format!("{}.{name}", RoleSection::of(component.role).key()),
                    format!(
                        "the program supplied the object of `{name}`, so it has no entry to \
                         change; {ADD_AGAIN}"
                    ),
                )))
            }
            _ => Ok(()),
        }
    }

    /// The one-entry partial definition of an addition or an update, and
    /// the revision an update read its entry at. On a `replay` a taken name
    /// is not refused here: the stored answer decides.
    fn one_entry(&self, action: Action, replay: bool) -> Result<(GraphDefinition, Option<u64>)> {
        match action {
            Action::Add {
                section,
                name,
                entry,
                ..
            } => {
                let configuration = self.configuration()?;
                let taken = crate::management::apply::declared(&configuration.desired, &name)
                    .is_some()
                    || configuration
                        .desired
                        .topology
                        .components
                        .iter()
                        .any(|component| component.name.as_str() == name);
                if taken && !replay {
                    return Err(DrasiError::NameTaken { name });
                }
                let location = format!("{}.{name}", section.key());
                let entry = entry.map_err(|problem| {
                    DrasiError::Refused(DefinitionError::single(location, problem))
                })?;
                let mut definition = GraphDefinition::new();
                definition.section_mut(section).insert(name.clone(), entry);
                Ok((definition, None))
            }
            Action::Update { name, edit } => {
                let configuration = self.configuration()?;
                self.may_have_an_entry(&configuration.desired, &name)?;
                let revision = configuration.revision;
                let (section, entry) = self.component_entry(&name)?;
                let id = entry.id.clone();
                let mut entry =
                    edit(Entry::from(entry))
                        .into_component_entry()
                        .map_err(|problem| {
                            DrasiError::Refused(DefinitionError::single(
                                format!("{}.{name}", section.key()),
                                problem,
                            ))
                        })?;
                if entry.id.is_none() {
                    entry.id = id;
                }
                let mut definition = GraphDefinition::new();
                definition.section_mut(section).insert(name.clone(), entry);
                Ok((definition, Some(revision)))
            }
            _ => Ok((GraphDefinition::new(), None)),
        }
    }

    /// Carries out a request: the definition request it makes.
    async fn carry_out(&self, action: Action, mut options: RequestOptions) -> Result<ApplyOutcome> {
        self.ready()?;
        let mode = self.request_mode(&options)?;
        let management = self.management()?;
        // The same request sent again with its ID gets the stored answer
        // (design rule 11): checks against the configuration it changed do
        // not decide its answer.
        let replay = match &options.request_id {
            Some(id) => management
                .receipt(id.clone())
                .await
                .map_err(|error| DrasiError::from(error).answer())?
                .is_some(),
            None => false,
        };
        let request = match action {
            Action::Request(Request {
                kind: RequestKind::Snapshot(name),
                problem: None,
            }) if options.words.is_empty() && options.mode != Some(ApplyMode::Merge) => {
                // The snapshot's configuration, restored as it was stored.
                self.snapshot(&name).await?;
                let request_id = match options.request_id {
                    Some(id) => id,
                    None => management.new_request_id().await?,
                };
                let (receipt, findings) = management
                    .restore_snapshot(name, options.expected_revision, request_id, mode)
                    .await?;
                return Ok(ApplyOutcome::new(receipt, findings));
            }
            Action::Request(request) => {
                self.definition_request(request, &mut options, replay)
                    .await?
            }
            mut action @ (Action::Add { .. } | Action::Update { .. }) => {
                let (mut function, mut object) = (None, None);
                if let Action::Add { name, beside, .. } = &mut action {
                    match beside.take() {
                        Some(Beside::Function(it)) if !replay => {
                            function = Some((name.clone(), it))
                        }
                        Some(Beside::Object(it)) => object = Some((name.clone(), it)),
                        _ => {}
                    }
                }
                let (definition, read) = self.one_entry(action, replay)?;
                if let Some(revision) = read {
                    options.expected_revision.get_or_insert(revision);
                }
                let request = DefinitionRequest::Apply {
                    definition: Box::new(definition),
                    mode: ApplyMode::Merge,
                    words: std::mem::take(&mut options.words),
                    removals: Vec::new(),
                    object,
                };
                if let Some((name, function)) = function {
                    // The graph builds the reaction as soon as it is accepted.
                    let program = self.context()?.program.clone();
                    let before = program.give(&name, function);
                    let accepted = management
                        .apply_definition(
                            request,
                            options.expected_revision,
                            options.request_id,
                            mode,
                        )
                        .await;
                    if accepted.is_err() {
                        program.take_back(&name, before);
                    }
                    let (receipt, findings) = accepted?;
                    return Ok(ApplyOutcome::new(receipt, findings));
                }
                request
            }
        };
        let (receipt, findings) = management
            .apply_definition(request, options.expected_revision, options.request_id, mode)
            .await?;
        Ok(ApplyOutcome::new(receipt, findings))
    }

    /// Whether the request is best effort or all-or-nothing, and its time limit then.
    fn request_mode(&self, options: &RequestOptions) -> Result<RequestMode> {
        options
            .request_mode(self.config.change_time_limit())
            .map_err(DrasiError::Refused)
    }

    /// The change a request would make, committing nothing.
    async fn preview_action(
        &self,
        action: Action,
        mut options: RequestOptions,
    ) -> Result<crate::management::Previewed> {
        self.ready()?;
        let mode = self.request_mode(&options)?;
        let request = match action {
            Action::Request(request) => {
                self.definition_request(request, &mut options, false)
                    .await?
            }
            mut action @ (Action::Add { .. } | Action::Update { .. }) => {
                let object = match &mut action {
                    Action::Add { name, beside, .. } => match beside.take() {
                        Some(Beside::Object(object)) => Some((name.clone(), object)),
                        _ => None,
                    },
                    _ => None,
                };
                let (definition, read) = self.one_entry(action, false)?;
                if let Some(revision) = read {
                    options.expected_revision.get_or_insert(revision);
                }
                DefinitionRequest::Apply {
                    definition: Box::new(definition),
                    mode: ApplyMode::Merge,
                    words: std::mem::take(&mut options.words),
                    removals: Vec::new(),
                    object,
                }
            }
        };
        self.management()?
            .preview_definition(request, options.expected_revision, options.request_id, mode)
            .await
            .map_err(DrasiError::from)
    }
}

/// One component as data.
fn info(
    publication: &crate::graph::GraphRegistrySnapshot,
    component_types: &crate::graph::ComponentTypeRegistry,
    causes: &[Cause],
    owners: &BTreeMap<ComponentId, String>,
    node: &crate::graph::NodeSnapshot,
    role: ComponentRole,
) -> ComponentInfo {
    let (desired, observed) = (&*publication.desired, &*publication.observed);
    let id = node.descriptor.id().clone();
    let component = observed.components.get(&id);
    let flow = publication.flow.flow_of(&id);
    let held = |cause: &&Cause| {
        cause
            .holds_back
            .iter()
            .chain([&cause.component])
            .any(|held| held == node.name.as_str())
    };
    let outputs = publication.flow.ports_of(&id).unwrap_or_default().outputs;
    let public = state::public_names(desired);
    // A component of the older form is none of those that a reader can start from. It
    // goes with slice 10 of the wiring (`lib/spec/overhaul/plan.md`).
    let specification = desired.specifications.get(&id);
    let ports = specification.and_then(|specification| {
        let component_type = component_types.get(&specification.implementation)?;
        component_type.ports(specification).ok()
    });
    let runs = component.is_some_and(|it| it.state() == LifecycleState::Running);
    let senders = runs.then(|| publication.flow.waits_for_the_object_of(&id));
    let gives_state =
        ports.is_some_and(|ports| ports.out_ports().iter().any(ReadOutPort::gives_state));
    ComponentInfo {
        kind: crate::graph::runtime::Runtime::kind_of(desired, node).map(|kind| kind.to_string()),
        name: node.name.to_string(),
        role,
        state: component.map_or(LifecycleState::Pending, ObservedComponent::state),
        health: component.map_or(crate::graph::ComponentHealth::Unknown, |component| {
            component.health
        }),
        waiting_for: component
            .map(|component| component.waiting_for.clone())
            .unwrap_or_default(),
        waits_for_the_object_of: senders
            .iter()
            .flatten()
            .filter_map(|sender| public.get(sender).cloned())
            .collect(),
        owner: owners.get(&id).cloned(),
        failure: component.and_then(|component| {
            component
                .failure
                .as_ref()
                .map(|failure| crate::status::FailureInfo {
                    phase: failure.phase,
                    cause: failure.cause.to_string(),
                    at: failure.timestamp,
                    retry_can_pass: failure.disposition
                        == crate::graph::FailureDisposition::Retryable
                        && !failure.cause.damages_generation()
                        && !component.update_failed(),
                })
        }),
        supplied: desired.has_a_supplied_object(&id),
        dependencies: desired
            .data_dependencies(&id)
            .into_iter()
            .filter(|other| public.contains_key(other))
            .collect(),
        dependents: desired
            .data_dependents(&id)
            .into_iter()
            .filter(|other| public.contains_key(other))
            .collect(),
        flow: match publication.flow.is_switched_on(&id) {
            true => Flow::On,
            false if publication.flow.drains(&id) => Flow::Drain,
            false => Flow::Off,
        },
        late: flow.map_or(0, |flow| flow.late),
        readers: outputs.into_iter().flat_map(|port| port.readers).collect(),
        gives_state,
        needs_fixing: causes.iter().filter(held).cloned().collect(),
        id,
    }
}

/// What [`DrasiLib::watch`] and a [`ResultsView`] hold of the instance: nothing that
/// keeps it alive.
pub(crate) struct WeakInstance {
    management: std::sync::Weak<std::sync::OnceLock<crate::management::Management>>,
    runtime: std::sync::Weak<crate::graph::runtime::Runtime>,
    running: std::sync::Weak<tokio::sync::RwLock<bool>>,
    shut_down: std::sync::Weak<std::sync::atomic::AtomicBool>,
}

/// What [`WeakInstance::changes`] follows.
pub(crate) struct InstanceChanges {
    graph: tokio::sync::watch::Receiver<Arc<crate::graph::GraphRegistrySnapshot>>,
    configuration: tokio::sync::watch::Receiver<crate::management::ManagementStatus>,
}

impl InstanceChanges {
    /// Waits for the next change. It can give one that is over already.
    ///
    /// # Errors
    ///
    /// [`DrasiError::ShutDown`] when there are no more changes.
    pub(crate) async fn next(&mut self) -> Result<()> {
        let changed = tokio::select! {
            changed = self.graph.changed() => changed,
            changed = self.configuration.changed() => changed,
        };
        changed.map_err(|_| DrasiError::ShutDown)
    }
}

type Upgraded = (
    Arc<std::sync::OnceLock<crate::management::Management>>,
    Arc<crate::graph::runtime::Runtime>,
    Arc<tokio::sync::RwLock<bool>>,
    Arc<std::sync::atomic::AtomicBool>,
);

impl WeakInstance {
    fn upgrade(&self) -> Option<Upgraded> {
        Some((
            self.management.upgrade()?,
            self.runtime.upgrade()?,
            self.running.upgrade()?,
            self.shut_down.upgrade()?,
        ))
    }

    /// The changes of the instance from now on: of its graph, of the data flow of a
    /// component, and of the configuration.
    pub(crate) fn changes(&self) -> Result<InstanceChanges> {
        let (management, runtime, ..) = self.upgrade().ok_or(DrasiError::ShutDown)?;
        let management = management.get().ok_or(DrasiError::ShutDown)?;
        Ok(InstanceChanges {
            graph: runtime.control()?.subscribe_registry(),
            configuration: management.status_updates(),
        })
    }

    /// What the component `id`, with the name `name`, does now. None when the graph has
    /// not taken it into its flow yet.
    pub(crate) fn doing(&self, name: &str, id: &ComponentId) -> Result<Option<Doing>> {
        let (management, runtime, _, shut_down) = self.upgrade().ok_or(DrasiError::ShutDown)?;
        if shut_down.load(std::sync::atomic::Ordering::Acquire) {
            return Err(DrasiError::ShutDown);
        }
        let management = management.get().ok_or(DrasiError::ShutDown)?;
        let desired = management.configuration()?.desired;
        let mut components = desired.topology.components.iter();
        if !components.any(|component| component.descriptor.id() == id) {
            return Err(DrasiError::NotFound {
                name: name.to_owned(),
            });
        }
        let flow = runtime.control()?.registry_snapshot().flow.flow_of(id);
        Ok(flow.map(|flow| flow.doing))
    }
}

/// Whether the object of the component refused an update. It is not started again, so a
/// request that only starts it is refused (`requestStart` and `requestRetry` in
/// `lib/spec/drasilib_unit.qnt`). A start or a retry replaces an object that a panic damaged.
fn refused_its_update(observed: &ObservedComponent) -> bool {
    observed.update_failed() && !observed.is_damaged()
}

/// Whether the graph goes on by itself with this accepted update, which is not complete
/// (`updateDue` and `stageDue` in `spec/unit_change.qnt`). The object that the component has
/// takes an update in place, also when its `stop` failed for good, and a component that has
/// failed first gets a new object. A refusal is the end of the update, so none is left then. The
/// graph rests when a new object could not be built, waits for what is absent, or waits for a
/// clean-up that failed for good.
pub(crate) fn goes_on_with(
    publication: &GraphRegistrySnapshot,
    update: &AcceptedComponentUpdate,
) -> bool {
    let id = &update.component_id;
    let Some(node) = publication.observed.components.get(id) else {
        return false;
    };
    let switch = publication.new_objects.get(id);
    let switch = switch.filter(|object| object.switches_to.is_some());
    let is_in_place =
        switch.is_none() && update.plan.loses < Loss::Object && publication.is_constructed(id);
    let is_due = node.failure.is_none() || is_in_place || node.state() == LifecycleState::Failed;
    is_due
        && switch.is_none_or(|object| {
            object.not_built.is_none()
                && object.not_disposed.is_none()
                && object.waits_for.is_empty()
        })
}

/// Whether the graph completes an accepted update by itself, or erases what a removed component
/// has left. It completes no update of what waits for a clean-up, which is the whole change or
/// some components of it.
fn is_completing(
    publication: &GraphRegistrySnapshot,
    status: &ManagementStatus,
    committed: &CommittedConfiguration,
) -> bool {
    let waiting = &status.waiting;
    let pending = committed.pending_updates.iter();
    let mut pending = pending.filter(|it| !waiting.contains(&it.component_id));
    let waits = status.waits_for_a_clean_up && waiting.is_empty();
    let observed = &publication.observed;
    let waits_for_a_person = |id: &ComponentId| {
        let node = observed.components.get(id);
        node.is_some_and(|node| stalled(observed, node))
    };
    let is_erasing = status.erasing.iter().any(|id| !waits_for_a_person(id));
    is_erasing || !waits && pending.any(|it| goes_on_with(publication, it))
}

/// The answer to a request that only the store can fail.
fn of_the_store(error: DrasiError) -> DrasiError {
    match error.answer() {
        DrasiError::Internal(error) => DrasiError::Store(error),
        other => other,
    }
}

/// The instance's status from its configuration management and its graph.
async fn status_of(
    management: &crate::management::Management,
    runtime: &crate::graph::runtime::Runtime,
    running: bool,
) -> Result<InstanceStatus> {
    let status = management
        .status()
        .await
        .map_err(|error| DrasiError::from(error).answer())?;
    let publication = runtime.control()?.registry_snapshot();
    let graph = graph_state(&publication);
    // A change is not applied before it has ended, whatever the graph has of it.
    let applied = status.applied && !status.reconciling && status.open_change.is_none();
    // A change that waits for a clean-up goes on when a person asks for that one: the graph
    // has no step of its own then (P12).
    let waits = status.waits_for_a_clean_up && !status.reconciling && status.open_change.is_none();
    let committed = management.committed_updates();
    let completing = is_completing(&publication, &status, &committed.borrow());
    Ok(InstanceStatus {
        running,
        accepted_revision: status.revision,
        applied_revision: applied.then_some(status.revision),
        error: status.error.clone(),
        change: if (applied || waits) && !completing {
            graph.change
        } else {
            ChangeStatus::Changing
        },
        needs_fixing: graph.needs_fixing,
        steps_behind: publication.flow.line().map(|line| line.not_stored),
        persistence: status.persistence,
        orphan_cleanup: management.pruning().borrow().clone(),
    })
}
