// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroUsize,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use crate::test_fixtures::creation::CoreFixtures as _;
use async_trait::async_trait;
use drasi_core::{
    graph::{IndexBundle, StateStore, StorageOwner, StoreInventory},
    interface::IndexError,
};
use tokio::sync::{watch, Mutex};

use super::*;
use crate::{
    application::{ApplicationContext, ApplicationSource, ApplicationSourceHandle},
    graph::{ConstructedComponent, OwnedStateInventory, StateMutation},
    DrasiLib,
};

const GRAPH: &str = crate::graph::instance::components::INSTANCE_GRAPH_ID;
const STATE_SCOPE: &str = "component-state.__drasi_lib_runtime__";

/// A RocksDB store whose listing and erasing a test can break.
struct Faulty {
    inner: Arc<drasi_state_store_rocksdb::provider::RocksDbGraphStateStore>,
    unlisted: AtomicBool,
    block_inventory: AtomicBool,
    hang_erase: AtomicBool,
    erase_entered: tokio::sync::Notify,
    fail_erases: AtomicUsize,
    /// Opening the owner record blocks its thread for a while, as a
    /// synchronous store open does, after telling `record_entered`.
    stall_record: AtomicBool,
    record_entered: tokio::sync::Notify,
    /// Set by the test once shutdown has returned; any store opened after
    /// it sets `opened_after_close`.
    closed: AtomicBool,
    opened_after_close: AtomicBool,
}

impl Faulty {
    fn new(path: &std::path::Path) -> Arc<Self> {
        Arc::new(Self {
            inner: crate::test_fixtures::rocks_provider(path),
            unlisted: AtomicBool::new(false),
            block_inventory: AtomicBool::new(false),
            hang_erase: AtomicBool::new(false),
            erase_entered: tokio::sync::Notify::new(),
            fail_erases: AtomicUsize::new(0),
            stall_record: AtomicBool::new(false),
            record_entered: tokio::sync::Notify::new(),
            closed: AtomicBool::new(false),
            opened_after_close: AtomicBool::new(false),
        })
    }
}

#[async_trait]
impl StateStore for Faulty {
    async fn create_indexes(
        &self,
        graph_id: &str,
        component_id: &ComponentId,
    ) -> Result<IndexBundle, IndexError> {
        if *component_id == record_owner("pruned").unwrap()
            && self.stall_record.swap(false, Ordering::SeqCst)
        {
            self.record_entered.notify_one();
            std::thread::sleep(Duration::from_millis(1500));
        }
        if self.closed.load(Ordering::SeqCst) {
            self.opened_after_close.store(true, Ordering::SeqCst);
        }
        self.inner.create_indexes(graph_id, component_id).await
    }

    fn durability(&self) -> drasi_core::graph::StorageDurability {
        self.inner.durability()
    }

    async fn inventory(&self) -> Result<StoreInventory, IndexError> {
        if self.block_inventory.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        if self.unlisted.load(Ordering::SeqCst) {
            return Ok(StoreInventory::Unlisted);
        }
        self.inner.inventory().await
    }

    async fn erase_owner(&self, owner: &StorageOwner) -> Result<(), IndexError> {
        if self.hang_erase.load(Ordering::SeqCst) {
            self.erase_entered.notify_one();
            std::future::pending::<()>().await;
        }
        if self
            .fail_erases
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            })
            .is_ok()
        {
            return Err(IndexError::other(std::io::Error::other(
                "injected erase failure",
            )));
        }
        self.inner.erase_owner(owner).await
    }
}

type Handles = Arc<std::sync::Mutex<Vec<ApplicationSourceHandle>>>;

fn source(handles: &Handles) -> impl crate::application::ApplicationConstructor {
    let handles = handles.clone();
    move |context: ApplicationContext| {
        let (source, handle) = ApplicationSource::channel_for(&context, NonZeroUsize::MIN)?;
        handles.lock().unwrap().push(handle);
        Ok(ConstructedComponent::source(Box::new(source)))
    }
}

/// An instance with a memory configuration store, the store `data` and an
/// application source for each name.
async fn instance(store: &Arc<Faulty>, yaml: &str, names: &[&str]) -> (DrasiLib, Handles) {
    let handles = Handles::default();
    let mut builder = DrasiLib::builder()
        .with_id("pruned")
        .with_state_store("data", store.clone() as Arc<dyn StateStore>)
        .with_definition_yaml(yaml);
    for name in names {
        builder = builder.with_application_component(name, source(&handles));
    }
    (builder.build().await.unwrap(), handles)
}

fn definition(names: &[&str]) -> String {
    let sources: String = names
        .iter()
        .map(|name| format!("  {name}: {{kind: drasi.source/application}}\n"))
        .collect();
    format!("version: 1\nstateStores:\n  data: {{kind: drasi.state-store/application}}\nsources:\n{sources}")
}

fn id_of(core: &DrasiLib, name: &str) -> ComponentId {
    core.configuration()
        .unwrap()
        .desired
        .topology
        .components
        .iter()
        .find(|component| component.name.as_str() == name)
        .map(|component| component.descriptor.id().clone())
        .unwrap()
}

/// Gives `owner` component state in `store`, as a stateful component would.
async fn give_state(store: &dyn StateStore, owner: &ComponentId) {
    let state = ComponentState::open(store, GRAPH, owner).await.unwrap();
    state
        .commit(vec![StateMutation::put("cursor", b"7".to_vec())])
        .await
        .unwrap();
    state.shutdown().await.unwrap();
}

async fn owners(store: &Faulty) -> BTreeSet<ComponentId> {
    match store.inner.inventory().await.unwrap() {
        StoreInventory::Listed { owners, .. } => {
            owners.into_iter().map(|entry| entry.owner).collect()
        }
        StoreInventory::Unlisted => panic!("RocksDB lists its owners"),
    }
}

async fn finished(core: &DrasiLib, run: u64) -> PruningStatus {
    let mut updates = core.management().unwrap().pruning();
    let status = tokio::time::timeout(
        Duration::from_secs(30),
        updates.wait_for(|status| status.run == run && status.is_done()),
    )
    .await
    .expect("pruning finishes")
    .unwrap()
    .clone();
    status
}

fn store_orphan(owner: &ComponentId, scope: &str, outcome: OrphanOutcome) -> Orphan {
    Orphan {
        owner: Some(owner.clone()),
        location: OrphanLocation::Store {
            store: ResourceId::try_new("state-store/data").unwrap(),
            scope: scope.into(),
        },
        outcome,
    }
}

/// Runs one start of `names` against `store` and returns the instance after
/// its pruning finished.
async fn start(store: &Arc<Faulty>, yaml: &str, names: &[&str]) -> (DrasiLib, Handles) {
    let (core, handles) = instance(store, yaml, names).await;
    core.start().await.unwrap();
    finished(&core, 1).await;
    (core, handles)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_with_a_memory_store_and_new_ids_prunes_the_previous_runs_data() {
    let directory = tempfile::tempdir().unwrap();
    let store = Faulty::new(directory.path());
    let yaml = definition(&["app"]);
    let (first, _handles) = start(&store, &yaml, &["app"]).await;
    let previous = id_of(&first, "app");
    give_state(store.as_ref(), &previous).await;
    // Data another instance keeps in the same store is not this instance's.
    let foreign = ComponentId::generate();
    give_state(store.as_ref(), &foreign).await;
    first.shutdown().await.result.unwrap();

    let (second, _handles) = instance(&store, &yaml, &["app"]).await;
    let current = id_of(&second, "app");
    assert_ne!(current, previous, "a memory store seeds new random IDs");
    give_state(store.as_ref(), &current).await;
    second.start().await.unwrap();
    let status = finished(&second, 1).await;
    assert_eq!(status.phase, PruningPhase::Finished);
    assert_eq!(
        status.orphans,
        [store_orphan(&previous, STATE_SCOPE, OrphanOutcome::Pruned)]
    );
    assert!(matches!(
        status.stores.get(&ResourceId::try_new("state-store/data").unwrap()),
        Some(StoreListing::Listed { unmapped, .. }) if unmapped.is_empty()
    ));
    let left = owners(&store).await;
    assert!(!left.contains(&previous));
    assert!(left.contains(&current), "a live owner is never touched");
    assert!(left.contains(&foreign));
    assert!(left.contains(&record_owner("pruned").unwrap()));
    second.shutdown().await.result.unwrap();

    // The second run's ID is the third run's orphan.
    let (third, _handles) = instance(&store, &yaml, &["app"]).await;
    third.start().await.unwrap();
    let status = finished(&third, 1).await;
    assert_eq!(
        status.orphans,
        [store_orphan(&current, STATE_SCOPE, OrphanOutcome::Pruned)]
    );
    assert!(owners(&store).await.contains(&foreign));
    third.shutdown().await.result.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn authored_ids_keep_every_partition_of_a_kept_component() {
    let directory = tempfile::tempdir().unwrap();
    let store = Faulty::new(directory.path());
    let id = ComponentId::generate();
    let yaml = format!(
        "version: 1\ninstance: {{allowExternalComponentIds: true}}\nstateStores:\n  data: {{kind: drasi.state-store/application}}\nsources:\n  app: {{kind: drasi.source/application, id: {id}}}\n"
    );
    let (first, _handles) = start(&store, &yaml, &["app"]).await;
    assert_eq!(id_of(&first, "app"), id);
    give_state(store.as_ref(), &id).await;
    first.shutdown().await.result.unwrap();
    let (second, _handles) = instance(&store, &yaml, &["app"]).await;
    second.start().await.unwrap();
    let status = finished(&second, 1).await;
    assert!(status.orphans.is_empty(), "{:?}", status.orphans);
    assert!(owners(&store).await.contains(&id));
    second.shutdown().await.result.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn unread_admissions_and_unconfirmed_deliveries_are_kept_and_reported() {
    let directory = tempfile::tempdir().unwrap();
    let store = Faulty::new(directory.path());
    let names = ["journaled", "delivering", "plain"];
    let yaml = definition(&names);
    let (first, _handles) = start(&store, &yaml, &names).await;
    let [journaled, delivering, plain] = names.map(|name| id_of(&first, name));
    first.shutdown().await.result.unwrap();
    crate::graph::stage_admission_journal(
        store
            .create_indexes("journal-scope", &journaled)
            .await
            .unwrap(),
        2,
        Some((1, false)),
    )
    .await
    .unwrap();
    crate::graph::stage_delivery_progress(
        store
            .create_indexes("delivery-scope", &delivering)
            .await
            .unwrap(),
        &delivering,
        1,
        2,
    )
    .await
    .unwrap();
    give_state(store.as_ref(), &plain).await;

    for _ in 0..2 {
        let (core, _handles) = instance(&store, &yaml, &names).await;
        core.start().await.unwrap();
        let status = finished(&core, 1).await;
        let outcome = |owner: &ComponentId| {
            status
                .orphans
                .iter()
                .find(|orphan| orphan.owner.as_ref() == Some(owner))
                .map(|orphan| orphan.outcome.clone())
        };
        assert_eq!(
            outcome(&journaled),
            Some(OrphanOutcome::Kept {
                reason: KeptReason::UnreadAdmission
            })
        );
        assert_eq!(
            outcome(&delivering),
            Some(OrphanOutcome::Kept {
                reason: KeptReason::UnconfirmedDelivery
            })
        );
        let left = owners(&store).await;
        assert!(left.contains(&journaled) && left.contains(&delivering));
        assert!(!left.contains(&plain));
        core.shutdown().await.result.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_store_that_cannot_list_its_owners_is_reported_and_untouched() {
    let directory = tempfile::tempdir().unwrap();
    let store = Faulty::new(directory.path());
    let yaml = definition(&["app"]);
    let (first, _handles) = start(&store, &yaml, &["app"]).await;
    let previous = id_of(&first, "app");
    give_state(store.as_ref(), &previous).await;
    first.shutdown().await.result.unwrap();

    store.unlisted.store(true, Ordering::SeqCst);
    let (second, _handles) = start(&store, &yaml, &["app"]).await;
    let status = finished(&second, 1).await;
    assert_eq!(
        status
            .stores
            .get(&ResourceId::try_new("state-store/data").unwrap()),
        Some(&StoreListing::Unlisted)
    );
    assert!(status.orphans.is_empty());
    assert!(owners(&store).await.contains(&previous));
    second.shutdown().await.result.unwrap();

    // Once it lists them, the owner the record kept is pruned.
    store.unlisted.store(false, Ordering::SeqCst);
    let (third, _handles) = start(&store, &yaml, &["app"]).await;
    let status = finished(&third, 1).await;
    assert!(
        status
            .orphans
            .contains(&store_orphan(&previous, STATE_SCOPE, OrphanOutcome::Pruned)),
        "{status:?}"
    );
    third.shutdown().await.result.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_or_interrupted_prune_resumes_at_the_next_start() {
    let directory = tempfile::tempdir().unwrap();
    let store = Faulty::new(directory.path());
    let yaml = definition(&["app"]);
    let (first, _handles) = start(&store, &yaml, &["app"]).await;
    let previous = id_of(&first, "app");
    give_state(store.as_ref(), &previous).await;
    first.shutdown().await.result.unwrap();

    // A failed erase is reported, and the record keeps the owner.
    store.fail_erases.store(1, Ordering::SeqCst);
    let (second, _handles) = start(&store, &yaml, &["app"]).await;
    let status = finished(&second, 1).await;
    assert!(matches!(
        &status.orphans[..],
        [Orphan {
            outcome: OrphanOutcome::Failed { .. },
            ..
        }]
    ));
    assert!(owners(&store).await.contains(&previous));
    second.shutdown().await.result.unwrap();

    // A crash part-way: the process goes while an erase is under way.
    store.hang_erase.store(true, Ordering::SeqCst);
    let (third, _handles) = instance(&store, &yaml, &["app"]).await;
    let entered = store.erase_entered.notified();
    third.start().await.unwrap();
    tokio::time::timeout(Duration::from_secs(30), entered)
        .await
        .expect("an erase begins");
    assert_eq!(
        third.status().await.unwrap().orphan_cleanup.phase,
        PruningPhase::Pruning
    );
    third.shutdown().await.result.unwrap();
    store.hang_erase.store(false, Ordering::SeqCst);

    let (fourth, _handles) = instance(&store, &yaml, &["app"]).await;
    fourth.start().await.unwrap();
    let status = finished(&fourth, 1).await;
    assert!(status
        .orphans
        .contains(&store_orphan(&previous, STATE_SCOPE, OrphanOutcome::Pruned)));
    assert!(!owners(&store).await.contains(&previous));
    fourth.shutdown().await.result.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn pruning_never_delays_start() {
    let directory = tempfile::tempdir().unwrap();
    let store = Faulty::new(directory.path());
    store.block_inventory.store(true, Ordering::SeqCst);
    let (core, _handles) = instance(&store, &definition(&["app"]), &["app"]).await;
    tokio::time::timeout(Duration::from_secs(30), core.start())
        .await
        .expect("start does not wait for the inventory")
        .unwrap();
    assert!(core.status().await.expect("status").running);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let status = core.status().await.unwrap().orphan_cleanup;
    assert_eq!(
        (status.run, &status.phase),
        (1, &PruningPhase::Inventorying)
    );
    tokio::time::timeout(Duration::from_secs(30), core.shutdown())
        .await
        .expect("shutdown does not wait for the inventory")
        .result
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_volatile_store_keeps_nothing_to_prune() {
    let handles = Handles::default();
    let core = DrasiLib::builder()
        .with_id("pruned")
        .with_state_store(
            "data",
            Arc::new(drasi_core::graph::InMemoryStateStore) as Arc<dyn StateStore>,
        )
        .with_definition_yaml(definition(&["app"]))
        .with_application_component("app", source(&handles))
        .build()
        .await
        .unwrap();
    core.start().await.unwrap();
    let status = finished(&core, 1).await;
    assert_eq!(status.phase, PruningPhase::Finished);
    assert!(status.stores.is_empty(), "{:?}", status.stores);
    core.shutdown().await.result.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_instance_without_its_own_configuration_does_not_prune() {
    let core = DrasiLib::builder().with_id("child").build().await.unwrap();
    assert_eq!(
        core.status().await.unwrap().orphan_cleanup.phase,
        PruningPhase::NotStarted
    );
    core.start().await.unwrap();
    let status = finished(&core, 1).await;
    assert!(matches!(status.phase, PruningPhase::Skipped { .. }));
    core.shutdown().await.result.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn owners_added_while_running_are_recorded_and_deleted_ones_leave_the_record() {
    let directory = tempfile::tempdir().unwrap();
    let store = Faulty::new(directory.path());
    let (core, _handles) = start(&store, &definition(&["app", "kept"]), &["app", "kept"]).await;
    let app = id_of(&core, "app");
    let kept = id_of(&core, "kept");
    let lock = core.management().unwrap().pruner().records();
    let record = || async {
        let _recording = lock.lock().await;
        let (state, record) = open_record(store.as_ref(), "pruned", GRAPH).await.unwrap();
        state.shutdown().await.unwrap();
        record
    };
    assert!(record().await.owners.contains_key(&app));
    core.remove_settled("app").await.unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        while record().await.owners.contains_key(&app) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a deleted owner leaves the record once its erasure completed");
    assert!(record().await.owners.contains_key(&kept));
    core.shutdown().await.result.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_waits_for_the_owner_record_task_and_no_store_opens_after_it() {
    let directory = tempfile::tempdir().unwrap();
    let store = Faulty::new(directory.path());
    let (core, _handles) = start(&store, &definition(&["app", "kept"]), &["app", "kept"]).await;
    // The removal makes the owner-record task open the record, which then
    // blocks its thread while shutdown begins.
    store.stall_record.store(true, Ordering::SeqCst);
    let entered = store.record_entered.notified();
    core.remove_settled("app").await.unwrap();
    tokio::time::timeout(Duration::from_secs(30), entered)
        .await
        .expect("the owner-record task opens the record");
    core.shutdown().await.result.unwrap();
    store.closed.store(true, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert!(
        !store.opened_after_close.load(Ordering::SeqCst),
        "a store was opened after shutdown returned"
    );
}

/// A kind keeping external state in a map shared with the test.
struct ExternalKind {
    descriptor: crate::graph::FactoryDescriptor,
    inventory: ExternalState,
}

#[derive(Clone, Default)]
struct ExternalState {
    entries: Arc<std::sync::Mutex<BTreeMap<String, Option<ComponentId>>>>,
    fail_list: Arc<AtomicBool>,
    asked: Arc<std::sync::Mutex<BTreeSet<ComponentId>>>,
}

#[async_trait]
impl OwnedStateInventory for ExternalState {
    async fn list(
        &self,
        reach: &OwnedStateReach,
        query: &OwnedStateQuery,
    ) -> anyhow::Result<Vec<OwnedStateEntry>> {
        anyhow::ensure!(!self.fail_list.load(Ordering::SeqCst), "unreachable system");
        assert!(query.live.contains(&reach.component_id));
        self.asked
            .lock()
            .unwrap()
            .extend(query.candidates.iter().cloned());
        // A careless kind: it lists its live owners' state too.
        Ok(self
            .entries
            .lock()
            .unwrap()
            .iter()
            .map(|(key, owner)| OwnedStateEntry {
                key: key.clone(),
                owner: owner.clone(),
            })
            .collect())
    }

    async fn erase(&self, _: &OwnedStateReach, entry: &OwnedStateEntry) -> anyhow::Result<()> {
        self.entries.lock().unwrap().remove(&entry.key);
        Ok(())
    }
}

#[async_trait]
impl crate::graph::ComponentFactory for ExternalKind {
    fn descriptor(&self) -> &crate::graph::FactoryDescriptor {
        &self.descriptor
    }
    fn owned_state(&self) -> Option<&dyn OwnedStateInventory> {
        Some(&self.inventory)
    }
    fn declare(
        &self,
        _: &crate::graph::DeclareContext<'_>,
    ) -> anyhow::Result<crate::graph::InstanceDeclaration> {
        Ok(crate::graph::InstanceDeclaration::undeclared())
    }
    fn validate(&self, _: &crate::graph::ComponentSpecification) -> anyhow::Result<()> {
        Ok(())
    }
    async fn create(
        &self,
        _: crate::graph::ConstructionContext,
    ) -> Result<ConstructedComponent, crate::graph::ComponentCreationError> {
        Err(crate::graph::ComponentCreationError::terminal(
            anyhow::anyhow!("constructs nothing"),
        ))
    }
}

fn external_kind(state: &ExternalState) -> Arc<dyn crate::graph::ComponentFactory> {
    Arc::new(ExternalKind {
        descriptor: crate::graph::FactoryDescriptor {
            implementation: crate::graph::ImplementationIdentity::try_new(
                "test.source/external",
                "1",
            )
            .unwrap(),
            role: crate::graph::ComponentRole::Source,
            configuration_version: 1,
            configuration: Default::default(),
            dependencies: BTreeMap::new(),
        },
        inventory: state.clone(),
    })
}

fn reach(state: &ExternalState, component: &ComponentId) -> Reach {
    Reach {
        kind: "test.source/external".into(),
        reach: OwnedStateReach {
            instance_id: "pruned".into(),
            graph_id: GRAPH.into(),
            component_id: component.clone(),
            configuration: serde_json::json!({}),
        },
        factory: external_kind(state),
    }
}

type Owners<'a> = &'a [(ComponentId, Option<&'a str>)];

/// One run over `stores` and `reaches` with `live` owners, after the stores'
/// records were given `recorded`; returns the status and the records after.
async fn run_once(
    stores: Vec<Store>,
    reaches: Vec<Reach>,
    live: Owners<'_>,
    recorded: Owners<'_>,
) -> (PruningStatus, Vec<OwnerRecord>) {
    run_erasing(stores, reaches, live, recorded, BTreeSet::new()).await
}

/// [`run_once`] while the deletion of `erasing` still erases them.
async fn run_erasing(
    stores: Vec<Store>,
    reaches: Vec<Reach>,
    live: Owners<'_>,
    recorded: Owners<'_>,
    erasing: BTreeSet<ComponentId>,
) -> (PruningStatus, Vec<OwnerRecord>) {
    let records = Mutex::new(());
    let entries = |owners: Owners<'_>| {
        owners
            .iter()
            .map(|(owner, kind)| (owner.clone(), kind.map(str::to_owned)))
            .collect::<BTreeMap<_, _>>()
    };
    let recorded = entries(recorded);
    for result in update_records("pruned", &records, &stores, GRAPH, |_, record| {
        record.owners.extend(recorded.clone())
    })
    .await
    {
        result.unwrap();
    }
    let mut owners = entries(live);
    owners.insert(record_owner("pruned").unwrap(), None);
    let inputs = Inputs {
        instance_id: "pruned".into(),
        graph_id: GRAPH.into(),
        live: LiveOwners { owners },
        stores,
        reaches,
        erasing,
        running: Arc::new(tokio::sync::RwLock::new(true)),
    };
    let (status, _) = watch::channel(PruningStatus::default());
    run(&inputs, &status, &records).await.unwrap();
    let mut after = Vec::new();
    for store in &inputs.stores {
        let (state, record) = open_record(store.provider.as_ref(), "pruned", GRAPH)
            .await
            .unwrap();
        state.shutdown().await.unwrap();
        after.push(record);
    }
    let result = status.borrow().clone();
    (result, after)
}

fn data_store(store: &Arc<Faulty>) -> Store {
    Store {
        id: ResourceId::try_new("data").unwrap(),
        provider: store.clone(),
        constructed: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn external_state_is_pruned_through_a_live_component_of_its_kind() {
    let directory = tempfile::tempdir().unwrap();
    let store = Faulty::new(directory.path());
    let live = ComponentId::generate();
    let removed = ComponentId::generate();
    let state = ExternalState::default();
    state.entries.lock().unwrap().extend([
        ("slot-live".to_owned(), Some(live.clone())),
        ("slot-removed".to_owned(), Some(removed.clone())),
        ("slot-unattributed".to_owned(), None),
    ]);
    let elsewhere = ComponentId::generate();
    let (status, records) = run_once(
        vec![data_store(&store)],
        vec![reach(&state, &live), reach(&state, &live)],
        &[(live.clone(), Some("test.source/external"))],
        &[
            (removed.clone(), Some("test.source/external")),
            (elsewhere.clone(), Some("test.source/other")),
        ],
    )
    .await;
    assert_eq!(status.phase, PruningPhase::Finished);
    assert_eq!(
        *state.asked.lock().unwrap(),
        BTreeSet::from([removed.clone()]),
        "a kind is asked about removed components of its own kind"
    );
    let pruned: BTreeSet<_> = status
        .orphans
        .iter()
        .filter(|orphan| orphan.outcome != OrphanOutcome::Unreachable)
        .map(|orphan| match &orphan.location {
            OrphanLocation::External { key, via, .. } => {
                assert_eq!(via.as_ref(), Some(&live));
                assert_eq!(orphan.outcome, OrphanOutcome::Pruned);
                key.clone()
            }
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    assert_eq!(status.orphans.len(), 3, "each entry is erased once");
    assert!(status.orphans.contains(&Orphan {
        owner: Some(elsewhere.clone()),
        location: OrphanLocation::External {
            kind: "test.source/other".into(),
            key: String::new(),
            via: None,
        },
        outcome: OrphanOutcome::Unreachable,
    }));
    assert_eq!(
        pruned,
        BTreeSet::from(["slot-removed".to_owned(), "slot-unattributed".to_owned()])
    );
    assert_eq!(
        state.entries.lock().unwrap().keys().collect::<Vec<_>>(),
        ["slot-live"],
        "the live component's state is never touched"
    );
    assert!(!records[0].owners.contains_key(&removed));
    assert!(records[0].owners.contains_key(&live));
}

#[tokio::test(flavor = "multi_thread")]
async fn external_state_no_live_component_can_reach_is_reported_unreachable() {
    let directory = tempfile::tempdir().unwrap();
    let store = Faulty::new(directory.path());
    let removed = ComponentId::generate();
    let failing = ComponentId::generate();
    let live = ComponentId::generate();
    let state = ExternalState::default();
    state.fail_list.store(true, Ordering::SeqCst);
    let (status, records) = run_once(
        vec![data_store(&store)],
        vec![reach(&state, &live)],
        &[(live.clone(), Some("test.source/external"))],
        &[
            (removed.clone(), Some("test/gone")),
            (failing.clone(), Some("test.source/external")),
        ],
    )
    .await;
    let unreachable: BTreeMap<_, _> = status
        .orphans
        .iter()
        .map(|orphan| {
            assert_eq!(orphan.outcome, OrphanOutcome::Unreachable);
            match &orphan.location {
                OrphanLocation::External {
                    kind, via: None, ..
                } => (orphan.owner.clone().unwrap(), kind.clone()),
                other => panic!("unexpected {other:?}"),
            }
        })
        .collect();
    assert_eq!(
        unreachable,
        BTreeMap::from([
            (removed.clone(), "test/gone".to_owned()),
            (failing.clone(), "test.source/external".to_owned()),
        ]),
        "a kind with no live component, or whose listing failed, cannot reach it"
    );
    assert!(records[0].owners.contains_key(&removed));
    assert!(records[0].owners.contains_key(&failing));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_leaves_the_record_only_when_nothing_of_it_is_left() {
    let directory = tempfile::tempdir().unwrap();
    let store = Faulty::new(directory.path());
    let gone = ComponentId::generate();
    let failing = ComponentId::generate();
    give_state(store.as_ref(), &failing).await;
    store.fail_erases.store(1, Ordering::SeqCst);
    let (status, records) = run_once(
        vec![data_store(&store)],
        Vec::new(),
        &[],
        &[(gone.clone(), None), (failing.clone(), None)],
    )
    .await;
    assert!(matches!(
        &status.orphans[..],
        [Orphan {
            outcome: OrphanOutcome::Failed { .. },
            ..
        }]
    ));
    assert!(!records[0].owners.contains_key(&gone), "it held nothing");
    assert!(records[0].owners.contains_key(&failing));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_component_its_deletion_still_erases_is_left_to_the_deletion() {
    let directory = tempfile::tempdir().unwrap();
    let store = Faulty::new(directory.path());
    let deleting = ComponentId::generate();
    give_state(store.as_ref(), &deleting).await;
    let (status, records) = run_erasing(
        vec![data_store(&store)],
        Vec::new(),
        &[],
        &[(deleting.clone(), None)],
        BTreeSet::from([deleting.clone()]),
    )
    .await;
    assert!(status.orphans.is_empty(), "{:?}", status.orphans);
    assert!(owners(&store).await.contains(&deleting));
    assert!(records[0].owners.contains_key(&deleting));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_record_keeps_more_owners_than_one_stored_value_holds() {
    let directory = tempfile::tempdir().unwrap();
    let store = Faulty::new(directory.path());
    let stores = [data_store(&store)];
    let records = Mutex::new(());
    let many: Vec<ComponentId> = (0..RECORD_CHUNK * 2 + 3)
        .map(|_| ComponentId::generate())
        .collect();
    for result in update_records("pruned", &records, &stores, GRAPH, |_, record| {
        record
            .owners
            .extend(many.iter().map(|owner| (owner.clone(), None)));
    })
    .await
    {
        assert_eq!(result.unwrap().owners.len(), many.len());
    }
    for result in update_records("pruned", &records, &stores, GRAPH, |_, record| {
        record.owners.retain(|owner, _| owner == &many[0]);
    })
    .await
    {
        result.unwrap();
    }
    let (state, record) = open_record(store.as_ref(), "pruned", GRAPH).await.unwrap();
    assert_eq!(
        state.keys().await.unwrap(),
        ["owners.000000"],
        "stale chunks are removed"
    );
    state.shutdown().await.unwrap();
    assert_eq!(record.owners.keys().collect::<Vec<_>>(), [&many[0]]);
}

#[test]
fn live_owners_include_helpers_resources_and_the_record() {
    let mut desired = DesiredInstance::default();
    let journal = ResourceId::try_new("journal").unwrap();
    desired
        .topology
        .resources
        .push(crate::graph::ResourceSpecification {
            id: journal.clone(),
            purpose: crate::graph::ResourcePurpose::State,
            ownership: crate::graph::ResourceOwnership::Graph,
            binding: "journal".into(),
        });
    let live = LiveOwners::of("pruned", &desired, |_| false).unwrap();
    assert!(live.contains(&record_owner("pruned").unwrap()));
    assert!(
        live.contains(&resource_owner_id("pruned", &desired.topology.graph_id, &journal).unwrap())
    );
    assert_ne!(
        record_owner("pruned").unwrap(),
        record_owner("other").unwrap()
    );
    assert_ne!(
        resource_owner_id("pruned", GRAPH, &journal).unwrap(),
        resource_owner_id("other", GRAPH, &journal).unwrap()
    );
}
