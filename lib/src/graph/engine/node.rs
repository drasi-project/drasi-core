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

//! The owned component object of a graph node.

use super::*;
use crate::graph::component_type::{hook_error, TypeDescription};
use controller::HeldObject;
use drasi_contracts::contract::{AnyComponent, Data, StopMode};

/// The component of a node: its object, or what the graph builds the object from.
pub(super) enum NodeObject {
    /// The component has an object. `role` says its role while the runner of the
    /// graph has the object too.
    Component {
        descriptor: ComponentDescriptor,
        role: ComponentRole,
        object: HeldObject,
    },
    Deferred {
        specification: Arc<ComponentSpecification>,
        component_type: Arc<dyn TypeDescription>,
    },
    Unresolved(Arc<DesiredComponent>),
}

impl NodeObject {
    pub(super) fn is_constructed(&self) -> bool {
        matches!(self, Self::Component { .. })
    }

    /// Where the slot holds the object; `None` for a component that is not built.
    pub(super) fn held(&mut self) -> Option<&mut HeldObject> {
        match self {
            Self::Component { object, .. } => Some(object),
            Self::Deferred { .. } | Self::Unresolved(_) => None,
        }
    }

    /// The object, for its hooks.
    ///
    /// # Errors
    ///
    /// Returns an error for a component that is not built, and while the runner has the
    /// object.
    fn hooks(&mut self) -> anyhow::Result<&mut dyn AnyComponent> {
        match self.held() {
            Some(object) => object.hooks(),
            None => anyhow::bail!("component has not been constructed"),
        }
    }

    pub(super) async fn initialize(&mut self) -> anyhow::Result<()> {
        self.hooks()?.initialize().await.map_err(hook_error)
    }

    pub(super) async fn start(&mut self) -> anyhow::Result<()> {
        self.hooks()?.start().await.map_err(hook_error)
    }

    pub(super) async fn pause(&mut self) -> anyhow::Result<()> {
        self.hooks()?.pause().await.map_err(hook_error)
    }

    pub(super) async fn resume(&mut self) -> anyhow::Result<()> {
        self.hooks()?.resume().await.map_err(hook_error)
    }

    pub(super) async fn stop(&mut self, mode: StopMode) -> anyhow::Result<()> {
        self.hooks()?.stop(mode).await.map_err(hook_error)
    }

    pub(super) async fn dispose(&mut self, data: Data) -> anyhow::Result<()> {
        self.hooks()?.dispose(data).await.map_err(hook_error)
    }

    pub(super) async fn settings_changed(
        &mut self,
        settings: serde_json::Value,
    ) -> anyhow::Result<()> {
        let taken = self.hooks()?.settings_changed(settings);
        taken.await.map_err(hook_error)
    }

    pub(super) fn descriptor(&self) -> &ComponentDescriptor {
        match self {
            Self::Component { descriptor, .. } => descriptor,
            Self::Deferred { specification, .. } => &specification.descriptor,
            Self::Unresolved(definition) => &definition.descriptor,
        }
    }

    pub(super) fn role(&self) -> ComponentRole {
        match self {
            Self::Component { role, .. } => *role,
            Self::Deferred { specification, .. } => specification.role,
            Self::Unresolved(definition) => definition.role,
        }
    }

    pub(super) fn completion(&self) -> Option<ReactionCompletion> {
        match self {
            Self::Component { role, .. } => {
                (*role == ComponentRole::Reaction).then_some(ReactionCompletion::Handled)
            }
            Self::Deferred { specification, .. } => specification.completion,
            Self::Unresolved(definition) => definition.completion,
        }
    }
}
