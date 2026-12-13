// Copyright 2026 The Drasi Authors.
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

//! Optional resources and query execution for graph hosts such as DrasiLib.
//!
//! [`QueryExecution`] constructs its own evaluator from [`IndexBundle`].
//! Atomic output requires every writer to participate in the actual index session.
//! Interrupted evaluation is fenced rather than automatically retried; call
//! [`QueryExecution::shutdown`] after cancelling/awaiting the operation to join
//! registered provider work before recovering a replacement. Dropping an object
//! cannot substitute for its provider's asynchronous cleanup.
//! [`Transaction`] provides the same serialized transaction and
//! cancellation boundary for stateful components that do not run a query.

mod group_outbox;
mod indexes;
mod io_scope;
mod observation;
pub(crate) mod operation;
mod query_adapter;
mod scoped_index;
pub use io_scope::{BlockingFailures, BlockingScope};
pub use observation::{QueryObservation, QueryObserver, QueryOperation};
pub use operation::{Transaction, TransactionRetirement};
pub use scoped_index::ScopedIndex;
mod transaction;
mod transaction_group;

pub use crate::interface::{
    DurabilityRequirementError, FailureMode, FailureSurvival, StorageDurability,
};
pub use crate::query::TransactionResultError;
pub use indexes::{
    BundleCleanup, BundleResource, InMemoryIndexProvider, IndexBundle, IndexProvider, StorageOwner,
    StoreInventory,
};
pub use query_adapter::{QueryExecution, QueryInputBatch};
pub use transaction::{AtomicResultTransaction, TransactionDomain};
pub use transaction_group::{
    TransactionGroup, TransactionGroupContext, TransactionGroupError, TransactionGroupMutation,
    TransactionGroupRetirement,
};

use crate::{
    evaluation::EvaluationError,
    interface::{FutureElementRef, IndexError, QueryBuilderError},
};

pub struct FutureResult {
    pub results: Vec<crate::evaluation::context::QueryPartEvaluationContext>,
    pub future: FutureElementRef,
}

#[derive(Debug, thiserror::Error)]
pub enum QueryExecutionError {
    #[error(transparent)]
    Build(#[from] QueryBuilderError),
    #[error(transparent)]
    Evaluation(#[from] EvaluationError),
    #[error(transparent)]
    Index(#[from] IndexError),
    #[error("the index bundle does not support complete atomic output")]
    AtomicOutputUnsupported,
    #[error("the graph transaction belongs to a different session or resource bundle")]
    TransactionMismatch,
    /// Recovery, not reset: reconstruct the instance and recover its
    /// interrupted transaction from the last checkpoint (see "Recovery" in
    /// `docs/glossary.md`).
    #[error("an interrupted or failed graph operation requires reconstruction and recovery")]
    RecoveryRequired,
    #[error("cancel or await the active query operation before resource shutdown")]
    OperationInProgress,
    #[error("graph operation failed: {failure}; session rollback also failed: {rollback}")]
    Rollback {
        #[source]
        failure: Box<QueryExecutionError>,
        rollback: IndexError,
    },
}

pub type Result<T> = std::result::Result<T, QueryExecutionError>;

#[cfg(test)]
mod tests;
