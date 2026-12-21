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

use std::sync::Arc;

use crate::graph::runtime::Runtime;
use crate::lib_core::component_ops::component_error;
use crate::lib_core::state_guard::StateGuard;
use crate::ComponentId;

/// The collection every continuous model belongs to.
const CONTINUOUS_MODEL: &str = "continuousModel";

/// Inspection API for querying server state and component information
///
/// This module provides all inspection/listing methods for sources, queries, and reactions,
/// separated from the main server core lifecycle management.
#[derive(Clone)]
pub(crate) struct InspectionApi {
    state_guard: StateGuard,
    runtime: Arc<Runtime>,
}

impl InspectionApi {
    pub(crate) fn new(runtime: Arc<Runtime>, state_guard: StateGuard) -> Self {
        Self {
            state_guard,
            runtime,
        }
    }

    // ============================================================================
    // Source Inspection Methods
    // ============================================================================

    /// Get best-effort schema information for a specific source.
    pub(crate) async fn get_source_schema_by_id(
        &self,
        id: &ComponentId,
    ) -> crate::error::Result<Option<crate::schema::SourceSchema>> {
        self.state_guard.require_initialized()?;
        self.runtime
            .source_schema(id)
            .await
            .map_err(|e| component_error(e, "source", id, "get_schema"))
    }

    /// Get the merged graph schema across all registered sources and queries.
    pub(crate) async fn graph_schema_report(
        &self,
    ) -> crate::error::Result<(
        crate::schema::GraphSchema,
        Vec<crate::component_graph::SchemaUnavailable>,
    )> {
        self.state_guard.require_initialized()?;
        Ok(self.runtime.graph_schema_report().await?)
    }

    #[allow(dead_code)]
    pub(crate) async fn graph_schema(&self) -> crate::error::Result<crate::schema::GraphSchema> {
        self.state_guard.require_initialized()?;
        Ok(self.runtime.graph_schema().await?)
    }

    // ============================================================================
    // Query Inspection Methods
    // ============================================================================

    /// Get detailed information about a specific continuous model.
    #[cfg(test)]
    pub(crate) async fn get_continuous_model_info_by_id(
        &self,
        id: &ComponentId,
    ) -> crate::error::Result<crate::config::ContinuousModelRuntime> {
        self.state_guard.require_initialized()?;
        self.runtime
            .continuous_model_info(id)
            .await
            .map_err(|e| component_error(e, CONTINUOUS_MODEL, id, "get_info"))
    }

    /// Get the current status of a specific continuous model.
    pub(crate) async fn get_continuous_model_status_by_id(
        &self,
        id: &ComponentId,
    ) -> crate::error::Result<crate::component_events::ComponentStatus> {
        self.state_guard.require_initialized()?;
        self.runtime
            .component_status(id, CONTINUOUS_MODEL)
            .await
            .map_err(|e| component_error(e, CONTINUOUS_MODEL, id, "get_status"))
    }

    /// The query-form configuration of a Continuous Query; `None` for any
    /// other continuous model.
    #[cfg(test)]
    pub(crate) async fn query_config_by_id(
        &self,
        id: &ComponentId,
    ) -> crate::error::Result<Option<crate::config::AssignedQueryConfig>> {
        self.get_continuous_model_status_by_id(id).await?;
        if !self.runtime.is_query(id)? {
            return Ok(None);
        }
        self.runtime
            .query_configuration(id)
            .await
            .map(Some)
            .map_err(|error| component_error(error, CONTINUOUS_MODEL, id, "config"))
    }

    // ============================================================================
    // Reaction Inspection Methods
    // ============================================================================

    // ============================================================================
    // Full Configuration Snapshot
    // ============================================================================

    // ============================================================================
    // Component Event History Methods
    // ============================================================================

    // ============================================================================
    // Log Subscription Methods
    // ============================================================================

    // ============================================================================
    // Metrics Inspection Methods
    // ============================================================================

    /// The output metrics of a continuous model that reports them.
    pub(crate) async fn get_continuous_model_output_metrics_by_id(
        &self,
        id: &ComponentId,
    ) -> crate::error::Result<crate::metrics::ContinuousModelOutputMetricsSnapshot> {
        self.state_guard.require_initialized()?;
        self.runtime
            .component_status(id, CONTINUOUS_MODEL)
            .await
            .map_err(|error| component_error(error, CONTINUOUS_MODEL, id, "get_metrics"))?;
        let unreported = || {
            crate::DrasiError::invalid_state(format!(
                "continuous model '{id}' reports no output metrics"
            ))
        };
        if !self.runtime.is_query(id)? {
            return Err(unreported());
        }
        self.runtime
            .query_instance(id)
            .await
            .map_err(|error| component_error(error, CONTINUOUS_MODEL, id, "get_metrics"))?
            .output_metrics()
            .map(|metrics| metrics.snapshot())
            .ok_or_else(unreported)
    }
}

#[cfg(test)]
mod tests;
