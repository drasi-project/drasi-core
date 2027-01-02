// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use anyhow::{Context, Result};
use futures::future::BoxFuture;
use tokio::sync::{mpsc, oneshot, watch, RwLock};

use super::keeping::KeepingSession;
use super::*;
use crate::error::{OperationFailures, RetainedError};
use crate::graph::{instance::InstanceGraph, *};
use crate::status::Persistence;
use drasi_contracts::configuration_change::{ChangeDirective, ChangeMode, ConfigurationChange};

mod apply;
mod basis;
mod prepare;
mod update_planning;

mod definitions;
mod driver;
mod erasures;
mod handle;
mod hosted;
mod isolated;
mod open_change;
mod serve;

use basis::Basis;
#[cfg(test)]
pub(crate) use definitions::what_is_ours;
use definitions::*;
pub(crate) use definitions::{compose_definition, equivalent};
pub(super) use definitions::{normalize, normalize_for_store};
use driver::*;
use erasures::{is_erased, Erasures};
use open_change::OpenState;
pub(crate) use open_change::{put_back_of, put_back_what_is_open};
use serve::*;

/// How a request is carried out (rule 28). The default is best effort, and what it stops
/// finishes its work first.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct RequestMode {
    /// The time limit of the change, when it is all-or-nothing.
    pub(crate) all_or_nothing: Option<std::time::Duration>,
    /// How the change stops what it stops (rule P5).
    pub(crate) stop: ChangeStop,
    /// Whether the instance may keep its configuration on disk no longer after it (rule 47).
    pub(crate) ending_persistence: bool,
}

impl RequestMode {
    fn change_mode(self) -> ChangeMode {
        match self.all_or_nothing {
            Some(_) => ChangeMode::AllOrNothing,
            None => ChangeMode::BestEffort,
        }
    }
}

pub(crate) enum AuthoringOperation {
    /// A graph definition applied, or the selected references of the
    /// current configuration made permanent (8.2).
    Definition(super::DefinitionRequest),
    /// A whole desired state with one-time directives already by ID, which
    /// the configuration change carries: the share a child instance of an
    /// isolation group receives (4.6). A definition request resolves its
    /// directives itself.
    #[cfg_attr(not(feature = "internals"), allow(dead_code))]
    Directed {
        input: ConfigurationRequest,
        directives: Vec<ChangeDirective>,
        /// The components that stop at once.
        at_once: BTreeSet<ComponentId>,
    },
}

/// What a preview answers: the change, what then waits, and what waits in
/// the author's part of the proposed configuration alone, which is what
/// `validate` answers for a whole definition (`lib/spec/graph_topology.qnt`,
/// V1).
pub(crate) struct Previewed {
    pub(crate) change: ConfigurationChange,
    pub(crate) findings: super::Findings,
    pub(crate) authored: Vec<crate::status::Cause>,
    pub(crate) loses: Vec<super::PlannedLoss>,
    /// Whether the instance would keep its configuration on disk no longer.
    pub(crate) ends_persistence: bool,
}

enum Command {
    NewRequestId(oneshot::Sender<Result<String>>),
    #[cfg_attr(not(feature = "internals"), allow(dead_code))]
    Accept {
        expected: u64,
        request: String,
        operation: AuthoringOperation,
        activation: crate::graph::instance::StartupCancellation,
        reply: oneshot::Sender<Result<AcceptanceReceipt>>,
    },
    /// An accepted request answers with its receipt and what then waits.
    AcceptAuto {
        expected: Option<u64>,
        request: Option<String>,
        operation: AuthoringOperation,
        mode: RequestMode,
        activation: crate::graph::instance::StartupCancellation,
        reply: oneshot::Sender<Result<(AcceptanceReceipt, super::Findings)>>,
    },
    RestoreSnapshot {
        name: String,
        expected: Option<u64>,
        request: String,
        mode: RequestMode,
        reply: oneshot::Sender<Result<(AcceptanceReceipt, super::Findings)>>,
    },
    /// Puts the open change of this revision back.
    Withdraw(u64, oneshot::Sender<Result<u64>>),
    /// The change a definition request would make, without committing it.
    Preview {
        request: super::DefinitionRequest,
        expected: Option<u64>,
        request_id: Option<String>,
        mode: RequestMode,
        reply: oneshot::Sender<Result<Previewed>>,
    },
    Reconcile(
        crate::graph::instance::StartupCancellation,
        oneshot::Sender<Result<ManagementStatus>>,
    ),
    /// Has the graph make the retry of one component that a person asked for.
    Retry(oneshot::Sender<Result<ManagementStatus>>),
    /// Resolves the stored references with the values of this run before
    /// the instance starts.
    ResolveForStart(oneshot::Sender<Result<()>>),
    Receipt(String, oneshot::Sender<Result<Option<AcceptanceReceipt>>>),
    /// The journaled changes after a revision.
    ConfigurationChanges(u64, oneshot::Sender<Result<Vec<ConfigurationChange>>>),
    Snapshot(String, oneshot::Sender<Result<CommittedConfiguration>>),
    LoadSnapshot(
        String,
        oneshot::Sender<Result<Option<CommittedConfiguration>>>,
    ),
    ListSnapshots(
        Option<String>,
        std::num::NonZeroUsize,
        oneshot::Sender<Result<Vec<ConfigurationSnapshotSummary>>>,
    ),
    DeleteSnapshot(String, u64, oneshot::Sender<Result<bool>>),
    /// The user sets the switch of a component.
    SetSwitch {
        component: ComponentId,
        command: drasi_graph_runner::Command,
        reply: oneshot::Sender<Result<()>>,
    },
    /// `confirm_cleanup` requires confirmed instance cleanup before a shutdown close;
    /// a terminal shutdown failure releases the store without it.
    Close {
        reply: oneshot::Sender<Result<()>>,
        confirm_cleanup: bool,
    },
}

/// The state of desired-configuration management.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManagementStatus {
    /// The accepted configuration revision this status describes.
    pub revision: u64,
    /// The revision of the all-or-nothing change that is open, if one is. The other facts of
    /// this status are then those of the configuration from before that change, which the
    /// graph has until the change is prepared, and an error can be one of a step of the change
    /// that is tried again.
    pub open_change: Option<u64>,
    /// Where the accepted configuration is kept.
    pub persistence: crate::status::Persistence,
    /// A newer revision was accepted and is not yet applied.
    pub reconciling: bool,
    /// The last apply or confirmation failure, if any.
    pub error: Option<String>,
    /// The revision's desired topology was applied to the graph.
    pub applied: bool,
    /// The change is not applied and waits for a component whose `stop` or `dispose` failed.
    /// The component names the failure, so it is no `error`.
    pub waits_for_a_clean_up: bool,
    /// Only these components of the change wait for that clean-up, when there are any. The
    /// graph has the rest.
    #[serde(skip)]
    pub(crate) waiting: BTreeSet<ComponentId>,
    /// The removed components that the graph has, or gets, only to erase what they have left.
    #[serde(skip)]
    pub(crate) erasing: BTreeSet<ComponentId>,
    /// The observed graph matches the applied topology: every desired
    /// component and resource is realized in its desired state and no
    /// component update is pending. It does not consider `reconciling`,
    /// `error` or `applied`; [`Self::converged`] combines them.
    pub topology_converged: bool,
    /// Resources whose realization failed, with the failure.
    pub resource_errors: BTreeMap<ResourceId, String>,
}

impl ManagementStatus {
    /// Whether management has fully converged on the current revision: it
    /// is applied, not reconciling a newer one, has no error and no resource
    /// errors, and the topology converged.
    pub fn converged(&self) -> bool {
        !self.reconciling
            && self.error.is_none()
            && self.applied
            && self.topology_converged
            && self.resource_errors.is_empty()
    }
}

pub(crate) struct Management {
    commands: mpsc::Sender<Command>,
    desired: watch::Receiver<CommittedConfiguration>,
    /// The component types of the driver, as it published them last.
    component_types: watch::Receiver<ComponentTypeRegistry>,
    /// What compiling, normalizing and exporting a definition read besides
    /// the component types.
    definitions: DefinitionContext,
    status: watch::Receiver<ManagementStatus>,
    task: tokio::sync::Mutex<ManagementTask>,
    graph: Arc<InstanceGraph>,
    running: Arc<RwLock<bool>>,
    confirmed: Arc<AtomicBool>,
    /// The orphan inventory and pruning of each start (7.2).
    pruner: Arc<super::pruning::Pruner>,
}

/// The instance's ID, its provider factories and the parameter values of
/// this run.
#[derive(Clone)]
pub(crate) struct DefinitionContext {
    pub(crate) instance_id: String,
    pub(crate) providers: crate::definition::ProviderRegistry,
    pub(crate) parameters: BTreeMap<String, serde_json::Value>,
    /// The hosts the builder declared that add components of their own.
    pub(crate) host_owners: BTreeSet<String>,
}

struct ManagementTask {
    driver: tokio::task::JoinHandle<()>,
    close: CloseProgress,
    close_acknowledged: bool,
}

enum CloseProgress {
    Open,
    Requested(oneshot::Receiver<Result<()>>),
    Joining(Option<anyhow::Error>),
    Complete(Result<(), RetainedError>),
}

impl ManagementTask {
    fn new(driver: tokio::task::JoinHandle<()>) -> Self {
        Self {
            driver,
            close: CloseProgress::Open,
            close_acknowledged: false,
        }
    }

    async fn close(
        &mut self,
        commands: &mpsc::Sender<Command>,
        confirm_cleanup: bool,
    ) -> Result<()> {
        loop {
            match &mut self.close {
                CloseProgress::Open => match commands.reserve().await {
                    Ok(permit) => {
                        let (send, receive) = oneshot::channel();
                        self.close = CloseProgress::Requested(receive);
                        permit.send(Command::Close {
                            reply: send,
                            confirm_cleanup,
                        });
                    }
                    Err(_) => {
                        self.close = CloseProgress::Joining(Some(ManagementError::Closed.into()));
                    }
                },
                CloseProgress::Requested(receive) => {
                    match crate::answer::of(commands, receive).await {
                        Some(Ok(())) => {
                            self.close_acknowledged = true;
                            self.close = CloseProgress::Joining(None);
                        }
                        Some(Err(error)) => {
                            // The driver still owns the store and permits another close attempt.
                            self.close = CloseProgress::Open;
                            return Err(error);
                        }
                        None => {
                            self.close = CloseProgress::Joining(Some(anyhow::anyhow!(
                                "management close acknowledgement interrupted"
                            )));
                        }
                    }
                }
                CloseProgress::Joining(prior) => {
                    let joined = (&mut self.driver).await.context("management driver failed");
                    let result = match (joined, prior.take()) {
                        (Ok(()), None) => Ok(()),
                        (Ok(()), Some(error)) | (Err(error), None) => Err(error),
                        (Err(error), Some(prior)) => Err(error.context(OperationFailures::new(
                            "management close acknowledgement also failed",
                            vec![prior],
                        ))),
                    };
                    self.close = CloseProgress::Complete(result.map_err(RetainedError::from));
                }
                CloseProgress::Complete(result) => {
                    return result.clone().map_err(anyhow::Error::new);
                }
            }
        }
    }
}

pub(crate) struct ManagedResource {
    pub(super) resolver: Arc<dyn ManagementResourceResolver>,
    pub(super) instance_id: String,
    pub(super) graph_id: String,
    pub(super) specification: ResourceSpecification,
    pub(super) entry: crate::graph::ResourceEntry,
    /// Gives a temporary store its location; `None` outside an instance.
    pub(super) temporary: Option<super::temporary::TemporaryStores>,
    /// The builder's named state stores; `None` outside an instance.
    pub(super) application_stores: Option<ApplicationStores>,
}

/// The state stores the program gave the builder by name
/// (`DrasiLibBuilder::with_state_store`). Each supplies the definition's
/// `drasi.state-store/application` store of its name, ahead of the host's
/// resolver.
pub(crate) type ApplicationStores = Arc<BTreeMap<String, Arc<dyn drasi_core::graph::StateStore>>>;

impl ManagedResource {
    /// The entries only DrasiLib has the objects for; `None` for an entry
    /// the host's resolver resolves.
    fn resolve_own(
        &self,
        dependencies: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> Option<Result<ResourceHandle>> {
        use crate::graph::{ResourceEntry, ResourcePurpose};
        Some(match &self.entry {
            ResourceEntry::MemoryStateStore { enable_archive } => {
                if dependencies.is_empty()
                    && self.specification.purpose == ResourcePurpose::StateStore
                {
                    Ok(crate::graph::QueryStateStoreResource::handle(
                        ResourcePurpose::StateStore,
                        crate::graph::StoreInMemory::shared(*enable_archive),
                    ))
                } else {
                    Err(anyhow::anyhow!(
                        "a store in memory is a state store resource without dependencies"
                    ))
                }
            }
            ResourceEntry::StateStore {
                provider: drasi_contracts::resources::ProviderReference::Instance(name),
                implementation: None,
                configuration_version: None,
                temporary: false,
            } => {
                let provider = self.application_stores.as_ref()?.get(name)?;
                if dependencies.is_empty()
                    && self.specification.purpose == ResourcePurpose::StateStore
                {
                    Ok(crate::graph::QueryStateStoreResource::handle(
                        ResourcePurpose::StateStore,
                        provider.clone(),
                    )
                    .with_shared_identity(provider.clone()))
                } else {
                    Err(anyhow::anyhow!(
                        "the application store `{name}` is a state store resource without dependencies"
                    ))
                }
            }
            _ => return None,
        })
    }
}

#[async_trait::async_trait]
impl ResourceConstructor for ManagedResource {
    async fn construct(&self) -> Result<ResourceHandle> {
        self.construct_with_dependencies(&BTreeMap::new()).await
    }

    async fn construct_with_dependencies(
        &self,
        dependencies: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> Result<ResourceHandle> {
        if let Some(resolved) = self.resolve_own(dependencies) {
            return resolved;
        }
        let entry = match &self.temporary {
            Some(temporary) => temporary.fill(&self.specification.id, &self.entry)?,
            None => self.entry.clone(),
        };
        self.resolver
            .resolve_with_dependencies(
                &self.instance_id,
                &self.graph_id,
                &self.specification,
                &entry,
                dependencies,
            )
            .await
    }
}

/// Closes a session the builder opened when opening the instance fails.
pub(super) async fn close_failed_open(
    store: &dyn ConfigurationSession,
    error: anyhow::Error,
) -> anyhow::Error {
    close_failed_restore(store, error).await
}

async fn close_failed_restore(
    store: &dyn ConfigurationSession,
    error: anyhow::Error,
) -> anyhow::Error {
    match store.close().await {
        Ok(()) => error,
        Err(cleanup) => error.context(crate::error::OperationFailures::new(
            "configuration restore cleanup also failed",
            vec![cleanup],
        )),
    }
}

#[cfg(test)]
mod tests;
