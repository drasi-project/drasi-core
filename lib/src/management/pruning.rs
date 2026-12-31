// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Orphan inventory and background pruning (spec 7.2, "Orphans"; decided 10
//! December 2026).
//!
//! At every start, once the configuration is known and reconciled, the
//! instance lists the owners of data in each persistent store it declares
//! ([`StateStore::inventory`]), and a background task erases the data of
//! owners no component of the configuration has. Start-up never waits for
//! it; [`crate::DrasiLib::status`] reports what it found and did
//! (`orphan_cleanup`).
//!
//! **This instance's owners.** A store may be shared with other instances,
//! and a component ID says nothing about which instance wrote it. Each
//! persistent store therefore keeps this instance's *owner record*: every
//! owner the instance has had (component IDs, the owners of generated
//! resources, query helpers). Only an owner the record names and the
//! configuration no longer has is an orphan. A store that cannot list what
//! it holds is reported and nothing in it is pruned.
//!
//! **Who writes the record.** The driver, before the graph or an isolation group
//! gets a configuration ([`OwnerRecords::have_the_owners`]), so that an owner is in
//! the record before it can write (rules 46 and 49). Each run writes it once more. A
//! store that does not take the record holds no change back: the driver tries again
//! with the next configuration that it carries out. While the instance runs, a task
//! only takes out what has left the configuration and has nothing in the store.
//!
//! **Erasing.** A store erases an owner's partitions
//! ([`StateStore::erase_owner`]), one entry at a time; an owner leaves the record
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
use tokio::{
    sync::{watch, Mutex, OwnedMutexGuard},
    time::timeout,
};

use crate::graph::{ComponentId, ComponentState, ResourceId};

use super::{CommittedConfiguration, DesiredInstance, DesiredProvider, DirectiveAction};

/// The scope of the owner record in each persistent store.
const RECORD_SCOPE: &str = "owner-record";
/// Owners per stored value of the owner record.
const RECORD_CHUNK: usize = 4096;
/// How long a change waits for the stores to take the owner record.
const RECORD_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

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
pub(super) fn resource_owner_id(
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
    /// The owner.
    pub owner: ComponentId,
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
}

/// What happened to an orphan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "outcome")]
pub enum OrphanOutcome {
    /// Waiting to be erased.
    Pending,
    /// Erased.
    Pruned,
    /// Erasing failed; the next start tries again.
    Failed {
        /// The error.
        error: String,
    },
}

/// This instance's owners in one store.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct OwnerRecord {
    owners: BTreeSet<ComponentId>,
}

/// Every owner the configuration has now.
pub(crate) struct LiveOwners {
    pub(crate) owners: BTreeSet<ComponentId>,
}

impl LiveOwners {
    pub(crate) fn of(instance: &str, desired: &DesiredInstance) -> anyhow::Result<Self> {
        let topology = &desired.topology;
        let mut owners = BTreeSet::from([record_owner(instance)?]);
        for component in &topology.components {
            owners.insert(component.descriptor.id().clone());
        }
        for resource in &topology.resources {
            owners.insert(resource_owner_id(
                instance,
                &topology.graph_id,
                &resource.id,
            )?);
        }
        Ok(Self { owners })
    }

    /// Those of `committed`, with those of the configuration from before its open change.
    fn of_committed(instance: &str, committed: &CommittedConfiguration) -> anyhow::Result<Self> {
        let mut live = Self::of(instance, &committed.desired)?;
        if let Some(open) = committed.open_change() {
            live.owners
                .extend(Self::of(instance, &open.previous)?.owners);
        }
        Ok(live)
    }

    fn contains(&self, owner: &ComponentId) -> bool {
        self.owners.contains(owner)
    }
}

/// Whose data stays now.
struct Now {
    live: LiveOwners,
    /// Removed components whose deletion still erases them; the deletion
    /// owns their data.
    erasing: BTreeSet<ComponentId>,
}

impl Now {
    fn of(context: &PruningContext) -> anyhow::Result<Self> {
        let committed = context.desired.borrow();
        let directives = committed.pending_directives.iter();
        let erasures = directives.filter(|it| it.action == DirectiveAction::Erase);
        Ok(Self {
            live: LiveOwners::of_committed(&context.instance_id, &committed)?,
            erasing: erasures.map(|it| it.component_id.clone()).collect(),
        })
    }

    fn keeps(&self, owner: &ComponentId) -> bool {
        self.live.contains(owner) || self.erasing.contains(owner)
    }
}

/// One persistent store of the configuration.
#[derive(Clone)]
struct Store {
    id: ResourceId,
    declared: DesiredProvider,
    provider: Arc<dyn StateStore>,
    /// The store's handle and those of the resources that it reads from, in the order in
    /// which they close, when the graph has not bound the store.
    constructed: Vec<crate::graph::ResourceHandle>,
}

/// The persistent stores of a configuration, and those that could not be opened.
#[derive(Default)]
struct Stores {
    open: Vec<Store>,
    unavailable: Vec<(ResourceId, anyhow::Error)>,
    /// Each keeps nothing.
    volatile: Vec<(ResourceId, DesiredProvider)>,
}

/// What the lock over the owner records guards.
#[derive(Default)]
pub(crate) struct Records {
    /// The instance closes: no work in a store begins any more.
    is_over: bool,
    /// The stores whose record is known, so that a configuration that brings no owner opens
    /// none of them.
    known: BTreeMap<ResourceId, Known>,
    /// The stores whose record could not be written last, and why.
    refused: BTreeMap<ResourceId, String>,
    /// The stores that the background task with the turn has opened itself. Two cannot have
    /// a store on disk open, so everybody uses these.
    opened: Vec<Store>,
}

struct Known {
    declared: DesiredProvider,
    /// None for a volatile store: it has no record.
    owners: Option<BTreeSet<ComponentId>>,
}

impl Records {
    /// Whether the record of the store has all of `owners`.
    fn have(&self, id: &ResourceId, declared: &DesiredProvider, owners: &LiveOwners) -> bool {
        let known = self.known.get(id).filter(|it| it.declared == *declared);
        known.is_some_and(|it| {
            let recorded = it.owners.as_ref();
            recorded.is_none_or(|recorded| owners.owners.is_subset(recorded))
        })
    }

    /// The write of the record of `store` has ended.
    fn written(&mut self, store: &Store, result: &anyhow::Result<OwnerRecord>) {
        match result {
            Ok(record) => {
                self.refused.remove(&store.id);
                let known = Known {
                    declared: store.declared.clone(),
                    owners: Some(record.owners.clone()),
                };
                self.known.insert(store.id.clone(), known);
            }
            Err(error) => {
                let error = drasi_contracts::ErrorChain(error).to_string();
                self.refused.insert(store.id.clone(), error);
            }
        }
    }
}

/// One erase to do: a partition of a store, by its index.
struct Work {
    store: usize,
    entry: StorageOwner,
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

/// The owner records of one instance, which the driver and the pruner write.
#[derive(Clone)]
pub(crate) struct OwnerRecords {
    context: PruningContext,
    status: watch::Sender<PruningStatus>,
    records: Arc<Mutex<Records>>,
    /// One background task at a time has stores open.
    turn: Arc<Mutex<()>>,
}

/// The pruner of one instance: the owner records and its background tasks.
pub(crate) struct Pruner {
    records: OwnerRecords,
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
            records: OwnerRecords {
                context,
                status: watch::channel(PruningStatus::default()).0,
                records: Arc::default(),
                turn: Arc::default(),
            },
            tasks: std::sync::Mutex::new(Tasks::default()),
        }
    }

    pub(crate) fn status(&self) -> watch::Receiver<PruningStatus> {
        self.records.status.subscribe()
    }

    pub(crate) fn owner_records(&self) -> OwnerRecords {
        self.records.clone()
    }

    /// The lock every change of an owner record holds.
    #[cfg(test)]
    pub(crate) fn records(&self) -> Arc<Mutex<Records>> {
        self.records.records.clone()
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
        let OwnerRecords {
            context, status, ..
        } = &self.records;
        let run = status.borrow().run + 1;
        if !context.owns_configuration {
            status.send_replace(PruningStatus {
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
        status.send_replace(PruningStatus {
            run,
            phase: PruningPhase::Inventorying,
            ..PruningStatus::default()
        });
        let records = self.records.clone();
        tasks.run = Some(tokio::spawn(async move {
            if let Err(error) = prune(&records).await {
                log::warn!(
                    "Orphan pruning stopped: {chain_error}",
                    chain_error = drasi_contracts::ErrorChain(&error)
                );
                records.status.send_modify(|status| {
                    status.phase = PruningPhase::Failed {
                        error: drasi_contracts::ErrorChain(&error).to_string(),
                    }
                });
            }
        }));
        if tasks.recorder.is_none() {
            tasks.recorder = Some(tokio::spawn(record_changes(self.records.clone())));
        }
    }

    /// Stops the background tasks and waits until they have ended, so no
    /// pruning or owner-record work touches a store once this returns.
    pub(crate) async fn halt(&self) {
        let tasks = match self.tasks.lock_checked("orphan pruning tasks") {
            Ok(mut tasks) => std::mem::take(&mut *tasks),
            Err(_) => return,
        };
        tasks.end().await;
        // What they and the driver had begun in a store goes on to its end without them.
        self.records.records.lock().await.is_over = true;
        self.records.close_opened().await;
    }
}

impl OwnerRecords {
    /// Sees to it that the record of each persistent store of `configuration` has the owners
    /// of `configuration` and of `committed`. The driver calls it before anything gets
    /// `configuration`, so before one of its components can write. A store that does not
    /// take the record, or not in time, holds nothing back: the log and the status tell it,
    /// and the next call tries again.
    pub(crate) async fn have_the_owners(
        &self,
        configuration: &DesiredInstance,
        committed: &CommittedConfiguration,
    ) {
        if !self.context.owns_configuration {
            return;
        }
        let recorded = timeout(RECORD_LIMIT, self.record_owners(configuration, committed));
        let error = match recorded.await {
            Ok(Ok(())) => return,
            Ok(Err(error)) => error,
            Err(_) => anyhow::anyhow!("a state store did not answer within {RECORD_LIMIT:?}"),
        };
        log::warn!(
            "The change goes on, and the owners of its data are not recorded in every store: {chain_error}",
            chain_error = drasi_contracts::ErrorChain(&error)
        );
    }

    async fn record_owners(
        &self,
        configuration: &DesiredInstance,
        committed: &CommittedConfiguration,
    ) -> anyhow::Result<()> {
        let instance = &self.context.instance_id;
        let mut owners = LiveOwners::of_committed(instance, committed)?;
        let own = LiveOwners::of(instance, configuration)?;
        owners.owners.extend(own.owners);
        let lock = self.records.clone().lock_owned().await;
        let stores = declared_stores(&self.context, configuration);
        if lock.is_over || stores.iter().all(|(id, it, _)| lock.have(id, it, &owners)) {
            return Ok(());
        }
        // It goes on to its end, with the lock, when the driver does not wait any more.
        let (records, configuration) = (self.clone(), configuration.clone());
        let work = async move { records.write_owners(&configuration, owners, lock).await };
        tokio::spawn(work)
            .await
            .context("the work in a state store did not end")?
    }

    /// Writes `owners` to the record of each store that does not have them, and closes what
    /// it opened for that.
    async fn write_owners(
        &self,
        configuration: &DesiredInstance,
        owners: LiveOwners,
        mut lock: OwnedMutexGuard<Records>,
    ) -> anyhow::Result<()> {
        let context = &self.context;
        let without = |id: &ResourceId, it: &DesiredProvider| !lock.have(id, it, &owners);
        let stores = persistent_stores(context, configuration, &lock.opened, without).await?;
        let before: Vec<_> = lock.refused.keys().cloned().collect();
        let declared = declared_stores(context, configuration);
        lock.refused
            .retain(|id, _| declared.iter().any(|(declared, ..)| declared == id));
        for (id, declared) in stores.volatile {
            let known = Known {
                declared,
                owners: None,
            };
            lock.refused.remove(&id);
            lock.known.insert(id, known);
        }
        for (id, error) in &stores.unavailable {
            let error = drasi_contracts::ErrorChain(error).to_string();
            lock.refused.insert(id.clone(), error);
        }
        let (_, lock) = update_records(
            &context.instance_id,
            &self.records,
            lock,
            &stores.open,
            &configuration.topology.graph_id,
            |_, record| record.owners.extend(owners.owners.iter().cloned()),
        )
        .await;
        close_stores(&stores.open).await;
        for (id, error) in &lock.refused {
            log::warn!("Store {id} did not take the record of whose data it has. The change goes on, and the next one tries again: {error}");
        }
        // The status has each store that did not take its record as unavailable, and none that
        // has taken it since.
        self.status.send_if_modified(|status| {
            let told = status.stores.clone();
            status.stores.retain(|id, listing| {
                !before.contains(id) || !matches!(listing, StoreListing::Unavailable { .. })
            });
            status.stores.extend(unavailable(&lock.refused));
            status.stores != told
        });
        Ok(())
    }

    /// The persistent stores of `desired` for the background task that has the turn. Those
    /// that it opens itself stay open until [`Self::close_opened`].
    async fn open_stores(&self, desired: &DesiredInstance) -> anyhow::Result<Stores> {
        let lock = self.records.clone().lock_owned().await;
        let (context, desired) = (self.context.clone(), desired.clone());
        let opened = lock.opened.clone();
        let opens =
            async move { persistent_stores(&context, &desired, &opened, |_, _| true).await };
        let (stores, mut lock) = whole(lock, opens).await?;
        let stores = stores?;
        let own = stores.open.iter().filter(|it| !it.constructed.is_empty());
        lock.opened.extend(own.cloned());
        Ok(stores)
    }

    async fn close_opened(&self) {
        let mut lock = self.records.clone().lock_owned().await;
        let opened = std::mem::take(&mut lock.opened);
        if opened.is_empty() {
            return;
        }
        if let Err(error) = whole(lock, async move { close_stores(&opened).await }).await {
            log::warn!("The stores that were opened to prune them did not close: {error:#}");
        }
    }
}

/// How the status says that these stores could not be used, each with the error.
fn unavailable(
    errors: &BTreeMap<ResourceId, String>,
) -> impl Iterator<Item = (ResourceId, StoreListing)> + '_ {
    let listing = |error: &String| StoreListing::Unavailable {
        error: error.clone(),
    };
    errors
        .iter()
        .map(move |(id, error)| (id.clone(), listing(error)))
}

/// The resource entry of a declared store that may keep data across
/// restarts; `None` for a memory or temporary store, which keeps nothing to
/// prune, and for a component type the host no longer offers.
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

/// The stores of `desired` that may keep data ([`store_entry`]).
fn declared_stores<'a>(
    context: &PruningContext,
    desired: &'a DesiredInstance,
) -> Vec<(ResourceId, &'a DesiredProvider, crate::graph::ResourceEntry)> {
    let providers = desired.providers.iter();
    let stores = providers.filter_map(|provider| {
        let entry = store_entry(provider, &context.providers)?;
        let id = super::provider_resource(provider.role, &provider.name)?;
        Some((id, provider, entry))
    });
    stores.collect()
}

/// The persistent stores the configuration declares and that are `wanted`, whether or not
/// a component uses one now: data of removed components stays in a store nothing uses. A
/// store the graph has bound is used as bound, and one of `opened` as it is; another is
/// constructed, and the caller closes it. A volatile store keeps nothing to prune.
async fn persistent_stores(
    context: &PruningContext,
    desired: &DesiredInstance,
    opened: &[Store],
    wanted: impl Fn(&ResourceId, &DesiredProvider) -> bool,
) -> anyhow::Result<Stores> {
    let publication = context.graph.get().await?.control().registry_snapshot();
    let mut stores = Stores::default();
    for (id, declared, entry) in declared_stores(context, desired) {
        if !wanted(&id, declared) {
            continue;
        }
        let mut constructed = Vec::new();
        let handle = match publication.resource(&id) {
            Ok(handle) => handle,
            Err(_) => {
                let mut opened = opened.iter();
                if let Some(store) = opened.find(|it| it.id == id && it.declared == *declared) {
                    stores.open.push(Store {
                        constructed,
                        ..store.clone()
                    });
                    continue;
                }
                let specification = crate::graph::ResourceSpecification {
                    id: id.clone(),
                    purpose: crate::graph::ResourcePurpose::StateStore,
                    ownership: crate::graph::ResourceOwnership::Graph,
                    binding: Arc::from(declared.name.as_str()),
                };
                let builds = Construction {
                    context,
                    desired,
                    publication: &publication,
                };
                let built = builds.build(specification, entry, &mut constructed).await;
                constructed.reverse();
                match built {
                    Ok(handle) => handle,
                    Err(error) => {
                        close_all(&id, &constructed).await;
                        stores.unavailable.push((id, error));
                        continue;
                    }
                }
            }
        };
        match handle.get::<crate::graph::QueryStateStoreResource>() {
            Ok(provider) if !provider.0.durability().is_volatile() => stores.open.push(Store {
                id,
                declared: declared.clone(),
                provider: provider.0.clone(),
                constructed,
            }),
            _ => {
                close_all(&id, &constructed).await;
                stores.volatile.push((id, declared.clone()));
            }
        }
    }
    Ok(stores)
}

/// Builds a store that the graph has not bound.
struct Construction<'a> {
    context: &'a PruningContext,
    desired: &'a DesiredInstance,
    publication: &'a crate::graph::GraphRegistrySnapshot,
}

impl Construction<'_> {
    /// Builds a resource, and first those that it reads its settings from and that the graph
    /// has not bound: before the first build of a graph it has bound none. Each one that is
    /// built is added to `constructed`.
    fn build<'a>(
        &'a self,
        specification: crate::graph::ResourceSpecification,
        entry: crate::graph::ResourceEntry,
        constructed: &'a mut Vec<crate::graph::ResourceHandle>,
    ) -> futures::future::BoxFuture<'a, anyhow::Result<crate::graph::ResourceHandle>> {
        Box::pin(async move {
            let topology = &self.desired.topology;
            let mut dependencies = BTreeMap::new();
            for id in super::provider_dependencies(&entry).into_keys() {
                let handle = match self.publication.resource(&id) {
                    Ok(handle) => handle,
                    Err(_) => {
                        let mut resources = topology.resources.iter();
                        let read = resources.find(|resource| resource.id == id);
                        let entry = topology.resource_configurations.get(&id);
                        // The constructor says what it misses.
                        let Some((read, entry)) = read.zip(entry) else {
                            continue;
                        };
                        let (read, entry) = (read.clone(), entry.clone());
                        self.build(read, entry, constructed).await?
                    }
                };
                dependencies.insert(id, handle);
            }
            let resource = super::runtime::ManagedResource {
                resolver: self.context.resolver.clone(),
                instance_id: self.context.instance_id.clone(),
                graph_id: topology.graph_id.clone(),
                specification,
                entry,
                temporary: None,
                application_stores: Some(self.context.application_stores.clone()),
            };
            let handle = crate::graph::ResourceConstructor::construct_with_dependencies(
                &resource,
                &dependencies,
            )
            .await?;
            constructed.push(handle.clone());
            Ok(handle)
        })
    }
}

/// Closes the stores that were constructed for the work.
async fn close_stores(stores: &[Store]) {
    for store in stores {
        close_all(&store.id, &store.constructed).await;
    }
}

async fn close_all(store: &ResourceId, constructed: &[crate::graph::ResourceHandle]) {
    for handle in constructed {
        if let Err(error) = handle.shutdown().await {
            log::warn!(
                "Store {store} did not close after the work in it: {chain_error}",
                chain_error = drasi_contracts::ErrorChain(&error)
            );
        }
    }
}

/// Does this work in a store to its end, also when the caller is aborted meanwhile: cut in
/// the middle, it would leave a transaction of the store open. It holds the lock until all
/// that it opened is dropped, so who has the lock knows that no such work goes on.
async fn whole<G: Send + 'static, T: Send + 'static>(
    lock: OwnedMutexGuard<G>,
    work: impl std::future::Future<Output = T> + Send + 'static,
) -> anyhow::Result<(T, OwnedMutexGuard<G>)> {
    let task = tokio::spawn(async move { (work.await, lock) });
    task.await.context("the work in a state store did not end")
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
        let chunk: Vec<ComponentId> =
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
        mutations.push(crate::graph::StateMutation::put(
            format!("owners.{index:06}"),
            serde_json::to_vec(chunk)?,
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

/// Changes each store's owner record under the records lock, which the caller has and gets
/// back: `change` receives the record and the store's index.
async fn update_records(
    instance_id: &str,
    records: &Arc<Mutex<Records>>,
    lock: OwnedMutexGuard<Records>,
    stores: &[Store],
    graph_id: &str,
    mut change: impl FnMut(usize, &mut OwnerRecord),
) -> (Vec<anyhow::Result<OwnerRecord>>, OwnedMutexGuard<Records>) {
    let mut results = Vec::new();
    let mut held = Some(lock);
    for (index, store) in stores.iter().enumerate() {
        let result = async {
            let mut lock = match held.take() {
                Some(lock) => lock,
                None => records.clone().lock_owned().await,
            };
            // It is known again when the write has ended.
            lock.known.remove(&store.id);
            let provider = store.provider.clone();
            let (instance_id, graph_id) = (instance_id.to_owned(), graph_id.to_owned());
            let opens =
                async move { open_record(provider.as_ref(), &instance_id, &graph_id).await };
            let (opened, lock) = whole(lock, opens).await?;
            let (state, mut record) = match opened {
                Ok(opened) => opened,
                Err(error) => {
                    held = Some(lock);
                    return Err(error);
                }
            };
            let before = record.clone();
            change(index, &mut record);
            let writes = async move {
                let written = if record == before {
                    Ok(())
                } else {
                    write_record(&state, &record).await
                };
                let closed = state.shutdown().await;
                written?;
                closed?;
                Ok(record)
            };
            let (written, lock) = whole(lock, writes).await?;
            held = Some(lock);
            written
        }
        .await;
        let mut lock = match held.take() {
            Some(lock) => lock,
            None => records.clone().lock_owned().await,
        };
        lock.written(store, &result);
        held = Some(lock);
        results.push(result);
    }
    let lock = match held {
        Some(lock) => lock,
        None => records.clone().lock_owned().await,
    };
    (results, lock)
}

fn set_outcome(status: &watch::Sender<PruningStatus>, index: usize, outcome: OrphanOutcome) {
    status.send_modify(|status| {
        if let Some(orphan) = status.orphans.get_mut(index) {
            orphan.outcome = outcome;
        }
    });
}

/// What one run works on.
struct Inputs {
    instance_id: String,
    graph_id: String,
    /// Whose data stays, asked again after each wait: a change can come meanwhile.
    now: Box<dyn Fn() -> anyhow::Result<Now> + Send + Sync>,
    stores: Vec<Store>,
    /// The stores that could not be opened, each with the error.
    unavailable: BTreeMap<ResourceId, String>,
    running: Arc<tokio::sync::RwLock<bool>>,
}

/// One run over the instance's graph.
async fn prune(records: &OwnerRecords) -> anyhow::Result<()> {
    let context = &records.context;
    let _turn = records.turn.lock().await;
    let committed = context.desired.borrow().clone();
    let desired = committed.for_the_graph();
    let stores = records.open_stores(desired).await?;
    for (id, error) in &stores.unavailable {
        log::warn!(
            "Store {id} could not be opened to prune it: {chain_error}",
            chain_error = drasi_contracts::ErrorChain(error)
        );
    }
    let errors = stores.unavailable.into_iter();
    let asked = context.clone();
    let inputs = Inputs {
        instance_id: context.instance_id.clone(),
        graph_id: desired.topology.graph_id.clone(),
        // What an open change removes stays until the change has ended, and what it adds has
        // data from its apply on.
        now: Box::new(move || Now::of(&asked)),
        stores: stores.open,
        unavailable: errors
            .map(|(id, error)| (id, drasi_contracts::ErrorChain(&error).to_string()))
            .collect(),
        running: context.running.clone(),
    };
    let result = run(&inputs, &records.status, &records.records).await;
    records.close_opened().await;
    result
}

/// Inventory, then erase each orphan.
async fn run(
    inputs: &Inputs,
    status: &watch::Sender<PruningStatus>,
    records: &Arc<Mutex<Records>>,
) -> anyhow::Result<()> {
    let Inputs {
        instance_id,
        graph_id,
        now,
        stores,
        unavailable: errors,
        running,
    } = inputs;
    // The record names every owner this instance has had. The driver publishes a configuration
    // before it records its owners, so with the lock none is in the record that is not known
    // here as one that stays or as one that has left.
    let lock = records.clone().lock_owned().await;
    let stays = now()?;
    let (recorded, lock) =
        update_records(instance_id, records, lock, stores, graph_id, |_, record| {
            record.owners.extend(stays.live.owners.iter().cloned());
        })
        .await;
    drop(lock);
    let mut candidates: BTreeSet<ComponentId> = BTreeSet::new();
    let mut listings: BTreeMap<_, _> = unavailable(errors).collect();
    let mut readable = Vec::new();
    for (store, record) in stores.iter().zip(recorded) {
        match record {
            Ok(record) => {
                readable.push(true);
                let owners = record.owners.into_iter();
                candidates.extend(owners.filter(|owner| !stays.keeps(owner)));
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
                    if !candidates.contains(&entry.owner) {
                        continue;
                    }
                    orphans.push(Orphan {
                        owner: entry.owner.clone(),
                        location: OrphanLocation::Store {
                            store: store.id.clone(),
                            scope: entry.scope.clone(),
                        },
                        outcome: OrphanOutcome::Pending,
                    });
                    work.push(Work {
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

    log::info!(
        "Orphan inventory: {} orphaned partitions in {} persistent stores",
        work.len(),
        stores.len()
    );
    // One can have refused the owners of a change meanwhile.
    listings.extend(unavailable(&records.lock().await.refused));
    status.send_modify(|status| {
        status.stores = listings;
        status.orphans = orphans;
        status.phase = PruningPhase::Pruning;
    });

    // Erase, one entry at a time.
    let mut unfinished: BTreeSet<ComponentId> = BTreeSet::new();
    for (index, Work { store, entry }) in work.into_iter().enumerate() {
        if !*running.read().await {
            anyhow::bail!("the instance stopped; the next start resumes pruning");
        }
        let store = &stores[store];
        if now()?.keeps(&entry.owner) {
            // An author can give a new component the ID of one that has left.
            let error = "a component has this ID again".to_owned();
            set_outcome(status, index, OrphanOutcome::Failed { error });
            unfinished.insert(entry.owner);
            continue;
        }
        let outcome = match store.provider.erase_owner(&entry).await {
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
        };
        if let OrphanOutcome::Failed { error } = &outcome {
            log::warn!("Pruning an orphan failed; the next start retries: {error}");
        }
        if outcome != OrphanOutcome::Pruned {
            unfinished.insert(entry.owner);
        }
        set_outcome(status, index, outcome);
        tokio::task::yield_now().await;
    }

    // An owner leaves the records once nothing of it is left anywhere this
    // instance can see.
    if !unlisted {
        let done: BTreeSet<ComponentId> = candidates.difference(&unfinished).cloned().collect();
        let lock = records.clone().lock_owned().await;
        let stays = now()?;
        let (results, _) =
            update_records(instance_id, records, lock, stores, graph_id, |_, record| {
                let owners = &mut record.owners;
                owners.retain(|owner| stays.keeps(owner) || !done.contains(owner));
            })
            .await;
        for result in results {
            result?;
        }
    }
    status.send_modify(|status| status.phase = PruningPhase::Finished);
    Ok(())
}

/// Takes the owners that a change removed out of the records while the instance runs, once the
/// change is carried out, every erasure is complete and nothing of them is left. The driver
/// has put them in ([`OwnerRecords::have_the_owners`]).
async fn record_changes(records: OwnerRecords) {
    let context = &records.context;
    let mut desired = context.desired.clone();
    let mut management = context.management.clone();
    let mut previous: BTreeSet<ComponentId> = BTreeSet::new();
    let mut left: BTreeSet<ComponentId> = BTreeSet::new();
    loop {
        let committed = desired.borrow_and_update().clone();
        let result = async {
            management
                .wait_for(|status| !status.reconciling && status.revision >= committed.revision)
                .await?;
            let owners = LiveOwners::of_committed(&context.instance_id, &committed)?.owners;
            left.extend(previous.difference(&owners).cloned());
            left.retain(|owner| !owners.contains(owner));
            previous = owners;
            let mut directives = committed.pending_directives.iter();
            let is_erasing = directives.any(|it| it.action == DirectiveAction::Erase);
            if is_erasing || left.is_empty() {
                return Ok(());
            }
            // What is left of one now is an orphan, and the next start finds it.
            let left = std::mem::take(&mut left);
            let _turn = records.turn.lock().await;
            let forgotten = forget(&records, committed.for_the_graph(), &left).await;
            records.close_opened().await;
            forgotten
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

/// Takes `left` out of the record of each store that says that it has nothing of them.
async fn forget(
    records: &OwnerRecords,
    configuration: &DesiredInstance,
    left: &BTreeSet<ComponentId>,
) -> anyhow::Result<()> {
    let context = &records.context;
    let stores = records.open_stores(configuration).await?.open;
    let mut gone = Vec::new();
    for store in &stores {
        gone.push(match store.provider.inventory().await {
            Ok(StoreInventory::Listed { owners, .. }) => {
                let has: BTreeSet<_> = owners.into_iter().map(|entry| entry.owner).collect();
                left.difference(&has).cloned().collect()
            }
            Ok(StoreInventory::Unlisted) | Err(_) => BTreeSet::new(),
        });
    }
    let lock = records.records.clone().lock_owned().await;
    // One can be back meanwhile.
    let stays = Now::of(context)?;
    let graph_id = &configuration.topology.graph_id;
    let (results, _) = update_records(
        &context.instance_id,
        &records.records,
        lock,
        &stores,
        graph_id,
        |index, record| {
            let owners = &mut record.owners;
            owners.retain(|owner| stays.keeps(owner) || !gone[index].contains(owner));
        },
    )
    .await;
    for result in results {
        result?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
