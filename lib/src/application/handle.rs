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

//! Application-side handle for an [`ApplicationSource`](super::ApplicationSource) channel.

use std::sync::Arc;

use crate::error::Result;
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};
use tokio::sync::mpsc;

use crate::ComponentId;

/// Cloneable handle that injects graph changes into an application source.
///
/// Each send waits for channel capacity and completes when the change is
/// queued for the graph. Queued changes are volatile: they do not survive a
/// process restart. Element references use the source ID as their namespace.
#[derive(Clone)]
pub struct ApplicationSourceHandle {
    sender: mpsc::Sender<SourceChange>,
    source_id: ComponentId,
}

impl ApplicationSourceHandle {
    pub(super) fn new(sender: mpsc::Sender<SourceChange>, source_id: ComponentId) -> Self {
        Self { sender, source_id }
    }

    /// Send a raw source change.
    pub async fn send(&self, change: SourceChange) -> Result<()> {
        self.sender.send(change).await.map_err(|_| {
            crate::DrasiError::invalid_state(format!(
                "application source {} is not receiving: its channel is closed",
                self.source_id
            ))
        })
    }

    /// Insert a new node into the graph.
    pub async fn send_node_insert(
        &self,
        element_id: impl Into<Arc<str>>,
        labels: Vec<impl Into<Arc<str>>>,
        properties: ElementPropertyMap,
    ) -> Result<()> {
        let element = Element::Node {
            metadata: self.metadata(element_id, labels),
            properties,
        };
        self.send(SourceChange::Insert { element }).await
    }

    /// Update an existing node in the graph.
    pub async fn send_node_update(
        &self,
        element_id: impl Into<Arc<str>>,
        labels: Vec<impl Into<Arc<str>>>,
        properties: ElementPropertyMap,
    ) -> Result<()> {
        let element = Element::Node {
            metadata: self.metadata(element_id, labels),
            properties,
        };
        self.send(SourceChange::update(element)).await
    }

    /// Delete a node or relationship from the graph.
    pub async fn send_delete(
        &self,
        element_id: impl Into<Arc<str>>,
        labels: Vec<impl Into<Arc<str>>>,
    ) -> Result<()> {
        let metadata = self.metadata(element_id, labels);
        self.send(SourceChange::Delete { metadata }).await
    }

    /// Insert a new relationship into the graph.
    pub async fn send_relation_insert(
        &self,
        element_id: impl Into<Arc<str>>,
        labels: Vec<impl Into<Arc<str>>>,
        properties: ElementPropertyMap,
        start_node_id: impl Into<Arc<str>>,
        end_node_id: impl Into<Arc<str>>,
    ) -> Result<()> {
        let element = Element::Relation {
            metadata: self.metadata(element_id, labels),
            properties,
            in_node: self.reference(start_node_id),
            out_node: self.reference(end_node_id),
        };
        self.send(SourceChange::Insert { element }).await
    }

    /// Send several source changes in order.
    pub async fn send_batch(&self, changes: Vec<SourceChange>) -> Result<()> {
        for change in changes {
            self.send(change).await?;
        }
        Ok(())
    }

    /// The ID of the source this handle sends to.
    pub fn source_id(&self) -> &ComponentId {
        &self.source_id
    }

    fn reference(&self, element_id: impl Into<Arc<str>>) -> ElementReference {
        ElementReference {
            namespace: Arc::from(self.source_id.as_str()),
            element_id: element_id.into(),
        }
    }

    fn metadata(
        &self,
        element_id: impl Into<Arc<str>>,
        labels: Vec<impl Into<Arc<str>>>,
    ) -> ElementMetadata {
        ElementMetadata {
            reference: self.reference(element_id),
            labels: Arc::from(labels.into_iter().map(Into::into).collect::<Vec<_>>()),
            effective_from: u64::try_from(chrono::Utc::now().timestamp_millis())
                .unwrap_or_default(),
        }
    }
}
