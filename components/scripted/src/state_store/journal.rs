// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What was done to the log of one graph, so that a crash can take the last writes
//! away: the store in memory cannot go back, so the writes that are kept are done
//! again on an empty one.

use std::{collections::HashMap, sync::Arc};

use drasi_core::{
    evaluation::functions::aggregation::ValueAccumulator,
    in_memory_index::in_memory_graph_log::InMemoryGraphLogStore,
    interface::{
        AccumulatorIndex, ElementArchiveIndex, ElementIndex, FutureElementRef, FutureQueue,
        GraphLog, GraphLogError, GraphLogStore, GraphWrite, IndexError, IndexJoin, IndexSet,
        PushType, ResultKey, ResultOwner, SessionGuard,
    },
    models::{Element, ElementReference},
    ComponentId,
};
use ordered_float::OrderedFloat;

/// One change of an index that succeeded.
#[derive(Clone)]
pub(super) enum IndexChange {
    SetElement(Element, Vec<usize>),
    DeleteElement(ElementReference),
    ClearElements,
    SetJoins(Vec<IndexJoin>),
    ClearArchive,
    SetAccumulator(ResultKey, ResultOwner, Option<ValueAccumulator>),
    ClearAccumulators,
    IncrementCount(u64, OrderedFloat<f64>, isize),
    ApplySequence(u64, String),
    Push(PushType, usize, FutureElementRef),
    Remove(usize, u64),
    /// The entry that came out.
    Pop(FutureElementRef),
    ClearQueue,
}

#[derive(Clone)]
enum Entry {
    /// A write, with what its session changed.
    Write(GraphWrite, Vec<IndexChange>),
    /// The joins of a component, which need no session.
    Joins(ComponentId, IndexChange),
}

/// The log of one graph.
pub(super) struct Graph {
    store: Arc<InMemoryGraphLogStore>,
    entries: Vec<Entry>,
    /// The number of the last write in `entries`.
    last: u64,
    /// The last write that a crash leaves.
    kept: u64,
}

impl Default for Graph {
    fn default() -> Self {
        Self {
            store: empty_store(),
            entries: Vec::new(),
            last: 0,
            kept: 0,
        }
    }
}

fn empty_store() -> Arc<InMemoryGraphLogStore> {
    Arc::new(InMemoryGraphLogStore::new(true))
}

impl Graph {
    pub fn add_write(&mut self, write: GraphWrite, changes: Vec<IndexChange>) {
        self.last = write.number;
        self.entries.push(Entry::Write(write, changes));
    }

    pub fn add_joins(&mut self, component: ComponentId, joins: IndexChange) {
        self.entries.push(Entry::Joins(component, joins));
    }

    /// The store has every write through this one.
    pub fn keep(&mut self, number: u64) {
        self.kept = self.kept.max(number);
    }

    /// The process ends: every write after the kept ones is lost.
    pub fn lose_the_rest(&mut self) {
        if self.last > self.kept {
            let kept = self.kept;
            let is_kept =
                |entry: &Entry| matches!(entry, Entry::Write(write, _) if write.number <= kept);
            let end = self.entries.iter().rposition(is_kept);
            self.entries.truncate(end.map_or(0, |last| last + 1));
            self.last = kept;
        }
    }

    /// What opens the log. The entries come as they are now.
    pub fn opening(&self) -> Opening {
        Opening {
            store: self.store.clone(),
            entries: self.entries.clone(),
            last: self.last,
        }
    }

    /// The log is open in this store. An opening says that the store has all of it.
    pub fn opened_in(&mut self, store: Arc<InMemoryGraphLogStore>) {
        self.store = store;
        self.kept = self.last;
    }
}

pub(super) struct Opening {
    store: Arc<InMemoryGraphLogStore>,
    entries: Vec<Entry>,
    last: u64,
}

impl Opening {
    /// Opens the log with the writes that are in the journal, and no other.
    pub async fn open(
        self,
        graph_id: &str,
    ) -> Result<(Arc<InMemoryGraphLogStore>, Arc<dyn GraphLog>), GraphLogError> {
        let log = self.store.open_log(graph_id).await?;
        if log.stored_through() == self.last {
            return Ok((self.store, log));
        }
        let store = empty_store();
        let log = store.open_log(graph_id).await?;
        let mut positions = Positions::new();
        for entry in self.entries {
            match entry {
                Entry::Joins(component, joins) => {
                    let indexes = log.indexes(&component).await?;
                    do_again(&component, &indexes, joins, &mut positions).await?;
                }
                Entry::Write(write, changes) => {
                    let Some(component) = write.session.clone() else {
                        log.write(write).await?;
                        continue;
                    };
                    let indexes = log.indexes(&component).await?;
                    let _session = SessionGuard::begin(indexes.session_control.clone()).await?;
                    for change in changes {
                        do_again(&component, &indexes, change, &mut positions).await?;
                    }
                    log.write(write).await?;
                }
            }
        }
        Ok((store, log))
    }
}

/// The position in the query of each entry that was pushed. The queue does not tell it.
type Positions = HashMap<(ComponentId, FutureElementRef), usize>;

async fn do_again(
    component: &ComponentId,
    indexes: &IndexSet,
    change: IndexChange,
    positions: &mut Positions,
) -> Result<(), IndexError> {
    let IndexSet {
        element_index: elements,
        archive_index: archive,
        result_index: results,
        future_queue: queue,
        ..
    } = indexes;
    match change {
        IndexChange::SetElement(element, slots) => elements.set_element(&element, &slots).await,
        IndexChange::DeleteElement(element) => elements.delete_element(&element).await,
        IndexChange::ClearElements => ElementIndex::clear(&**elements).await,
        IndexChange::SetJoins(joins) => elements.set_joins(&joins).await,
        IndexChange::ClearArchive => ElementArchiveIndex::clear(&**archive).await,
        IndexChange::SetAccumulator(key, owner, value) => results.set(key, owner, value).await,
        IndexChange::ClearAccumulators => AccumulatorIndex::clear(&**results).await,
        IndexChange::IncrementCount(set, value, delta) => {
            results.increment_value_count(set, value, delta).await
        }
        IndexChange::ApplySequence(sequence, change) => {
            results.apply_sequence(sequence, &change).await
        }
        IndexChange::Push(push_type, position, entry) => {
            push(&**queue, push_type, position, &entry).await?;
            positions.insert((component.clone(), entry), position);
            Ok(())
        }
        IndexChange::Remove(position, signature) => queue.remove(position, signature).await,
        IndexChange::Pop(popped) => {
            // Entries that are due at one moment come out in no fixed order.
            let mut others = Vec::new();
            while let Some(entry) = queue.pop().await? {
                if entry == popped {
                    break;
                }
                others.push(entry);
            }
            for entry in others {
                let key = (component.clone(), entry);
                let position = positions.get(&key).copied().unwrap_or_default();
                push(&**queue, PushType::Always, position, &key.1).await?;
            }
            Ok(())
        }
        IndexChange::ClearQueue => FutureQueue::clear(&**queue).await,
    }
}

async fn push(
    queue: &dyn FutureQueue,
    push_type: PushType,
    position: usize,
    entry: &FutureElementRef,
) -> Result<bool, IndexError> {
    let FutureElementRef {
        element_ref,
        original_time,
        due_time,
        group_signature,
    } = entry;
    let signature = *group_signature;
    let (from, due) = (*original_time, *due_time);
    queue
        .push(push_type, position, signature, element_ref, from, due)
        .await
}
