// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The stores of a component of the component contract (K4, C7).
//!
//! The runner gets the plan of a component when it comes into the graph, and the
//! store that `stateStore` names can come later, or be another one after a change.
//! So the plan has a [`ComponentStore`], and the graph opens it when it builds an
//! object and closes it when the object is disposed (P6).
//!
//! That is so in a memory graph. There only the indexes and the archive are in the store
//! of the definition. The state of a component is in memory: the bundle of a store has no
//! place for it in the transaction of the indexes, and one step is one transaction (C6).
//! For a time, until slice 5c: the state of a component on disk, in one transaction with
//! its indexes.
//!
//! A store that outlives the process says of the data of a component with which settings and
//! inputs it was made, and what is not of the configuration of now is emptied before it opens
//! ([`made_with`]).
//!
//! No component of a logged graph has a store of its own (M1, L1): its state, its indexes
//! and its archive are in the log of the graph, which the runner has
//! (`engine/controller/data_flow/logged.rs`).

pub(crate) mod made_with;

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, PoisonError, RwLock,
    },
    time::Duration,
};

use async_trait::async_trait;
use drasi_contracts::{
    contract::{graph_side::ReadPorts, ComponentId, IndexHandle, Need, Ports},
    FlowSettings, Role, StartsFrom,
};
use drasi_core::{
    evaluation::functions::aggregation::ValueAccumulator,
    graph::{IndexBundle, StateStore, StorageOwner},
    in_memory_index::in_memory_session::in_memory_index_set,
    interface::{
        AccumulatorIndex, ElementArchiveIndex, ElementIndex, ElementStream, FutureElementRef,
        FutureQueue, IndexError, IndexJoin, IndexSet, LazySortedSetStore, PushType, ResultIndex,
        ResultKey, ResultOwner, ResultSequence, ResultSequenceCounter, SessionControl,
        StorageDurability,
    },
    models::{Element, ElementReference, ElementTimestamp, TimestampRange},
};
use drasi_graph_runner::{ComponentPlan, IndexStore, Start, WithoutAPlan};
use ordered_float::OrderedFloat;

use made_with::{Configured, Record};

/// The resource that is a state store, for the slot of a component that names it.
pub struct QueryStateStoreResource(pub Arc<dyn StateStore>);

impl QueryStateStoreResource {
    /// A resource handle binding `provider`, as a slot takes it.
    pub fn handle(
        purpose: crate::graph::ResourcePurpose,
        provider: Arc<dyn StateStore>,
    ) -> crate::graph::ResourceHandle {
        crate::graph::ResourceHandle::new(purpose, Arc::new(Self(provider)))
    }
}

/// The plan of a component for the runner, and its store, which the graph opens
/// before it builds an object. None in a logged graph (`is_logged`): the runner takes what
/// the component keeps from the log.
pub(crate) fn plan(
    id: ComponentId,
    name: String,
    role: Role,
    ports: Ports,
    flow: &FlowSettings,
    is_logged: bool,
) -> (ComponentPlan, Option<Arc<ComponentStore>>) {
    let asks = |need| ports.needed().contains(&need);
    let store = (!is_logged).then(|| {
        Arc::new(ComponentStore {
            has_archive: asks(Need::Archive),
            is_used: asks(Need::IndexStore) || asks(Need::Archive),
            indexes: RwLock::default(),
            was_cut: AtomicBool::default(),
            opened: tokio::sync::Mutex::default(),
        })
    });
    let used = store.as_ref().filter(|store| store.is_used);
    let index = used.map(|store| IndexStore {
        handle: IndexHandle {
            elements: store.clone(),
            archive: store.has_archive.then(|| store.clone() as _),
            results: store.clone(),
            delayed: store.clone(),
        },
        session: store.clone(),
    });
    let mut plan = ComponentPlan::new(id, name, role, ports);
    (plan.start, plan.reorder_window) = start_and_window(flow);
    let sizes = flow.buffers.iter();
    plan.buffers = sizes
        .map(|(port, size)| (port.to_string(), *size))
        .collect();
    let transforms = flow.transforms.iter();
    plan.transforms = transforms
        .map(|(port, transforms)| (port.to_string(), transforms.clone()))
        .collect();
    plan.index = index;
    (plan, store)
}

/// What the runner of a logged graph gets of a component that has no plan now. Its switch is on.
pub(crate) fn without_a_plan(
    id: ComponentId,
    name: String,
    role: Role,
    flow: &FlowSettings,
) -> WithoutAPlan {
    let (start, reorder_window) = start_and_window(flow);
    WithoutAPlan {
        id,
        name,
        role,
        start,
        switched_on: true,
        reorder_window,
    }
}

/// The way to start and the window of the join, as the flow has them.
fn start_and_window(flow: &FlowSettings) -> (Start, Duration) {
    let start = match &flow.starts_from {
        StartsFrom::Inputs => Start::FromInputs,
        StartsFrom::Provider(Some(provider)) => Start::FromProvider(provider.clone()),
        // A component that waits for its provider does not start (T2).
        StartsFrom::Provider(None) => Start::FromMissingProvider,
        StartsFrom::Nothing => Start::Empty,
    };
    (start, Duration::from_millis(flow.reorder_window_ms))
}

/// The indexes of one component, in memory or in the store that its definition names.
pub(crate) struct ComponentStore {
    is_used: bool,
    has_archive: bool,
    /// None while the component has no object.
    indexes: RwLock<Option<Arc<IndexSet>>>,
    /// A session was rolled back, and the store may still work for the step that was cut.
    was_cut: AtomicBool,
    opened: tokio::sync::Mutex<Option<Opened>>,
}

/// A store in memory that a definition declares. A component of the contract whose store
/// in memory fits has its indexes in memory without it (`None` in
/// [`ComponentStore::open`]), so this one says what the store of a component that waits
/// does not provide.
pub(crate) struct StoreInMemory {
    has_archive: bool,
}

impl StoreInMemory {
    pub(crate) fn shared(has_archive: bool) -> Arc<dyn StateStore> {
        Arc::new(Self { has_archive })
    }
}

#[async_trait]
impl StateStore for StoreInMemory {
    async fn create_indexes(&self, _: &str, _: &ComponentId) -> Result<IndexBundle, IndexError> {
        let set = in_memory_index_set(self.has_archive);
        let bundle = IndexBundle::try_new(set, None, None, None, None);
        let bundle = bundle.map_err(IndexError::other)?;
        Ok(bundle.with_durability(StorageDurability::VOLATILE))
    }

    fn durability(&self) -> StorageDurability {
        StorageDurability::VOLATILE
    }

    fn has_archive(&self) -> bool {
        self.has_archive
    }
}

/// What is open in the store of the definition.
struct Opened {
    store: Arc<dyn StateStore>,
    owner: StorageOwner,
    /// None when it is closed and its data is not erased yet.
    bundle: Option<IndexBundle>,
    /// Of the data. None in a store that does not outlive the process.
    record: Option<Record>,
}

impl ComponentStore {
    /// Opens the indexes for an object of the component with this configuration: in `store`, or
    /// in memory without one. What was open is closed first, and data on disk that is not of
    /// this configuration is emptied. Says false when it was.
    ///
    /// # Errors
    ///
    /// Returns the error of the store, and refuses a store that cannot undo a step.
    pub(crate) async fn open(
        &self,
        store: Option<Arc<dyn StateStore>>,
        configured: &Configured,
    ) -> Result<bool, IndexError> {
        if !self.is_used {
            return Ok(true);
        }
        self.close(false).await?;
        let Some(store) = store else {
            self.put(Some(in_memory_index_set(self.has_archive)));
            return Ok(true);
        };
        let (record, stays) = match store.durability().is_volatile() {
            true => (None, true),
            false => {
                let (record, stays) = Record::open(&store, configured).await?;
                (Some(record), stays)
            }
        };
        let owner = configured.data();
        let bundle = match store.create_indexes(&owner.scope, &owner.owner).await {
            Ok(bundle) => bundle,
            Err(error) => {
                if let Some(mut record) = record {
                    record.is_given_up().await;
                }
                return Err(error);
            }
        };
        let undoes = bundle.atomic_result_transaction().is_ok();
        let set = bundle.indexes();
        let set = IndexSet {
            element_index: set.element_index.clone(),
            archive_index: set.archive_index.clone(),
            result_index: set.result_index.clone(),
            future_queue: set.future_queue.clone(),
            session_control: set.session_control.clone(),
        };
        *self.opened.lock().await = Some(Opened {
            store,
            owner,
            bundle: Some(bundle),
            record,
        });
        if !undoes {
            self.close(false).await?;
            return Err(failed(
                "the store cannot commit or undo a step as one transaction",
            ));
        }
        self.put(Some(set));
        Ok(stays)
    }

    /// The component goes on with its data and has this configuration from now on: its object
    /// gets new settings, or something that it reads is there again. The store knows it
    /// first, so the data is never of a configuration that the record does not have.
    ///
    /// Says false, and changes nothing, when no data is open, or what is open is not of this
    /// configuration: a component can get its object and its store before all that it reads is
    /// known, and its object goes on when a sender of it is another component (P5). When the graph
    /// has decided that its settings keep the data (`is_decided`), only the inputs are compared.
    ///
    /// # Errors
    ///
    /// Returns the error of the store.
    pub(crate) async fn follows(
        &self,
        configured: &Configured,
        is_decided: bool,
    ) -> Result<bool, IndexError> {
        // An opening that failed has closed it.
        if self.is_used && self.now().is_err() {
            return Ok(false);
        }
        let mut opened = self.opened.lock().await;
        let record = opened.as_mut().and_then(|open| open.record.as_mut());
        match record {
            Some(record) => record.follows(configured, is_decided).await,
            None => Ok(true),
        }
    }

    /// The component has no object any more. The store is free after it (P6), and with
    /// `erases` it has no data of the component either (P10). It can be called again
    /// after an error.
    ///
    /// # Errors
    ///
    /// Returns the error of the store.
    pub(crate) async fn close(&self, erases: bool) -> Result<(), IndexError> {
        self.put(None);
        let mut opened = self.opened.lock().await;
        let Some(open) = opened.as_mut() else {
            return Ok(());
        };
        self.forgets_the_cut_step(open).await;
        if let Some(record) = open.record.as_mut().filter(|_| erases) {
            record.goes().await?;
        }
        if let Some(cleanup) = open.bundle.as_ref().and_then(IndexBundle::cleanup) {
            cleanup.cancel();
            cleanup.shutdown().await?;
        }
        open.bundle = None;
        if erases {
            open.store.erase_owner(&open.owner).await?;
        }
        if let Some(record) = &mut open.record {
            match erases {
                true => record.ends().await?,
                false => record.close().await?,
            }
        }
        *opened = None;
        Ok(())
    }

    /// Waits for what a step asked of the store before it was cut (A12, C6). Its session is
    /// rolled back, so what comes of it has no effect, and an error of it is no error of the
    /// component. No later session begins before it has ended.
    async fn forgets_the_cut_step(&self, open: &Opened) {
        if !self.was_cut.load(Ordering::Acquire) {
            return;
        }
        if let Some(cleanup) = open.bundle.as_ref().and_then(IndexBundle::cleanup) {
            if let Err(error) = cleanup.quiesce().await {
                log::debug!(
                    "A step was cut and its changes are rolled back. The store had still to work for it: {error}"
                );
            }
        }
        self.was_cut.store(false, Ordering::Release);
    }

    // A set is put in or taken out whole, so a panic elsewhere leaves it whole.
    fn put(&self, set: Option<IndexSet>) {
        let mut indexes = self.indexes.write().unwrap_or_else(PoisonError::into_inner);
        *indexes = set.map(Arc::new);
    }

    fn now(&self) -> Result<Arc<IndexSet>, IndexError> {
        let indexes = self.indexes.read().unwrap_or_else(PoisonError::into_inner);
        let indexes = indexes.clone();
        indexes.ok_or_else(|| failed("the indexes of a component without an object are closed"))
    }
}

fn failed(why: &'static str) -> IndexError {
    IndexError::other(std::io::Error::other(why))
}

#[async_trait]
impl ElementIndex for ComponentStore {
    async fn get_element(
        &self,
        element_ref: &ElementReference,
    ) -> Result<Option<Arc<Element>>, IndexError> {
        self.now()?.element_index.get_element(element_ref).await
    }

    async fn set_element(&self, element: &Element, slots: &Vec<usize>) -> Result<(), IndexError> {
        self.now()?.element_index.set_element(element, slots).await
    }

    async fn delete_element(&self, element_ref: &ElementReference) -> Result<(), IndexError> {
        self.now()?.element_index.delete_element(element_ref).await
    }

    async fn get_slot_element_by_ref(
        &self,
        slot: usize,
        element_ref: &ElementReference,
    ) -> Result<Option<Arc<Element>>, IndexError> {
        let elements = &self.now()?.element_index;
        elements.get_slot_element_by_ref(slot, element_ref).await
    }

    async fn get_slot_elements(&self, slot: usize) -> Result<ElementStream, IndexError> {
        self.now()?.element_index.get_slot_elements(slot).await
    }

    async fn get_slot_elements_by_inbound(
        &self,
        slot: usize,
        inbound_ref: &ElementReference,
    ) -> Result<ElementStream, IndexError> {
        let elements = &self.now()?.element_index;
        elements
            .get_slot_elements_by_inbound(slot, inbound_ref)
            .await
    }

    async fn get_slot_elements_by_outbound(
        &self,
        slot: usize,
        outbound_ref: &ElementReference,
    ) -> Result<ElementStream, IndexError> {
        let elements = &self.now()?.element_index;
        elements
            .get_slot_elements_by_outbound(slot, outbound_ref)
            .await
    }

    async fn clear(&self) -> Result<(), IndexError> {
        self.now()?.element_index.clear().await
    }

    async fn set_joins(&self, joins: &[IndexJoin]) -> Result<(), IndexError> {
        self.now()?.element_index.set_joins(joins).await
    }
}

#[async_trait]
impl ElementArchiveIndex for ComponentStore {
    async fn get_element_as_at(
        &self,
        element_ref: &ElementReference,
        time: ElementTimestamp,
    ) -> Result<Option<Arc<Element>>, IndexError> {
        let archive = &self.now()?.archive_index;
        archive.get_element_as_at(element_ref, time).await
    }

    async fn get_element_versions(
        &self,
        element_ref: &ElementReference,
        range: TimestampRange<ElementTimestamp>,
    ) -> Result<ElementStream, IndexError> {
        let archive = &self.now()?.archive_index;
        archive.get_element_versions(element_ref, range).await
    }

    async fn clear(&self) -> Result<(), IndexError> {
        self.now()?.archive_index.clear().await
    }
}

impl ResultIndex for ComponentStore {}

#[async_trait]
impl AccumulatorIndex for ComponentStore {
    async fn clear(&self) -> Result<(), IndexError> {
        self.now()?.result_index.clear().await
    }

    async fn get(
        &self,
        key: &ResultKey,
        owner: &ResultOwner,
    ) -> Result<Option<ValueAccumulator>, IndexError> {
        self.now()?.result_index.get(key, owner).await
    }

    async fn set(
        &self,
        key: ResultKey,
        owner: ResultOwner,
        value: Option<ValueAccumulator>,
    ) -> Result<(), IndexError> {
        self.now()?.result_index.set(key, owner, value).await
    }
}

#[async_trait]
impl LazySortedSetStore for ComponentStore {
    async fn get_next(
        &self,
        set_id: u64,
        value: Option<OrderedFloat<f64>>,
    ) -> Result<Option<(OrderedFloat<f64>, isize)>, IndexError> {
        self.now()?.result_index.get_next(set_id, value).await
    }

    async fn get_value_count(
        &self,
        set_id: u64,
        value: OrderedFloat<f64>,
    ) -> Result<isize, IndexError> {
        let results = &self.now()?.result_index;
        results.get_value_count(set_id, value).await
    }

    async fn increment_value_count(
        &self,
        set_id: u64,
        value: OrderedFloat<f64>,
        delta: isize,
    ) -> Result<(), IndexError> {
        let results = &self.now()?.result_index;
        results.increment_value_count(set_id, value, delta).await
    }
}

#[async_trait]
impl ResultSequenceCounter for ComponentStore {
    async fn apply_sequence(
        &self,
        sequence: u64,
        source_change_id: &str,
    ) -> Result<(), IndexError> {
        let results = &self.now()?.result_index;
        results.apply_sequence(sequence, source_change_id).await
    }

    async fn sequence(&self) -> Result<ResultSequence, IndexError> {
        self.now()?.result_index.sequence().await
    }
}

#[async_trait]
impl FutureQueue for ComponentStore {
    async fn push(
        &self,
        push_type: PushType,
        position_in_query: usize,
        group_signature: u64,
        element_ref: &ElementReference,
        original_time: ElementTimestamp,
        due_time: ElementTimestamp,
    ) -> Result<bool, IndexError> {
        let delayed = &self.now()?.future_queue;
        delayed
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

    async fn remove(
        &self,
        position_in_query: usize,
        group_signature: u64,
    ) -> Result<(), IndexError> {
        let delayed = &self.now()?.future_queue;
        delayed.remove(position_in_query, group_signature).await
    }

    async fn pop(&self) -> Result<Option<FutureElementRef>, IndexError> {
        self.now()?.future_queue.pop().await
    }

    async fn peek_due_time(&self) -> Result<Option<ElementTimestamp>, IndexError> {
        self.now()?.future_queue.peek_due_time().await
    }

    async fn clear(&self) -> Result<(), IndexError> {
        self.now()?.future_queue.clear().await
    }
}

#[async_trait]
impl SessionControl for ComponentStore {
    async fn begin(&self) -> Result<(), IndexError> {
        if self.was_cut.load(Ordering::Acquire) {
            if let Some(open) = self.opened.lock().await.as_ref() {
                self.forgets_the_cut_step(open).await;
            }
        }
        self.now()?.session_control.begin().await
    }

    async fn commit(&self) -> Result<(), IndexError> {
        self.now()?.session_control.commit().await
    }

    fn rollback(&self) -> Result<(), IndexError> {
        self.was_cut.store(true, Ordering::Release);
        // The end of a session whose store was closed: nothing of it is left.
        self.now()
            .map_or(Ok(()), |set| set.session_control.rollback())
    }
}

#[cfg(test)]
mod tests;
