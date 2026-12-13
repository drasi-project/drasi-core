// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use super::Runtime;
use crate::{
    config::AssignedQueryConfig as QueryConfig, graph::*, metrics::QueryOutputMetrics,
    queries::Query, ComponentStatus,
};
use async_trait::async_trait;

mod lifecycle;
mod update;

pub(crate) use lifecycle::query_members;
use lifecycle::*;
pub(super) use lifecycle::{
    query_needs_stop, query_resource_changes, remove_unused_resources, start_query, stop_query,
};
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
