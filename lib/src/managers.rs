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

//! Per-kind source and reaction operations on the instance's ComputationGraph.
//!
//! These facades own no component map, execution tasks or independent
//! lifecycle; each operation selects graph components by their declared kind.

use std::sync::Arc;

use anyhow::Result;

use crate::{
    component_events::{ComponentEvent, ComponentStatus, ComponentType},
    computation::runtime::Runtime,
    config::{ReactionRuntime, SourceRuntime},
    observability::LogMessage,
    schema::SourceSchema,
    ComponentId, ComponentName,
};

/// Source operations on the instance's sole ComputationGraph.
#[derive(Clone)]
pub struct SourceManager {
    runtime: Arc<Runtime>,
}

impl SourceManager {
    pub(crate) fn new(runtime: Arc<Runtime>) -> Self {
        Self { runtime }
    }

    pub async fn start_source_by_id(&self, id: &ComponentId) -> Result<()> {
        self.runtime.start_component(id, "source").await
    }

    /// Stop a running, starting or failed source by ID, transitioning it to Stopped.
    pub async fn stop_source_by_id(&self, id: &ComponentId) -> Result<()> {
        self.runtime.stop_component(id, "source").await
    }

    pub async fn get_source_status_by_id(&self, id: &ComponentId) -> Result<ComponentStatus> {
        self.runtime.component_status(id, "source").await
    }

    pub async fn list_sources(
        &self,
    ) -> crate::error::Result<Vec<crate::config::ComponentListEntry>> {
        Ok(self.runtime.list_components("source").await?)
    }

    pub async fn get_source_by_id(&self, id: &ComponentId) -> Result<SourceRuntime> {
        self.runtime.source_info(id).await
    }

    /// Inspect source-data schemas. Unsupported discovery returns `None`;
    /// discovery and lifecycle errors remain errors.
    pub async fn get_source_schema_by_id(&self, id: &ComponentId) -> Result<Option<SourceSchema>> {
        self.runtime.source_schema(id).await
    }

    pub async fn teardown_source_by_id(&self, id: &ComponentId, cleanup: bool) -> Result<()> {
        self.runtime.remove_component(id, "source", cleanup).await
    }

    /// Stop every source, including failed ones, like an instance stop does.
    pub async fn stop_all(&self) -> Result<()> {
        self.runtime.stop_kind("source").await
    }

    pub async fn get_source_events_by_id(&self, id: &ComponentId) -> Result<Vec<ComponentEvent>> {
        Ok(self.runtime.component_events(id).await)
    }

    pub async fn get_all_events(&self) -> Vec<ComponentEvent> {
        self.runtime.events(Some(ComponentType::Source)).await
    }

    pub async fn subscribe_logs_by_id(
        &self,
        id: &ComponentId,
    ) -> crate::error::Result<(
        Vec<LogMessage>,
        tokio::sync::broadcast::Receiver<LogMessage>,
    )> {
        Ok(self.runtime.subscribe_logs(id, "source").await?)
    }

    pub async fn subscribe_events_by_id(
        &self,
        id: &ComponentId,
    ) -> crate::error::Result<(
        Vec<ComponentEvent>,
        tokio::sync::broadcast::Receiver<ComponentEvent>,
    )> {
        Ok(self.runtime.subscribe_events(id, "source").await?)
    }

    pub async fn start_source_by_name(&self, name: &ComponentName) -> Result<()> {
        let id = self.runtime.component_id_by_name(name, Some("source"))?;
        self.start_source_by_id(&id).await
    }

    pub async fn stop_source_by_name(&self, name: &ComponentName) -> Result<()> {
        let id = self.runtime.component_id_by_name(name, Some("source"))?;
        self.stop_source_by_id(&id).await
    }

    pub async fn get_source_status_by_name(&self, name: &ComponentName) -> Result<ComponentStatus> {
        let id = self.runtime.component_id_by_name(name, Some("source"))?;
        self.get_source_status_by_id(&id).await
    }

    pub async fn get_source_by_name(&self, name: &ComponentName) -> Result<SourceRuntime> {
        let id = self.runtime.component_id_by_name(name, Some("source"))?;
        self.get_source_by_id(&id).await
    }

    pub async fn get_source_schema_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<Option<SourceSchema>> {
        let id = self.runtime.component_id_by_name(name, Some("source"))?;
        self.get_source_schema_by_id(&id).await
    }

    pub async fn teardown_source_by_name(&self, name: &ComponentName, cleanup: bool) -> Result<()> {
        let id = self.runtime.component_id_by_name(name, Some("source"))?;
        self.teardown_source_by_id(&id, cleanup).await
    }

    pub async fn get_source_events_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<Vec<ComponentEvent>> {
        let id = self.runtime.component_id_by_name(name, Some("source"))?;
        self.get_source_events_by_id(&id).await
    }

    pub async fn subscribe_logs_by_name(
        &self,
        name: &ComponentName,
    ) -> crate::error::Result<(
        Vec<LogMessage>,
        tokio::sync::broadcast::Receiver<LogMessage>,
    )> {
        let id = self.runtime.component_id_by_name(name, Some("source"))?;
        self.subscribe_logs_by_id(&id).await
    }

    pub async fn subscribe_events_by_name(
        &self,
        name: &ComponentName,
    ) -> crate::error::Result<(
        Vec<ComponentEvent>,
        tokio::sync::broadcast::Receiver<ComponentEvent>,
    )> {
        let id = self.runtime.component_id_by_name(name, Some("source"))?;
        self.subscribe_events_by_id(&id).await
    }
}

/// Reaction operations on the instance's sole ComputationGraph.
#[derive(Clone)]
pub struct ReactionManager {
    runtime: Arc<Runtime>,
}

impl ReactionManager {
    pub(crate) fn new(runtime: Arc<Runtime>) -> Self {
        Self { runtime }
    }

    pub async fn start_reaction_by_id(&self, id: &ComponentId) -> Result<()> {
        self.runtime.start_component(id, "reaction").await
    }

    /// Stop a running, starting or failed reaction by ID, transitioning it to Stopped.
    pub async fn stop_reaction_by_id(&self, id: &ComponentId) -> Result<()> {
        self.runtime.stop_component(id, "reaction").await
    }

    pub async fn get_reaction_status_by_id(&self, id: &ComponentId) -> Result<ComponentStatus> {
        self.runtime.component_status(id, "reaction").await
    }

    pub async fn list_reactions(
        &self,
    ) -> crate::error::Result<Vec<crate::config::ComponentListEntry>> {
        Ok(self.runtime.list_components("reaction").await?)
    }

    pub async fn get_reaction_by_id(&self, id: &ComponentId) -> Result<ReactionRuntime> {
        self.runtime.reaction_info(id).await
    }

    pub async fn teardown_reaction_by_id(&self, id: &ComponentId, cleanup: bool) -> Result<()> {
        self.runtime.remove_component(id, "reaction", cleanup).await
    }

    /// Stop every reaction, including failed ones, like an instance stop does.
    pub async fn stop_all(&self) -> Result<()> {
        self.runtime.stop_kind("reaction").await
    }

    pub async fn get_reaction_events_by_id(&self, id: &ComponentId) -> Result<Vec<ComponentEvent>> {
        Ok(self.runtime.component_events(id).await)
    }

    pub async fn get_all_events(&self) -> Vec<ComponentEvent> {
        self.runtime.events(Some(ComponentType::Reaction)).await
    }

    pub async fn subscribe_logs_by_id(
        &self,
        id: &ComponentId,
    ) -> crate::error::Result<(
        Vec<LogMessage>,
        tokio::sync::broadcast::Receiver<LogMessage>,
    )> {
        Ok(self.runtime.subscribe_logs(id, "reaction").await?)
    }

    pub async fn subscribe_events_by_id(
        &self,
        id: &ComponentId,
    ) -> crate::error::Result<(
        Vec<ComponentEvent>,
        tokio::sync::broadcast::Receiver<ComponentEvent>,
    )> {
        Ok(self.runtime.subscribe_events(id, "reaction").await?)
    }

    pub async fn start_reaction_by_name(&self, name: &ComponentName) -> Result<()> {
        let id = self.runtime.component_id_by_name(name, Some("reaction"))?;
        self.start_reaction_by_id(&id).await
    }

    pub async fn stop_reaction_by_name(&self, name: &ComponentName) -> Result<()> {
        let id = self.runtime.component_id_by_name(name, Some("reaction"))?;
        self.stop_reaction_by_id(&id).await
    }

    pub async fn get_reaction_status_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<ComponentStatus> {
        let id = self.runtime.component_id_by_name(name, Some("reaction"))?;
        self.get_reaction_status_by_id(&id).await
    }

    pub async fn get_reaction_by_name(&self, name: &ComponentName) -> Result<ReactionRuntime> {
        let id = self.runtime.component_id_by_name(name, Some("reaction"))?;
        self.get_reaction_by_id(&id).await
    }

    pub async fn teardown_reaction_by_name(
        &self,
        name: &ComponentName,
        cleanup: bool,
    ) -> Result<()> {
        let id = self.runtime.component_id_by_name(name, Some("reaction"))?;
        self.teardown_reaction_by_id(&id, cleanup).await
    }

    pub async fn get_reaction_events_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<Vec<ComponentEvent>> {
        let id = self.runtime.component_id_by_name(name, Some("reaction"))?;
        self.get_reaction_events_by_id(&id).await
    }

    pub async fn subscribe_logs_by_name(
        &self,
        name: &ComponentName,
    ) -> crate::error::Result<(
        Vec<LogMessage>,
        tokio::sync::broadcast::Receiver<LogMessage>,
    )> {
        let id = self.runtime.component_id_by_name(name, Some("reaction"))?;
        self.subscribe_logs_by_id(&id).await
    }

    pub async fn subscribe_events_by_name(
        &self,
        name: &ComponentName,
    ) -> crate::error::Result<(
        Vec<ComponentEvent>,
        tokio::sync::broadcast::Receiver<ComponentEvent>,
    )> {
        let id = self.runtime.component_id_by_name(name, Some("reaction"))?;
        self.subscribe_events_by_id(&id).await
    }
}
