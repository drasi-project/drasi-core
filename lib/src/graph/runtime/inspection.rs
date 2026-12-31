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

use super::*;
use crate::observability::ComponentLogKey;

impl Runtime {
    /// The role DrasiLib's source, continuous-model and reaction APIs report
    /// for a node; `None` for components those APIs do not expose.
    pub(crate) fn public_role(node: &NodeSnapshot) -> Option<ComponentRole> {
        matches!(
            node.role,
            ComponentRole::Source | ComponentRole::ContinuousModel | ComponentRole::Reaction
        )
        .then_some(node.role)
    }

    /// The DrasiLib API collection of a node: `source`, `continuousModel`
    /// (every continuous model, Continuous Queries included) or `reaction`.
    pub(crate) fn public_component_kind(node: &NodeSnapshot) -> Option<&'static str> {
        Self::public_role(node).map(ComponentRole::as_str)
    }

    /// A node's kind: the name of the implementation a component type built it
    /// from; `None` for a component a program built without a component type.
    pub(crate) fn kind_of(snapshot: &GraphSnapshot, node: &NodeSnapshot) -> Option<Arc<str>> {
        snapshot
            .specifications
            .get(node.descriptor.id())
            .map(|specification| specification.implementation.name.clone())
    }

    pub(super) fn component_observation_at<'a>(
        &self,
        publication: &'a GraphRegistrySnapshot,
        id: &ComponentId,
        kind: &'static str,
    ) -> anyhow::Result<&'a ObservedComponent> {
        let node = publication
            .desired
            .nodes
            .iter()
            .find(|node| {
                node.descriptor.id() == id && Self::public_component_kind(node) == Some(kind)
            })
            .ok_or_else(|| crate::error::ComponentNotFoundError::new(kind, id.clone()))?;
        publication
            .observed
            .components
            .get(node.descriptor.id())
            .ok_or_else(|| anyhow::anyhow!("{kind} '{id}' has no graph observation"))
    }

    pub(crate) fn component_log_key(
        &self,
        publication: &GraphRegistrySnapshot,
        id: &ComponentId,
    ) -> anyhow::Result<ComponentLogKey> {
        let node = publication
            .desired
            .nodes
            .iter()
            .find(|node| node.descriptor.id() == id)
            .ok_or_else(|| crate::error::ComponentNotFoundError::new("component", id.clone()))?;
        Ok(ComponentLogKey::new(&self.config.id, node.role, id.clone()))
    }
}
