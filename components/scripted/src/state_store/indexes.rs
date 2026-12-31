// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The indexes of one component in a scripted store: the real ones in memory, which
//! nobody can reach any more when the process of their log has ended.

use std::sync::Arc;

use async_trait::async_trait;
use drasi_core::{
    evaluation::functions::aggregation::ValueAccumulator,
    interface::{
        AccumulatorIndex, ElementArchiveIndex, ElementIndex, ElementStream, FutureElementRef,
        FutureQueue, IndexError, IndexJoin, IndexSet, LazySortedSetStore, PushType, ResultIndex,
        ResultKey, ResultOwner, ResultSequence, ResultSequenceCounter, SessionControl,
    },
    models::{Element, ElementReference, ElementTimestamp, TimestampRange},
    ComponentId,
};
use ordered_float::OrderedFloat;

use super::{journal::IndexChange, OpenLog};

pub(super) struct ScriptedIndexes {
    log: Arc<OpenLog>,
    component: ComponentId,
    elements: Arc<dyn ElementIndex>,
    archive: Arc<dyn ElementArchiveIndex>,
    results: Arc<dyn ResultIndex>,
    futures: Arc<dyn FutureQueue>,
}

impl ScriptedIndexes {
    /// The session is not kept here: it holds the real log.
    pub fn over(real: IndexSet, log: &Arc<OpenLog>, component: &ComponentId) -> IndexSet {
        let indexes = Arc::new(Self {
            log: log.clone(),
            component: component.clone(),
            elements: real.element_index,
            archive: real.archive_index,
            results: real.result_index,
            futures: real.future_queue,
        });
        IndexSet {
            element_index: indexes.clone(),
            archive_index: indexes.clone(),
            result_index: indexes.clone(),
            future_queue: indexes.clone(),
            session_control: indexes,
        }
    }

    fn note(&self, mut changes: impl Iterator<Item = IndexChange>) -> Result<(), IndexError> {
        let noted = changes.try_for_each(|change| self.log.note(&self.component, change));
        noted.map_err(IndexError::other)
    }

    fn session(&self) -> Option<Arc<dyn SessionControl>> {
        let session = |real: &mut super::Real| {
            let session = real.sessions.get(&self.component);
            session.map(|session| session.control.clone())
        };
        self.log.real(session).ok().flatten()
    }
}

#[async_trait]
impl SessionControl for ScriptedIndexes {
    async fn begin(&self) -> Result<(), IndexError> {
        self.log.takes_writes().map_err(IndexError::other)?;
        let call = self.log.call().await.map_err(IndexError::other)?;
        let Some(session) = self.session() else {
            return Err(IndexError::Other(super::ENDED.into()));
        };
        let begun = call.run(session.begin()).await;
        begun.map_err(IndexError::other)??;
        let noted = self.log.real(|real| {
            let session = real.sessions.get_mut(&self.component);
            session.map(|session| session.changes.get_or_insert_default().len())
        });
        noted.map(drop).map_err(IndexError::other)
    }

    async fn commit(&self) -> Result<(), IndexError> {
        let call = self.log.call().await.map_err(IndexError::other)?;
        let Some(session) = self.session() else {
            return Err(IndexError::Other(super::ENDED.into()));
        };
        let committed = call.run(session.commit()).await;
        committed.map_err(IndexError::other)?
    }

    /// The end of the process has rolled the session back already.
    fn rollback(&self) -> Result<(), IndexError> {
        let rolled_back = self.log.real(|real| {
            let session = real.sessions.get_mut(&self.component);
            session.map_or(Ok(()), |session| {
                session.changes = None;
                session.control.rollback()
            })
        });
        rolled_back.unwrap_or(Ok(()))
    }
}

impl ResultIndex for ScriptedIndexes {}

fn popped(entry: &Option<FutureElementRef>) -> Option<IndexChange> {
    entry.clone().map(IndexChange::Pop)
}

/// Gives each call to the real index, in a call of the log, and notes the change that
/// it made. The change of `= …` comes from the answer.
///
/// `set_joins` is a setting of the index and no change of its data, so the script does not
/// count it ([`Script::fail_index_change`](crate::Script::fail_index_change)).
macro_rules! calls_of {
    ($trait:ident, $index:ident: $(
        $name:ident($($given:ident: $type:ty),*) -> $result:ty
            $(= $answer:ident)? $(=> $change:expr)?;
    )*) => {
        #[async_trait]
        impl $trait for ScriptedIndexes {
            $(async fn $name(&self, $($given: $type),*) -> Result<$result, IndexError> {
                let call = self.log.call().await.map_err(IndexError::other)?;
                let changes: Vec<IndexChange> = vec![$($change)?];
                let pops: &[&str] = &[$(stringify!($answer))?];
                let is_data = |change| !matches!(change, &IndexChange::SetJoins(_));
                if changes.iter().any(is_data) || !pops.is_empty() {
                    self.log.disk.changes_an_index()?;
                }
                let done = call.run(self.$index.$name($($given),*)).await;
                let done = done.map_err(IndexError::other)??;
                self.note(changes.into_iter()$(.chain($answer(&done)))?)?;
                Ok(done)
            })*
        }
    };
}

calls_of! { ElementIndex, elements:
    get_element(element_ref: &ElementReference) -> Option<Arc<Element>>;
    set_element(element: &Element, slot_affinity: &Vec<usize>) -> ()
        => IndexChange::SetElement(element.clone(), slot_affinity.clone());
    delete_element(element_ref: &ElementReference) -> ()
        => IndexChange::DeleteElement(element_ref.clone());
    get_slot_element_by_ref(slot: usize, element_ref: &ElementReference) -> Option<Arc<Element>>;
    get_slot_elements(slot: usize) -> ElementStream;
    get_slot_elements_by_inbound(slot: usize, inbound_ref: &ElementReference) -> ElementStream;
    get_slot_elements_by_outbound(slot: usize, outbound_ref: &ElementReference) -> ElementStream;
    clear() -> () => IndexChange::ClearElements;
    set_joins(joins: &[IndexJoin]) -> () => IndexChange::SetJoins(joins.to_vec());
}

calls_of! { ElementArchiveIndex, archive:
    get_element_as_at(element_ref: &ElementReference, time: ElementTimestamp)
        -> Option<Arc<Element>>;
    get_element_versions(element_ref: &ElementReference, range: TimestampRange<ElementTimestamp>)
        -> ElementStream;
    clear() -> () => IndexChange::ClearArchive;
}

calls_of! { AccumulatorIndex, results:
    clear() -> () => IndexChange::ClearAccumulators;
    get(key: &ResultKey, owner: &ResultOwner) -> Option<ValueAccumulator>;
    set(key: ResultKey, owner: ResultOwner, value: Option<ValueAccumulator>) -> ()
        => IndexChange::SetAccumulator(key.clone(), owner.clone(), value.clone());
}

calls_of! { LazySortedSetStore, results:
    get_next(set_id: u64, value: Option<OrderedFloat<f64>>)
        -> Option<(OrderedFloat<f64>, isize)>;
    get_value_count(set_id: u64, value: OrderedFloat<f64>) -> isize;
    increment_value_count(set_id: u64, value: OrderedFloat<f64>, delta: isize) -> ()
        => IndexChange::IncrementCount(set_id, value, delta);
}

calls_of! { ResultSequenceCounter, results:
    apply_sequence(sequence: u64, source_change_id: &str) -> ()
        => IndexChange::ApplySequence(sequence, source_change_id.to_owned());
    sequence() -> ResultSequence;
}

calls_of! { FutureQueue, futures:
    push(
        push_type: PushType,
        position_in_query: usize,
        group_signature: u64,
        element_ref: &ElementReference,
        original_time: ElementTimestamp,
        due_time: ElementTimestamp
    ) -> bool => IndexChange::Push(push_type, position_in_query, FutureElementRef {
        element_ref: element_ref.clone(),
        original_time,
        due_time,
        group_signature,
    });
    remove(position_in_query: usize, group_signature: u64) -> ()
        => IndexChange::Remove(position_in_query, group_signature);
    pop() -> Option<FutureElementRef> = popped;
    peek_due_time() -> Option<ElementTimestamp>;
    clear() -> () => IndexChange::ClearQueue;
}
