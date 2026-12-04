// Copyright 2025 The Drasi Authors.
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

//! Source-event and query-result exchange types.
//!
//! These public types are distinct from graph envelopes and ports in
//! [`crate::graph`]; plugins use `drasi-contracts`. Component status and
//! lifecycle events are in [`crate::component_events`]; query result
//! subscriptions and `ChangeMessage` in [`crate::query_results`].

mod events;

#[cfg(test)]
mod events_test;

pub use events::{
    ControlOperation, QueryResult, ResultDiff, SourceControl, SourceEvent, SourceEventParts,
    SourceEventWrapper,
};
