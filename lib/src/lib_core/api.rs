// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! DrasiLib's change API: every change of the graph is a definition sent
//! with [`DrasiLib::apply`] or one of its shortcuts; operations on one
//! component, the reads beside them and the wait for a change to settle.
//!
//! Each method is a thin layer over the configuration owner and the graph:
//! it changes no behavior that the design models define.

pub(crate) mod state;

use std::collections::BTreeMap;
use std::future::{Future, IntoFuture};
use std::pin::Pin;
use std::sync::Arc;

use crate::application::{ApplicationConstructor, ResultsView};
use crate::builder::{Entry, IntoEntry};
use crate::definition::{
    Completion, ComponentEntry, DefinitionError, ExportOptions, GraphDefinition, InputEntry,
    RoleSection,
};
use crate::error::{DrasiError, Result};
use crate::graph::{ComponentId, GraphError, LifecycleState, ObservedComponent};
use crate::lib_core::DrasiLib;
use crate::management::request::{Action, RequestKind, RequestOptions};
use crate::management::{
    AcceptanceReceipt, ApplyMode, ApplyOutcome, ChangeRequest, CommittedConfiguration,
    ConfigurationSnapshotSummary, DefinitionRequest, Preview, Request, Validation,
};
use crate::status::{
    Cause, ChangeEnd, ChangeStatus, ComponentFilter, ComponentInfo, Fix, InstanceStatus,
    LogSelector, Persistence, Settled, Started,
};
use crate::ComponentRole;

pub(crate) use state::graph_state;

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
            self.lib
                .preview_action(self.action, self.options)
                .await
                .map(|previewed| Preview {
                    change: previewed.change,
                    findings: previewed.findings,
                })
                .map_err(|error| error.answer_for(request_id.as_deref()))
        })
    }
}

impl<'a> IntoFuture for ChangeRequest<'a, ResultsView> {
    type Output = Result<ResultsView>;
    type IntoFuture = Boxed<'a, ResultsView>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            let request_id = self.options.request_id.clone();
            let view = self.view.clone().unwrap_or_default();
            let Action::Add { entry, .. } = &self.action else {
                return Err(DrasiError::invalid_state(
                    "a results view is added by add_results_view",
                ));
            };
            let inputs: Vec<String> = match entry {
                Ok(entry) => entry
                    .inputs
                    .iter()
                    .filter_map(|input| match input {
                        InputEntry::Name(name) => Some(name.clone()),
                        _ => None,
                    })
                    .collect(),
                Err(_) => Vec::new(),
            };
            self.lib
                .carry_out(self.action, self.options)
                .await
                .map_err(|error| error.answer_for(request_id.as_deref()))?;
            let configuration = self.lib.management()?.configuration()?;
            let producers = inputs
                .into_iter()
                .filter_map(|input| {
                    let producer = input.split('.').next().unwrap_or(&input).to_owned();
                    crate::management::apply::declared(&configuration.desired, &producer)
                        .map(|id| (producer, id.to_string()))
                })
                .collect();
            view.reads(producers);
            Ok(view)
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
    /// lib.settled(outcome.revision()).await?;
    /// lib.apply(Request::merge(part).remove("audit")).await?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// It returns when the change is checked and stored: the graph then
    /// carries it out one component at a time, and [`Self::settled`] waits
    /// for that. Every change is best effort: a component that fails stays
    /// failed, and nothing is put back.
    ///
    /// # Errors
    ///
    /// [`DrasiError::Refused`] with every fault at its place, when the
    /// definition is refused; [`DrasiError::RevisionConflict`] when the
    /// configuration is not at the expected revision;
    /// [`DrasiError::RequestConflict`] when the request ID was used for
    /// another request; [`DrasiError::NotFound`] when a removal or a
    /// snapshot names nothing; [`DrasiError::ShutDown`] after shutdown;
    /// [`DrasiError::Store`] when the configuration store fails.
    pub fn apply(&self, request: impl Into<Request>) -> ChangeRequest<'_, ApplyOutcome> {
        ChangeRequest::new(self, Action::Request(request.into()))
    }

    /// What [`Self::apply`] would do with the request, with the same
    /// options: the change it would make, and what a removal would throw
    /// away that its subscribers have not read. Nothing is stored.
    ///
    /// A mistake that only the plugin finds when it builds the object is not
    /// in the answer: the component fails when it is built.
    ///
    /// # Errors
    ///
    /// As for [`Self::apply`].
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
    /// definition. An [`crate::application::ApplicationEntry`] also gives
    /// DrasiLib the code that builds it.
    ///
    /// # Errors
    ///
    /// [`DrasiError::NameTaken`] when a component of any role has the name;
    /// otherwise as for [`Self::apply`].
    pub fn add_source(
        &self,
        name: impl Into<String>,
        source: impl IntoEntry,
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
    pub fn add_continuous_model(
        &self,
        name: impl Into<String>,
        model: impl IntoEntry,
    ) -> ChangeRequest<'_, ApplyOutcome> {
        self.add(RoleSection::ContinuousModels, name.into(), model)
    }

    /// Adds the reaction `name`: sends `reactions: {name: entry}` as a
    /// partial definition. An [`crate::application::ApplicationEntry`] (for
    /// example from [`crate::application::on_change`]) also gives DrasiLib
    /// the code that builds it.
    ///
    /// # Errors
    ///
    /// As for [`Self::add_source`].
    pub fn add_reaction(
        &self,
        name: impl Into<String>,
        reaction: impl IntoEntry,
    ) -> ChangeRequest<'_, ApplyOutcome> {
        self.add(RoleSection::Reactions, name.into(), reaction)
    }

    /// Adds a results view: the application reaction `name`, reading
    /// `inputs` with a snapshot input, so that at every start it gets the
    /// current rows of its inputs, then each change. Sends
    /// `reactions: {name: {kind: drasi.reaction/application, completion:
    /// handled, inputs}}` with the view's code, and returns the view. To
    /// stop reading, remove it with [`Self::remove_component`].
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
        let view = ResultsView::new();
        let mut entry = ComponentEntry {
            kind: "drasi.reaction/application".to_owned(),
            completion: Some(Completion::Handled),
            ..ComponentEntry::default()
        };
        entry.inputs = inputs
            .into_iter()
            .map(|input| InputEntry::Name(input.into()))
            .collect();
        let code: Arc<dyn ApplicationConstructor> = Arc::new(view.constructor());
        let mut request = ChangeRequest::new(
            self,
            Action::Add {
                section: RoleSection::Reactions,
                name: name.into(),
                entry: Ok(entry),
                code: Some(code),
            },
        );
        request.view = Some(view);
        request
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
    /// # Errors
    ///
    /// [`DrasiError::NotFound`] when no component has the name; a refusal
    /// naming the reader when another component of the definition's author
    /// reads it; otherwise as for [`Self::apply`].
    pub fn remove_component(&self, name: impl Into<String>) -> ChangeRequest<'_, ApplyOutcome> {
        self.apply(Request::removal(name))
    }

    /// Applies the configuration of the stored snapshot `name` as a full
    /// definition: a new revision, with the checks of any definition.
    ///
    /// # Errors
    ///
    /// [`DrasiError::NotFound`] when no snapshot has the name; otherwise as
    /// for [`Self::apply`].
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
    /// recorded complete is work it still does, unless a failure of its
    /// component holds it back. Dropping the future withdraws nothing.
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
            if !status.reconciling {
                if let Some(error) = &status.error {
                    return Err(DrasiError::Store(anyhow::anyhow!(
                        "revision {} could not be applied: {error}",
                        status.revision
                    )));
                }
                let publication = publications.borrow_and_update().clone();
                let graph = graph_state(&publication.desired, &publication.observed);
                // An accepted update the graph still completes by itself:
                // its component has no failure that holds it back.
                let completing =
                    committed
                        .borrow_and_update()
                        .pending_updates
                        .iter()
                        .any(|update| {
                            publication
                                .observed
                                .components
                                .get(&update.component_id)
                                .is_some_and(|component| component.failure.is_none())
                        });
                if status.applied && graph.change == ChangeStatus::Settled && !completing {
                    return Ok(Settled {
                        revision,
                        ended: if status.revision > revision {
                            ChangeEnd::Replaced {
                                by: status.revision,
                            }
                        } else {
                            ChangeEnd::Applied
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

    /// Starts the component `name`. It answers [`Started::Running`] when the
    /// component runs, and [`Started::Waiting`] when it is to run and waits
    /// for a part, with the causes when something needs fixing. After a
    /// failed creation the start builds the component again first.
    ///
    /// # Errors
    ///
    /// [`DrasiError::NotFound`] when no component has the name;
    /// [`DrasiError::RequestRefused`] when the component is already
    /// started, with the fix; the failure of the start otherwise.
    pub async fn start_component(&self, name: &str) -> Result<Started> {
        let (id, role, observed) = self.component_state(name)?;
        let state = observed.state();
        if state.is_active() {
            return Err(DrasiError::RequestRefused {
                component: name.to_owned(),
                state,
                fix: Fix::NotNeeded,
            });
        }
        let started = self.graph_runtime.start_component(&id, role.as_str()).await;
        if let Err(error) = started {
            let waits = error
                .downcast_ref::<GraphError>()
                .is_some_and(|error| matches!(error, GraphError::StartupIncomplete));
            if !waits {
                return Err(self.refusal(name, error));
            }
        }
        let (_, _, observed) = self.component_state(name)?;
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

    /// Stops the component `name`, keeping its object.
    ///
    /// # Errors
    ///
    /// [`DrasiError::NotFound`] when no component has the name;
    /// [`DrasiError::RequestRefused`] after a failed creation (the fix is a
    /// retry); the failure of the stop otherwise.
    pub async fn stop_component(&self, name: &str) -> Result<()> {
        let (id, role, observed) = self.component_state(name)?;
        let state = observed.state();
        if state == LifecycleState::CreationFailed {
            return Err(DrasiError::RequestRefused {
                component: name.to_owned(),
                state,
                fix: Fix::Retry,
            });
        }
        self.graph_runtime
            .stop_component(&id, role.as_str())
            .await
            .map_err(|error| self.refusal(name, error))
    }

    /// Builds or starts the component `name` again: after a failed creation
    /// it builds it again, after a failure it starts the same object again,
    /// and after a failed `stop` it calls `stop` again.
    ///
    /// # Errors
    ///
    /// [`DrasiError::NotFound`] when no component has the name;
    /// [`DrasiError::RequestRefused`] when it has no failure to retry; the
    /// failure of the retry otherwise.
    pub async fn retry_component(&self, name: &str) -> Result<()> {
        let (id, role, observed) = self.component_state(name)?;
        let state = observed.state();
        let result = match state {
            LifecycleState::CreationFailed | LifecycleState::Failed => self
                .graph_runtime
                .start_component(&id, role.as_str())
                .await
                .or_else(|error| match error.downcast_ref::<GraphError>() {
                    Some(GraphError::StartupIncomplete) => Ok(()),
                    _ => Err(error),
                }),
            LifecycleState::Stopping if observed.failure.is_some() => {
                self.graph_runtime.stop_component(&id, role.as_str()).await
            }
            _ => {
                return Err(DrasiError::RequestRefused {
                    component: name.to_owned(),
                    state,
                    fix: Fix::NotNeeded,
                })
            }
        };
        result.map_err(|error| self.refusal(name, error))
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

    /// The accepted configuration: its revision and desired state.
    ///
    /// Treat it as privileged: it may hold literal credentials.
    ///
    /// # Errors
    ///
    /// [`DrasiError::Store`] while the store cannot confirm a commit.
    pub fn configuration(&self) -> Result<CommittedConfiguration> {
        self.ready()?;
        self.management()?
            .configuration()
            .map_err(|error| DrasiError::from(error).answer())
    }

    /// Stores the accepted configuration as the snapshot `name`.
    ///
    /// # Errors
    ///
    /// [`DrasiError::NameTaken`] when a snapshot has the name;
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
    /// [`DrasiError::NotFound`] when no snapshot has the name.
    pub async fn snapshot(&self, name: &str) -> Result<CommittedConfiguration> {
        self.ready()?;
        self.management()?
            .load_snapshot(name.to_owned())
            .await
            .map_err(|error| DrasiError::from(error).answer())?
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
    /// fixing, and where the configuration is kept.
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
        Ok(publication
            .desired
            .nodes
            .iter()
            .filter_map(|node| {
                let role = crate::graph::runtime::Runtime::public_role(&publication.desired, node)?;
                filter.admits(role).then(|| {
                    info(
                        &publication.desired,
                        &publication.observed,
                        &owners,
                        node,
                        role,
                    )
                })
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
        publication
            .desired
            .nodes
            .iter()
            .find_map(|node| {
                let role = crate::graph::runtime::Runtime::public_role(&publication.desired, node)?;
                (node.name.as_str() == name).then(|| {
                    info(
                        &publication.desired,
                        &publication.observed,
                        &owners,
                        node,
                        role,
                    )
                })
            })
            .ok_or_else(|| DrasiError::NotFound {
                name: name.to_owned(),
            })
    }

    /// The data the source `name` offers: its labels and their properties,
    /// or `None` when it does not say.
    ///
    /// # Errors
    ///
    /// [`DrasiError::NotFound`] when no component has the name.
    pub async fn component_schema(&self, name: &str) -> Result<Option<crate::SourceSchema>> {
        let (id, _, _) = self.component_state(name)?;
        self.get_source_schema_by_id(&id)
            .await
            .map_err(DrasiError::answer)
    }

    /// The output metrics of the Continuous Query `name`.
    ///
    /// # Errors
    ///
    /// [`DrasiError::NotFound`] when no component has the name; an error
    /// when the component is not a Continuous Query, the only components
    /// that publish output metrics in this version.
    pub async fn component_metrics(
        &self,
        name: &str,
    ) -> Result<crate::metrics::ContinuousModelOutputMetricsSnapshot> {
        let (id, _, _) = self.component_state(name)?;
        self.get_continuous_model_output_metrics_by_id(&id)
            .await
            .map_err(DrasiError::answer)
    }

    /// The progress metrics of every continuous model, read without
    /// waiting, for a metrics callback that cannot await.
    ///
    /// # Errors
    ///
    /// When the instance is not initialized.
    pub fn progress_metrics(
        &self,
    ) -> Result<Vec<crate::metrics::ContinuousModelProgressMetricsSnapshot>> {
        self.continuous_model_progress_metrics()
    }

    /// Follows the instance's status: the current status first, then a new
    /// one at each change of the graph or of the configuration.
    ///
    /// The stream holds the instance weakly: it does not keep the instance,
    /// its runtime or its stores alive, and it ends when the instance shuts
    /// down or its last handle is dropped. When a status cannot be read at
    /// a change (the configuration store does not answer), the stream gives
    /// nothing for that change and waits for the next one; read
    /// [`Self::status`] for the error.
    pub fn watch(&self) -> impl futures::Stream<Item = InstanceStatus> + Send + 'static {
        let weak = WeakInstance {
            management: Arc::downgrade(&self.management),
            runtime: Arc::downgrade(&self.graph_runtime),
            running: Arc::downgrade(&self.running),
            shut_down: Arc::downgrade(&self.is_shutdown),
        };
        let receivers = self
            .graph_runtime
            .control()
            .ok()
            .zip(
                self.management()
                    .ok()
                    .map(|management| management.status_updates()),
            )
            .map(|(control, status)| (control.subscribe_registry(), status));
        futures::stream::unfold(
            (weak, receivers, true),
            |(weak, receivers, mut first)| async move {
                let (mut publications, mut updates) = receivers?;
                loop {
                    if !first {
                        tokio::select! {
                            changed = publications.changed() => changed.ok()?,
                            changed = updates.changed() => changed.ok()?,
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
                        return Some((status, (weak, Some((publications, updates)), false)));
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
                        crate::graph::runtime::Runtime::public_role(&publication.desired, node)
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

    fn add(
        &self,
        section: RoleSection,
        name: String,
        component: impl IntoEntry,
    ) -> ChangeRequest<'_, ApplyOutcome> {
        let (entry, code) = component.into_entry();
        ChangeRequest::new(
            self,
            Action::Add {
                section,
                name,
                entry: entry.into_component_entry(),
                code,
            },
        )
    }

    /// Refuses every request after shutdown.
    fn ready(&self) -> Result<()> {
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
        let publication = self.graph_runtime.control()?.registry_snapshot();
        let not_found = || DrasiError::NotFound {
            name: name.to_owned(),
        };
        let node = publication
            .desired
            .nodes
            .iter()
            .find(|node| node.name.as_str() == name)
            .ok_or_else(not_found)?;
        let role = crate::graph::runtime::Runtime::public_role(&publication.desired, node)
            .ok_or_else(not_found)?;
        let id = node.descriptor.id().clone();
        let observed = publication
            .observed
            .components
            .get(&id)
            .cloned()
            .ok_or_else(not_found)?;
        Ok((id, role, observed))
    }

    /// The answer to a failed operation on the component `name`: a request
    /// the graph refuses in the component's state is
    /// [`DrasiError::RequestRefused`].
    fn refusal(&self, name: &str, error: anyhow::Error) -> DrasiError {
        if let Some(GraphError::RequestRefused { state, .. }) = error.downcast_ref::<GraphError>() {
            return DrasiError::RequestRefused {
                component: name.to_owned(),
                state: *state,
                fix: match state {
                    LifecycleState::CreationFailed => Fix::Retry,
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
        let (factories, context) = self.management()?.definition_context();
        let compile = crate::definition::CompileContext::new(&factories, &context.instance_id)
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
        let directives = std::mem::take(&mut options.directives);
        let merge = options.mode == Some(ApplyMode::Merge);
        Ok(match request.kind {
            RequestKind::Replace(definition) => DefinitionRequest::Apply {
                definition,
                mode: if merge {
                    ApplyMode::Merge
                } else {
                    ApplyMode::Replace
                },
                directives,
                removals: Vec::new(),
            },
            RequestKind::Merge { put, remove } if remove.is_empty() => DefinitionRequest::Apply {
                definition: put,
                mode: ApplyMode::Merge,
                directives,
                removals: Vec::new(),
            },
            RequestKind::Merge { put, remove } => {
                if !replay {
                    self.known_names(&remove)?;
                }
                DefinitionRequest::Apply {
                    definition: put,
                    mode: ApplyMode::Merge,
                    directives,
                    removals: remove,
                }
            }
            RequestKind::Host(change) => {
                if !directives.is_empty() || merge {
                    return Err(DrasiError::invalid_config(
                        "a host's change takes no directive and no mode",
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
                DefinitionRequest::Permanent {
                    selection,
                    directives,
                }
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
                    directives,
                    removals: Vec::new(),
                }
            }
        })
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
                let revision = self.configuration()?.revision;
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

    /// Carries out a request: the definition request it makes, or a
    /// supplied batch, or the removal of one component.
    async fn carry_out(&self, action: Action, mut options: RequestOptions) -> Result<ApplyOutcome> {
        self.ready()?;
        let management = self.management()?;
        if let Some(batch) = options.provided.take() {
            let empty = matches!(
                &action,
                Action::Request(Request { kind: RequestKind::Merge { put, remove }, problem: None })
                    if remove.is_empty() && **put == GraphDefinition::new()
            );
            if !empty || !options.directives.is_empty() {
                return Err(DrasiError::invalid_config(
                    "in this version supplied objects go in a request of their own: `.provide(batch)` takes only an empty partial definition (Request::merge(GraphDefinition::new())) and no directive",
                ));
            }
            let (receipt, findings) = management
                .accept_found(
                    options.expected_revision,
                    options.request_id,
                    crate::management::AuthoringOperation::Provided(batch),
                )
                .await?;
            return Ok(ApplyOutcome::new(receipt, findings));
        }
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
            }) if options.directives.is_empty() && options.mode != Some(ApplyMode::Merge) => {
                // The snapshot's configuration, restored as it was stored.
                if self.snapshot(&name).await.is_err() {
                    return Err(DrasiError::NotFound { name });
                }
                let expected = match options.expected_revision {
                    Some(revision) => revision,
                    None => self.configuration()?.revision,
                };
                let request_id = match options.request_id {
                    Some(id) => id,
                    None => management.new_request_id().await?,
                };
                let (receipt, findings) = management
                    .restore_snapshot(name, expected, request_id)
                    .await?;
                return Ok(ApplyOutcome::new(receipt, findings));
            }
            Action::Request(request) => {
                self.definition_request(request, &mut options, replay)
                    .await?
            }
            action @ (Action::Add { .. } | Action::Update { .. }) => {
                let supplied = match &action {
                    Action::Add { name, code, .. } if !replay => {
                        code.clone().map(|code| (name.clone(), code))
                    }
                    _ => None,
                };
                let (definition, read) = self.one_entry(action, replay)?;
                if let Some(revision) = read {
                    options.expected_revision.get_or_insert(revision);
                }
                if let Some((name, code)) = supplied {
                    self.supply_code(&name, code)?;
                }
                DefinitionRequest::Apply {
                    definition: Box::new(definition),
                    mode: ApplyMode::Merge,
                    directives: std::mem::take(&mut options.directives),
                    removals: Vec::new(),
                }
            }
        };
        let (receipt, findings) = management
            .apply_definition(request, options.expected_revision, options.request_id)
            .await?;
        Ok(ApplyOutcome::new(receipt, findings))
    }

    /// The change a request would make, committing nothing.
    async fn preview_action(
        &self,
        action: Action,
        mut options: RequestOptions,
    ) -> Result<crate::management::Previewed> {
        self.ready()?;
        if options.provided.is_some() {
            return Err(DrasiError::invalid_config(
                "a request that supplies objects cannot be previewed in this version",
            ));
        }
        let request = match action {
            Action::Request(request) => {
                self.definition_request(request, &mut options, false)
                    .await?
            }
            action @ (Action::Add { .. } | Action::Update { .. }) => {
                let (definition, read) = self.one_entry(action, false)?;
                if let Some(revision) = read {
                    options.expected_revision.get_or_insert(revision);
                }
                DefinitionRequest::Apply {
                    definition: Box::new(definition),
                    mode: ApplyMode::Merge,
                    directives: std::mem::take(&mut options.directives),
                    removals: Vec::new(),
                }
            }
        };
        self.management()?
            .preview_definition(request, options.expected_revision, options.request_id)
            .await
            .map_err(DrasiError::from)
    }

    fn supply_code(&self, name: &str, code: Arc<dyn ApplicationConstructor>) -> Result<()> {
        let context = self
            .configuration
            .get()
            .ok_or_else(|| DrasiError::invalid_state("the instance is not initialized"))?;
        context.applications.insert(name.to_owned(), code);
        Ok(())
    }
}

/// One component as data.
fn info(
    desired: &crate::graph::GraphSnapshot,
    observed: &crate::graph::ObservedGraph,
    owners: &BTreeMap<ComponentId, String>,
    node: &crate::graph::NodeSnapshot,
    role: ComponentRole,
) -> ComponentInfo {
    let id = node.descriptor.id().clone();
    let component = observed.components.get(&id);
    let public = state::public_names(desired);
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
        supplied: !desired.specifications.contains_key(&id),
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
        id,
    }
}

/// What [`DrasiLib::watch`] holds of the instance: nothing that keeps it
/// alive.
struct WeakInstance {
    management: std::sync::Weak<std::sync::OnceLock<crate::management::Management>>,
    runtime: std::sync::Weak<crate::graph::runtime::Runtime>,
    running: std::sync::Weak<tokio::sync::RwLock<bool>>,
    shut_down: std::sync::Weak<std::sync::atomic::AtomicBool>,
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
    let graph = graph_state(&publication.desired, &publication.observed);
    let applied = status.applied && !status.reconciling;
    Ok(InstanceStatus {
        running,
        accepted_revision: status.revision,
        applied_revision: applied.then_some(status.revision),
        error: status.error.clone(),
        change: if applied {
            graph.change
        } else {
            ChangeStatus::Changing
        },
        needs_fixing: graph.needs_fixing,
        persistence: if status.persistent {
            Persistence::Kept
        } else {
            Persistence::Memory
        },
        orphan_cleanup: management.pruning().borrow().clone(),
    })
}
