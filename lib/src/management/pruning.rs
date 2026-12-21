// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Orphan inventory and background pruning (spec 7.2, "Orphans"; decided 10
//! December 2026).
//!
//! At every start, once the configuration is known and reconciled, the
//! instance lists the owners of data in each persistent store it declares
//! ([`StateStore::inventory`]) and of external state its kinds keep
//! ([`OwnedStateInventory`](crate::graph::OwnedStateInventory)), and a
//! background task erases the data of owners no component of the
//! configuration has. Start-up never waits for
//! it; [`crate::DrasiLib::status`] reports what it found and did
//! (`orphan_cleanup`).
//!
//! **This instance's owners.** A store may be shared with other instances,
//! and a component ID says nothing about which instance wrote it. Each
//! persistent store therefore keeps this instance's *owner record*: every
//! owner the instance has had (component IDs, the owners of generated
//! resources, query helpers), and the kind of each component whose kind
//! keeps external state. Only an owner the record names and the
//! configuration no longer has is an orphan. A store that cannot list what
//! it holds is reported and nothing in it is pruned.
//!
//! **What is never erased.** A journal with admitted writes its subscriber has
//! not completed, and delivery progress with a delivery not fully
//! confirmed, are kept and reported each start; accepted data is never
//! dropped quietly (spec 7.5: an operator removes them with `retire`).
//!
//! **Erasing.** A store erases an owner's partitions
//! ([`StateStore::erase_owner`]); a kind erases its external state with
//! the erase its components run on deletion, reached through a live
//! component of the kind. One entry at a time; an owner leaves the record
//! only once everything it held is gone, so a crash part-way through is
//! resumed at the next start.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use anyhow::Context as _;
use drasi_contracts::sync::MutexExt;
use drasi_core::graph::{StateStore, StorageOwner, StoreInventory};
use serde::{Deserialize, Serialize};
use tokio::sync::{watch, Mutex};

use crate::graph::{
    CapturedComponentConfiguration, ComponentConstruction, ComponentId, ComponentState,
    OwnedStateEntry, OwnedStateQuery, OwnedStateReach, ResourceId,
};

use super::{CommittedConfiguration, DesiredInstance, DirectiveAction};

/// The scope of the owner record in each persistent store.
const RECORD_SCOPE: &str = "owner-record";
/// Owners per stored value of the owner record.
const RECORD_CHUNK: usize = 4096;

/// The namespace of the IDs DrasiLib derives for its own stored records.
fn derived_namespace() -> anyhow::Result<ComponentId> {
    Ok(ComponentId::try_new(
        "4970a5d6-45f1-5a0f-906f-3f164bccdc71",
    )?)
}

/// The owner of the data a generated or declared resource keeps in a store:
/// stable for the instance, graph and resource.
///
/// # Errors
///
/// Returns an error for an identifier that cannot be part of an ID.
pub fn resource_owner_id(
    instance: &str,
    graph: &str,
    resource: &ResourceId,
) -> anyhow::Result<ComponentId> {
    Ok(ComponentId::derive_owned(
        &derived_namespace()?,
        &format!(
            "{}:{instance}:{}:{graph}:{}",
            instance.len(),
            graph.len(),
            resource.as_str()
        ),
    )?)
}

/// The owner of this instance's owner record in a store.
fn record_owner(instance: &str) -> anyhow::Result<ComponentId> {
    Ok(ComponentId::derive_owned(
        &derived_namespace()?,
        &format!("owner-record:{}:{instance}", instance.len()),
    )?)
}

/// What the background pruning of one start found and did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PruningStatus {
    /// The start this report belongs to, counted from one in this process;
    /// zero before the first.
    pub run: u64,
    /// Where the run is.
    pub phase: PruningPhase,
    /// What each persistent store could list.
    pub stores: BTreeMap<ResourceId, StoreListing>,
    /// Every orphan found, with what happened to it.
    pub orphans: Vec<Orphan>,
}

impl Default for PruningStatus {
    fn default() -> Self {
        Self {
            run: 0,
            phase: PruningPhase::NotStarted,
            stores: BTreeMap::new(),
            orphans: Vec::new(),
        }
    }
}

impl PruningStatus {
    /// Whether this run has ended, with or without pruning.
    pub fn is_done(&self) -> bool {
        matches!(
            self.phase,
            PruningPhase::Finished | PruningPhase::Skipped { .. } | PruningPhase::Failed { .. }
        )
    }
}

/// The phase of a pruning run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "phase")]
pub enum PruningPhase {
    /// The instance has not started.
    NotStarted,
    /// Listing the owners of stored data.
    Inventorying,
    /// Erasing orphans, one at a time.
    Pruning,
    /// Every orphan was handled; see each one's outcome.
    Finished,
    /// The run did not inventory anything.
    Skipped {
        /// Why.
        reason: String,
    },
    /// The run stopped on an error; the next start runs again.
    Failed {
        /// The error.
        error: String,
    },
}

/// What a persistent store could list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "listing")]
pub enum StoreListing {
    /// The store listed its owners.
    Listed {
        /// Partitions the store holds.
        partitions: usize,
        /// Partitions whose owner the store cannot tell; never pruned.
        unmapped: Vec<String>,
    },
    /// The store cannot list its owners; nothing in it is pruned.
    Unlisted,
    /// The store or its owner record could not be read.
    Unavailable {
        /// The error.
        error: String,
    },
}

/// One orphan: data whose owner the configuration no longer has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Orphan {
    /// The owner, when known.
    pub owner: Option<ComponentId>,
    /// Where the data is.
    pub location: OrphanLocation,
    /// What happened to it.
    pub outcome: OrphanOutcome,
}

/// Where an orphan's data is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "location")]
pub enum OrphanLocation {
    /// A partition of a persistent store.
    Store {
        /// The store.
        store: ResourceId,
        /// The graph scope of the partition.
        scope: String,
    },
    /// External state of a kind.
    External {
        /// The kind (its implementation name).
        kind: String,
        /// The kind's key for the state; empty when it was not reached.
        key: String,
        /// The live component whose settings reached it; `None` when none
        /// could.
        via: Option<ComponentId>,
    },
}

/// What happened to an orphan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "outcome")]
pub enum OrphanOutcome {
    /// Waiting to be erased.
    Pending,
    /// Erased.
    Pruned,
    /// Kept: erasing it would drop accepted data.
    Kept {
        /// Why.
        reason: KeptReason,
    },
    /// External state no live component of its kind can reach.
    Unreachable,
    /// Erasing failed; the next start tries again.
    Failed {
        /// The error.
        error: String,
    },
}

/// Why an orphan is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum KeptReason {
    /// A journal holds admitted writes its subscriber has not completed.
    UnreadAdmission,
    /// Delivery progress records a delivery not fully confirmed.
    UnconfirmedDelivery,
}

/// This instance's owners in one store, with the kind of each component
/// whose kind keeps external state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct OwnerRecord {
    owners: BTreeMap<ComponentId, Option<String>>,
}

/// Every owner the configuration has now, with the external-state kind of
/// each component whose factory inventories external state.
pub(crate) struct LiveOwners {
    pub(crate) owners: BTreeMap<ComponentId, Option<String>>,
}

impl LiveOwners {
    pub(crate) fn of(
        instance: &str,
        desired: &DesiredInstance,
        external: impl Fn(&crate::graph::ImplementationIdentity) -> bool,
    ) -> anyhow::Result<Self> {
        let topology = &desired.topology;
        let mut owners = BTreeMap::new();
        for component in &topology.components {
            let id = component.descriptor.id();
            let kind = match &component.construction {
                ComponentConstruction::Factory(specification)
                    if external(&specification.implementation) =>
                {
                    Some(specification.implementation.name.to_string())
                }
                _ => None,
            };
            owners.insert(id.clone(), kind);
            owners.insert(
                ComponentId::derive_owned(id, crate::graph::QUERY_SCHEDULED_HELPER)?,
                None,
            );
        }
        for resource in &topology.resources {
            owners.insert(
                resource_owner_id(instance, &topology.graph_id, &resource.id)?,
                None,
            );
        }
        owners.insert(record_owner(instance)?, None);
        Ok(Self { owners })
    }

    fn contains(&self, owner: &ComponentId) -> bool {
        self.owners.contains_key(owner)
    }
}

/// One persistent store of the configuration.
struct Store {
    id: ResourceId,
    provider: Arc<dyn StateStore>,
    /// The store's handle when the run constructed it, to close after.
    constructed: Option<crate::graph::ResourceHandle>,
}

/// A live component that can reach its kind's external state.
struct Reach {
    kind: String,
    reach: OwnedStateReach,
    factory: Arc<dyn crate::graph::ComponentFactory>,
}

/// One erase to do.
enum Work {
    Store {
        store: usize,
        entry: StorageOwner,
    },
    External {
        reach: usize,
        entry: OwnedStateEntry,
    },
}

/// What the instance's graph offers the pruner.
#[derive(Clone)]
pub(crate) struct PruningContext {
    pub(crate) instance_id: String,
    pub(crate) graph: Arc<crate::graph::instance::InstanceGraph>,
    pub(crate) desired: watch::Receiver<CommittedConfiguration>,
    pub(crate) management: watch::Receiver<super::ManagementStatus>,
    pub(crate) running: Arc<tokio::sync::RwLock<bool>>,
    /// Constructs a declared store no component uses now.
    pub(crate) resolver: Arc<dyn super::ManagementResourceResolver>,
    pub(crate) application_stores: super::runtime::ApplicationStores,
    pub(crate) providers: crate::definition::ProviderRegistry,
    /// Whether this instance holds its whole configuration. A child of an
    /// isolation group holds only its share, so it never prunes.
    pub(crate) owns_configuration: bool,
}

/// The pruner of one instance: the status of its runs, its background
/// tasks and the lock over the owner records.
pub(crate) struct Pruner {
    context: PruningContext,
    status: watch::Sender<PruningStatus>,
    records: Arc<Mutex<()>>,
    tasks: std::sync::Mutex<Tasks>,
}

#[derive(Default)]
struct Tasks {
    run: Option<tokio::task::JoinHandle<()>>,
    recorder: Option<tokio::task::JoinHandle<()>>,
}

impl Tasks {
    /// Aborts both tasks and waits until each has ended: a task polled on
    /// another thread finishes that step, and its open stores are dropped,
    /// before this returns.
    async fn end(mut self) {
        for task in [self.run.take(), self.recorder.take()]
            .into_iter()
            .flatten()
        {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for Tasks {
    fn drop(&mut self) {
        for task in [self.run.take(), self.recorder.take()]
            .into_iter()
            .flatten()
        {
            task.abort();
        }
    }
}

impl Pruner {
    pub(crate) fn new(context: PruningContext) -> Self {
        Self {
            context,
            status: watch::channel(PruningStatus::default()).0,
            records: Arc::new(Mutex::new(())),
            tasks: std::sync::Mutex::new(Tasks::default()),
        }
    }

    pub(crate) fn status(&self) -> watch::Receiver<PruningStatus> {
        self.status.subscribe()
    }

    /// The lock every change of an owner record holds.
    #[cfg(test)]
    pub(crate) fn records(&self) -> Arc<Mutex<()>> {
        self.records.clone()
    }

    /// Starts this start's run in the background and returns at once; a
    /// run still going from an earlier start is replaced.
    pub(crate) fn start(&self) {
        let mut tasks = match self.tasks.lock_checked("orphan pruning tasks") {
            Ok(tasks) => tasks,
            Err(error) => {
                log::error!("Orphan pruning is unavailable: {error}");
                return;
            }
        };
        let run = self.status.borrow().run + 1;
        if !self.context.owns_configuration {
            self.status.send_replace(PruningStatus {
                run,
                phase: PruningPhase::Skipped {
                    reason:
                        "this instance receives its configuration from its parent, which prunes"
                            .into(),
                },
                ..PruningStatus::default()
            });
            return;
        }
        if let Some(previous) = tasks.run.take() {
            previous.abort();
        }
        self.status.send_replace(PruningStatus {
            run,
            phase: PruningPhase::Inventorying,
            ..PruningStatus::default()
        });
        let context = self.context.clone();
        let status = self.status.clone();
        let records = self.records.clone();
        tasks.run = Some(tokio::spawn(async move {
            if let Err(error) = prune(&context, &status, &records).await {
                log::warn!(
                    "Orphan pruning stopped: {chain_error}",
                    chain_error = drasi_contracts::ErrorChain(&error)
                );
                status.send_modify(|status| {
                    status.phase = PruningPhase::Failed {
                        error: drasi_contracts::ErrorChain(&error).to_string(),
                    }
                });
            }
        }));
        if tasks.recorder.is_none() {
            let context = self.context.clone();
            let records = self.records.clone();
            tasks.recorder = Some(tokio::spawn(record_changes(context, records)));
        }
    }

    /// Stops the background tasks and waits until they have ended, so no
    /// pruning or owner-record work touches a store once this returns; the
    /// next start resumes.
    pub(crate) async fn halt(&self) {
        let tasks = match self.tasks.lock_checked("orphan pruning tasks") {
            Ok(mut tasks) => std::mem::take(&mut *tasks),
            Err(_) => return,
        };
        tasks.end().await;
    }
}

/// The resource entry of a declared store that may keep data across
/// restarts; `None` for a memory or temporary store, which keeps nothing to
/// prune, and for a factory the host no longer offers.
fn store_entry(
    provider: &super::DesiredProvider,
    registry: &crate::definition::ProviderRegistry,
) -> Option<crate::graph::ResourceEntry> {
    use drasi_contracts::resources::{ProviderReference, ProviderSelector};
    if provider.role != crate::definition::ResourceRole::StateStore
        || provider.temporary == Some(true)
        || provider.kind == drasi_contracts::definition::MEMORY_STATE_STORE_KIND
    {
        return None;
    }
    let reference = if drasi_contracts::definition::is_application_kind(&provider.kind) {
        ProviderReference::Instance(provider.name.clone())
    } else {
        let descriptor = registry.descriptors().into_iter().find(|descriptor| {
            descriptor.role == crate::definition::ResourceRole::StateStore
                && descriptor.implementation.name.as_ref() == provider.kind
                && provider
                    .version
                    .as_deref()
                    .is_none_or(|version| descriptor.implementation.version.as_ref() == version)
        })?;
        ProviderReference::Factory(ProviderSelector {
            kind: provider.kind.clone(),
            version: Some(descriptor.implementation.version.to_string()),
            configuration_version: descriptor.configuration_version,
            configuration: provider.config.clone().unwrap_or_default(),
        })
    };
    Some(crate::graph::ResourceEntry::StateStore {
        provider: reference,
        implementation: None,
        configuration_version: None,
        temporary: false,
    })
}

/// The persistent stores the configuration declares, whether or not a
/// component uses one now: data of removed components stays in a store
/// nothing uses. A store the graph has bound is used as bound; another is
/// constructed for the run and closed after it. A volatile store keeps
/// nothing to prune.
async fn persistent_stores(
    context: &PruningContext,
    desired: &DesiredInstance,
) -> anyhow::Result<Vec<Store>> {
    let publication = context.graph.get().await?.control().registry_snapshot();
    let mut stores = Vec::new();
    for provider in &desired.providers {
        let Some(entry) = store_entry(provider, &context.providers) else {
            continue;
        };
        let Some(id) = super::provider_resource(provider.role, &provider.name) else {
            continue;
        };
        let (handle, constructed) = match publication.resource(&id) {
            Ok(handle) => (handle, false),
            Err(_) => {
                // A store is built from its resolved settings, so it gets the
                // resources they read from, as a store the graph builds does.
                let dependencies: BTreeMap<_, _> = super::provider_dependencies(&entry)
                    .into_keys()
                    .filter_map(|dependency| {
                        let handle = publication.resource(&dependency).ok()?;
                        Some((dependency, handle))
                    })
                    .collect();
                let resource = super::runtime::ManagedResource {
                    resolver: context.resolver.clone(),
                    instance_id: context.instance_id.clone(),
                    graph_id: desired.topology.graph_id.clone(),
                    specification: crate::graph::ResourceSpecification {
                        id: id.clone(),
                        purpose: crate::graph::ResourcePurpose::StateStore,
                        ownership: crate::graph::ResourceOwnership::Graph,
                        binding: Arc::from(provider.name.as_str()),
                    },
                    entry,
                    temporary: None,
                    graph: None,
                    application_stores: Some(context.application_stores.clone()),
                };
                match crate::graph::ResourceConstructor::construct_with_dependencies(
                    &resource,
                    &dependencies,
                )
                .await
                {
                    Ok(handle) => (handle, true),
                    Err(error) => {
                        log::warn!(
                            "Store {id} could not be opened to prune it: {chain_error}",
                            chain_error = drasi_contracts::ErrorChain(&error)
                        );
                        continue;
                    }
                }
            }
        };
        let provider = match handle.get::<crate::graph::QueryStateStoreResource>() {
            Ok(provider) if !provider.0.durability().is_volatile() => provider.0.clone(),
            _ => {
                if constructed {
                    let _ = handle.shutdown().await;
                }
                continue;
            }
        };
        stores.push(Store {
            id,
            provider,
            constructed: constructed.then_some(handle),
        });
    }
    Ok(stores)
}

/// Closes the stores a run constructed itself.
async fn close_stores(stores: &[Store]) {
    for store in stores {
        if let Some(handle) = &store.constructed {
            if let Err(error) = handle.shutdown().await {
                log::warn!(
                    "Store {} did not close after pruning: {chain_error}",
                    store.id,
                    chain_error = drasi_contracts::ErrorChain(&error)
                );
            }
        }
    }
}

async fn open_record(
    store: &dyn StateStore,
    instance_id: &str,
    graph_id: &str,
) -> anyhow::Result<(ComponentState, OwnerRecord)> {
    let state =
        ComponentState::open_scope(store, RECORD_SCOPE, graph_id, &record_owner(instance_id)?)
            .await?;
    let mut record = OwnerRecord::default();
    let mut keys = state.keys().await?;
    keys.sort();
    for key in keys {
        let bytes = state
            .get(&key)
            .await?
            .context("owner record changed while read")?;
        let chunk: BTreeMap<ComponentId, Option<String>> =
            serde_json::from_slice(&bytes).context("owner record is unreadable")?;
        record.owners.extend(chunk);
    }
    Ok((state, record))
}

async fn write_record(state: &ComponentState, record: &OwnerRecord) -> anyhow::Result<()> {
    let mut mutations = Vec::new();
    let entries: Vec<_> = record.owners.iter().collect();
    let chunks = entries.chunks(RECORD_CHUNK).count();
    for (index, chunk) in entries.chunks(RECORD_CHUNK).enumerate() {
        let chunk: BTreeMap<_, _> = chunk.iter().copied().collect();
        mutations.push(crate::graph::StateMutation::put(
            format!("owners.{index:06}"),
            serde_json::to_vec(&chunk)?,
        ));
    }
    for key in state.keys().await? {
        let index = key
            .strip_prefix("owners.")
            .and_then(|index| index.parse::<usize>().ok());
        if index.is_none_or(|index| index >= chunks) {
            mutations.push(crate::graph::StateMutation::remove(key));
        }
    }
    state.commit(mutations).await
}

/// Changes each store's owner record under the records lock: `change`
/// receives the record and the store's index.
async fn update_records(
    instance_id: &str,
    records: &Mutex<()>,
    stores: &[Store],
    graph_id: &str,
    mut change: impl FnMut(usize, &mut OwnerRecord),
) -> Vec<anyhow::Result<OwnerRecord>> {
    let _lock = records.lock().await;
    let mut results = Vec::new();
    for (index, store) in stores.iter().enumerate() {
        let result = async {
            let (state, mut record) =
                open_record(store.provider.as_ref(), instance_id, graph_id).await?;
            let before = record.clone();
            change(index, &mut record);
            let written = if record == before {
                Ok(())
            } else {
                write_record(&state, &record).await
            };
            let closed = state.shutdown().await;
            written?;
            closed?;
            Ok(record)
        }
        .await;
        results.push(result);
    }
    results
}

/// Whether erasing the partition would drop accepted data.
async fn kept(
    provider: &dyn StateStore,
    entry: &StorageOwner,
) -> anyhow::Result<Option<KeptReason>> {
    let indexes = provider.create_indexes(&entry.scope, &entry.owner).await?;
    let unread = crate::graph::holds_unread_admission(&indexes).await;
    let transaction = drasi_core::graph::Transaction::for_processing(indexes);
    let unconfirmed = match &unread {
        Ok(false) => crate::graph::holds_unconfirmed_deliveries(&transaction, &entry.owner).await,
        _ => Ok(false),
    };
    transaction.shutdown().await?;
    Ok(if unread? {
        Some(KeptReason::UnreadAdmission)
    } else if unconfirmed? {
        Some(KeptReason::UnconfirmedDelivery)
    } else {
        None
    })
}

fn set_outcome(status: &watch::Sender<PruningStatus>, index: usize, outcome: OrphanOutcome) {
    status.send_modify(|status| {
        if let Some(orphan) = status.orphans.get_mut(index) {
            orphan.outcome = outcome;
        }
    });
}

/// The live components whose kind inventories external state, with the
/// settings that reach it.
async fn reaches(
    context: &PruningContext,
    desired: &DesiredInstance,
) -> anyhow::Result<Vec<Reach>> {
    let publication = context.graph.get().await?.control().registry_snapshot();
    let mut reaches = Vec::new();
    for component in &desired.topology.components {
        let ComponentConstruction::Factory(specification) = &component.construction else {
            continue;
        };
        let Some(factory) = publication.factory(&specification.implementation) else {
            continue;
        };
        if factory.owned_state().is_none() {
            continue;
        }
        let id = component.descriptor.id();
        let Some(CapturedComponentConfiguration::Available { values }) =
            publication.component_configuration(id)
        else {
            continue;
        };
        reaches.push(Reach {
            kind: specification.implementation.name.to_string(),
            reach: OwnedStateReach {
                instance_id: context.instance_id.clone(),
                graph_id: desired.topology.graph_id.clone(),
                component_id: id.clone(),
                configuration: values.clone(),
            },
            factory,
        });
    }
    Ok(reaches)
}

fn external_kinds(
    publication: &crate::graph::GraphRegistrySnapshot,
) -> impl Fn(&crate::graph::ImplementationIdentity) -> bool + '_ {
    |implementation| {
        publication
            .factory(implementation)
            .is_some_and(|factory| factory.owned_state().is_some())
    }
}

/// What one run works on.
struct Inputs {
    instance_id: String,
    graph_id: String,
    live: LiveOwners,
    stores: Vec<Store>,
    reaches: Vec<Reach>,
    /// Removed components whose deletion still erases them; the deletion
    /// owns their data.
    erasing: BTreeSet<ComponentId>,
    running: Arc<tokio::sync::RwLock<bool>>,
}

/// One run over the instance's graph.
async fn prune(
    context: &PruningContext,
    status: &watch::Sender<PruningStatus>,
    records: &Mutex<()>,
) -> anyhow::Result<()> {
    let committed = context.desired.borrow().clone();
    let desired = &committed.desired;
    let publication = context.graph.get().await?.control().registry_snapshot();
    let inputs = Inputs {
        instance_id: context.instance_id.clone(),
        graph_id: desired.topology.graph_id.clone(),
        live: LiveOwners::of(&context.instance_id, desired, external_kinds(&publication))?,
        stores: persistent_stores(context, desired).await?,
        reaches: reaches(context, desired).await?,
        erasing: committed
            .pending_directives
            .iter()
            .filter(|directive| directive.action == DirectiveAction::Erase)
            .map(|directive| directive.component_id.clone())
            .collect(),
        running: context.running.clone(),
    };
    let result = run(&inputs, status, records).await;
    close_stores(&inputs.stores).await;
    result
}

/// Inventory, then erase each orphan.
async fn run(
    inputs: &Inputs,
    status: &watch::Sender<PruningStatus>,
    records: &Mutex<()>,
) -> anyhow::Result<()> {
    let Inputs {
        instance_id,
        graph_id,
        live,
        stores,
        reaches,
        erasing,
        running,
    } = inputs;
    // The record names every owner this instance has had.
    let recorded = update_records(instance_id, records, stores, graph_id, |_, record| {
        for (owner, kind) in &live.owners {
            record.owners.insert(owner.clone(), kind.clone());
        }
    })
    .await;
    let mut candidates: BTreeMap<ComponentId, Option<String>> = BTreeMap::new();
    let mut listings = BTreeMap::new();
    let mut readable = Vec::new();
    for (store, record) in stores.iter().zip(recorded) {
        match record {
            Ok(record) => {
                readable.push(true);
                for (owner, kind) in record.owners {
                    if !live.contains(&owner) && !erasing.contains(&owner) {
                        let entry = candidates.entry(owner).or_default();
                        if entry.is_none() {
                            *entry = kind;
                        }
                    }
                }
            }
            Err(error) => {
                readable.push(false);
                listings.insert(
                    store.id.clone(),
                    StoreListing::Unavailable {
                        error: drasi_contracts::ErrorChain(&error).to_string(),
                    },
                );
            }
        }
    }

    // Each store's partitions of candidate owners.
    let mut orphans = Vec::new();
    let mut work = Vec::new();
    let mut unlisted = false;
    for (index, store) in stores.iter().enumerate() {
        if !readable[index] {
            unlisted = true;
            continue;
        }
        match store.provider.inventory().await {
            Ok(StoreInventory::Listed { owners, unmapped }) => {
                listings.insert(
                    store.id.clone(),
                    StoreListing::Listed {
                        partitions: owners.len(),
                        unmapped,
                    },
                );
                for entry in owners {
                    if !candidates.contains_key(&entry.owner) {
                        continue;
                    }
                    orphans.push(Orphan {
                        owner: Some(entry.owner.clone()),
                        location: OrphanLocation::Store {
                            store: store.id.clone(),
                            scope: entry.scope.clone(),
                        },
                        outcome: OrphanOutcome::Pending,
                    });
                    work.push(Work::Store {
                        store: index,
                        entry,
                    });
                }
            }
            Ok(StoreInventory::Unlisted) => {
                unlisted = true;
                log::warn!(
                    "Store {} cannot list the owners of its data; nothing in it is pruned",
                    store.id
                );
                listings.insert(store.id.clone(), StoreListing::Unlisted);
            }
            Err(error) => {
                unlisted = true;
                listings.insert(
                    store.id.clone(),
                    StoreListing::Unavailable {
                        error: format!("{error:#}"),
                    },
                );
            }
        }
    }

    // External state, reached through live components of each kind; a
    // kind is asked about the removed components of its own kind.
    let query = |kind: &str| OwnedStateQuery {
        live: live.owners.keys().cloned().collect(),
        candidates: candidates
            .iter()
            .filter(|(_, recorded)| recorded.as_deref() == Some(kind))
            .map(|(owner, _)| owner.clone())
            .collect(),
    };
    let mut reached: BTreeSet<ComponentId> = BTreeSet::new();
    let mut listed_kinds: BTreeSet<String> = BTreeSet::new();
    let mut listed_keys: BTreeSet<(String, String)> = BTreeSet::new();
    for (index, reach) in reaches.iter().enumerate() {
        let Some(inventory) = reach.factory.owned_state() else {
            continue;
        };
        let entries = match inventory.list(&reach.reach, &query(&reach.kind)).await {
            Ok(entries) => entries,
            Err(error) => {
                log::warn!(
                    "Component {} could not list its kind's external state: {}",
                    reach.reach.component_id,
                    drasi_contracts::ErrorChain(&error)
                );
                continue;
            }
        };
        listed_kinds.insert(reach.kind.clone());
        for entry in entries {
            if entry
                .owner
                .as_ref()
                .is_some_and(|owner| live.contains(owner))
                || !listed_keys.insert((reach.kind.clone(), entry.key.clone()))
            {
                continue;
            }
            if let Some(owner) = &entry.owner {
                reached.insert(owner.clone());
            }
            orphans.push(Orphan {
                owner: entry.owner.clone(),
                location: OrphanLocation::External {
                    kind: reach.kind.clone(),
                    key: entry.key.clone(),
                    via: Some(reach.reach.component_id.clone()),
                },
                outcome: OrphanOutcome::Pending,
            });
            work.push(Work::External {
                reach: index,
                entry,
            });
        }
    }
    let mut unreachable = BTreeSet::new();
    for (owner, kind) in &candidates {
        let Some(kind) = kind else { continue };
        // A kind some live component listed has none of this owner's state
        // left where its components reach.
        if reached.contains(owner) || listed_kinds.contains(kind) {
            continue;
        }
        unreachable.insert(owner.clone());
        log::warn!(
            "External state of removed component {owner} ({kind}) is unreachable: no live component of its kind can list it"
        );
        orphans.push(Orphan {
            owner: Some(owner.clone()),
            location: OrphanLocation::External {
                kind: kind.clone(),
                key: String::new(),
                via: None,
            },
            outcome: OrphanOutcome::Unreachable,
        });
    }

    log::info!(
        "Orphan inventory: {} orphaned partitions and external entries in {} persistent stores",
        work.len(),
        stores.len()
    );
    status.send_modify(|status| {
        status.stores = listings;
        status.orphans = orphans;
        status.phase = PruningPhase::Pruning;
    });

    // Erase, one entry at a time.
    let mut unfinished: BTreeSet<ComponentId> = unreachable;
    for (index, item) in work.into_iter().enumerate() {
        if !*running.read().await {
            anyhow::bail!("the instance stopped; the next start resumes pruning");
        }
        let (owner, outcome) = match item {
            Work::Store { store, entry } => {
                let store = &stores[store];
                let outcome = match kept(store.provider.as_ref(), &entry).await {
                    Ok(Some(reason)) => {
                        log::warn!(
                            "Kept orphaned data of {} in store {} ({reason:?}); remove it with `retire`",
                            entry.owner,
                            store.id
                        );
                        OrphanOutcome::Kept { reason }
                    }
                    Ok(None) => match store.provider.erase_owner(&entry).await {
                        Ok(()) => {
                            log::info!(
                                "Pruned orphaned data of {} in store {} ({})",
                                entry.owner,
                                store.id,
                                entry.scope
                            );
                            OrphanOutcome::Pruned
                        }
                        Err(error) => OrphanOutcome::Failed {
                            error: format!("{error:#}"),
                        },
                    },
                    Err(error) => OrphanOutcome::Failed {
                        error: drasi_contracts::ErrorChain(&error).to_string(),
                    },
                };
                (Some(entry.owner), outcome)
            }
            Work::External { reach, entry } => {
                let reach = &reaches[reach];
                let outcome = match reach.factory.owned_state() {
                    Some(inventory) => match inventory.erase(&reach.reach, &entry).await {
                        Ok(()) => {
                            log::info!(
                                "Pruned orphaned external state {} of {}",
                                entry.key,
                                reach.kind
                            );
                            OrphanOutcome::Pruned
                        }
                        Err(error) => OrphanOutcome::Failed {
                            error: drasi_contracts::ErrorChain(&error).to_string(),
                        },
                    },
                    None => OrphanOutcome::Failed {
                        error: "the kind no longer inventories external state".into(),
                    },
                };
                (entry.owner, outcome)
            }
        };
        if let OrphanOutcome::Failed { error } = &outcome {
            log::warn!("Pruning an orphan failed; the next start retries: {error}");
        }
        if outcome != OrphanOutcome::Pruned {
            if let Some(owner) = owner {
                unfinished.insert(owner);
            }
        }
        set_outcome(status, index, outcome);
        tokio::task::yield_now().await;
    }

    // An owner leaves the records once nothing of it is left anywhere this
    // instance can see.
    if !unlisted {
        let done: BTreeSet<ComponentId> = candidates
            .keys()
            .filter(|owner| !unfinished.contains(*owner))
            .cloned()
            .collect();
        for result in update_records(instance_id, records, stores, graph_id, |_, record| {
            record.owners.retain(|owner, _| !done.contains(owner));
        })
        .await
        {
            result?;
        }
    }
    status.send_modify(|status| status.phase = PruningPhase::Finished);
    Ok(())
}

/// Keeps the owner records current while the instance runs: owners a
/// change adds are recorded once it is reconciled, and owners a change
/// deletes leave the records once their erasure is complete (the deletion
/// erased them).
async fn record_changes(context: PruningContext, records: Arc<Mutex<()>>) {
    let mut desired = context.desired.clone();
    let mut management = context.management.clone();
    let mut previous: Option<BTreeSet<ComponentId>> = None;
    let mut deleting: BTreeSet<ComponentId> = BTreeSet::new();
    loop {
        let committed = desired.borrow_and_update().clone();
        let result = async {
            // Stores and components exist once the change is reconciled.
            management
                .wait_for(|status| !status.reconciling && status.revision >= committed.revision)
                .await?;
            let publication = context.graph.get().await?.control().registry_snapshot();
            let live = LiveOwners::of(
                &context.instance_id,
                &committed.desired,
                external_kinds(&publication),
            )?;
            let owners: BTreeSet<ComponentId> = live.owners.keys().cloned().collect();
            if let Some(previous) = &previous {
                deleting.extend(previous.difference(&owners).cloned());
            }
            deleting.retain(|owner| !owners.contains(owner));
            let erasing = committed
                .pending_directives
                .iter()
                .any(|directive| directive.action == DirectiveAction::Erase);
            let done: BTreeSet<ComponentId> = if erasing {
                BTreeSet::new()
            } else {
                std::mem::take(&mut deleting)
            };
            let stores = persistent_stores(&context, &committed.desired).await?;
            let results = update_records(
                &context.instance_id,
                &records,
                &stores,
                &committed.desired.topology.graph_id,
                |_, record| {
                    for (owner, kind) in &live.owners {
                        record.owners.insert(owner.clone(), kind.clone());
                    }
                    record.owners.retain(|owner, _| !done.contains(owner));
                },
            )
            .await;
            close_stores(&stores).await;
            for result in results {
                result?;
            }
            previous = Some(owners);
            anyhow::Ok(())
        }
        .await;
        if let Err(error) = result {
            log::debug!(
                "Owner records were not updated for this change: {chain_error}",
                chain_error = drasi_contracts::ErrorChain(&error)
            );
        }
        if desired.changed().await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests;
