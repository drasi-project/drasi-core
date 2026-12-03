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

use std::sync::Arc;

use crate::{
    error::Result, lib_core::component_ops::map_component_error, ComponentId, ComponentName,
};

use crate::{
    component_events::{ComponentEvent, ComponentStatus},
    config::{QueryConfig, QueryRuntime},
    graph::runtime::Runtime,
    observability::LogMessage,
    ComponentSemanticKind,
};

// Keep the plugin-facing trait import path stable.
use crate::queries::traits::Query;

/// A facade over the instance's graph-owned queries.
///
/// Returned by [`crate::DrasiLib::query_manager`]. There is no separate query
/// execution engine or registry behind this handle. Methods do not check that
/// the instance is initialized; the instance's own query methods do.
#[derive(Clone)]
pub struct QueryManager {
    runtime: Arc<Runtime>,
}

impl QueryManager {
    pub(crate) fn new(runtime: Arc<Runtime>) -> Self {
        Self { runtime }
    }

    /// Declares a query and requests its start.
    pub async fn add_query(&self, config: QueryConfig) -> Result<()> {
        self.runtime.add_query(config, true).await?;
        Ok(())
    }

    /// Starts the stopped or failed query with this UUID.
    pub async fn start_query_by_id(&self, id: &ComponentId) -> Result<()> {
        map_component_error(
            self.runtime.start_component(id, "query").await,
            "query",
            id,
            "start",
        )
    }

    /// Stops the running, starting or failed query with this UUID.
    pub async fn stop_query_by_id(&self, id: &ComponentId) -> Result<()> {
        map_component_error(
            self.runtime.stop_component(id, "query").await,
            "query",
            id,
            "stop",
        )
    }

    /// Returns the current status of the query with this UUID.
    pub async fn get_query_status_by_id(&self, id: &ComponentId) -> Result<ComponentStatus> {
        Ok(self.runtime.component_status(id, "query").await?)
    }

    /// Returns the running query with this UUID, as its [`Query`] contract.
    pub async fn get_query_instance_by_id(&self, id: &ComponentId) -> Result<Arc<dyn Query>> {
        Ok(self.runtime.query_instance(id).await?)
    }

    /// Returns the runtime information of the query with this UUID.
    pub async fn get_query_by_id(&self, id: &ComponentId) -> Result<QueryRuntime> {
        Ok(self.runtime.query_info(id).await?)
    }

    /// Changes the configuration of the query with this UUID; see
    /// [`crate::DrasiLib::update_query_by_id`].
    pub async fn update_query_by_id(&self, id: &ComponentId, config: QueryConfig) -> Result<()> {
        let assigned = id.clone();
        if config
            .id
            .as_ref()
            .is_some_and(|supplied| supplied != &assigned)
        {
            return Err(crate::DrasiError::invalid_config(
                "an update cannot change the component UUID",
            ));
        }
        map_component_error(
            self.runtime
                .update_query(id, config.with_assigned_id(assigned))
                .await,
            "query",
            id,
            "update",
        )
    }

    /// Removes the query with this UUID and erases its stored state.
    pub async fn teardown_query_by_id(&self, id: &ComponentId) -> Result<()> {
        map_component_error(
            self.runtime.remove_component(id, "query", true).await,
            "query",
            id,
            "remove",
        )
    }

    /// Lists every query with its current status.
    pub async fn list_queries(&self) -> Result<Vec<crate::config::ComponentListEntry>> {
        Ok(self.runtime.list_components("query").await?)
    }

    /// Returns the accepted configuration of the query with this UUID.
    pub async fn get_query_config_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<crate::config::AssignedQueryConfig> {
        Ok(self.runtime.query_configuration(id).await?)
    }

    /// Returns the current result rows of the query with this UUID.
    pub async fn get_query_results_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<Vec<serde_json::Value>> {
        let query = self.runtime.query_instance(id).await?;
        map_component_error(
            Query::fetch_snapshot(query.as_ref())
                .await
                .map(|snapshot| snapshot.to_vec())
                .map_err(anyhow::Error::from),
            "query",
            id,
            "get_results",
        )
    }

    /// Stops every query, including failed ones, like an instance stop does.
    pub async fn stop_all(&self) -> Result<()> {
        Ok(self.runtime.stop_kind("query").await?)
    }

    /// Returns the retained lifecycle events of the query with this UUID.
    pub async fn get_query_events_by_id(&self, id: &ComponentId) -> Result<Vec<ComponentEvent>> {
        Ok(self.runtime.component_events(id).await)
    }

    /// Returns the retained lifecycle events of every query.
    pub async fn all_events(&self) -> Vec<ComponentEvent> {
        self.runtime
            .events(Some(ComponentSemanticKind::Query))
            .await
    }

    /// Subscribes to the captured logs of the query with this UUID: the retained
    /// history and a receiver for later messages.
    pub async fn subscribe_logs_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<(
        Vec<LogMessage>,
        tokio::sync::broadcast::Receiver<LogMessage>,
    )> {
        Ok(self.runtime.subscribe_logs(id, "query").await?)
    }

    /// Subscribes to the lifecycle events of the query with this UUID: the retained
    /// history and a receiver for later events.
    pub async fn subscribe_events_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<(
        Vec<ComponentEvent>,
        tokio::sync::broadcast::Receiver<ComponentEvent>,
    )> {
        Ok(self.runtime.subscribe_events(id, "query").await?)
    }

    /// Starts the stopped or failed query with this name.
    pub async fn start_query_by_name(&self, name: &ComponentName) -> Result<()> {
        let id = self.runtime.component_id_by_name(name, Some("query"))?;
        self.start_query_by_id(&id).await
    }

    /// Stops the running, starting or failed query with this name.
    pub async fn stop_query_by_name(&self, name: &ComponentName) -> Result<()> {
        let id = self.runtime.component_id_by_name(name, Some("query"))?;
        self.stop_query_by_id(&id).await
    }

    /// Returns the current status of the query with this name.
    pub async fn get_query_status_by_name(&self, name: &ComponentName) -> Result<ComponentStatus> {
        let id = self.runtime.component_id_by_name(name, Some("query"))?;
        self.get_query_status_by_id(&id).await
    }

    /// Returns the running query with this name, as its [`Query`] contract.
    pub async fn get_query_instance_by_name(&self, name: &ComponentName) -> Result<Arc<dyn Query>> {
        let id = self.runtime.component_id_by_name(name, Some("query"))?;
        self.get_query_instance_by_id(&id).await
    }

    /// Changes the configuration of the query with this name.
    pub async fn update_query_by_name(
        &self,
        name: &ComponentName,
        config: QueryConfig,
    ) -> Result<()> {
        let id = self.runtime.component_id_by_name(name, Some("query"))?;
        self.update_query_by_id(&id, config).await
    }

    /// Removes the query with this name and erases its stored state.
    pub async fn teardown_query_by_name(&self, name: &ComponentName) -> Result<()> {
        let id = self.runtime.component_id_by_name(name, Some("query"))?;
        self.teardown_query_by_id(&id).await
    }

    /// Returns the accepted configuration of the query with this name.
    pub async fn get_query_config_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<crate::config::AssignedQueryConfig> {
        let id = self.runtime.component_id_by_name(name, Some("query"))?;
        self.get_query_config_by_id(&id).await
    }

    /// Returns the current result rows of the query with this name.
    pub async fn get_query_results_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<Vec<serde_json::Value>> {
        let id = self.runtime.component_id_by_name(name, Some("query"))?;
        self.get_query_results_by_id(&id).await
    }

    /// Returns the retained lifecycle events of the query with this name.
    pub async fn get_query_events_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<Vec<ComponentEvent>> {
        let id = self.runtime.component_id_by_name(name, Some("query"))?;
        self.get_query_events_by_id(&id).await
    }

    /// Subscribes to the captured logs of the query with this name.
    pub async fn subscribe_logs_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<(
        Vec<LogMessage>,
        tokio::sync::broadcast::Receiver<LogMessage>,
    )> {
        let id = self.runtime.component_id_by_name(name, Some("query"))?;
        self.subscribe_logs_by_id(&id).await
    }

    /// Subscribes to the lifecycle events of the query with this name.
    pub async fn subscribe_events_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<(
        Vec<ComponentEvent>,
        tokio::sync::broadcast::Receiver<ComponentEvent>,
    )> {
        let id = self.runtime.component_id_by_name(name, Some("query"))?;
        self.subscribe_events_by_id(&id).await
    }
}

#[cfg(test)]
mod temporal_tests;
