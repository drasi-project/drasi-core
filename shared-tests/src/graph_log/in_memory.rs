// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The store in memory, and the same store behind one that is slow: it answers
//! later than it writes, it goes on with a write whose caller is gone, it has a write
//! only after a sync, and it can fail. A store on disk or on a server is like that.

use std::sync::{
    atomic::{AtomicU64, Ordering::SeqCst},
    Mutex,
};

use async_trait::async_trait;
use drasi_core::{
    in_memory_index::in_memory_graph_log::InMemoryGraphLogStore,
    interface::{IndexError, SessionControl},
};
use tokio::task::yield_now;

use super::*;

#[derive(Clone, Copy, Debug)]
enum Fault {
    NotApplied,
    AnswerLost,
    NeverArrived,
}

struct SlowStore {
    inner: InMemoryGraphLogStore,
    fault: Arc<Mutex<Option<Fault>>>,
}

impl SlowStore {
    fn new() -> Self {
        Self {
            inner: InMemoryGraphLogStore::new(true),
            fault: Arc::default(),
        }
    }
}

struct SlowLog {
    inner: Log,
    fault: Arc<Mutex<Option<Fault>>>,
    stored: AtomicU64,
    /// Held until a write is decided, also when its caller is gone.
    turn: Arc<tokio::sync::Mutex<Option<String>>>,
}

struct SlowSession {
    inner: Arc<dyn SessionControl>,
    turn: Arc<tokio::sync::Mutex<Option<String>>>,
}

#[async_trait]
impl GraphLogStore for SlowStore {
    async fn open_log(&self, graph_id: &str) -> Result<Log, GraphLogError> {
        let inner = self.inner.open_log(graph_id).await?;
        Ok(Arc::new(SlowLog {
            stored: inner.stored_through().into(),
            inner,
            fault: self.fault.clone(),
            turn: Arc::default(),
        }))
    }
}

#[async_trait]
impl SessionControl for SlowSession {
    async fn begin(&self) -> Result<(), IndexError> {
        let closed = self.turn.lock().await;
        if let Some(why) = &*closed {
            return Err(IndexError::other(GraphLogError::Closed(why.clone())));
        }
        self.inner.begin().await
    }

    async fn commit(&self) -> Result<(), IndexError> {
        self.inner.commit().await
    }

    fn rollback(&self) -> Result<(), IndexError> {
        self.inner.rollback()
    }
}

#[async_trait]
impl GraphLog for SlowLog {
    fn durability(&self) -> StorageDurability {
        self.inner.durability()
    }

    fn stored_through(&self) -> u64 {
        self.stored.load(SeqCst)
    }

    async fn stored(&self, number: u64) -> Result<u64, GraphLogError> {
        if number > self.stored_through() {
            // The sync covers what is applied when it begins.
            let applied = self.inner.stored(number).await?;
            yield_now().await;
            self.stored.fetch_max(applied, SeqCst);
        }
        Ok(self.stored_through())
    }

    async fn write(&self, write: GraphWrite) -> Result<(), GraphLogError> {
        let mut closed = self.turn.clone().lock_owned().await;
        if let Some(why) = &*closed {
            return Err(GraphLogError::Closed(why.clone()));
        }
        let fault = self.fault.lock().expect("the fault").take();
        let inner = self.inner.clone();
        let work = tokio::spawn(async move {
            yield_now().await;
            let lost = || IndexError::ConnectionFailed("the answer is lost".into());
            let written = match fault {
                None => inner.write(write).await,
                Some(Fault::NotApplied) => Err(GraphLogError::NotApplied(IndexError::IoError)),
                Some(Fault::NeverArrived) => Err(GraphLogError::Unknown(lost())),
                Some(Fault::AnswerLost) => {
                    let written = inner.write(write).await;
                    written.and(Err(GraphLogError::Unknown(lost())))
                }
            };
            if let Err(error) = written.as_ref() {
                if !error.is_refusal() {
                    *closed = Some(error.to_string());
                }
            }
            yield_now().await;
            written
        });
        work.await.expect("the work of the store")
    }

    async fn get(&self, part: &LogPart, key: &[u8]) -> Result<Option<Vec<u8>>, GraphLogError> {
        self.inner.get(part, key).await
    }

    async fn scan(
        &self,
        part: &LogPart,
        prefix: &[u8],
        after: Option<&[u8]>,
        _limit: usize,
    ) -> Result<Vec<Entry>, GraphLogError> {
        // A page can be shorter than its limit.
        self.inner.scan(part, prefix, after, 1).await
    }

    async fn indexes(&self, component: &ComponentId) -> Result<IndexSet, GraphLogError> {
        let mut indexes = self.inner.indexes(component).await?;
        indexes.session_control = Arc::new(SlowSession {
            inner: indexes.session_control,
            turn: self.turn.clone(),
        });
        Ok(indexes)
    }

    async fn close(&self) -> Result<(), GraphLogError> {
        let _turn = self.turn.lock().await;
        self.inner.close().await
    }
}

macro_rules! every_store {
    ($($test:ident)*) => {
        $(mod $test {
            use super::*;

            #[tokio::test]
            async fn in_memory() {
                super::super::$test(&InMemoryGraphLogStore::new(true)).await;
            }

            #[tokio::test]
            async fn slow() {
                super::super::$test(&SlowStore::new()).await;
            }
        })*
    };
}

every_store! {
    a_log_has_one_owner
    each_part_is_apart
    a_write_is_one_step
    writes_go_in_the_order_of_their_numbers
    the_store_tells_how_far_it_is
    a_step_reads_its_own_changes
    a_restart_finds_every_write
    an_erasure_takes_one_component
    a_write_that_is_cut_is_whole
}

#[tokio::test]
async fn the_promise_of_the_store_in_memory_survives_nothing() {
    let store = InMemoryGraphLogStore::new(true);
    the_log_says_what_its_promise_survives(&store, StorageDurability::VOLATILE).await;
}

/// The store in memory has no way to fail.
#[tokio::test]
async fn a_failed_write_ends_the_log_of_a_slow_store() {
    for fault in [Fault::NotApplied, Fault::AnswerLost, Fault::NeverArrived] {
        let store = SlowStore::new();
        let place = store.fault.clone();
        let fail = || *place.lock().expect("the fault") = Some(fault);
        a_failed_write_ends_the_log(&store, fail).await;
    }
}

/// The two moments of a write are apart, and one sync is for several writes.
#[tokio::test]
async fn a_slow_store_is_behind_and_catches_up_at_once() {
    let log = open(&SlowStore::new(), &new_graph()).await;
    for number in 1..=3 {
        log.write(plain(number, vec![])).await.expect("a write");
    }
    assert_eq!(log.stored_through(), 0);
    assert_eq!(log.stored(1).await.expect("the first write"), 3);
}
