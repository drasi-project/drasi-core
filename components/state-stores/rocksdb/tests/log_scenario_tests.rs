// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The scenarios of `scenario_tests.rs` on the indexes that the log of a logged graph
//! gives a component.

#![allow(clippy::unwrap_used)]

use std::{
    future::Future,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};

use async_trait::async_trait;
use drasi_core::{
    evaluation::functions::aggregation::ValueAccumulator,
    interface::{
        AccumulatorIndex, ElementArchiveIndex, ElementIndex, ElementStream, FutureElementRef,
        FutureQueue, GraphLog, GraphLogStore, GraphWrite, IndexError, IndexJoin, IndexSet,
        LazySortedSetStore, PushType, ResultIndex, ResultKey, ResultOwner, ResultSequence,
        ResultSequenceCounter, SessionControl,
    },
    models::{Element, ElementReference, ElementTimestamp, TimestampRange},
    query::QueryBuilder,
    ComponentId,
};
use drasi_state_store_rocksdb::{
    provider::RocksDbGraphStateStore, RocksDbMemoryBudget, RocksIndexOptions,
};
use ordered_float::OrderedFloat;
use shared_tests::QueryTestConfig;
use tokio::sync::{Mutex, OnceCell};

mod scenarios;

/// The component is a part of a logged graph.
struct RocksDbQueryConfig {
    log: OnceCell<Arc<SharedLog>>,
    store: RocksDbGraphStateStore,
    /// The folder of the store, removed after the log is closed.
    _root: tempfile::TempDir,
}

/// The log, and the number of its last write.
struct SharedLog(Arc<dyn GraphLog>, Mutex<u64>);

impl RocksDbQueryConfig {
    pub fn new() -> Self {
        let root = tempfile::TempDir::new().unwrap();
        let options = RocksIndexOptions::new(true, false, RocksDbMemoryBudget::default());
        Self {
            log: OnceCell::new(),
            store: RocksDbGraphStateStore::new(root.path(), options),
            _root: root,
        }
    }

    async fn indexes(&self, component: &ComponentId) -> IndexSet {
        let open = async {
            let log = self.store.open_log("scenarios").await.unwrap();
            Arc::new(SharedLog(log, Mutex::new(0)))
        };
        let log = self.log.get_or_init(|| open).await;
        let mut indexes = log.0.indexes(component).await.unwrap();
        indexes.session_control = Arc::new(WritingSession {
            session: indexes.session_control,
            log: log.clone(),
            component: component.clone(),
            depth: AtomicUsize::new(0),
        });
        indexes
    }

    async fn build(&self, component: &ComponentId) -> (Subject, Arc<dyn SessionControl>) {
        let indexes = self.indexes(component).await;
        let session = indexes.session_control.clone();
        (Subject(indexes), session)
    }

    pub async fn build_future_queue(
        &self,
        component: &ComponentId,
    ) -> (Subject, Arc<dyn SessionControl>) {
        self.build(component).await
    }

    pub async fn build_element_index(
        &self,
        component: &ComponentId,
    ) -> (Subject, Arc<dyn SessionControl>) {
        self.build(component).await
    }

    pub async fn build_result_index(
        &self,
        component: &ComponentId,
    ) -> (Subject, Arc<dyn SessionControl>) {
        self.build(component).await
    }
}

#[async_trait]
impl QueryTestConfig for RocksDbQueryConfig {
    async fn config_query(&self, builder: QueryBuilder) -> QueryBuilder {
        let indexes = self.indexes(&ComponentId::generate()).await;
        builder
            .with_element_index(indexes.element_index)
            .with_archive_index(indexes.archive_index)
            .with_result_index(indexes.result_index)
            .with_future_queue(indexes.future_queue)
            .with_session_control(indexes.session_control)
    }
}

/// A session as the scenarios know it: its outermost `commit` is a write of the log.
struct WritingSession {
    session: Arc<dyn SessionControl>,
    log: Arc<SharedLog>,
    component: ComponentId,
    depth: AtomicUsize,
}

#[async_trait]
impl SessionControl for WritingSession {
    async fn begin(&self) -> Result<(), IndexError> {
        self.session.begin().await?;
        self.depth.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn commit(&self) -> Result<(), IndexError> {
        if self.depth.load(Ordering::SeqCst) > 1 {
            self.session.commit().await?;
            self.depth.fetch_sub(1, Ordering::SeqCst);
            return Ok(());
        }
        let mut last = self.log.1.lock().await;
        let written = self.log.0.write(GraphWrite {
            number: *last + 1,
            session: Some(self.component.clone()),
            changes: Vec::new(),
        });
        written.await.map_err(IndexError::other)?;
        *last += 1;
        self.depth.store(0, Ordering::SeqCst);
        Ok(())
    }

    fn rollback(&self) -> Result<(), IndexError> {
        self.depth.store(0, Ordering::SeqCst);
        self.session.rollback()
    }
}

/// All indexes of a component as one value. In a log an index changes only in a step,
/// and some scenarios clear one with no session open. Here such a clearing is a step of
/// its own.
struct Subject(IndexSet);

impl Subject {
    async fn in_a_step(
        &self,
        clear: impl Future<Output = Result<(), IndexError>>,
    ) -> Result<(), IndexError> {
        let session = &self.0.session_control;
        session.begin().await?;
        clear.await?;
        session.commit().await
    }
}

#[async_trait]
impl ElementIndex for Subject {
    async fn get_element(
        &self,
        element_ref: &ElementReference,
    ) -> Result<Option<Arc<Element>>, IndexError> {
        self.0.element_index.get_element(element_ref).await
    }

    async fn set_element(&self, element: &Element, slots: &Vec<usize>) -> Result<(), IndexError> {
        self.0.element_index.set_element(element, slots).await
    }

    async fn delete_element(&self, element_ref: &ElementReference) -> Result<(), IndexError> {
        self.0.element_index.delete_element(element_ref).await
    }

    async fn get_slot_element_by_ref(
        &self,
        slot: usize,
        element_ref: &ElementReference,
    ) -> Result<Option<Arc<Element>>, IndexError> {
        let elements = &self.0.element_index;
        elements.get_slot_element_by_ref(slot, element_ref).await
    }

    async fn get_slot_elements(&self, slot: usize) -> Result<ElementStream, IndexError> {
        self.0.element_index.get_slot_elements(slot).await
    }

    async fn get_slot_elements_by_inbound(
        &self,
        slot: usize,
        inbound_ref: &ElementReference,
    ) -> Result<ElementStream, IndexError> {
        let elements = &self.0.element_index;
        elements
            .get_slot_elements_by_inbound(slot, inbound_ref)
            .await
    }

    async fn get_slot_elements_by_outbound(
        &self,
        slot: usize,
        outbound_ref: &ElementReference,
    ) -> Result<ElementStream, IndexError> {
        let elements = &self.0.element_index;
        elements
            .get_slot_elements_by_outbound(slot, outbound_ref)
            .await
    }

    async fn clear(&self) -> Result<(), IndexError> {
        self.in_a_step(self.0.element_index.clear()).await
    }

    async fn set_joins(&self, joins: &[IndexJoin]) -> Result<(), IndexError> {
        self.0.element_index.set_joins(joins).await
    }
}

#[async_trait]
impl ElementArchiveIndex for Subject {
    async fn get_element_as_at(
        &self,
        element_ref: &ElementReference,
        time: ElementTimestamp,
    ) -> Result<Option<Arc<Element>>, IndexError> {
        let archive = &self.0.archive_index;
        archive.get_element_as_at(element_ref, time).await
    }

    async fn get_element_versions(
        &self,
        element_ref: &ElementReference,
        range: TimestampRange<ElementTimestamp>,
    ) -> Result<ElementStream, IndexError> {
        let archive = &self.0.archive_index;
        archive.get_element_versions(element_ref, range).await
    }

    async fn clear(&self) -> Result<(), IndexError> {
        self.in_a_step(self.0.archive_index.clear()).await
    }
}

#[async_trait]
impl AccumulatorIndex for Subject {
    async fn get(
        &self,
        key: &ResultKey,
        owner: &ResultOwner,
    ) -> Result<Option<ValueAccumulator>, IndexError> {
        self.0.result_index.get(key, owner).await
    }

    async fn set(
        &self,
        key: ResultKey,
        owner: ResultOwner,
        value: Option<ValueAccumulator>,
    ) -> Result<(), IndexError> {
        self.0.result_index.set(key, owner, value).await
    }

    async fn clear(&self) -> Result<(), IndexError> {
        self.in_a_step(self.0.result_index.clear()).await
    }
}

#[async_trait]
impl LazySortedSetStore for Subject {
    async fn get_next(
        &self,
        set_id: u64,
        value: Option<OrderedFloat<f64>>,
    ) -> Result<Option<(OrderedFloat<f64>, isize)>, IndexError> {
        self.0.result_index.get_next(set_id, value).await
    }

    async fn get_value_count(
        &self,
        set_id: u64,
        value: OrderedFloat<f64>,
    ) -> Result<isize, IndexError> {
        self.0.result_index.get_value_count(set_id, value).await
    }

    async fn increment_value_count(
        &self,
        set_id: u64,
        value: OrderedFloat<f64>,
        delta: isize,
    ) -> Result<(), IndexError> {
        let results = &self.0.result_index;
        results.increment_value_count(set_id, value, delta).await
    }
}

#[async_trait]
impl ResultSequenceCounter for Subject {
    async fn apply_sequence(&self, sequence: u64, change: &str) -> Result<(), IndexError> {
        self.0.result_index.apply_sequence(sequence, change).await
    }

    async fn sequence(&self) -> Result<ResultSequence, IndexError> {
        self.0.result_index.sequence().await
    }
}

impl ResultIndex for Subject {}

#[async_trait]
impl FutureQueue for Subject {
    async fn push(
        &self,
        push_type: PushType,
        position_in_query: usize,
        group_signature: u64,
        element_ref: &ElementReference,
        original_time: ElementTimestamp,
        due_time: ElementTimestamp,
    ) -> Result<bool, IndexError> {
        let queue = &self.0.future_queue;
        queue
            .push(
                push_type,
                position_in_query,
                group_signature,
                element_ref,
                original_time,
                due_time,
            )
            .await
    }

    async fn remove(&self, position_in_query: usize, group: u64) -> Result<(), IndexError> {
        self.0.future_queue.remove(position_in_query, group).await
    }

    async fn pop(&self) -> Result<Option<FutureElementRef>, IndexError> {
        self.0.future_queue.pop().await
    }

    async fn peek_due_time(&self) -> Result<Option<ElementTimestamp>, IndexError> {
        self.0.future_queue.peek_due_time().await
    }

    async fn clear(&self) -> Result<(), IndexError> {
        self.in_a_step(self.0.future_queue.clear()).await
    }
}

#[tokio::test]
async fn result_sequence_counter() {
    let config = RocksDbQueryConfig::new();
    let (subject, session) = config.build_result_index(&ComponentId::generate()).await;
    session.begin().await.unwrap();
    shared_tests::sequence_counter::result_sequence_counter(&subject).await;
    session.commit().await.unwrap();
}
