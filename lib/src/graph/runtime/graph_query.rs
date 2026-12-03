// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    collections::{BTreeMap, BTreeSet},
    result::Result,
    sync::Arc,
    time::Duration,
};

use super::Runtime;
use crate::{
    config::AssignedQueryConfig as QueryConfig,
    graph::*,
    metrics::QueryOutputMetrics,
    queries::Query,
    query_results::{ChangeReceiver, QueryResult, QuerySubscriptionResponse},
    query_results::{FetchError, OutboxResponse, SnapshotResponse},
    ComponentStatus,
};
use async_trait::async_trait;

mod lifecycle;
mod readers;
mod update;

pub(crate) use lifecycle::query_members;
use lifecycle::*;
pub(super) use lifecycle::{
    query_needs_stop, query_resource_changes, remove_unused_resources, start_query, stop_query,
};
use readers::*;
pub(crate) use update::GraphQueryUpdate;
pub(crate) struct GraphQuery {
    pub(super) config: QueryConfig,
    pub(super) handle: ComponentHandle,
    pub(super) control: GraphControl,
    pub(super) owner: std::sync::Weak<Runtime>,
}

impl GraphQuery {
    #[cfg(test)]
    pub(crate) fn inspector(&self) -> GraphInspector {
        self.control.inspector()
    }

    fn status_now(&self) -> ComponentStatus {
        if matches!(
            self.control.state(),
            GraphState::Cancelled
                | GraphState::Completed
                | GraphState::CleanupRequired
                | GraphState::Failed
        ) {
            return ComponentStatus::Stopped;
        }
        self.handle
            .observed()
            .map(|state| super::events::observed_status(&state, ComponentStatus::Added))
            .unwrap_or(ComponentStatus::Stopped)
    }

    fn access(&self) -> anyhow::Result<Arc<QueryApi>> {
        let publication = self.control.registry_snapshot();
        anyhow::ensure!(
            publication
                .observed
                .components
                .get(self.handle.id())
                .is_some_and(|node| node.generation == self.handle.generation()),
            GraphError::StaleGeneration
        );
        let api = publication.query_api(self.handle.id()).ok_or_else(|| {
            anyhow::anyhow!(
                "Query '{}' does not expose result access in its current construction state",
                self.config.id
            )
        })?;
        anyhow::ensure!(
            api.config.id == self.config.id,
            "query read capability belongs to another component"
        );
        Ok(api)
    }

    async fn subscribe_graph(&self) -> anyhow::Result<GraphQueryReceiver> {
        self.fetch_snapshot().await?;
        let api = self.access()?;
        let catalog = Runtime::graph_result_catalog(
            &self.control.registry_snapshot(),
            &self.config.id,
            &api,
        )?;
        let (receiver, _) = catalog.subscribe_query_at_head(&self.config.id).await?;
        self.handle.observed()?;
        Ok(GraphQueryReceiver {
            receiver,
            handle: self.handle.clone(),
            control: self.control.clone(),
        })
    }

    pub(crate) async fn subscribe_results(
        self: &Arc<Self>,
    ) -> anyhow::Result<(
        SnapshotResponse,
        impl futures::Stream<Item = anyhow::Result<Arc<QueryResult>>> + Send + 'static,
    )> {
        let receiver = self.subscribe_graph().await?;
        let head = receiver.receiver.head()?;
        let snapshot = self.fetch_snapshot().await?;
        anyhow::ensure!(
            snapshot.output_generation == head.generation
                && snapshot.as_of_sequence >= head.sequence,
            "query output changed while establishing the snapshot subscription"
        );
        let reader = QueryResultReader {
            query: self.clone(),
            receiver,
            generation: head.generation,
            head,
            sequence: snapshot.as_of_sequence,
            replay: Vec::new().into_iter(),
        };
        Ok((
            snapshot,
            futures::stream::try_unfold(reader, |mut reader| async move {
                let result = reader.recv().await?;
                Ok(Some((result, reader)))
            }),
        ))
    }

    async fn guard<T>(
        &self,
        operation: impl std::future::Future<Output = Result<T, FetchError>>,
    ) -> Result<T, FetchError> {
        tokio::time::timeout(
            Duration::from_secs(self.config.bootstrap_timeout_secs),
            self.guard_read(operation),
        )
        .await
        .map_err(|_| FetchError::TimedOut)?
    }

    async fn guard_read<T>(
        &self,
        operation: impl std::future::Future<Output = Result<T, FetchError>>,
    ) -> Result<T, FetchError> {
        let mut observed = self.control.subscribe_observed();
        tokio::pin!(operation);
        loop {
            let status = self.status_now();
            if !matches!(
                status,
                ComponentStatus::Starting
                    | ComponentStatus::Running
                    | ComponentStatus::Reconfiguring
            ) {
                return Err(FetchError::NotRunning { status });
            }
            if status == ComponentStatus::Starting {
                let api = self.access().map_err(|error| {
                    log::warn!("Query result access failed during activation: {error:#}");
                    FetchError::NotRunning { status }
                })?;
                if api.reads_require_activation() {
                    observed
                        .changed()
                        .await
                        .map_err(|_| FetchError::NotRunning {
                            status: ComponentStatus::Stopped,
                        })?;
                    continue;
                }
            }
            tokio::select! {
                result = &mut operation => {
                    self.handle.observed().map_err(|_| FetchError::NotRunning { status: ComponentStatus::Stopped })?;
                    let status = self.status_now();
                    if !matches!(status, ComponentStatus::Starting | ComponentStatus::Running | ComponentStatus::Reconfiguring) {
                        return Err(FetchError::NotRunning { status });
                    }
                    return result;
                }
                result = observed.changed() => {
                    result.map_err(|_| FetchError::NotRunning { status: ComponentStatus::Stopped })?;
                }
            }
        }
    }
}

#[async_trait]
impl Query for GraphQuery {
    async fn start(&self) -> anyhow::Result<()> {
        self.owner
            .upgrade()
            .ok_or_else(|| anyhow::anyhow!("instance runtime was dropped"))?
            .start_query_handle(&self.handle)
            .await
    }
    async fn stop(&self) -> anyhow::Result<()> {
        self.handle.observed()?;
        if self.status_now() == ComponentStatus::Stopped
            && !query_needs_stop(&self.control.registry_snapshot(), self.handle.id())
        {
            return Ok(());
        }
        stop_query(
            &self.control,
            self.handle.id(),
            Some(self.handle.generation()),
        )
        .await
    }
    async fn status(&self) -> ComponentStatus {
        self.status_now()
    }
    fn config(&self) -> &QueryConfig {
        &self.config
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    async fn subscribe(&self, _: ComponentId) -> anyhow::Result<QuerySubscriptionResponse> {
        let receiver = self.subscribe_graph().await?;
        let as_of_sequence = receiver.receiver.head()?.sequence;
        Ok(QuerySubscriptionResponse {
            query_id: self.config.id.clone(),
            receiver: Box::new(receiver),
            as_of_sequence,
        })
    }

    async fn fetch_snapshot(&self) -> Result<SnapshotResponse, FetchError> {
        self.guard(async {
            let api = self.access().map_err(|error| {
                log::warn!("Query result access failed: {error:#}");
                FetchError::NotRunning {
                    status: self.status_now(),
                }
            })?;
            api.snapshot(Duration::from_secs(self.config.bootstrap_timeout_secs))
                .await
                .map_err(|error| {
                    log::warn!("Query snapshot failed: {error:#}");
                    if error
                        .downcast_ref::<tokio::time::error::Elapsed>()
                        .is_some()
                    {
                        FetchError::TimedOut
                    } else {
                        FetchError::NotRunning {
                            status: self.status_now(),
                        }
                    }
                })
        })
        .await
    }
    async fn fetch_outbox(&self, after: u64) -> Result<OutboxResponse, FetchError> {
        self.guard(async {
            let api = self.access().map_err(|error| {
                log::warn!("Query result access failed: {error:#}");
                FetchError::NotRunning {
                    status: self.status_now(),
                }
            })?;
            api.outbox(
                after,
                Duration::from_secs(self.config.bootstrap_timeout_secs),
            )
            .await
        })
        .await
    }
    async fn output_generation(&self) -> u64 {
        let generation = match self.access() {
            Ok(api) => api.generation().await,
            Err(error) => Err(error),
        };
        match generation {
            Ok(generation) => generation,
            Err(error) => {
                log::warn!("Query generation is unavailable: {error:#}");
                0
            }
        }
    }
    fn output_metrics(&self) -> Option<Arc<QueryOutputMetrics>> {
        match self.access() {
            Ok(api) => api.output_metrics(),
            Err(error) => {
                log::warn!("Query metrics are unavailable: {error:#}");
                None
            }
        }
    }
    fn is_volatile(&self) -> bool {
        match self.access().and_then(|api| api.is_persistent()) {
            Ok(persistent) => !persistent,
            Err(error) => {
                log::warn!("Cannot establish persistent query output: {error:#}");
                true
            }
        }
    }
}
