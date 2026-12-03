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

//! Query APIs.
//!
//! Use [`crate::Query`] to configure a query and [`crate::DrasiLib`] to operate it.
//! The manager delegates to the instance graph's query component. The
//! result-reading types ([`crate::query_results::SnapshotResponse`],
//! [`crate::query_results::OutboxResponse`], [`crate::query_results::FetchError`])
//! are in [`crate::query_results`]. Query execution and recovery state belong
//! to the instance graph, not separate query base/state/dedup utilities.

mod label_extractor;
mod manager;
mod traits;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod joins_test;

pub use label_extractor::{LabelExtractor, QueryLabels};
pub use manager::QueryManager;
pub use traits::Query;
