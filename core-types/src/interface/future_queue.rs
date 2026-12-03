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

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::models::{ElementReference, ElementTimestamp};

use super::{FutureElementRef, IndexError};

/// How [`FutureQueue::push`] treats existing entries of the same function and
/// group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PushType {
    /// Adds the entry.
    Always,
    /// Adds the entry only when the function and group have none.
    IfNotExists,
    /// Replaces the function and group's entries with this one.
    Overwrite,
}

/// The queue of scheduled future re-evaluations of a query, ordered by due
/// time.
#[async_trait]
pub trait FutureQueue: Send + Sync {
    /// Schedules a re-evaluation of `element_ref` for the function at
    /// `position_in_query` and its group; returns whether it was added.
    async fn push(
        &self,
        push_type: PushType,
        position_in_query: usize,
        group_signature: u64,
        element_ref: &ElementReference,
        original_time: ElementTimestamp,
        due_time: ElementTimestamp,
    ) -> Result<bool, IndexError>;

    /// Removes the scheduled re-evaluations of a function and group.
    async fn remove(
        &self,
        position_in_query: usize,
        group_signature: u64,
    ) -> Result<(), IndexError>;

    /// Removes and returns the earliest due re-evaluation.
    async fn pop(&self) -> Result<Option<FutureElementRef>, IndexError>;

    /// Returns the due time of the earliest re-evaluation.
    async fn peek_due_time(&self) -> Result<Option<ElementTimestamp>, IndexError>;

    /// Removes every scheduled re-evaluation.
    async fn clear(&self) -> Result<(), IndexError>;
}

/// Receives notice that scheduled re-evaluations are due.
#[async_trait]
pub trait FutureQueueConsumer: Send + Sync {
    /// Called when the polling loop determines items are due.
    /// The consumer is responsible for calling `ContinuousQuery::process_due_futures()`
    /// internally, which atomically pops and processes within a session.
    async fn on_items_due(&self) -> Result<(), Box<dyn std::error::Error + Send + Sync>>;

    /// Called when `on_items_due` returns an error.
    async fn on_error(&self, error: Box<dyn std::error::Error + Send + Sync>);

    /// Returns the current time in milliseconds since epoch.
    /// Retained so tests can override the clock via `AutoFutureQueueConsumer::with_now_override()`.
    fn now(&self) -> u64;
}
