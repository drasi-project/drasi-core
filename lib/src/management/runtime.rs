// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use anyhow::{Context, Result};
use futures::future::BoxFuture;
use tokio::sync::{mpsc, oneshot, watch, RwLock};

use super::*;
use crate::error::{OperationFailures, RetainedError};
use crate::graph::{instance::InstanceGraph, *};
use drasi_contracts::configuration_change::{ChangeDirective, ConfigurationChange};

mod apply;
mod prepare;
mod update_planning;

mod definitions;
mod driver;
mod handle;
mod isolated;

use definitions::*;
pub(crate) use definitions::{compose_definition, equivalent};
pub(super) use definitions::{normalize, normalize_for_store};
use driver::*;

pub(crate) enum AuthoringOperation {
    Definitions(ConfigurationRequest),
    /// A graph definition applied, or the selected references of the
    /// current configuration made permanent (8.2).
    Definition(super::DefinitionRequest),
    /// A whole desired state with one-time directives already by ID, which
    /// the configuration change carries: the share a child instance of an
    /// isolation group receives (4.6). A definition request resolves its
    /// directives itself.
    Directed {
        input: ConfigurationRequest,
        directives: Vec<ChangeDirective>,
    },
    Topology(Box<dyn FnOnce(&mut ComponentIds) -> GraphResult<DesiredTopology> + Send>),
    Scoped(Box<dyn FnOnce(&mut ComponentIds) -> GraphResult<ComponentBatch> + Send>),
    Provided(ComponentBatch),
    QueryUpdate {
        id: ComponentId,
        generation: ComponentGeneration,
        configuration: crate::config::AssignedQueryConfig,
    },
    /// Query declarations, each assembled into a process-local component
    /// batch. A temporary adapter for `DrasiLibBuilder::with_query` and
    /// `DrasiLib::add_query` until graph definitions replace them.
    Queries(Vec<crate::config::QueryConfig>),
    Initial {
        queries: Vec<crate::config::QueryConfig>,
        graph_batches: Vec<Arc<crate::graph::instance::PendingComponents>>,
        graph_factories: Vec<crate::graph::instance::components::ComponentBatchDeclaration>,
    },
    Edit {
        generations: BTreeMap<ComponentId, ComponentGeneration>,
        edit: Box<dyn FnOnce(&mut DesiredInstance) -> Result<()> + Send>,
        delete_owned_resources: BTreeSet<ComponentId>,
        /// Removed components whose data the request keeps (`keepData`).
        keep_data: BTreeSet<ComponentId>,
        /// Stable description of the requested change. When present, a retry
        /// with the same request ID and key returns the original receipt.
        replay: Option<Vec<u8>>,
    },
}

enum Command {
    NewRequestId(oneshot::Sender<Result<String>>),
    Accept {
        expected: u64,
        request: String,
        operation: AuthoringOperation,
        activation: crate::graph::instance::StartupCancellation,
        reply: oneshot::Sender<Result<AcceptanceReceipt>>,
    },
    AcceptAuto {
        expected: Option<u64>,
        request: Option<String>,
        operation: AuthoringOperation,
        activation: crate::graph::instance::StartupCancellation,
        reply: oneshot::Sender<Result<AcceptanceReceipt>>,
    },
    RestoreSnapshot {
        name: String,
        expected: u64,
        request: String,
        reply: oneshot::Sender<Result<AcceptanceReceipt>>,
    },
    /// The change a definition request would make, without committing it.
    Preview {
        request: super::DefinitionRequest,
        expected: Option<u64>,
        request_id: Option<String>,
        reply: oneshot::Sender<Result<ConfigurationChange>>,
    },
    Reconcile(
        crate::graph::instance::StartupCancellation,
        oneshot::Sender<Result<ManagementStatus>>,
    ),
    /// Resolves the stored references with the values of this run before
    /// the instance starts.
    ResolveForStart(oneshot::Sender<Result<()>>),
    Register(Arc<dyn ComponentFactory>, oneshot::Sender<Result<()>>),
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
    /// `confirm_cleanup` requires confirmed instance cleanup before a shutdown close;
    /// a terminal shutdown failure releases the store without it.
    Close {
        reply: oneshot::Sender<Result<()>>,
        confirm_cleanup: bool,
    },
}

pub(crate) struct Management {
    commands: mpsc::Sender<Command>,
    desired: watch::Receiver<CommittedConfiguration>,
    /// The registered component factories, published again whenever one
    /// is registered.
    factories: watch::Receiver<FactoryRegistry>,
    /// What compiling, normalizing and exporting a definition read besides
    /// the factories.
    definitions: DefinitionContext,
    status: watch::Receiver<ManagementStatus>,
    task: tokio::sync::Mutex<ManagementTask>,
    graph: Arc<InstanceGraph>,
    running: Arc<RwLock<bool>>,
    confirmed: Arc<AtomicBool>,
    guarantees: ConfigurationStoreGuarantees,
    runtime: std::sync::Weak<crate::graph::runtime::Runtime>,
}

/// The instance's ID, its provider factories and the parameter values of
/// this run.
#[derive(Clone)]
pub(crate) struct DefinitionContext {
    pub(crate) instance_id: String,
    pub(crate) providers: crate::definition::ProviderRegistry,
    pub(crate) parameters: BTreeMap<String, serde_json::Value>,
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
                CloseProgress::Requested(receive) => match receive.await {
                    Ok(Ok(())) => {
                        self.close_acknowledged = true;
                        self.close = CloseProgress::Joining(None);
                    }
                    Ok(Err(error)) => {
                        // The driver still owns the store and permits another close attempt.
                        self.close = CloseProgress::Open;
                        return Err(error);
                    }
                    Err(error) => {
                        self.close = CloseProgress::Joining(Some(
                            anyhow::Error::new(error)
                                .context("management close acknowledgement interrupted"),
                        ));
                    }
                },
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

pub(super) struct ManagedResource {
    pub(super) resolver: Arc<dyn ManagementResourceResolver>,
    pub(super) instance_id: String,
    pub(super) graph_id: String,
    pub(super) specification: ResourceSpecification,
    pub(super) entry: crate::graph::ResourceEntry,
    /// Gives a temporary store its location; `None` outside an instance.
    pub(super) temporary: Option<super::temporary::TemporaryStores>,
    /// The graph's own objects; `None` outside an instance.
    pub(super) graph: Option<GraphObjects>,
    /// The builder's named index providers; `None` outside an instance.
    pub(super) application_stores: Option<ApplicationStores>,
}

/// The index providers the program gave the builder by name
/// (`DrasiLibBuilder::with_index_provider`). Each supplies the definition's
/// `kind: application` store of its name, ahead of the host's resolver.
pub(crate) type ApplicationStores =
    Arc<BTreeMap<String, Arc<dyn drasi_core::graph::IndexProvider>>>;

/// The objects of the running instance that DrasiLib builds its own entries
/// from: `inspection` from the inspector, `queryRecovery` from the
/// published output readers, `configurationJournal` from the configuration
/// store and the committed revisions. None holds a component or the
/// graph's controller.
#[derive(Clone)]
pub(super) struct GraphObjects {
    pub(super) inspector: crate::graph::GraphInspector,
    pub(super) outputs: crate::graph::OutputCatalogue,
    pub(super) journal: super::ConfigurationJournal,
}

impl ManagedResource {
    /// The entries only DrasiLib has the objects for; `None` for an entry
    /// the host's resolver resolves.
    fn resolve_own(
        &self,
        dependencies: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> Option<Result<ResourceHandle>> {
        use crate::graph::{ResourceEntry, ResourceRole};
        let expect = |role: ResourceRole| {
            anyhow::ensure!(
                dependencies.is_empty() && self.specification.role == role,
                "a `{}` entry is a {role:?} resource without dependencies",
                self.entry.kind_name()
            );
            self.graph.as_ref().ok_or_else(|| {
                anyhow::anyhow!(
                    "a `{}` entry is resolved by the DrasiLib instance whose graph it reads",
                    self.entry.kind_name()
                )
            })
        };
        Some(match &self.entry {
            // A component's queue of scheduled work is DrasiLib's own object.
            ResourceEntry::Scheduling { .. } => {
                if dependencies.is_empty() && self.specification.role == ResourceRole::FutureQueue {
                    Ok(Arc::new(crate::graph::QuerySchedulingResource::default()).resource())
                } else {
                    Err(anyhow::anyhow!(
                        "a `scheduling` entry is a FutureQueue resource without dependencies"
                    ))
                }
            }
            ResourceEntry::Inspection {} => expect(ResourceRole::Inspection).map(|graph| {
                ResourceHandle::new(
                    ResourceRole::Inspection,
                    Arc::new(crate::graph::GraphInspectionResource(
                        graph.inspector.clone(),
                    )),
                )
            }),
            ResourceEntry::ConfigurationJournal {} => {
                expect(ResourceRole::Inspection).map(|graph| {
                    ResourceHandle::new(ResourceRole::Inspection, Arc::new(graph.journal.clone()))
                })
            }
            ResourceEntry::QueryRecovery { component, port } => expect(ResourceRole::LiveResults)
                .map(|graph| {
                    ResourceHandle::new(
                        ResourceRole::LiveResults,
                        Arc::new(crate::graph::QueryResultsResource(
                            graph
                                .outputs
                                .query_recovery(crate::graph::OutputEndpoint::new(
                                    component.clone(),
                                    port.clone(),
                                )),
                        )),
                    )
                }),
            ResourceEntry::Indexes {
                provider: drasi_contracts::resources::ProviderReference::Instance(name),
                implementation: None,
                configuration_version: None,
                temporary: false,
            } => {
                let provider = self.application_stores.as_ref()?.get(name)?;
                if dependencies.is_empty() && self.specification.role == ResourceRole::IndexBackend
                {
                    Ok(crate::graph::QueryIndexProviderResource::handle(
                        ResourceRole::IndexBackend,
                        provider.clone(),
                    )
                    .with_shared_identity(provider.clone()))
                } else {
                    Err(anyhow::anyhow!(
                        "the application store `{name}` is an IndexBackend resource without dependencies"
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
