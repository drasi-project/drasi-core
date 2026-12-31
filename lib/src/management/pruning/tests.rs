// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    collections::BTreeSet,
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
    definition::{GraphDefinition, GraphDefinitionExt as _},
    graph::StateMutation,
    test_fixtures::scripted,
    DrasiLib,
};
use drasi_scripted_components::{Hook, Scripts, WAIT};

const GRAPH: &str = crate::graph::instance::components::INSTANCE_GRAPH_ID;
/// The time limit of a change that no test waits for.
const HOUR: Duration = Duration::from_secs(3600);
const STATE_SCOPE: &str = "component-state.__drasi_lib_runtime__";

/// A RocksDB store whose listing and erasing a test can break.
struct Faulty {
    inner: Arc<drasi_state_store_rocksdb::provider::RocksDbGraphStateStore>,
    unlisted: AtomicBool,
    block_inventory: AtomicBool,
    inventory_entered: tokio::sync::Notify,
    hang_erase: AtomicBool,
    erase_entered: tokio::sync::Notify,
    fail_erases: AtomicUsize,
    /// Opening the owner record blocks its thread for a while, as a
    /// synchronous store open does, after telling `record_entered`.
    stall_record: AtomicBool,
    /// Opening an owner record fails.
    refuses_records: AtomicBool,
    /// Opening an owner record waits until the test lets it.
    holds_records: AtomicBool,
    record_released: tokio::sync::Notify,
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
            inventory_entered: tokio::sync::Notify::new(),
            hang_erase: AtomicBool::new(false),
            erase_entered: tokio::sync::Notify::new(),
            fail_erases: AtomicUsize::new(0),
            stall_record: AtomicBool::new(false),
            refuses_records: AtomicBool::new(false),
            holds_records: AtomicBool::new(false),
            record_released: tokio::sync::Notify::new(),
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
        if graph_id.starts_with(RECORD_SCOPE) && self.holds_records.load(Ordering::SeqCst) {
            self.record_released.notified().await;
        }
        if graph_id.starts_with(RECORD_SCOPE) && self.refuses_records.load(Ordering::SeqCst) {
            let error = std::io::Error::other("the disk is full");
            return Err(IndexError::other(error));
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
            self.inventory_entered.notify_one();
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

/// An instance with a memory configuration store, the store `data` and an
/// input of the program for each source of `yaml`.
async fn instance(store: &Arc<Faulty>, yaml: &str) -> DrasiLib {
    let builder = DrasiLib::builder()
        .with_id("pruned")
        .with_state_store("data", store.clone() as Arc<dyn StateStore>)
        .with_definition_yaml(yaml);
    builder.build().await.unwrap()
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
    let state = ComponentState::open_scope(store, "component-state", GRAPH, owner)
        .await
        .unwrap();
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
        owner: owner.clone(),
        location: OrphanLocation::Store {
            store: ResourceId::try_new("state-store/data").unwrap(),
            scope: scope.into(),
        },
        outcome,
    }
}

/// Runs one start of `yaml` against `store` and returns the instance after
/// its pruning finished.
async fn start(store: &Arc<Faulty>, yaml: &str) -> DrasiLib {
    let core = instance(store, yaml).await;
    core.start().await.unwrap();
    finished(&core, 1).await;
    core
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_with_a_memory_store_and_new_ids_prunes_the_previous_runs_data() {
    let directory = tempfile::tempdir().unwrap();
    let store = Faulty::new(directory.path());
    let yaml = definition(&["app"]);
    let first = start(&store, &yaml).await;
    let previous = id_of(&first, "app");
    give_state(store.as_ref(), &previous).await;
    // Data another instance keeps in the same store is not this instance's.
    let foreign = ComponentId::generate();
    give_state(store.as_ref(), &foreign).await;
    first.shutdown().await.result.unwrap();

    let second = instance(&store, &yaml).await;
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
    let third = instance(&store, &yaml).await;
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
    let first = start(&store, &yaml).await;
    assert_eq!(id_of(&first, "app"), id);
    give_state(store.as_ref(), &id).await;
    first.shutdown().await.result.unwrap();
    let second = instance(&store, &yaml).await;
    second.start().await.unwrap();
    let status = finished(&second, 1).await;
    assert!(status.orphans.is_empty(), "{:?}", status.orphans);
    assert!(owners(&store).await.contains(&id));
    second.shutdown().await.result.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_store_that_cannot_list_its_owners_is_reported_and_untouched() {
    let directory = tempfile::tempdir().unwrap();
    let store = Faulty::new(directory.path());
    let yaml = definition(&["app"]);
    let first = start(&store, &yaml).await;
    let previous = id_of(&first, "app");
    give_state(store.as_ref(), &previous).await;
    first.shutdown().await.result.unwrap();

    store.unlisted.store(true, Ordering::SeqCst);
    let second = start(&store, &yaml).await;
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
    let third = start(&store, &yaml).await;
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
    let first = start(&store, &yaml).await;
    let previous = id_of(&first, "app");
    give_state(store.as_ref(), &previous).await;
    first.shutdown().await.result.unwrap();

    // A failed erase is reported, and the record keeps the owner.
    store.fail_erases.store(1, Ordering::SeqCst);
    let second = start(&store, &yaml).await;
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
    let third = instance(&store, &yaml).await;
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

    let fourth = instance(&store, &yaml).await;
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
    let core = instance(&store, &definition(&["app"])).await;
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
    let core = DrasiLib::builder()
        .with_id("pruned")
        .with_state_store(
            "data",
            Arc::new(drasi_core::graph::InMemoryStateStore) as Arc<dyn StateStore>,
        )
        .with_definition_yaml(definition(&["app"]))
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
    let core = start(&store, &definition(&["app", "kept"])).await;
    let app = id_of(&core, "app");
    let kept = id_of(&core, "kept");
    let lock = core.management().unwrap().pruner().records();
    let record = || async {
        let _recording = lock.lock().await;
        let (state, record) = open_record(store.as_ref(), "pruned", GRAPH).await.unwrap();
        state.shutdown().await.unwrap();
        record
    };
    assert!(record().await.owners.contains(&app));
    core.remove_settled("app").await.unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        while record().await.owners.contains(&app) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a deleted owner leaves the record once its erasure completed");
    assert!(record().await.owners.contains(&kept));
    core.shutdown().await.result.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_waits_for_the_owner_record_task_and_no_store_opens_after_it() {
    let directory = tempfile::tempdir().unwrap();
    let store = Faulty::new(directory.path());
    let core = start(&store, &definition(&["app", "kept"])).await;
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

/// Changes the records of `stores` as one task does.
async fn update(
    records: &Arc<Mutex<Records>>,
    stores: &[Store],
    change: impl FnMut(usize, &mut OwnerRecord),
) -> Vec<anyhow::Result<OwnerRecord>> {
    let lock = records.clone().lock_owned().await;
    let updated = update_records("pruned", records, lock, stores, GRAPH, change);
    updated.await.0
}

type Owners<'a> = &'a [ComponentId];

/// One run over `stores` with `live` owners, after the stores'
/// records were given `recorded`; returns the status and the records after.
async fn run_once(
    stores: Vec<Store>,
    live: Owners<'_>,
    recorded: Owners<'_>,
) -> (PruningStatus, Vec<OwnerRecord>) {
    run_erasing(stores, live, recorded, BTreeSet::new()).await
}

/// [`run_once`] while the deletion of `erasing` still erases them.
async fn run_erasing(
    stores: Vec<Store>,
    live: Owners<'_>,
    recorded: Owners<'_>,
    erasing: BTreeSet<ComponentId>,
) -> (PruningStatus, Vec<OwnerRecord>) {
    let records = Arc::<Mutex<Records>>::default();
    for result in update(&records, &stores, |_, record| {
        record.owners.extend(recorded.iter().cloned())
    })
    .await
    {
        result.unwrap();
    }
    let mut owners: BTreeSet<_> = live.iter().cloned().collect();
    owners.insert(record_owner("pruned").unwrap());
    let inputs = Inputs {
        instance_id: "pruned".into(),
        graph_id: GRAPH.into(),
        now: Box::new(move || {
            let live = LiveOwners {
                owners: owners.clone(),
            };
            let erasing = erasing.clone();
            Ok(Now { live, erasing })
        }),
        stores,
        unavailable: BTreeMap::new(),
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
        declared: DesiredProvider {
            name: "data".into(),
            role: crate::definition::ResourceRole::StateStore,
            kind: "drasi.state-store/application".into(),
            version: None,
            description: None,
            temporary: None,
            context: BTreeMap::new(),
            config: None,
            owner: None,
        },
        provider: store.clone(),
        constructed: Vec::new(),
    }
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
        &[],
        &[gone.clone(), failing.clone()],
    )
    .await;
    assert!(matches!(
        &status.orphans[..],
        [Orphan {
            outcome: OrphanOutcome::Failed { .. },
            ..
        }]
    ));
    assert!(!records[0].owners.contains(&gone), "it held nothing");
    assert!(records[0].owners.contains(&failing));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_component_its_deletion_still_erases_is_left_to_the_deletion() {
    let directory = tempfile::tempdir().unwrap();
    let store = Faulty::new(directory.path());
    let deleting = ComponentId::generate();
    give_state(store.as_ref(), &deleting).await;
    let (status, records) = run_erasing(
        vec![data_store(&store)],
        &[],
        std::slice::from_ref(&deleting),
        BTreeSet::from([deleting.clone()]),
    )
    .await;
    assert!(status.orphans.is_empty(), "{:?}", status.orphans);
    assert!(owners(&store).await.contains(&deleting));
    assert!(records[0].owners.contains(&deleting));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_record_keeps_more_owners_than_one_stored_value_holds() {
    let directory = tempfile::tempdir().unwrap();
    let store = Faulty::new(directory.path());
    let stores = [data_store(&store)];
    let records = Arc::<Mutex<Records>>::default();
    let many: Vec<ComponentId> = (0..RECORD_CHUNK * 2 + 3)
        .map(|_| ComponentId::generate())
        .collect();
    for result in update(&records, &stores, |_, record| {
        record.owners.extend(many.iter().cloned());
    })
    .await
    {
        assert_eq!(result.unwrap().owners.len(), many.len());
    }
    for result in update(&records, &stores, |_, record| {
        record.owners.retain(|owner| owner == &many[0]);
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
    assert_eq!(record.owners.iter().collect::<Vec<_>>(), [&many[0]]);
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
    let live = LiveOwners::of("pruned", &desired).unwrap();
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

/// The shutdown aborts the tasks of the pruner. What one of them does in a store goes on to
/// its end, so no transaction of the store stays open, and the lock says when it is over.
#[tokio::test]
async fn work_in_a_store_goes_on_to_its_end_when_its_task_is_aborted() {
    let records = Arc::new(Mutex::new(()));
    let (begun, has_begun) = tokio::sync::oneshot::channel();
    let (goes_on, waits) = tokio::sync::oneshot::channel();
    let ended = Arc::new(AtomicBool::new(false));
    let work = {
        let ended = ended.clone();
        async move {
            begun.send(()).unwrap();
            waits.await.unwrap();
            ended.store(true, Ordering::SeqCst);
        }
    };
    let lock = records.clone().lock_owned().await;
    let task = tokio::spawn(whole(lock, work));
    has_begun.await.unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(records.try_lock().is_err());
    goes_on.send(()).unwrap();
    drop(records.lock().await);
    assert!(ended.load(Ordering::SeqCst));
}

/// The source `orders`, and `email`, which has data in the store `data`.
const SHOP: &str = "
version: 1
stateStores:
  data: { kind: drasi.state-store/application }
sources:
  orders: { kind: test.source/scripted }
reactions:
  email: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders], stateStore: data, config: { needs: [indexStore] } }
";

/// [`SHOP`] without `email`.
fn without_email() -> &'static str {
    SHOP.split_once("reactions:").unwrap().0
}

fn whole_definition(text: &str) -> GraphDefinition {
    GraphDefinition::from_yaml(text).unwrap()
}

fn shop(scripts: &Scripts, store: &Arc<Faulty>, text: &str) -> crate::DrasiLibBuilder {
    scripted::builder(scripts)
        .with_state_store("data", store.clone() as Arc<dyn StateStore>)
        .with_definition_yaml(text)
}

async fn in_time<T>(what: &str, work: impl std::future::Future<Output = T>) -> T {
    let waited = tokio::time::timeout(WAIT, work).await;
    waited.unwrap_or_else(|_| panic!("{what} did not end"))
}

async fn settle(core: &DrasiLib) {
    let revision = core.configuration().unwrap().revision;
    let settled = in_time("the change", core.settled(revision)).await;
    settled.unwrap();
}

/// The owners in the record that the instance of `scripts` has in `store`. No write of a
/// record goes on when the test has the store to itself.
async fn recorded(scripts: &Scripts, store: &Faulty) -> BTreeSet<ComponentId> {
    let instance = scripts.instance().as_str();
    let opened = open_record(store.inner.as_ref(), instance, GRAPH).await;
    let (state, record) = opened.unwrap();
    state.shutdown().await.unwrap();
    record.owners
}

/// The same while the instance is there.
async fn recorded_by(core: &DrasiLib, scripts: &Scripts, store: &Faulty) -> BTreeSet<ComponentId> {
    let lock = core.management().unwrap().pruner().records();
    let _held = lock.lock().await;
    recorded(scripts, store).await
}

fn listing(status: &PruningStatus) -> Option<&StoreListing> {
    let data = ResourceId::try_new("state-store/data").unwrap();
    status.stores.get(&data)
}

/// Rules 46 and 49. `email` is held in the first hook that can write.
#[tokio::test]
async fn u7_the_owner_is_recorded_before_the_component_can_write() {
    // The first start.
    let directory = tempfile::tempdir().unwrap();
    let (scripts, store) = (Scripts::new(), Faulty::new(directory.path()));
    let held = scripts.script("email").hold(Hook::Initialize);
    let program = tokio::spawn(shop(&scripts, &store, SHOP).build());
    in_time("the build", held.entered()).await.unwrap();
    let owners = recorded(&scripts, &store).await;
    held.release();
    let core = in_time("the program", program).await.unwrap().unwrap();
    assert!(owners.contains(&id_of(&core, "email")));
    core.shutdown().await.result.unwrap();

    // An addition.
    for (runs, is_whole) in [(true, false), (false, false), (true, true), (false, true)] {
        let directory = tempfile::tempdir().unwrap();
        let (scripts, store) = (Scripts::new(), Faulty::new(directory.path()));
        let program = shop(&scripts, &store, without_email());
        let core = program.build().await.unwrap();
        in_time("the start", core.start()).await.unwrap();
        settle(&core).await;
        if !runs {
            in_time("the stop", core.stop()).await.unwrap();
        }
        let held = scripts.script("email").hold(Hook::Initialize);
        let change = core.apply(whole_definition(SHOP));
        match is_whole {
            true => change.all_or_nothing(HOUR).await.unwrap(),
            false => change.await.unwrap(),
        };
        in_time("the build", held.entered()).await.unwrap();
        let owners = recorded_by(&core, &scripts, &store).await;
        let email = id_of(&core, "email");
        assert!(owners.contains(&email), "{runs} {is_whole}");
        held.release();
        settle(&core).await;
        core.shutdown().await.result.unwrap();
    }
}

/// `putBack`: `email` came with the change, so its owner is an orphan after it. The record
/// keeps it while the store has something of it.
#[tokio::test]
async fn u7_a_change_that_is_put_back_leaves_no_owner_behind() {
    for has_data in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let (scripts, store) = (Scripts::new(), Faulty::new(directory.path()));
        let program = shop(&scripts, &store, without_email());
        let core = program.build().await.unwrap();
        in_time("the start", core.start()).await.unwrap();
        settle(&core).await;
        finished(&core, 1).await;
        let held = scripts.script("email").hold(Hook::Initialize);
        let change = core.apply(whole_definition(SHOP)).all_or_nothing(HOUR);
        let revision = change.await.unwrap().revision;
        in_time("the build", held.entered()).await.unwrap();
        let email = id_of(&core, "email");
        if has_data {
            give_state(store.as_ref(), &email).await;
        }
        let withdrawal = core.withdraw(revision);
        let (put_back, ()) = tokio::join!(withdrawal, async { held.release() });
        put_back.unwrap();
        settle(&core).await;

        in_time("the stop", core.stop()).await.unwrap();
        in_time("the start", core.start()).await.unwrap();
        let status = finished(&core, 2).await;
        assert_eq!(status.phase, PruningPhase::Finished);
        let orphan = store_orphan(&email, STATE_SCOPE, OrphanOutcome::Pruned);
        assert_eq!(status.orphans.contains(&orphan), has_data, "{status:?}");
        assert!(!recorded_by(&core, &scripts, &store).await.contains(&email));
        assert!(!owners(&store).await.contains(&email), "{has_data}");
        core.shutdown().await.result.unwrap();
    }
}

/// The change is carried out all the same, the status tells it, and the next change writes
/// the record.
#[tokio::test]
async fn u7_a_store_that_does_not_take_the_record_holds_nothing_back() {
    let directory = tempfile::tempdir().unwrap();
    let (scripts, store) = (Scripts::new(), Faulty::new(directory.path()));
    let program = shop(&scripts, &store, without_email());
    let core = program.build().await.unwrap();
    in_time("the start", core.start()).await.unwrap();
    settle(&core).await;
    let status = finished(&core, 1).await;
    assert!(matches!(
        listing(&status),
        Some(StoreListing::Listed { .. })
    ));

    store.refuses_records.store(true, Ordering::SeqCst);
    core.apply(whole_definition(SHOP)).await.unwrap();
    settle(&core).await;
    let email = core.component("email").await.unwrap();
    assert_eq!(email.state, crate::graph::LifecycleState::Running);
    let email = id_of(&core, "email");
    assert!(!recorded_by(&core, &scripts, &store).await.contains(&email));
    let status = core.status().await.unwrap().orphan_cleanup;
    let Some(StoreListing::Unavailable { error }) = listing(&status) else {
        panic!("{status:?}");
    };
    assert!(error.contains("the disk is full"), "{error}");

    store.refuses_records.store(false, Ordering::SeqCst);
    let audit = "  audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }\n";
    let next = whole_definition(&format!("{SHOP}{audit}"));
    core.apply(next).await.unwrap();
    settle(&core).await;
    let owners = recorded_by(&core, &scripts, &store).await;
    assert!(owners.contains(&email));
    assert!(owners.contains(&id_of(&core, "audit")));
    let status = core.status().await.unwrap().orphan_cleanup;
    assert_eq!(listing(&status), None, "the next start lists it");
    core.shutdown().await.result.unwrap();
}

/// A store that does not answer is one that does not take the record.
#[tokio::test(start_paused = true)]
async fn u7_a_store_that_does_not_answer_holds_nothing_back() {
    let directory = tempfile::tempdir().unwrap();
    let (scripts, store) = (Scripts::new(), Faulty::new(directory.path()));
    let program = shop(&scripts, &store, without_email());
    let core = program.build().await.unwrap();
    in_time("the start", core.start()).await.unwrap();
    settle(&core).await;
    finished(&core, 1).await;
    store.holds_records.store(true, Ordering::SeqCst);
    core.apply(whole_definition(SHOP)).await.unwrap();
    settle(&core).await;
    let email = core.component("email").await.unwrap();
    assert_eq!(email.state, crate::graph::LifecycleState::Running);
    // The write goes on, and ends when the store answers.
    store.holds_records.store(false, Ordering::SeqCst);
    store.record_released.notify_one();
    let owners = recorded_by(&core, &scripts, &store).await;
    assert!(owners.contains(&id_of(&core, "email")));
    core.shutdown().await.result.unwrap();
}

/// A host whose store can be open once at a time, and reads a setting from the environment.
struct OneAtATime {
    store: Arc<Faulty>,
    is_open: Arc<AtomicBool>,
    opened: Arc<AtomicUsize>,
}

struct Closes(Arc<AtomicBool>);

#[async_trait]
impl crate::graph::ResourceCleanup for Closes {
    async fn shutdown(&self) -> anyhow::Result<()> {
        self.0.store(false, Ordering::SeqCst);
        Ok(())
    }
}

impl crate::PluginSet for OneAtATime {
    fn component_types(&self) -> anyhow::Result<crate::graph::ComponentTypeRegistry> {
        Ok(Default::default())
    }

    fn provider_factories(&self) -> anyhow::Result<crate::definition::ProviderRegistry> {
        crate::definition::ProviderRegistry::with([crate::definition::ProviderDescriptor {
            role: crate::definition::ResourceRole::StateStore,
            implementation: crate::graph::ImplementationIdentity::try_new(ONE, "1")?,
            configuration_version: 1,
            configuration: crate::graph::ConfigurationSchema {
                fields: Default::default(),
                allow_additional: true,
            },
            json_schema: None,
            kind_capabilities: drasi_contracts::KindCapabilities::new(),
            declare: None,
            validate: None,
        }])
    }

    fn management_resources(
        &self,
    ) -> anyhow::Result<Arc<dyn crate::management::ManagementResourceResolver>> {
        Ok(Arc::new(Self {
            store: self.store.clone(),
            is_open: self.is_open.clone(),
            opened: self.opened.clone(),
        }))
    }
}

const ONE: &str = "test.state-store/one-at-a-time";

#[async_trait]
impl crate::management::ManagementResourceResolver for OneAtATime {
    async fn resolve(
        &self,
        _: &str,
        _: &str,
        specification: &crate::graph::ResourceSpecification,
        entry: &crate::graph::ResourceEntry,
    ) -> anyhow::Result<crate::graph::ResourceHandle> {
        let is_store = matches!(entry, crate::graph::ResourceEntry::StateStore { .. });
        anyhow::ensure!(!is_store, "the store reads its folder");
        let purpose = specification.purpose;
        Ok(crate::graph::ResourceHandle::new(purpose, Arc::new(())))
    }

    async fn resolve_with_dependencies(
        &self,
        instance: &str,
        graph: &str,
        specification: &crate::graph::ResourceSpecification,
        entry: &crate::graph::ResourceEntry,
        dependencies: &BTreeMap<ResourceId, crate::graph::ResourceHandle>,
    ) -> anyhow::Result<crate::graph::ResourceHandle> {
        if dependencies.is_empty() {
            return self.resolve(instance, graph, specification, entry).await;
        }
        let was_open = self.is_open.swap(true, Ordering::SeqCst);
        anyhow::ensure!(!was_open, "the store is open already");
        self.opened.fetch_add(1, Ordering::SeqCst);
        let store = self.store.clone();
        let handle = crate::graph::QueryStateStoreResource::handle(specification.purpose, store);
        Ok(handle.with_cleanup(Arc::new(Closes(self.is_open.clone()))))
    }
}

/// Before the first build the graph has bound nothing: neither the store nor the values that
/// its settings come from. The record opens both, and closes them before the graph opens them.
#[tokio::test]
async fn u7_a_store_that_the_graph_has_not_bound_takes_the_record_first() {
    let directory = tempfile::tempdir().unwrap();
    let (scripts, store) = (Scripts::new(), Faulty::new(directory.path()));
    let host = OneAtATime {
        store: store.clone(),
        is_open: Arc::default(),
        opened: Arc::default(),
    };
    let kind = format!("{ONE}, config: {{ folder: '${{env:PATH}}' }}");
    let text = SHOP.replace("drasi.state-store/application", &kind);
    let held = scripts.script("email").hold(Hook::Initialize);
    let program = scripted::builder(&scripts)
        .with_plugins(&host)
        .with_definition_yaml(&text);
    let program = tokio::spawn(program.build());
    in_time("the build", held.entered()).await.unwrap();
    let recorded = recorded(&scripts, &store).await;
    held.release();
    let core = in_time("the program", program).await.unwrap().unwrap();
    assert!(recorded.contains(&id_of(&core, "email")));
    in_time("the start", core.start()).await.unwrap();
    settle(&core).await;
    let status = finished(&core, 1).await;
    assert_eq!(status.phase, PruningPhase::Finished);
    // Once for the record and once by the graph: a configuration without a new owner opens
    // no store.
    assert_eq!(host.opened.load(Ordering::SeqCst), 2);
    core.shutdown().await.result.unwrap();
    assert!(!host.is_open.load(Ordering::SeqCst));
}

/// The run of a start has a store open that nothing uses, for as long as its work takes. A
/// change meanwhile records its owners in the store that is open.
#[tokio::test]
async fn u7_the_owner_is_recorded_while_the_clean_up_has_the_store_open() {
    let directory = tempfile::tempdir().unwrap();
    let (scripts, store) = (Scripts::new(), Faulty::new(directory.path()));
    let host = OneAtATime {
        store: store.clone(),
        is_open: Arc::default(),
        opened: Arc::default(),
    };
    let kind = format!("{ONE}, config: {{ folder: '${{env:PATH}}' }}");
    let text = without_email().replace("drasi.state-store/application", &kind);
    let program = scripted::builder(&scripts)
        .with_plugins(&host)
        .with_definition_yaml(&text);
    let core = program.build().await.unwrap();
    store.block_inventory.store(true, Ordering::SeqCst);
    let entered = store.inventory_entered.notified();
    in_time("the start", core.start()).await.unwrap();
    in_time("the inventory", entered).await;
    let audit = "reactions: { audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] } }\n";
    core.apply(whole_definition(&format!("{text}{audit}")))
        .await
        .unwrap();
    settle(&core).await;
    let owners = recorded_by(&core, &scripts, &store).await;
    assert!(owners.contains(&id_of(&core, "audit")));
    assert!(host.is_open.load(Ordering::SeqCst));
    in_time("the shutdown", core.shutdown())
        .await
        .result
        .unwrap();
    assert!(!host.is_open.load(Ordering::SeqCst));
}

/// An author gives a component the ID of an orphan while the orphans are erased.
#[tokio::test]
async fn u7_an_orphan_whose_id_a_component_has_again_is_not_erased() {
    let directory = tempfile::tempdir().unwrap();
    let store = Faulty::new(directory.path());
    let back = ComponentId::generate();
    give_state(store.as_ref(), &back).await;
    let stores = vec![data_store(&store)];
    let records = Arc::<Mutex<Records>>::default();
    let results = update(&records, &stores, |_, record| {
        record.owners.insert(back.clone());
    });
    assert!(results.await.iter().all(Result::is_ok));
    let (asked, id) = (AtomicUsize::new(0), back.clone());
    let inputs = Inputs {
        instance_id: "pruned".into(),
        graph_id: GRAPH.into(),
        now: Box::new(move || {
            let mut owners = BTreeSet::from([record_owner("pruned")?]);
            if asked.fetch_add(1, Ordering::SeqCst) > 0 {
                owners.insert(id.clone());
            }
            Ok(Now {
                live: LiveOwners { owners },
                erasing: BTreeSet::new(),
            })
        }),
        stores,
        unavailable: BTreeMap::new(),
        running: Arc::new(tokio::sync::RwLock::new(true)),
    };
    let (status, _) = watch::channel(PruningStatus::default());
    run(&inputs, &status, &records).await.unwrap();
    assert!(owners(&store).await.contains(&back));
    let opened = open_record(store.as_ref(), "pruned", GRAPH).await;
    let (state, record) = opened.unwrap();
    state.shutdown().await.unwrap();
    assert!(record.owners.contains(&back));
}
