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

use crate::{
    interface::{FutureElementRef, FutureQueue, IndexError, PushType},
    models::{ElementReference, ElementTimestamp},
};

struct FutureQueueState {
    // [(position_in_query, fut_element_ref)] -> due_time
    queue: PriorityQueue<(usize, FutureElementRef), i64>,

    // (position_in_query, group_signature) -> every queued entry of the group
    map: HashMap<(usize, u64), HashSet<FutureElementRef>>,
}

impl FutureQueueState {
    /// Removes every queued entry of the function and group.
    fn remove_group(&mut self, position_in_query: usize, group_signature: u64) {
        if let Some(group) = self.map.remove(&(position_in_query, group_signature)) {
            for fut_element_ref in group {
                self.queue.remove(&(position_in_query, fut_element_ref));
            }
        }
    }
}

pub struct InMemoryFutureQueue {
    data: RwLock<FutureQueueState>,
}

impl Default for InMemoryFutureQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryFutureQueue {
    pub fn new() -> Self {
        InMemoryFutureQueue {
            data: RwLock::new(FutureQueueState {
                queue: PriorityQueue::new(),
                map: HashMap::new(),
            }),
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
                data.remove_group(position_in_query, group_signature);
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
            data.map
                .entry((position_in_query, group_signature))
                .or_default()
                .insert(fut_element_ref.clone());
            data.queue
                .push((position_in_query, fut_element_ref), -(due_time as i64));
        }

        Ok(should_push)
    }

    async fn remove(
        &self,
        position_in_query: usize,
        group_signature: u64,
    ) -> Result<(), IndexError> {
        let mut data = self.data.write().await;
        data.remove_group(position_in_query, group_signature);
        Ok(())
    }

    async fn pop(&self) -> Result<Option<FutureElementRef>, IndexError> {
        let mut data = self.data.write().await;
        match data.queue.pop() {
            Some(((position_in_query, fut_element_ref), _)) => {
                let map_key = (position_in_query, fut_element_ref.group_signature);
                if let Some(group) = data.map.get_mut(&map_key) {
                    group.remove(&fut_element_ref);
                    if group.is_empty() {
                        data.map.remove(&map_key);
                    }
                }
                Ok(Some(fut_element_ref))
            }
            None => Ok(None),
        }
    }

    async fn peek_due_time(&self) -> Result<Option<ElementTimestamp>, IndexError> {
        let data = self.data.read().await;
        match data.queue.peek() {
            Some((_, due_time)) => Ok(Some((due_time * -1) as u64)),
            None => Ok(None),
        }
    }

    async fn clear(&self) -> Result<(), IndexError> {
        let mut data = self.data.write().await;
        data.queue.clear();
        data.map.clear();
        Ok(())
    }
}
