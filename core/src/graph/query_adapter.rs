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

use std::{future::Future, sync::Arc};

use crate::{
    evaluation::context::QueryPartEvaluationContext,
    graph::{FutureResult, IndexBundle, QueryExecutionError, Result, Transaction},
    interface::IndexError,
    models::{ChangeOrdering, SourceChange},
    query::{QueryBuilder, QueryEvaluator},
};

/// Query-local execution for graph hosts, using the shared query evaluator.
///
/// Construction consumes a graph resource bundle and binds every evaluator index
/// through the query builder. An arbitrary prebuilt query cannot be paired with
/// unrelated indexes.
pub struct QueryExecution {
    observer: Option<Arc<dyn super::QueryObserver>>,
    inner: QueryEvaluator,
    transaction: Transaction,
}

/// One already-ordered input batch. `ProducerSequence` is appropriate only after
/// the owner has validated its producer identity, epoch and output position.
pub struct QueryInputBatch {
    changes: Vec<SourceChange>,
    ordering: ChangeOrdering,
    input_scope: Option<crate::ComponentId>,
}

impl QueryInputBatch {
    pub fn new(changes: Vec<SourceChange>, ordering: ChangeOrdering) -> Self {
        Self {
            changes,
            ordering,
            input_scope: None,
        }
    }

    /// Select the middleware pipeline for every change in this batch by the
    /// host-owned query input key instead of each element's namespace, which is
    /// producer-controlled and differs for derived query output. Only pipeline
    /// lookup changes: element references, data and timestamps are untouched.
    /// A scope with no registered pipeline runs no middleware. Without a scope
    /// the element namespace selects the pipeline, as before.
    pub fn with_input_scope(mut self, scope: crate::ComponentId) -> Self {
        self.input_scope = Some(scope);
        self
    }

    pub fn with_optional_input_scope(mut self, scope: Option<crate::ComponentId>) -> Self {
        self.input_scope = scope;
        self
    }

    pub fn input_scope(&self) -> Option<&crate::ComponentId> {
        self.input_scope.as_ref()
    }
}

impl From<Vec<SourceChange>> for QueryInputBatch {
    fn from(changes: Vec<SourceChange>) -> Self {
        Self::new(changes, ChangeOrdering::EventTime)
    }
}

impl QueryEvaluator {
    /// Evaluate within the caller's actual processing scope. This stages query
    /// index changes but neither opens nor commits a transaction.
    pub async fn evaluate_input_batch<const SOURCE_TRANSACTION: bool>(
        &self,
        input: QueryInputBatch,
    ) -> Result<Vec<QueryPartEvaluationContext>> {
        let results = self
            .evaluate_changes_with_input_scope(input.changes, input.ordering, input.input_scope)
            .await?;
        if SOURCE_TRANSACTION {
            Ok(crate::query::transaction_results(results).map_err(IndexError::other)?)
        } else {
            Ok(results)
        }
    }

    /// Observe only evaluator work within the caller's processing transaction,
    /// excluding result hooks and the host-owned commit.
    pub async fn evaluate_input_batch_observed<const SOURCE_TRANSACTION: bool>(
        &self,
        input: QueryInputBatch,
        observer: Option<&Arc<dyn super::QueryObserver>>,
    ) -> Result<Vec<QueryPartEvaluationContext>> {
        super::observation::observe(
            observer,
            super::QueryOperation::Evaluate,
            Some(input.changes.len()),
            self.evaluate_input_batch::<SOURCE_TRANSACTION>(input),
            |results| {
                Some(
                    results
                        .iter()
                        .filter(|result| !matches!(result, QueryPartEvaluationContext::Noop))
                        .count(),
                )
            },
        )
        .await
    }

    /// Observe evaluation only after a queued future was actually popped.
    pub async fn evaluate_next_future_observed(
        &self,
        observer: Option<&Arc<dyn super::QueryObserver>>,
    ) -> Result<Option<Arc<FutureResult>>> {
        let Some(future_ref) = self.future_queue().pop().await? else {
            return Ok(None);
        };
        Ok(Some(Arc::new(FutureResult {
            results: self
                .evaluate_input_batch_observed::<false>(
                    vec![SourceChange::Future {
                        future_ref: future_ref.clone(),
                    }]
                    .into(),
                    observer,
                )
                .await?,
            future: future_ref,
        })))
    }
}

impl QueryExecution {
    pub async fn try_build(builder: QueryBuilder, resources: IndexBundle) -> Result<Self> {
        Self::try_build_with_observer(builder, resources, None).await
    }

    pub async fn try_build_with_observer(
        builder: QueryBuilder,
        resources: IndexBundle,
        observer: Option<Arc<dyn super::QueryObserver>>,
    ) -> Result<Self> {
        let set = resources.indexes();
        let inner = builder
            .with_element_index(set.element_index.clone())
            .with_archive_index(set.archive_index.clone())
            .with_result_index(set.result_index.clone())
            .with_future_queue(set.future_queue.clone())
            .try_build_evaluator()
            .await?;
        if !Arc::ptr_eq(inner.element_index(), &set.element_index) {
            return Err(QueryExecutionError::TransactionMismatch);
        }
        Ok(Self {
            observer: observer.clone(),
            inner,
            transaction: Transaction::for_query_with_observer(resources, observer),
        })
    }

    pub fn resources(&self) -> &IndexBundle {
        self.transaction.resources()
    }

    /// Run graph-owned metadata/reset staging under the same serialized resource
    /// transaction and cancellation/recovery rules as evaluation.
    pub async fn resource_transaction<F, Fut>(&self, operation: F) -> Result<()>
    where
        F: FnOnce() -> Fut + Send,
        Fut: Future<Output = std::result::Result<(), IndexError>> + Send,
    {
        self.transaction
            .run(async {
                operation().await?;
                Ok(())
            })
            .await
    }

    /// Dropped evaluation, failed commit/rollback, or failed non-atomic processing
    /// can leave uncertain state. The owner must recover a replacement rather
    /// than reuse this constructed query.
    pub fn recovery_required(&self) -> bool {
        self.transaction.recovery_required()
    }

    /// Await provider-registered work before retiring this query's resources.
    /// This seals the constructed query; it is not a restart or a rollback claim.
    pub async fn shutdown(&self) -> Result<()> {
        self.transaction.shutdown().await
    }

    async fn evaluate_source_changes(
        &self,
        input: QueryInputBatch,
    ) -> Result<Vec<QueryPartEvaluationContext>> {
        self.inner
            .evaluate_input_batch_observed::<false>(input, self.observer.as_ref())
            .await
    }

    pub async fn process_source_change(
        &self,
        change: SourceChange,
    ) -> Result<Vec<QueryPartEvaluationContext>> {
        self.transaction
            .run(self.evaluate_source_changes(vec![change].into()))
            .await
    }

    /// Stages results while the query's session is still uncommitted. Rollback
    /// and cancellation safety are properties of the supplied resources
    /// ([`IndexBundle::is_atomic`]).
    pub async fn process_source_changes_with_result_hook<F, Fut>(
        &self,
        changes: impl Into<QueryInputBatch> + Send,
        pre_commit_hook: F,
    ) -> Result<Arc<[QueryPartEvaluationContext]>>
    where
        F: FnOnce(Arc<[QueryPartEvaluationContext]>) -> Fut + Send,
        Fut: Future<Output = std::result::Result<(), IndexError>> + Send,
    {
        let changes = changes.into();
        self.transaction
            .run(async {
                let results: Arc<[QueryPartEvaluationContext]> =
                    self.evaluate_source_changes(changes).await?.into();
                pre_commit_hook(results.clone()).await?;
                Ok(results)
            })
            .await
    }

    /// Process one due item using its original source provenance. An empty queue
    /// commits an empty session without invoking the hook.
    pub async fn process_due_futures_with_result_hook<F, Fut>(
        &self,
        pre_commit_hook: F,
    ) -> Result<Option<Arc<FutureResult>>>
    where
        F: FnOnce(Arc<FutureResult>) -> Fut + Send,
        Fut: Future<Output = std::result::Result<(), IndexError>> + Send,
    {
        self.transaction
            .run(async {
                let results = self
                    .inner
                    .evaluate_next_future_observed(self.observer.as_ref())
                    .await?;
                if let Some(results) = &results {
                    pre_commit_hook(results.clone()).await?;
                }
                Ok(results)
            })
            .await
    }
}
