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

//! Per-kind source and reaction operations on the instance's graph.
//!
//! These facades own no component map, execution tasks or independent
//! lifecycle; each operation selects graph components by their declared kind.

use std::sync::Arc;

use crate::error::Result;
use crate::{
    component_events::{ComponentEvent, ComponentStatus},
    config::{ReactionRuntime, SourceRuntime},
    graph::runtime::Runtime,
    lib_core::component_ops::map_component_error,
    observability::LogMessage,
    schema::SourceSchema,
    ComponentId, ComponentName, ComponentSemanticKind,
};

/// Source operations on the instance's graph.
///
/// Returned by [`crate::DrasiLib::source_manager`]. Methods do not check that
/// the instance is initialized; the instance's own `*_source_*` methods do.
#[derive(Clone)]
pub struct SourceManager {
    runtime: Arc<Runtime>,
}

impl SourceManager {
    pub(crate) fn new(runtime: Arc<Runtime>) -> Self {
        Self { runtime }
    }

    /// Starts the stopped or failed source with this UUID.
    pub async fn start_source_by_id(&self, id: &ComponentId) -> Result<()> {
        map_component_error(
            self.runtime.start_component(id, "source").await,
            "source",
            id,
            "start",
        )
    }

    /// Stops the running, starting or failed source with this UUID.
    pub async fn stop_source_by_id(&self, id: &ComponentId) -> Result<()> {
        map_component_error(
            self.runtime.stop_component(id, "source").await,
            "source",
            id,
            "stop",
        )
    }

    /// Returns the current status of the source with this UUID.
    pub async fn get_source_status_by_id(&self, id: &ComponentId) -> Result<ComponentStatus> {
        Ok(self.runtime.component_status(id, "source").await?)
    }

    /// Lists every source with its current status.
    pub async fn list_sources(&self) -> Result<Vec<crate::config::ComponentListEntry>> {
        Ok(self.runtime.list_components("source").await?)
    }

    /// Returns the runtime information of the source with this UUID.
    pub async fn get_source_by_id(&self, id: &ComponentId) -> Result<SourceRuntime> {
        Ok(self.runtime.source_info(id).await?)
    }

    /// Returns the source-data schema of the source with this UUID.
    ///
    /// A source without schema discovery returns `None`; discovery and
    /// lifecycle errors remain errors.
    pub async fn get_source_schema_by_id(&self, id: &ComponentId) -> Result<Option<SourceSchema>> {
        Ok(self.runtime.source_schema(id).await?)
    }

    /// Removes the source with this UUID; `cleanup` also erases its stored state.
    pub async fn teardown_source_by_id(&self, id: &ComponentId, cleanup: bool) -> Result<()> {
        map_component_error(
            self.runtime.remove_component(id, "source", cleanup).await,
            "source",
            id,
            "remove",
        )
    }

    /// Stops every source, including failed ones, like an instance stop does.
    pub async fn stop_all(&self) -> Result<()> {
        Ok(self.runtime.stop_kind("source").await?)
    }

    /// Returns the retained lifecycle events of the source with this UUID.
    pub async fn get_source_events_by_id(&self, id: &ComponentId) -> Result<Vec<ComponentEvent>> {
        Ok(self.runtime.component_events(id).await)
    }

    /// Returns the retained lifecycle events of every source.
    pub async fn all_events(&self) -> Vec<ComponentEvent> {
        self.runtime
            .events(Some(ComponentSemanticKind::Source))
            .await
    }

    /// Subscribes to the captured logs of the source with this UUID: the retained
    /// history and a receiver for later messages.
    pub async fn subscribe_logs_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<(
        Vec<LogMessage>,
        tokio::sync::broadcast::Receiver<LogMessage>,
    )> {
        Ok(self.runtime.subscribe_logs(id, "source").await?)
    }

    /// Subscribes to the lifecycle events of the source with this UUID: the
    /// retained history and a receiver for later events.
    pub async fn subscribe_events_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<(
        Vec<ComponentEvent>,
        tokio::sync::broadcast::Receiver<ComponentEvent>,
    )> {
        Ok(self.runtime.subscribe_events(id, "source").await?)
    }

    /// Starts the stopped or failed source with this name.
    pub async fn start_source_by_name(&self, name: &ComponentName) -> Result<()> {
        let id = self.runtime.component_id_by_name(name, Some("source"))?;
        self.start_source_by_id(&id).await
    }

    /// Stops the running, starting or failed source with this name.
    pub async fn stop_source_by_name(&self, name: &ComponentName) -> Result<()> {
        let id = self.runtime.component_id_by_name(name, Some("source"))?;
        self.stop_source_by_id(&id).await
    }

    /// Returns the current status of the source with this name.
    pub async fn get_source_status_by_name(&self, name: &ComponentName) -> Result<ComponentStatus> {
        let id = self.runtime.component_id_by_name(name, Some("source"))?;
        self.get_source_status_by_id(&id).await
    }

    /// Returns the source-data schema of the source with this name, if it discovers
    /// one.
    pub async fn get_source_schema_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<Option<SourceSchema>> {
        let id = self.runtime.component_id_by_name(name, Some("source"))?;
        self.get_source_schema_by_id(&id).await
    }

    /// Returns the retained lifecycle events of the source with this name.
    pub async fn get_source_events_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<Vec<ComponentEvent>> {
        let id = self.runtime.component_id_by_name(name, Some("source"))?;
        self.get_source_events_by_id(&id).await
    }

    /// Subscribes to the captured logs of the source with this name.
    pub async fn subscribe_logs_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<(
        Vec<LogMessage>,
        tokio::sync::broadcast::Receiver<LogMessage>,
    )> {
        let id = self.runtime.component_id_by_name(name, Some("source"))?;
        self.subscribe_logs_by_id(&id).await
    }

    /// Subscribes to the lifecycle events of the source with this name.
    pub async fn subscribe_events_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<(
        Vec<ComponentEvent>,
        tokio::sync::broadcast::Receiver<ComponentEvent>,
    )> {
        let id = self.runtime.component_id_by_name(name, Some("source"))?;
        self.subscribe_events_by_id(&id).await
    }
}

/// Reaction operations on the instance's graph.
///
/// Returned by [`crate::DrasiLib::reaction_manager`]. Methods do not check that
/// the instance is initialized; the instance's own `*_reaction_*` methods do.
#[derive(Clone)]
pub struct ReactionManager {
    runtime: Arc<Runtime>,
}

impl ReactionManager {
    pub(crate) fn new(runtime: Arc<Runtime>) -> Self {
        Self { runtime }
    }

    /// Starts the stopped or failed reaction with this UUID.
    pub async fn start_reaction_by_id(&self, id: &ComponentId) -> Result<()> {
        map_component_error(
            self.runtime.start_component(id, "reaction").await,
            "reaction",
            id,
            "start",
        )
    }

    /// Stops the running, starting or failed reaction with this UUID.
    pub async fn stop_reaction_by_id(&self, id: &ComponentId) -> Result<()> {
        map_component_error(
            self.runtime.stop_component(id, "reaction").await,
            "reaction",
            id,
            "stop",
        )
    }

    /// Returns the current status of the reaction with this UUID.
    pub async fn get_reaction_status_by_id(&self, id: &ComponentId) -> Result<ComponentStatus> {
        Ok(self.runtime.component_status(id, "reaction").await?)
    }

    /// Lists every reaction with its current status.
    pub async fn list_reactions(&self) -> Result<Vec<crate::config::ComponentListEntry>> {
        Ok(self.runtime.list_components("reaction").await?)
    }

    /// Returns the runtime information of the reaction with this UUID.
    pub async fn get_reaction_by_id(&self, id: &ComponentId) -> Result<ReactionRuntime> {
        Ok(self.runtime.reaction_info(id).await?)
    }

    /// Removes the reaction with this UUID; `cleanup` also erases its stored state.
    pub async fn teardown_reaction_by_id(&self, id: &ComponentId, cleanup: bool) -> Result<()> {
        map_component_error(
            self.runtime.remove_component(id, "reaction", cleanup).await,
            "reaction",
            id,
            "remove",
        )
    }

    /// Stops every reaction, including failed ones, like an instance stop does.
    pub async fn stop_all(&self) -> Result<()> {
        Ok(self.runtime.stop_kind("reaction").await?)
    }

    /// Returns the retained lifecycle events of the reaction with this UUID.
    pub async fn get_reaction_events_by_id(&self, id: &ComponentId) -> Result<Vec<ComponentEvent>> {
        Ok(self.runtime.component_events(id).await)
    }

    /// Returns the retained lifecycle events of every reaction.
    pub async fn all_events(&self) -> Vec<ComponentEvent> {
        self.runtime
            .events(Some(ComponentSemanticKind::Reaction))
            .await
    }

    /// Subscribes to the captured logs of the reaction with this UUID: the retained
    /// history and a receiver for later messages.
    pub async fn subscribe_logs_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<(
        Vec<LogMessage>,
        tokio::sync::broadcast::Receiver<LogMessage>,
    )> {
        Ok(self.runtime.subscribe_logs(id, "reaction").await?)
    }

    /// Subscribes to the lifecycle events of the reaction with this UUID: the
    /// retained history and a receiver for later events.
    pub async fn subscribe_events_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<(
        Vec<ComponentEvent>,
        tokio::sync::broadcast::Receiver<ComponentEvent>,
    )> {
        Ok(self.runtime.subscribe_events(id, "reaction").await?)
    }

    /// Starts the stopped or failed reaction with this name.
    pub async fn start_reaction_by_name(&self, name: &ComponentName) -> Result<()> {
        let id = self.runtime.component_id_by_name(name, Some("reaction"))?;
        self.start_reaction_by_id(&id).await
    }

    /// Stops the running, starting or failed reaction with this name.
    pub async fn stop_reaction_by_name(&self, name: &ComponentName) -> Result<()> {
        let id = self.runtime.component_id_by_name(name, Some("reaction"))?;
        self.stop_reaction_by_id(&id).await
    }

    /// Returns the current status of the reaction with this name.
    pub async fn get_reaction_status_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<ComponentStatus> {
        let id = self.runtime.component_id_by_name(name, Some("reaction"))?;
        self.get_reaction_status_by_id(&id).await
    }

    /// Returns the retained lifecycle events of the reaction with this name.
    pub async fn get_reaction_events_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<Vec<ComponentEvent>> {
        let id = self.runtime.component_id_by_name(name, Some("reaction"))?;
        self.get_reaction_events_by_id(&id).await
    }

    /// Subscribes to the captured logs of the reaction with this name.
    pub async fn subscribe_logs_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<(
        Vec<LogMessage>,
        tokio::sync::broadcast::Receiver<LogMessage>,
    )> {
        let id = self.runtime.component_id_by_name(name, Some("reaction"))?;
        self.subscribe_logs_by_id(&id).await
    }

    /// Subscribes to the lifecycle events of the reaction with this name.
    pub async fn subscribe_events_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<(
        Vec<ComponentEvent>,
        tokio::sync::broadcast::Receiver<ComponentEvent>,
    )> {
        let id = self.runtime.component_id_by_name(name, Some("reaction"))?;
        self.subscribe_events_by_id(&id).await
    }
}
