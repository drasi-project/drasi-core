// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The indexes of one component, as the component gets them: the runner sees each call.
//!
//! - C6: a step in which a change of an index failed is a failed step, whatever the component
//!   answers. A store can have a half of such a change in the session.
//! - In a logged graph the indexes come from the log of the graph. The first call opens them,
//!   in the work of the component, because the log can wait there.
//! - A log that is closed refuses each call. That is the end of the graph and no failure of the
//!   component, so it is noted here: a component can give the error on as another one.
//! - UF3: an object that is built before its component has the plan for it asks for its index
//!   then ([`LaterIndex`]). Each call is refused until it is the object of the component.

use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use drasi_contracts::{
    contract::{ComponentId, Error, IndexHandle, Need, Ports, Result as Answer},
    sync::MutexExt,
};
use drasi_core_types::{
    interface::{
        AccumulatorIndex, ElementArchiveIndex, ElementIndex, ElementStream, FutureElementRef,
        FutureQueue, GraphLog, GraphLogError, IndexError, IndexJoin, IndexSet, LazySortedSetStore,
        PushType, ResultIndex, ResultKey, ResultOwner, ResultSequence, ResultSequenceCounter,
        SessionControl, ValueAccumulator,
    },
    models::{Element, ElementReference, ElementTimestamp, TimestampRange},
};
use futures_util::StreamExt;
use ordered_float::OrderedFloat;
use tokio::sync::OnceCell;

use crate::{
    world::{asks_for, handle_of},
    IndexStore,
};

/// The indexes with their session.
struct Set {
    elements: Arc<dyn ElementIndex>,
    archive: Option<Arc<dyn ElementArchiveIndex>>,
    results: Arc<dyn ResultIndex>,
    delayed: Arc<dyn FutureQueue>,
    session: Arc<dyn SessionControl>,
}

impl Set {
    fn elements(&self) -> Result<&dyn ElementIndex, IndexError> {
        Ok(&*self.elements)
    }

    fn archive(&self) -> Result<&dyn ElementArchiveIndex, IndexError> {
        self.archive.as_deref().ok_or(IndexError::NotSupported)
    }

    fn results(&self) -> Result<&dyn ResultIndex, IndexError> {
        Ok(&*self.results)
    }

    fn delayed(&self) -> Result<&dyn FutureQueue, IndexError> {
        Ok(&*self.delayed)
    }

    fn session(&self) -> Result<&dyn SessionControl, IndexError> {
        Ok(&*self.session)
    }
}

impl From<IndexStore> for Set {
    fn from(IndexStore { handle, session }: IndexStore) -> Self {
        Self {
            elements: handle.elements,
            archive: handle.archive,
            results: handle.results,
            delayed: handle.delayed,
            session,
        }
    }
}

impl From<IndexSet> for Set {
    fn from(set: IndexSet) -> Self {
        Self {
            elements: set.element_index,
            archive: Some(set.archive_index),
            results: set.result_index,
            delayed: set.future_queue,
            session: set.session_control,
        }
    }
}

pub(crate) struct Indexes {
    set: OnceCell<Set>,
    /// The log that they come from, in a logged graph.
    log: Option<(Arc<dyn GraphLog>, ComponentId)>,
    calls: Arc<Calls>,
}

/// What the runner keeps of the calls.
#[derive(Default)]
struct Calls {
    /// The first change that failed since the last `begin`.
    failed: Mutex<Option<String>>,
    /// Why the log takes no more calls.
    closed: OnceLock<String>,
}

impl Calls {
    fn notes(&self, error: &IndexError) {
        let mut next: Option<&(dyn std::error::Error + 'static)> = Some(error);
        while let Some(error) = next {
            if let Some(GraphLogError::Closed(why)) = error.downcast_ref() {
                let _ = self.closed.set(why.clone());
                return;
            }
            next = error.source();
        }
    }

    fn change_failed(&self, why: impl std::fmt::Display) {
        let mut failed = self.failed.lock_recover();
        failed.get_or_insert_with(|| why.to_string());
    }

    fn read(&self) -> Call<'_> {
        Call {
            calls: self,
            is_an_open_change: false,
        }
    }

    fn change(&self) -> Call<'_> {
        Call {
            calls: self,
            is_an_open_change: true,
        }
    }
}

/// One call. A change that is dropped before its answer has failed too: nobody knows what the
/// session has of it.
struct Call<'a> {
    calls: &'a Calls,
    is_an_open_change: bool,
}

impl Call<'_> {
    fn ends<T>(mut self, answer: Result<T, IndexError>) -> Result<T, IndexError> {
        let is_a_change = std::mem::take(&mut self.is_an_open_change);
        if let Err(error) = &answer {
            self.calls.notes(error);
            if is_a_change {
                self.calls.change_failed(error);
            }
        }
        answer
    }
}

impl Drop for Call<'_> {
    fn drop(&mut self) {
        if self.is_an_open_change {
            self.calls.change_failed("the call was dropped");
        }
    }
}

impl Indexes {
    pub(crate) fn of_the_host(store: IndexStore) -> Arc<Self> {
        Arc::new(Self {
            set: OnceCell::new_with(Some(store.into())),
            log: None,
            calls: Arc::default(),
        })
    }

    /// Without a log, because the graph has ended, each call is refused.
    pub(crate) fn of_the_log(log: Option<Arc<dyn GraphLog>>, component: ComponentId) -> Arc<Self> {
        Arc::new(Self {
            set: OnceCell::new(),
            log: log.map(|log| (log, component)),
            calls: Arc::default(),
        })
    }

    /// What the component gets.
    pub(crate) fn handle(self: &Arc<Self>, has_archive: bool) -> IndexHandle {
        Arc::new(OfAnObject(OnceLock::from(self.clone()))).handle(has_archive)
    }

    /// Both write in the same session.
    pub(crate) fn are_of(&self, store: &IndexStore) -> bool {
        let set = self.set.get();
        set.is_some_and(|set| Arc::ptr_eq(&set.session, &store.session))
    }

    /// Both are the same store, and it has an archive in both or in neither.
    pub(crate) fn are_all_of(&self, store: &IndexStore) -> bool {
        let has_archive = self.set.get().is_some_and(|set| set.archive.is_some());
        self.are_of(store) && has_archive == store.handle.archive.is_some()
    }

    /// C6: refuses a step in which a change failed.
    pub(crate) fn require_whole_changes(&self) -> Answer<()> {
        match &*self.calls.failed.lock_recover() {
            None => Ok(()),
            Some(why) => Err(Error::permanent(format!(
                "a change of the index failed, and the step with it: {why}"
            ))),
        }
    }

    /// Why the log of the graph refused a call, when it is closed.
    pub(crate) fn log_is_closed(&self) -> Option<&str> {
        self.log.as_ref()?;
        self.calls.closed.get().map(String::as_str)
    }

    async fn set(&self) -> Result<&Set, IndexError> {
        let open = || async {
            let Some((log, component)) = &self.log else {
                return Err(IndexError::NotSupported);
            };
            let indexes = log.indexes(component).await;
            indexes.map(Set::from).map_err(IndexError::other)
        };
        self.set.get_or_try_init(open).await
    }

    /// The elements of the stream come later, and each can be the refusal of a closed log.
    fn noted(&self, elements: ElementStream) -> ElementStream {
        if self.log.is_none() {
            return elements;
        }
        let calls = self.calls.clone();
        let elements = elements.map(move |element| calls.read().ends(element));
        elements.boxed()
    }
}

/// The indexes of a component, as an object of it has them. Empty: it is not the object of its
/// component yet.
#[derive(Default)]
struct OfAnObject(OnceLock<Arc<Indexes>>);

impl OfAnObject {
    fn handle(self: Arc<Self>, has_archive: bool) -> IndexHandle {
        IndexHandle {
            elements: self.clone(),
            archive: has_archive.then(|| self.clone() as _),
            results: self.clone(),
            delayed: self,
        }
    }

    fn indexes(&self) -> Result<&Arc<Indexes>, IndexError> {
        let refused =
            || IndexError::Other("the object is not in use yet, so it has no index".into());
        self.0.get().ok_or_else(refused)
    }
}

/// The index for an object that is built before its component has the plan for it (UF3), until
/// [`Runner::gives_index`](crate::Runner::gives_index). Before that each call of it is refused
/// and does nothing.
#[derive(Clone)]
pub struct LaterIndex {
    object: Arc<OfAnObject>,
    handle: Answer<IndexHandle>,
}

impl LaterIndex {
    /// For an object whose component will have these ports. `has_store`: its plan has an index
    /// store, or the graph is a logged one.
    pub fn new(ports: &Ports, has_store: bool) -> Self {
        let object = Arc::<OfAnObject>::default();
        let has_archive = asks_for(ports, Need::Archive);
        let asks = has_archive || asks_for(ports, Need::IndexStore);
        let handle = (has_store && asks).then(|| object.clone().handle(has_archive));
        Self {
            object,
            handle: handle_of(handle, ports),
        }
    }

    /// The answer to `index()` of the `Build` of the object.
    ///
    /// # Errors
    ///
    /// Returns an error for a component that has no index store.
    pub fn handle(&self) -> Answer<IndexHandle> {
        self.handle.clone()
    }

    /// The object is the one of the component with these indexes.
    pub(crate) fn is_of(&self, indexes: &Arc<Indexes>) {
        // A second call for the same object changes nothing.
        let _ = self.object.0.set(indexes.clone());
    }
}

/// Gives each call on to the index of the set, and notes how it ended.
macro_rules! calls_of {
    ($trait:ident, $index:ident: $(
        $kind:ident $name:ident($($given:ident: $type:ty),*) -> $result:ty $(=> $then:ident)?;
    )*) => {
        #[async_trait]
        impl $trait for OfAnObject {
            $(async fn $name(&self, $($given: $type),*) -> Result<$result, IndexError> {
                let indexes = self.indexes()?;
                let call = indexes.calls.$kind();
                let done = match indexes.set().await.and_then(Set::$index) {
                    Ok(index) => index.$name($($given),*).await,
                    Err(error) => Err(error),
                };
                call.ends(done)$(.map(|done| indexes.$then(done)))?
            })*
        }
    };
}

calls_of! { ElementIndex, elements:
    read get_element(element_ref: &ElementReference) -> Option<Arc<Element>>;
    change set_element(element: &Element, slot_affinity: &Vec<usize>) -> ();
    change delete_element(element_ref: &ElementReference) -> ();
    read get_slot_element_by_ref(slot: usize, element_ref: &ElementReference)
        -> Option<Arc<Element>>;
    read get_slot_elements(slot: usize) -> ElementStream => noted;
    read get_slot_elements_by_inbound(slot: usize, inbound_ref: &ElementReference)
        -> ElementStream => noted;
    read get_slot_elements_by_outbound(slot: usize, outbound_ref: &ElementReference)
        -> ElementStream => noted;
    change clear() -> ();
    // A setting of the index, and no part of a session.
    read set_joins(joins: &[IndexJoin]) -> ();
}

calls_of! { ElementArchiveIndex, archive:
    read get_element_as_at(element_ref: &ElementReference, time: ElementTimestamp)
        -> Option<Arc<Element>>;
    read get_element_versions(
        element_ref: &ElementReference,
        range: TimestampRange<ElementTimestamp>
    ) -> ElementStream => noted;
    change clear() -> ();
}

calls_of! { AccumulatorIndex, results:
    change clear() -> ();
    read get(key: &ResultKey, owner: &ResultOwner) -> Option<ValueAccumulator>;
    change set(key: ResultKey, owner: ResultOwner, value: Option<ValueAccumulator>) -> ();
}

calls_of! { LazySortedSetStore, results:
    read get_next(set_id: u64, value: Option<OrderedFloat<f64>>)
        -> Option<(OrderedFloat<f64>, isize)>;
    read get_value_count(set_id: u64, value: OrderedFloat<f64>) -> isize;
    change increment_value_count(set_id: u64, value: OrderedFloat<f64>, delta: isize) -> ();
}

calls_of! { ResultSequenceCounter, results:
    change apply_sequence(sequence: u64, source_change_id: &str) -> ();
    read sequence() -> ResultSequence;
}

impl ResultIndex for OfAnObject {}

calls_of! { FutureQueue, delayed:
    change push(
        push_type: PushType,
        position_in_query: usize,
        group_signature: u64,
        element_ref: &ElementReference,
        original_time: ElementTimestamp,
        due_time: ElementTimestamp
    ) -> bool;
    change remove(position_in_query: usize, group_signature: u64) -> ();
    change pop() -> Option<FutureElementRef>;
    read peek_due_time() -> Option<ElementTimestamp>;
    change clear() -> ();
}

#[async_trait]
impl SessionControl for Indexes {
    async fn begin(&self) -> Result<(), IndexError> {
        *self.calls.failed.lock_recover() = None;
        let call = self.calls.read();
        let begun = match self.set().await.and_then(Set::session) {
            Ok(session) => session.begin().await,
            Err(error) => Err(error),
        };
        call.ends(begun)
    }

    async fn commit(&self) -> Result<(), IndexError> {
        self.set().await?.session()?.commit().await
    }

    fn rollback(&self) -> Result<(), IndexError> {
        match self.set.get() {
            Some(set) => set.session()?.rollback(),
            None => Ok(()),
        }
    }
}
