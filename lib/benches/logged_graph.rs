// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! How many orders a logged graph takes in a second, and how many of its writes one sync of the
//! disk is for: `orders` -> `big-orders`, a real query -> `email`, with the log in RocksDB.
//!
//! `cargo bench -p drasi-lib --bench logged_graph [-- <seconds for each case>]`
//!
//! Each order is three steps of the graph, and so three writes. "Side by side" is how many pushes
//! of the program wait for their answer at the same time. The numbers are those of this disk, with
//! whatever else runs beside it.

#![allow(clippy::print_stdout)]

use std::{
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering::SeqCst},
        Arc,
    },
    time::{Duration, Instant},
};

use anyhow::Result;
use async_trait::async_trait;
use drasi_continuous_model_query::continuous_query::ContinuousQuery;
use drasi_core::graph::{IndexBundle, StateStore};
use drasi_core_types::{
    interface::{
        GraphLog, GraphLogError, GraphLogStore, GraphWrite, IndexError, IndexSet, LogPart,
        StorageDurability,
    },
    ComponentId,
};
use drasi_lib::{
    application::{on_change, RowChange},
    contract::{Change, Node},
    graph::LifecycleState,
    DrasiLib, Entry, Graph, Query,
};
use drasi_state_store_rocksdb::{provider::RocksDbGraphStateStore, testing};
use serde_json::Value;
use tokio::{sync::Semaphore, task::JoinSet};

#[allow(dead_code)]
#[path = "../tests/support/kept_store.rs"]
mod kept_store;

const BIG_ORDERS: &str = "MATCH (o:Order) WHERE o.total > 100 RETURN o.number AS number";

/// The program gives this store, and the definition names it.
const DISK: &str = "version: 1\nstateStores:\n  disk: { kind: drasi.state-store/application }\n";

/// So many orders at most are on their way to `email`. A buffer has room for 1,000, so no reader
/// loses its place.
const ON_THE_WAY: u32 = 500;

/// The shop has so many different orders, so the index of the query does not grow for ever.
const ORDERS: i64 = 1_000;

/// What the graph asks of its store.
#[derive(Default)]
struct Counts {
    writes: AtomicU64,
    /// The questions for which the store had to sync, and the microseconds that they took.
    syncs: AtomicU64,
    syncing: AtomicU64,
}

impl Counts {
    fn now(&self) -> [u64; 3] {
        [&self.writes, &self.syncs, &self.syncing].map(|count| count.load(SeqCst))
    }
}

/// The store `disk`, which counts.
struct Disk {
    store: RocksDbGraphStateStore,
    counts: Arc<Counts>,
}

struct Log {
    log: Arc<dyn GraphLog>,
    counts: Arc<Counts>,
}

#[async_trait]
impl StateStore for Disk {
    async fn create_indexes(&self, _: &str, _: &ComponentId) -> Result<IndexBundle, IndexError> {
        Err(IndexError::NotSupported)
    }

    fn durability(&self) -> StorageDurability {
        self.store.durability()
    }

    fn graph_log_store(&self) -> Option<&dyn GraphLogStore> {
        Some(self)
    }
}

#[async_trait]
impl GraphLogStore for Disk {
    async fn open_log(&self, graph: &str) -> Result<Arc<dyn GraphLog>, GraphLogError> {
        let store = self.store.graph_log_store();
        let log = store.expect("RocksDB keeps a log").open_log(graph).await?;
        let counts = self.counts.clone();
        Ok(Arc::new(Log { log, counts }))
    }
}

#[async_trait]
impl GraphLog for Log {
    fn durability(&self) -> StorageDurability {
        self.log.durability()
    }

    fn stored_through(&self) -> u64 {
        self.log.stored_through()
    }

    async fn stored(&self, number: u64) -> Result<u64, GraphLogError> {
        let has_to_sync = self.log.stored_through() < number;
        let begun = Instant::now();
        let stored = self.log.stored(number).await;
        if has_to_sync {
            let took = u64::try_from(begun.elapsed().as_micros()).expect("a short time");
            self.counts.syncs.fetch_add(1, SeqCst);
            self.counts.syncing.fetch_add(took, SeqCst);
        }
        stored
    }

    async fn write(&self, write: GraphWrite) -> Result<(), GraphLogError> {
        self.counts.writes.fetch_add(1, SeqCst);
        self.log.write(write).await
    }

    async fn get(&self, part: &LogPart, key: &[u8]) -> Result<Option<Vec<u8>>, GraphLogError> {
        self.log.get(part, key).await
    }

    async fn scan(
        &self,
        part: &LogPart,
        prefix: &[u8],
        after: Option<&[u8]>,
        limit: usize,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>, GraphLogError> {
        self.log.scan(part, prefix, after, limit).await
    }

    async fn indexes(&self, component: &ComponentId) -> Result<IndexSet, GraphLogError> {
        self.log.indexes(component).await
    }

    async fn close(&self) -> Result<(), GraphLogError> {
        self.log.close().await
    }
}

/// The shop with its log in this folder. `room` gets one more for each order that reaches `email`.
async fn shop(
    folder: &Path,
    counts: Arc<Counts>,
    steps_behind: u64,
    room: Arc<Semaphore>,
) -> Result<DrasiLib> {
    let store = testing::provider(folder);
    let email = on_change(move |_: RowChange<Value>| {
        room.add_permits(1);
        async { Ok(()) }
    });
    let core = DrasiLib::builder()
        .with_id("shop")
        .with_component::<ContinuousQuery>()
        .with_definition_yaml(DISK)
        .with_state_store("disk", Arc::new(Disk { store, counts }))
        .with_configuration_store(Arc::new(kept_store::KeptStore::default()))
        .with_graph(Graph::logged("disk").steps_behind(steps_behind))
        .with_source("orders", Entry::program_input())
        .with_continuous_model("big-orders", Query::cypher(BIG_ORDERS).input("orders"))
        .with_reaction("email", email.input("big-orders"))
        .build()
        .await?;
    core.start().await?;
    // The graph is idle also while it waits for its store to open.
    for name in ["orders", "big-orders", "email"] {
        while core.component(name).await?.state != LifecycleState::Running {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    // A reader that has not begun never sees what the program sends now.
    core.idle().await?;
    Ok(core)
}

async fn measures(steps_behind: u64, side_by_side: usize, time: Duration) -> Result<()> {
    let folder = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR"))?;
    let counts = Arc::<Counts>::default();
    let room = Arc::new(Semaphore::new(ON_THE_WAY as usize));
    let core = shop(folder.path(), counts.clone(), steps_behind, room.clone()).await?;
    let orders = core.input("orders")?;
    let before = counts.now();

    let sent = Arc::new(AtomicU64::new(0));
    let begun = Instant::now();
    let mut pushers = JoinSet::new();
    for _ in 0..side_by_side {
        let (orders, room, sent) = (orders.clone(), room.clone(), sent.clone());
        pushers.spawn(async move {
            while begun.elapsed() < time {
                room.acquire().await?.forget();
                let number = i64::try_from(sent.fetch_add(1, SeqCst))?;
                let order = Node::new("Order", (number % ORDERS).to_string());
                let order = order.set("number", number).set("total", 101 + number);
                let change = match number < ORDERS {
                    true => Change::insert(order),
                    false => Change::update(order),
                };
                orders.send(change).await?;
            }
            anyhow::Ok(())
        });
    }
    while let Some(pusher) = pushers.join_next().await {
        pusher??;
    }
    // Each order has reached `email`.
    let _all = room.acquire_many(ON_THE_WAY).await?;
    let took = begun.elapsed();
    core.idle().await?;

    let after = counts.now();
    let [writes, syncs, syncing] = [0, 1, 2].map(|at| after[at] - before[at]);
    println!(
        "{steps_behind} behind, {side_by_side} side by side: {:.0} orders a second, {writes} writes, \
         {syncs} syncs, {:.1} writes for each sync, {:.2} ms for a sync",
        sent.load(SeqCst) as f64 / took.as_secs_f64(),
        writes as f64 / syncs.max(1) as f64,
        syncing as f64 / 1_000.0 / syncs.max(1) as f64,
    );
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let seconds = std::env::args().find_map(|it| it.parse().ok());
    for steps_behind in [0, 10, 100, 1000] {
        for side_by_side in [1, 100] {
            let time = Duration::from_secs(seconds.unwrap_or(5));
            measures(steps_behind, side_by_side, time).await?;
        }
    }
    Ok(())
}
