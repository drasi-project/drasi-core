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
//! **This instance's data.** A store may be shared with other instances, and a component ID
//! says nothing about which instance wrote it. The scope of every partition says it, and
//! also which process of the instance ([`Part`]), so nothing else is needed: a partition of
//! this instance that is not the one of a component of its configuration is an orphan. A
//! store that cannot list what it holds is reported, and nothing in it is pruned.
//!
//! **What stays.** The configuration can have less than the instance has: while an
//! all-or-nothing change is open, both configurations count, and a removed component whose
//! deletion still erases it is left to that. A component that is not built, whatever it
//! waits for, and one that a child instance runs are in the configuration, so their data
//! stays. A child has only its share of the configuration, so its parent cleans up for it.
//! What a configuration in memory does not have at the start of the program has left it:
//! nobody else can say that it comes back.
//!
//! **Erasing.** A store erases an owner's partitions ([`StateStore::erase_owner`]), one
//! entry at a time, and first the record that says with which settings the data was made
//! ([`made_with`](crate::graph::made_with)). What a crash leaves is listed again at the next
//! start. A component can get the ID of one that has left: it is asked for before each
//! erase, and a store that opens for it waits for an erase that has begun ([`Erasing`]).

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use anyhow::Context as _;
use drasi_contracts::sync::MutexExt;
use drasi_core::graph::{StateStore, StorageOwner, StoreInventory};
use serde::Serialize;
use tokio::sync::{watch, Mutex, OwnedMutexGuard};

use crate::graph::{
    made_with::{Erasing, Part, Record},
    ComponentId, ResourceId,
};

use super::{CommittedConfiguration, DesiredInstance, DesiredProvider, DirectiveAction};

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
    /// The store could not be read.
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

/// The partitions that the configuration has data in now.
struct Live(BTreeSet<StorageOwner>);

impl Live {
    fn of(instance: &str, desired: &DesiredInstance) -> anyhow::Result<Self> {
        let topology = &desired.topology;
        let graph = &topology.graph_id;
        let components = topology.components.iter().map(|it| it.descriptor.id());
        let data = components.map(|id| {
            let group = super::isolation::group_of(desired, id);
            Part::new(instance, graph, group).data_of(id)
        });
        let mut live: BTreeSet<_> = data.collect();
        for resource in &topology.resources {
            let owner = resource_owner_id(instance, graph, &resource.id)?;
            let scopes = scopes_of_the_host(instance, graph).into_iter();
            live.extend(scopes.map(|scope| StorageOwner {
                scope,
                owner: owner.clone(),
            }));
        }
        Ok(Self(live))
    }

    /// Those of `committed`, with those of the configuration from before its open change.
    fn of_committed(instance: &str, committed: &CommittedConfiguration) -> anyhow::Result<Self> {
        let mut live = Self::of(instance, &committed.desired)?;
        if let Some(open) = committed.open_change() {
            live.0.extend(Self::of(instance, &open.previous)?.0);
        }
        Ok(live)
    }
}

/// Whose data stays now.
struct Now {
    live: Live,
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
            live: Live::of_committed(&context.instance_id, &committed)?,
            erasing: erasures.map(|it| it.component_id.clone()).collect(),
        })
    }

    fn keeps(&self, entry: &StorageOwner) -> bool {
        self.live.0.contains(entry) || self.erasing.contains(&entry.owner)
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
    pub(crate) running: Arc<tokio::sync::RwLock<bool>>,
    /// Constructs a declared store no component uses now.
    pub(crate) resolver: Arc<dyn super::ManagementResourceResolver>,
    pub(crate) application_stores: super::runtime::ApplicationStores,
    pub(crate) providers: crate::definition::ProviderRegistry,
    /// Whether this instance holds its whole configuration. A child of an
    /// isolation group holds only its share, so it never prunes.
    pub(crate) owns_configuration: bool,
}

/// The stores that the task has opened itself, until they are closed. Two cannot have a store
/// on disk open, so a run that replaces another one uses these. Who has the lock knows that
/// no work that must not be cut goes on in a store ([`whole`]).
type Opened = Arc<Mutex<Vec<Store>>>;

/// The pruner of one instance, with its background task.
pub(crate) struct Pruner {
    context: PruningContext,
    status: watch::Sender<PruningStatus>,
    opened: Opened,
    task: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Drop for Pruner {
    fn drop(&mut self) {
        if let Ok(Some(task)) = self.task.get_mut().map(Option::take) {
            task.abort();
        }
    }
}

impl Pruner {
    pub(crate) fn new(context: PruningContext) -> Self {
        Self {
            context,
            status: watch::channel(PruningStatus::default()).0,
            opened: Opened::default(),
            task: std::sync::Mutex::default(),
        }
    }

    pub(crate) fn status(&self) -> watch::Receiver<PruningStatus> {
        self.status.subscribe()
    }

    /// Starts this start's run in the background and returns at once; a
    /// run still going from an earlier start is replaced.
    pub(crate) fn start(&self) {
        let mut task = match self.task.lock_checked("orphan pruning task") {
            Ok(task) => task,
            Err(error) => {
                log::error!("Orphan pruning is unavailable: {error}");
                return;
            }
        };
        let run = self.status.borrow().run + 1;
        let begins = |phase| PruningStatus {
            run,
            phase,
            ..PruningStatus::default()
        };
        if !self.context.owns_configuration {
            self.status.send_replace(begins(PruningPhase::Skipped {
                reason: "this instance receives its configuration from its parent, which prunes"
                    .into(),
            }));
            return;
        }
        if let Some(previous) = task.take() {
            previous.abort();
        }
        self.status.send_replace(begins(PruningPhase::Inventorying));
        let (context, status) = (self.context.clone(), self.status.clone());
        let opened = self.opened.clone();
        *task = Some(tokio::spawn(async move {
            if let Err(error) = prune(&context, &status, &opened).await {
                let error = drasi_contracts::ErrorChain(&error).to_string();
                log::warn!("Orphan pruning stopped: {error}");
                status.send_modify(|status| status.phase = PruningPhase::Failed { error });
            }
        }));
    }

    /// Stops the background task and waits until it has ended, so no pruning touches a store
    /// once this returns.
    pub(crate) async fn halt(&self) {
        let task = match self.task.lock_checked("orphan pruning task") {
            Ok(mut task) => task.take(),
            Err(_) => return,
        };
        // A task polled on another thread finishes that step before this returns.
        if let Some(task) = task {
            task.abort();
            let _ = task.await;
        }
        close_opened(&self.opened).await;
    }
}

/// The persistent stores of `desired`. Those that are opened for it stay open until
/// [`close_opened`].
async fn open_stores(
    context: &PruningContext,
    desired: &DesiredInstance,
    opened: &Opened,
) -> anyhow::Result<Stores> {
    let lock = opened.clone().lock_owned().await;
    let (context, desired) = (context.clone(), desired.clone());
    let before = lock.clone();
    let opens = async move { persistent_stores(&context, &desired, &before).await };
    let (stores, mut lock) = whole(lock, opens).await?;
    let stores = stores?;
    let own = stores.open.iter().filter(|it| !it.constructed.is_empty());
    lock.extend(own.cloned());
    Ok(stores)
}

async fn close_opened(opened: &Opened) {
    let mut lock = opened.clone().lock_owned().await;
    let stores = std::mem::take(&mut *lock);
    if stores.is_empty() {
        return;
    }
    let closes = async move {
        for store in &stores {
            close_all(&store.id, &store.constructed).await;
        }
    };
    if let Err(error) = whole(lock, closes).await {
        log::warn!("The stores that were opened to prune them did not close: {error:#}");
    }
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

/// The persistent stores the configuration declares, whether or not
/// a component uses one now: data of removed components stays in a store nothing uses. A
/// store the graph has bound is used as bound, and one of `opened` as it is; another is
/// constructed, and the caller closes it. A volatile store keeps nothing to prune.
async fn persistent_stores(
    context: &PruningContext,
    desired: &DesiredInstance,
    opened: &[Store],
) -> anyhow::Result<Stores> {
    let publication = context.graph.get().await?.control().registry_snapshot();
    let mut stores = Stores::default();
    for declared in &desired.providers {
        let its = store_entry(declared, &context.providers)
            .zip(super::provider_resource(declared.role, &declared.name));
        let Some((entry, id)) = its else {
            continue;
        };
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
            _ => close_all(&id, &constructed).await,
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

fn set_outcome(status: &watch::Sender<PruningStatus>, index: usize, outcome: OrphanOutcome) {
    status.send_modify(|status| {
        if let Some(orphan) = status.orphans.get_mut(index) {
            orphan.outcome = outcome;
        }
    });
}

/// The scopes of what the resources of this instance that the Host SDK makes have in a store.
fn scopes_of_the_host(instance: &str, graph: &str) -> [String; 3] {
    let of = |part| format!("{part}/{}/{instance}/{graph}", instance.len());
    ["qos", "retained", "shared"].map(of)
}

/// What one run works on.
struct Inputs {
    instance_id: String,
    graph_id: String,
    /// Whose data stays, asked again after each wait: a change can come meanwhile.
    now: Box<dyn Fn() -> anyhow::Result<Now> + Send + Sync>,
    stores: Stores,
    opened: Opened,
    running: Arc<tokio::sync::RwLock<bool>>,
}

/// One run over the instance's graph.
async fn prune(
    context: &PruningContext,
    status: &watch::Sender<PruningStatus>,
    opened: &Opened,
) -> anyhow::Result<()> {
    let committed = context.desired.borrow().clone();
    let desired = committed.for_the_graph();
    let asked = context.clone();
    let inputs = Inputs {
        instance_id: context.instance_id.clone(),
        graph_id: desired.topology.graph_id.clone(),
        now: Box::new(move || Now::of(&asked)),
        stores: open_stores(context, desired, opened).await?,
        opened: opened.clone(),
        running: context.running.clone(),
    };
    let result = run(&inputs, status).await;
    close_opened(opened).await;
    result
}

/// Inventory, then erase each orphan.
async fn run(inputs: &Inputs, status: &watch::Sender<PruningStatus>) -> anyhow::Result<()> {
    let Inputs {
        instance_id,
        graph_id,
        now,
        stores,
        ..
    } = inputs;
    let mut listings = BTreeMap::new();
    let unavailable = |error: &anyhow::Error| StoreListing::Unavailable {
        error: drasi_contracts::ErrorChain(error).to_string(),
    };
    for (id, error) in &stores.unavailable {
        log::warn!(
            "Store {id} could not be opened to prune it: {chain_error}",
            chain_error = drasi_contracts::ErrorChain(error)
        );
        listings.insert(id.clone(), unavailable(error));
    }

    // What each store has of this instance, and of no component of the configuration.
    let scopes_of_the_host = scopes_of_the_host(instance_id, graph_id);
    let of_this_instance = |it: StorageOwner| match scopes_of_the_host.contains(&it.scope) {
        true => Some(it),
        false => Some(Part::of_scope(instance_id, graph_id, &it.scope)?.data_of(&it.owner)),
    };
    let mut orphans = Vec::new();
    let mut work = Vec::new();
    for (index, store) in stores.open.iter().enumerate() {
        let listing = match store.provider.inventory().await {
            Ok(StoreInventory::Listed { owners, unmapped }) => {
                let listing = StoreListing::Listed {
                    partitions: owners.len(),
                    unmapped,
                };
                // Asked after the listing: whoever is in it was in the configuration before.
                let stays = now()?;
                let own = owners.into_iter().filter_map(of_this_instance);
                let own: BTreeSet<_> = own.collect();
                for entry in own.into_iter().filter(|it| !stays.keeps(it)) {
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
                listing
            }
            Ok(StoreInventory::Unlisted) => {
                log::warn!(
                    "Store {} cannot list the owners of its data; nothing in it is pruned",
                    store.id
                );
                StoreListing::Unlisted
            }
            Err(error) => unavailable(&error.into()),
        };
        listings.insert(store.id.clone(), listing);
    }

    log::info!(
        "Orphan inventory: {} orphaned partitions in {} persistent stores",
        work.len(),
        stores.open.len()
    );
    status.send_modify(|status| {
        status.stores = listings;
        status.orphans = orphans;
        status.phase = PruningPhase::Pruning;
    });

    // Erase, one entry at a time.
    for (index, Work { store, entry }) in work.into_iter().enumerate() {
        if !*inputs.running.read().await {
            anyhow::bail!("the instance stopped; the next start resumes pruning");
        }
        let store = &stores.open[store];
        let outcome = match erase(inputs, store, &entry).await {
            Ok(()) => {
                log::info!(
                    "Pruned orphaned data of {} in store {} ({})",
                    entry.owner,
                    store.id,
                    entry.scope
                );
                OrphanOutcome::Pruned
            }
            Err(error) => {
                let error = format!("{error:#}");
                log::warn!("Pruning an orphan failed; the next start retries: {error}");
                OrphanOutcome::Failed { error }
            }
        };
        set_outcome(status, index, outcome);
        tokio::task::yield_now().await;
    }
    status.send_modify(|status| status.phase = PruningPhase::Finished);
    Ok(())
}

/// Erases what the store has for the entry, when no component of the configuration has its ID
/// now.
async fn erase(inputs: &Inputs, store: &Store, entry: &StorageOwner) -> anyhow::Result<()> {
    // The configuration has a component before the graph opens its store. So one that is not
    // in it after this waits at its store until the erase is over.
    let erasing = Erasing::begins(entry);
    // An author can give a new component the ID of one that has left.
    anyhow::ensure!(
        !(inputs.now)()?.keeps(entry),
        "a component has this ID again"
    );
    let part = Part::of_scope(&inputs.instance_id, &inputs.graph_id, &entry.scope);
    let record = match part {
        Some(part) => {
            let (provider, owner) = (store.provider.clone(), entry.owner.clone());
            let forgets = async move {
                let mut record = Record::of(provider, &part, &owner)?;
                let gone = record.goes().await;
                let closed = record.close().await;
                gone.and(closed).map(|()| record)
            };
            let lock = inputs.opened.clone().lock_owned().await;
            let (record, _lock) = whole(lock, forgets).await?;
            Some(record?)
        }
        None => None,
    };
    store.provider.erase_owner(entry).await?;
    if let Some(mut record) = record {
        record.ends().await?;
    }
    drop(erasing);
    Ok(())
}

#[cfg(test)]
mod tests;
