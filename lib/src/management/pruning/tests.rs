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

use async_trait::async_trait;
use drasi_core::{
    graph::{IndexBundle, StateStore, StorageOwner, StoreInventory},
    interface::IndexError,
};
use tokio::sync::{watch, Mutex};

use super::*;
use crate::{
    definition::{GraphDefinition, GraphDefinitionExt as _},
    test_fixtures::{give_data, scripted},
    DrasiLib,
};
use drasi_scripted_components::{Hook, Scripts, WAIT};

const GRAPH: &str = crate::graph::instance::components::INSTANCE_GRAPH_ID;
/// The time limit of a change that no test waits for.
const HOUR: Duration = Duration::from_secs(3600);
/// The scope of the data of the instance `pruned`.
const DATA: &str = "data/6/pruned/__drasi_lib_runtime__";

/// The part of the stores of the instance `pruned`, or of its isolation group `edge`.
fn part(group: Option<&str>) -> Part {
    Part::new("pruned", GRAPH, group)
}

/// Whether DrasiLib opens its records, and not the data of a component.
fn is_of_the_records(scope: &str) -> bool {
    scope.starts_with("made-with/")
}

/// A RocksDB store whose listing and erasing a test can break.
struct Faulty {
    inner: Arc<drasi_state_store_rocksdb::provider::RocksDbGraphStateStore>,
    unlisted: AtomicBool,
    block_inventory: AtomicBool,
    inventory_entered: tokio::sync::Notify,
    hang_erase: AtomicBool,
    erase_entered: tokio::sync::Notify,
    fail_erases: AtomicUsize,
    /// Opening the records blocks its thread for a while, as a
    /// synchronous store open does, after telling `record_entered`.
    stall_record: AtomicBool,
    /// Opening the records fails.
    refuses_records: AtomicBool,
    /// Opening the records waits until the test lets it.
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
        let is_record = is_of_the_records(graph_id);
        if is_record && self.stall_record.swap(false, Ordering::SeqCst) {
            self.record_entered.notify_one();
            std::thread::sleep(Duration::from_millis(1500));
        }
        if is_record && self.holds_records.load(Ordering::SeqCst) {
            self.record_released.notified().await;
        }
        if is_record && self.refuses_records.load(Ordering::SeqCst) {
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

/// Whose data the store has.
async fn owners(store: &Faulty) -> BTreeSet<ComponentId> {
    let listed = partitions(store).await.into_iter();
    let data = listed.filter(|entry| !is_of_the_records(&entry.scope));
    data.map(|entry| entry.owner).collect()
}

async fn partitions(store: &Faulty) -> Vec<StorageOwner> {
    match store.inner.inventory().await.unwrap() {
        StoreInventory::Listed { owners, .. } => owners,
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
    store_orphan_of("state-store/data", owner, scope, outcome)
}

fn store_orphan_of(
    store: &str,
    owner: &ComponentId,
    scope: &str,
    outcome: OrphanOutcome,
) -> Orphan {
    Orphan {
        owner: owner.clone(),
        location: OrphanLocation::Store {
            store: ResourceId::try_new(store).unwrap(),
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
    give_data(store.as_ref(), "pruned", &previous).await;
    // Data another instance keeps in the same store is not this instance's.
    let foreign = ComponentId::generate();
    give_data(store.as_ref(), "another", &foreign).await;
    first.shutdown().await.result.unwrap();

    let second = instance(&store, &yaml).await;
    let current = id_of(&second, "app");
    assert_ne!(current, previous, "a memory store seeds new random IDs");
    give_data(store.as_ref(), "pruned", &current).await;
    second.start().await.unwrap();
    let status = finished(&second, 1).await;
    assert_eq!(status.phase, PruningPhase::Finished);
    assert_eq!(
        status.orphans,
        [store_orphan(&previous, DATA, OrphanOutcome::Pruned)]
    );
    assert!(matches!(
        status.stores.get(&ResourceId::try_new("state-store/data").unwrap()),
        Some(StoreListing::Listed { unmapped, .. }) if unmapped.is_empty()
    ));
    let left = owners(&store).await;
    assert!(!left.contains(&previous));
    assert!(left.contains(&current), "a live owner is never touched");
    assert!(left.contains(&foreign));
    second.shutdown().await.result.unwrap();

    // The second run's ID is the third run's orphan.
    let third = instance(&store, &yaml).await;
    third.start().await.unwrap();
    let status = finished(&third, 1).await;
    assert_eq!(
        status.orphans,
        [store_orphan(&current, DATA, OrphanOutcome::Pruned)]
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
    give_data(store.as_ref(), "pruned", &id).await;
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
    give_data(store.as_ref(), "pruned", &previous).await;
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

    // Once it lists them, the owner is pruned.
    store.unlisted.store(false, Ordering::SeqCst);
    let third = start(&store, &yaml).await;
    let status = finished(&third, 1).await;
    assert!(
        status
            .orphans
            .contains(&store_orphan(&previous, DATA, OrphanOutcome::Pruned)),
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
    give_data(store.as_ref(), "pruned", &previous).await;
    first.shutdown().await.result.unwrap();

    // A failed erase is reported, and the data is found again.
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
        .contains(&store_orphan(&previous, DATA, OrphanOutcome::Pruned)));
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

/// Whoever had data while the instance ran is found by the next start, also one that nothing
/// wrote down.
#[tokio::test(flavor = "multi_thread")]
async fn owners_added_while_running_are_found_by_the_next_start() {
    let directory = tempfile::tempdir().unwrap();
    let store = Faulty::new(directory.path());
    let first = start(&store, &definition(&["kept"])).await;
    let kept = id_of(&first, "kept");
    let change = first.apply(whole_definition(&definition(&["app", "kept"])));
    change.await.unwrap();
    let app = id_of(&first, "app");
    for id in [&app, &kept] {
        give_data(store.as_ref(), "pruned", id).await;
    }
    first.shutdown().await.result.unwrap();

    let yaml = definition(&[]).replace("sources:\n", "")
        + &format!("instance: {{allowExternalComponentIds: true}}\nsources:\n  kept: {{kind: drasi.source/application, id: {kept}}}\n");
    let second = start(&store, &yaml).await;
    let status = finished(&second, 1).await;
    assert_eq!(
        status.orphans,
        [store_orphan(&app, DATA, OrphanOutcome::Pruned)]
    );
    assert_eq!(owners(&store).await, BTreeSet::from([kept]));
    second.shutdown().await.result.unwrap();
}

/// An orphan whose record is opened when the shutdown begins.
#[tokio::test(flavor = "multi_thread")]
async fn shutdown_waits_for_the_work_in_a_store_and_no_store_opens_after_it() {
    let directory = tempfile::tempdir().unwrap();
    let store = Faulty::new(directory.path());
    give_data(store.as_ref(), "pruned", &ComponentId::generate()).await;
    let core = instance(&store, &definition(&["app"])).await;
    store.stall_record.store(true, Ordering::SeqCst);
    let entered = store.record_entered.notified();
    core.start().await.unwrap();
    tokio::time::timeout(Duration::from_secs(30), entered)
        .await
        .expect("the clean-up opens the records");
    core.shutdown().await.result.unwrap();
    store.closed.store(true, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert!(
        !store.opened_after_close.load(Ordering::SeqCst),
        "a store was opened after shutdown returned"
    );
}

type Owners<'a> = &'a [ComponentId];

/// One run over `stores` with `live` owners; returns the status after.
async fn run_once(stores: Vec<Store>, live: Owners<'_>) -> PruningStatus {
    run_erasing(stores, live, BTreeSet::new()).await
}

/// [`run_once`] while the deletion of `erasing` still erases them.
async fn run_erasing(
    stores: Vec<Store>,
    live: Owners<'_>,
    erasing: BTreeSet<ComponentId>,
) -> PruningStatus {
    let live: BTreeSet<_> = live.iter().map(|id| part(None).data_of(id)).collect();
    run_with(stores, move || Now {
        live: Live(live.clone()),
        erasing: erasing.clone(),
    })
    .await
}

async fn run_with(
    open: Vec<Store>,
    now: impl Fn() -> Now + Send + Sync + 'static,
) -> PruningStatus {
    let inputs = Inputs {
        instance_id: "pruned".into(),
        graph_id: GRAPH.into(),
        now: Box::new(move || Ok(now())),
        stores: Stores {
            open,
            unavailable: Vec::new(),
        },
        opened: Opened::default(),
        running: Arc::new(tokio::sync::RwLock::new(true)),
    };
    let (status, _) = watch::channel(PruningStatus::default());
    run(&inputs, &status).await.unwrap();
    let after = status.borrow().clone();
    after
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
async fn an_orphan_whose_erase_failed_is_found_again() {
    let directory = tempfile::tempdir().unwrap();
    let store = Faulty::new(directory.path());
    let failing = ComponentId::generate();
    give_data(store.as_ref(), "pruned", &failing).await;
    store.fail_erases.store(1, Ordering::SeqCst);
    let status = run_once(vec![data_store(&store)], &[]).await;
    assert!(matches!(
        &status.orphans[..],
        [Orphan {
            outcome: OrphanOutcome::Failed { .. },
            ..
        }]
    ));
    assert!(owners(&store).await.contains(&failing));
    let status = run_once(vec![data_store(&store)], &[]).await;
    assert_eq!(
        status.orphans,
        [store_orphan_of("data", &failing, DATA, OrphanOutcome::Pruned)]
    );
    assert!(owners(&store).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_component_its_deletion_still_erases_is_left_to_the_deletion() {
    let directory = tempfile::tempdir().unwrap();
    let store = Faulty::new(directory.path());
    let deleting = ComponentId::generate();
    give_data(store.as_ref(), "pruned", &deleting).await;
    let erasing = BTreeSet::from([deleting.clone()]);
    let status = run_erasing(vec![data_store(&store)], &[], erasing).await;
    assert!(status.orphans.is_empty(), "{:?}", status.orphans);
    assert!(owners(&store).await.contains(&deleting));
}

/// P10: a component has its data in the part of the process that runs it. What it has left in
/// the part of another process is an orphan, and a partition for its record alone too, also
/// when a crash has left nothing else.
#[tokio::test]
async fn p10_what_a_component_left_in_another_process_is_erased() {
    let directory = tempfile::tempdir().unwrap();
    let store = Faulty::new(directory.path());
    let edge = part(Some("edge"));
    let [stays, moved, cut] = [(); 3].map(|()| ComponentId::generate());
    for (id, has_data) in [(&stays, true), (&moved, true), (&cut, false)] {
        let provider: Arc<dyn StateStore> = store.clone();
        let mut record = Record::of(provider, &edge, id).unwrap();
        record.goes().await.unwrap();
        record.close().await.unwrap();
        if has_data {
            let data = edge.data_of(id);
            let data = store
                .create_indexes(&data.scope, &data.owner)
                .await
                .unwrap();
            data.cleanup().unwrap().shutdown().await.unwrap();
        }
    }
    let live = BTreeSet::from([edge.data_of(&stays), part(None).data_of(&moved)]);
    let now = move || Now {
        live: Live(live.clone()),
        erasing: BTreeSet::new(),
    };
    let status = run_with(vec![data_store(&store)], now).await;
    let orphans: BTreeSet<_> = { status.orphans.iter() }
        .map(|orphan| {
            assert_eq!(orphan.outcome, OrphanOutcome::Pruned);
            &orphan.owner
        })
        .collect();
    assert_eq!(orphans, BTreeSet::from([&moved, &cut]));
    let all = store.inner.inventory().await.unwrap();
    let StoreInventory::Listed { owners, .. } = all else {
        panic!("RocksDB lists its owners");
    };
    let is_of_it = |it: &StorageOwner| it.owner == stays;
    assert_eq!(owners.iter().filter(|it| is_of_it(it)).count(), 2);
    assert!(owners.iter().all(|it| it.owner != moved && it.owner != cut));
}

#[test]
fn live_owners_include_the_resources_of_this_instance() {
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
    desired.topology.graph_id = GRAPH.into();
    let live = Live::of("pruned", &desired).unwrap();
    let scopes = scopes_of_the_host("pruned", GRAPH);
    assert_eq!(scopes[0], "qos/6/pruned/__drasi_lib_runtime__");
    let owner = resource_owner_id("pruned", GRAPH, &journal).unwrap();
    let its = scopes.map(|scope| StorageOwner {
        scope,
        owner: owner.clone(),
    });
    assert_eq!(live.0, BTreeSet::from(its));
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

/// The data that the store has of the instance of `scripts`.
async fn of_the_instance(scripts: &Scripts, store: &Faulty) -> BTreeSet<ComponentId> {
    let its = Part::new(scripts.instance().as_str(), GRAPH, None);
    let listed = partitions(store).await.into_iter();
    let own = listed.filter(|entry| *entry == its.data_of(&entry.owner));
    own.map(|entry| entry.owner).collect()
}

fn listing(status: &PruningStatus) -> Option<&StoreListing> {
    let data = ResourceId::try_new("state-store/data").unwrap();
    status.stores.get(&data)
}

/// Rules 46 and 49: a program that ends leaves no data that nobody finds. What `email` can
/// write is in the listing of the store before `email` can write, with the instance in its scope.
#[tokio::test]
async fn u7_the_data_of_a_component_is_listed_before_it_can_write() {
    // The first start.
    let directory = tempfile::tempdir().unwrap();
    let (scripts, store) = (Scripts::new(), Faulty::new(directory.path()));
    let held = scripts.script("email").hold(Hook::Initialize);
    let program = tokio::spawn(shop(&scripts, &store, SHOP).build());
    in_time("the build", held.entered()).await.unwrap();
    let listed = of_the_instance(&scripts, &store).await;
    held.release();
    let core = in_time("the program", program).await.unwrap().unwrap();
    assert!(listed.contains(&id_of(&core, "email")));
    core.shutdown().await.result.unwrap();

    // An addition. An object that is built before the apply of its change has no store yet.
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
        let hook = if is_whole {
            Hook::Start
        } else {
            Hook::Initialize
        };
        let held = scripts.script("email").hold(hook);
        let change = core.apply(whole_definition(SHOP));
        match is_whole {
            true => change.all_or_nothing(HOUR).await.unwrap(),
            false => change.await.unwrap(),
        };
        if runs || !is_whole {
            in_time("the hook", held.entered()).await.unwrap();
        } else {
            settle(&core).await;
        }
        let listed = of_the_instance(&scripts, &store).await;
        assert!(listed.contains(&id_of(&core, "email")), "{runs} {is_whole}");
        held.release();
        settle(&core).await;
        core.shutdown().await.result.unwrap();
    }
}

/// `putBack`: `email` came with the change, so what it has in the store is an orphan after it.
#[tokio::test]
async fn u7_a_change_that_is_put_back_leaves_no_data_behind() {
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
        let instance = scripts.instance().as_str();
        if has_data {
            give_data(store.as_ref(), instance, &email).await;
        }
        let withdrawal = core.withdraw(revision);
        let (put_back, ()) = tokio::join!(withdrawal, async { held.release() });
        put_back.unwrap();
        settle(&core).await;

        in_time("the stop", core.stop()).await.unwrap();
        in_time("the start", core.start()).await.unwrap();
        let status = finished(&core, 2).await;
        assert_eq!(status.phase, PruningPhase::Finished);
        let scope = Part::new(instance, GRAPH, None).data_of(&email).scope;
        let orphan = store_orphan(&email, &scope, OrphanOutcome::Pruned);
        assert_eq!(status.orphans.contains(&orphan), has_data, "{status:?}");
        assert!(!owners(&store).await.contains(&email), "{has_data}");
        core.shutdown().await.result.unwrap();
    }
}

/// The graph tries it again by itself when the store takes the record, and nothing that does
/// not use the store waits for it.
#[tokio::test(start_paused = true)]
async fn u7_a_store_that_takes_no_record_holds_only_its_user() {
    for is_held in [false, true] {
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

        store.refuses_records.store(!is_held, Ordering::SeqCst);
        store.holds_records.store(is_held, Ordering::SeqCst);
        let audit =
            "  audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }\n";
        let text = format!("{SHOP}{audit}");
        core.apply(whole_definition(&text)).await.unwrap();
        let causes = async {
            loop {
                let causes = core.needs_fixing().await.unwrap();
                if !causes.is_empty() {
                    break causes;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        let causes = in_time("the cause", causes).await;
        assert_eq!(causes.len(), 1, "{causes:?}");
        assert_eq!(causes[0].component, "email");
        assert!(format!("{:?}", causes[0]).contains("`data`"), "{causes:?}");
        let audit = core.component("audit").await.unwrap();
        assert_eq!(audit.state, crate::graph::LifecycleState::Running);
        assert!(of_the_instance(&scripts, &store).await.is_empty());

        store.refuses_records.store(false, Ordering::SeqCst);
        store.holds_records.store(false, Ordering::SeqCst);
        store.record_released.notify_waiters();
        let runs = async {
            while core.component("email").await.unwrap().state
                != crate::graph::LifecycleState::Running
            {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        in_time("the next try", runs).await;
        core.shutdown().await.result.unwrap();
    }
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

/// The clean-up uses a store that the graph has bound as it is.
#[tokio::test]
async fn u7_a_store_is_opened_once_for_the_graph_and_the_clean_up() {
    let directory = tempfile::tempdir().unwrap();
    let (scripts, store) = (Scripts::new(), Faulty::new(directory.path()));
    let host = OneAtATime {
        store: store.clone(),
        is_open: Arc::default(),
        opened: Arc::default(),
    };
    let kind = format!("{ONE}, config: {{ folder: '${{env:PATH}}' }}");
    let text = SHOP.replace("drasi.state-store/application", &kind);
    let program = scripted::builder(&scripts)
        .with_plugins(&host)
        .with_definition_yaml(&text);
    let core = in_time("the program", program.build()).await.unwrap();
    in_time("the start", core.start()).await.unwrap();
    settle(&core).await;
    let status = finished(&core, 1).await;
    assert_eq!(status.phase, PruningPhase::Finished);
    assert!(matches!(
        listing(&status),
        Some(StoreListing::Listed { .. })
    ));
    assert_eq!(host.opened.load(Ordering::SeqCst), 1);
    core.shutdown().await.result.unwrap();
    assert!(!host.is_open.load(Ordering::SeqCst));
}

/// The run of a start has a store open that nothing uses, for as long as its work takes. A
/// change meanwhile does not wait for it, and the shutdown closes the store.
#[tokio::test]
async fn u7_a_change_goes_on_while_the_clean_up_has_the_store_open() {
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
    let audit = core.component("audit").await.unwrap();
    assert_eq!(audit.state, crate::graph::LifecycleState::Running);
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
    give_data(store.as_ref(), "pruned", &back).await;
    let (asked, id) = (AtomicUsize::new(0), back.clone());
    let status = run_with(vec![data_store(&store)], move || {
        let is_back = asked.fetch_add(1, Ordering::SeqCst) > 0;
        let its = is_back.then(|| part(None).data_of(&id));
        Now {
            live: Live(its.into_iter().collect()),
            erasing: BTreeSet::new(),
        }
    })
    .await;
    assert!(matches!(
        &status.orphans[..],
        [Orphan {
            outcome: OrphanOutcome::Failed { .. },
            ..
        }]
    ));
    assert!(owners(&store).await.contains(&back));
}
