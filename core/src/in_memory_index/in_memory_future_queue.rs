// Copyright 2024 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use priority_queue::PriorityQueue;
use tokio::sync::RwLock;

use super::in_memory_session::UndoNotes;
use crate::{
    interface::{FutureElementRef, FutureQueue, IndexError, PushType},
    models::{ElementReference, ElementTimestamp},
};

#[derive(Default)]
pub(super) struct FutureQueueState {
    // [(position_in_query, fut_element_ref)] -> due_time
    queue: PriorityQueue<(usize, FutureElementRef), i64>,

    // (position_in_query, group_signature) -> every queued entry of the group
    map: HashMap<(usize, u64), HashSet<FutureElementRef>>,
}

impl FutureQueueState {
    /// Removes every queued entry of the function and group.
    fn remove_group(
        &mut self,
        position_in_query: usize,
        group_signature: u64,
        undo_notes: &UndoNotes<FutureNote>,
    ) {
        if let Some(group) = self.map.remove(&(position_in_query, group_signature)) {
            for fut_element_ref in group {
                let removed = self.queue.remove(&(position_in_query, fut_element_ref));
                if let Some(((position_in_query, fut_element_ref), _)) = removed {
                    undo_notes.record(|| FutureNote::Removed(position_in_query, fut_element_ref));
                }
            }
        }
    }

    /// Adds an entry; returns `false` when the same entry is queued already.
    fn insert(&mut self, position_in_query: usize, fut_element_ref: FutureElementRef) -> bool {
        let priority = -(fut_element_ref.due_time as i64);
        let is_new = self
            .map
            .entry((position_in_query, fut_element_ref.group_signature))
            .or_default()
            .insert(fut_element_ref.clone());
        self.queue
            .push((position_in_query, fut_element_ref), priority);
        is_new
    }

    /// Removes an entry from its group, and the group with its last entry.
    fn remove_from_group(&mut self, position_in_query: usize, fut_element_ref: &FutureElementRef) {
        let map_key = (position_in_query, fut_element_ref.group_signature);
        if let Some(group) = self.map.get_mut(&map_key) {
            group.remove(fut_element_ref);
            if group.is_empty() {
                self.map.remove(&map_key);
            }
        }
    }

    fn undo(&mut self, note: FutureNote) {
        match note {
            FutureNote::Added(position_in_query, fut_element_ref) => {
                self.remove_from_group(position_in_query, &fut_element_ref);
                self.queue.remove(&(position_in_query, fut_element_ref));
            }
            FutureNote::Removed(position_in_query, fut_element_ref) => {
                self.insert(position_in_query, fut_element_ref);
            }
            FutureNote::Cleared(state) => *self = *state,
        }
    }
}

/// What a write to the future queue changed.
pub(super) enum FutureNote {
    Added(usize, FutureElementRef),
    Removed(usize, FutureElementRef),
    Cleared(Box<FutureQueueState>),
}

pub struct InMemoryFutureQueue {
    data: RwLock<FutureQueueState>,
    undo_notes: UndoNotes<FutureNote>,
}

impl Default for InMemoryFutureQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryFutureQueue {
    pub fn new() -> Self {
        InMemoryFutureQueue {
            data: RwLock::new(FutureQueueState::default()),
            undo_notes: UndoNotes::new(),
        }
    }

    pub(super) fn undo_notes(&self) -> &UndoNotes<FutureNote> {
        &self.undo_notes
    }

    /// Both maps, in a form that two moments can be compared by.
    #[cfg(test)]
    pub(super) async fn dump(&self) -> String {
        use super::in_memory_session::tests::sorted;
        let data = self.data.read().await;
        let groups = data.map.iter().map(|(key, group)| (key, sorted(group)));
        format!(
            "queue {:#?}\ngroups {:#?}",
            sorted(data.queue.iter()),
            sorted(groups)
        )
    }

    /// Holds the lock of the queue as a reader of another task would.
    #[cfg(test)]
    pub(super) async fn hold(&self) -> impl Sized + '_ {
        self.data.read().await
    }

    /// Undoes the writes of the open session, now or before the next call.
    ///
    /// The order of entries with the same due time is not kept: it is not
    /// defined.
    pub(super) fn undo_session(&self) {
        self.undo_notes.request_undo();
        if let Ok(mut data) = self.data.try_write() {
            self.apply_undo(&mut data);
        }
    }

    /// Completes an undo that had to wait for a reader.
    pub(super) async fn finish_undo(&self) {
        if self.undo_notes.undo_is_pending() {
            self.apply_undo(&mut *self.data.write().await);
        }
    }

    fn apply_undo(&self, data: &mut FutureQueueState) {
        for note in self.undo_notes.take_pending() {
            data.undo(note);
        }
    }
}

#[async_trait]
impl FutureQueue for InMemoryFutureQueue {
    async fn push(
        &self,
        push_type: PushType,
        position_in_query: usize,
        group_signature: u64,
        element_ref: &ElementReference,
        original_time: ElementTimestamp,
        due_time: ElementTimestamp,
    ) -> Result<bool, IndexError> {
        self.finish_undo().await;
        self.undo_notes.may_write()?;
        let mut data = self.data.write().await;

        let should_push = match push_type {
            PushType::Always => true,
            PushType::IfNotExists => {
                match data.map.get_mut(&(position_in_query, group_signature)) {
                    Some(map) => map.is_empty(),
                    None => true,
                }
            }
            PushType::Overwrite => {
                data.remove_group(position_in_query, group_signature, &self.undo_notes);
                true
            }
        };

        if should_push {
            let fut_element_ref = FutureElementRef {
                element_ref: element_ref.clone(),
                original_time,
                due_time,
                group_signature,
            };
            if self.undo_notes.is_open() {
                if data.insert(position_in_query, fut_element_ref.clone()) {
                    self.undo_notes
                        .record(|| FutureNote::Added(position_in_query, fut_element_ref));
                }
            } else {
                data.insert(position_in_query, fut_element_ref);
            }
        }

        Ok(should_push)
    }

    async fn remove(
        &self,
        position_in_query: usize,
        group_signature: u64,
    ) -> Result<(), IndexError> {
        self.finish_undo().await;
        self.undo_notes.may_write()?;
        let mut data = self.data.write().await;
        data.remove_group(position_in_query, group_signature, &self.undo_notes);
        Ok(())
    }

    async fn pop(&self) -> Result<Option<FutureElementRef>, IndexError> {
        self.finish_undo().await;
        self.undo_notes.may_write()?;
        let mut data = self.data.write().await;
        match data.queue.pop() {
            Some(((position_in_query, fut_element_ref), _)) => {
                data.remove_from_group(position_in_query, &fut_element_ref);
                self.undo_notes
                    .record(|| FutureNote::Removed(position_in_query, fut_element_ref.clone()));
                Ok(Some(fut_element_ref))
            }
            None => Ok(None),
        }
    }

    async fn peek_due_time(&self) -> Result<Option<ElementTimestamp>, IndexError> {
        self.finish_undo().await;
        let data = self.data.read().await;
        match data.queue.peek() {
            Some((_, due_time)) => Ok(Some((due_time * -1) as u64)),
            None => Ok(None),
        }
    }

    async fn clear(&self) -> Result<(), IndexError> {
        self.finish_undo().await;
        self.undo_notes.may_write()?;
        let mut data = self.data.write().await;
        self.undo_notes
            .record(|| FutureNote::Cleared(Box::new(std::mem::take(&mut *data))));
        data.queue.clear();
        data.map.clear();
        Ok(())
    }
}
