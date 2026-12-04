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

#[cfg(any(test, feature = "test-support"))]
mod auto_future_queue_consumer;
mod continuous_query;
mod evaluator;
mod query_builder;
mod transaction_projection;

#[cfg(any(test, feature = "test-support"))]
pub use auto_future_queue_consumer::AutoFutureQueueConsumer;
pub use continuous_query::{ContinuousQuery, DueFutureResult};
pub use evaluator::QueryEvaluator;
pub use query_builder::QueryBuilder;
pub use transaction_projection::{transaction_results, TransactionResultError};

/// Persisted query identities must change when source mutation semantics change.
pub const SOURCE_CHANGE_SEMANTICS_VERSION: u32 = 1;

#[cfg(test)]
mod tests;
