// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Durable author-assessed update intent, separate from authoring input.

use drasi_contracts::contract::Loss;
use serde::{Deserialize, Serialize};

use crate::graph::{ComponentId, ComponentSpecification};

/// The plan of an accepted update: what the change loses, as the component type answered
/// (G6). Everything that the graph does for the update follows from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdatePlan {
    /// What the change loses.
    pub loses: Loss,
    /// The change also makes the component wait, and nothing is lost: the same
    /// object is stopped, gets its settings and is started. A new object starts anyway.
    pub restarts: bool,
}

impl UpdatePlan {
    /// The plan of a change that loses `loses`, and that makes the component wait when
    /// `is_restarted`.
    pub fn new(loses: Loss, is_restarted: bool) -> Self {
        Self {
            loses,
            restarts: is_restarted && loses == Loss::None,
        }
    }
}

/// Authoring description retained to resolve an interrupted accepted update.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "definition",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum ComponentUpdateDefinition {
    /// A registered component type recipe, without resolved secrets or runtime handles.
    Component(ComponentSpecification),
}

/// The configuration owner's assessment accepted atomically with the target definition.
///
/// These records are execution data, not caller-issued update or restoration permits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptedComponentUpdate {
    /// Immutable logical component identity.
    pub component_id: ComponentId,
    /// Stable execution identity across retries and process recovery.
    pub operation_id: String,
    /// What the update loses.
    pub plan: UpdatePlan,
    /// Previously accepted recipe.
    pub current: ComponentUpdateDefinition,
    /// Newly accepted recipe.
    pub proposed: ComponentUpdateDefinition,
}

impl AcceptedComponentUpdate {
    pub(crate) fn validate(&self, desired: &super::DesiredInstance) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.operation_id.is_empty() && self.operation_id.len() <= 1024,
            "accepted update has an invalid operation identity"
        );
        let (
            ComponentUpdateDefinition::Component(current),
            ComponentUpdateDefinition::Component(proposed),
        ) = (&self.current, &self.proposed);
        anyhow::ensure!(
            current.descriptor.id() == &self.component_id
                && proposed.descriptor.id() == &self.component_id
                && current.implementation == proposed.implementation,
            "accepted update changed immutable identity or implementation"
        );
        if let Some(target) = desired
            .topology
            .components
            .iter()
            .find(|target| target.descriptor.id() == &self.component_id)
        {
            anyhow::ensure!(
                matches!(&target.construction,
                crate::graph::ComponentConstruction::Factory(spec) if spec == proposed),
                "accepted update does not match the stored target"
            );
        }
        Ok(())
    }

    pub(crate) fn completion(&self) -> ComponentUpdateCompletion {
        ComponentUpdateCompletion {
            component_id: self.component_id.clone(),
            operation_id: self.operation_id.clone(),
        }
    }
}

/// One component's one-time operation an accepted request carries that is
/// executed after the request is committed: the erasure of everything a
/// component the request deletes holds, and what a directive of the change asks for a
/// component to which the request gives no planned update (a planned update carries it
/// itself). Like an
/// accepted update it is the journal entry's own record: it is incomplete
/// until [`super::ConfigurationSession::complete_updates`] marks its
/// operation, so it runs once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptedDirective {
    /// The component the directive applies to.
    pub component_id: ComponentId,
    /// Stable execution identity across retries and process recovery.
    pub operation_id: String,
    /// What is done to the component.
    pub action: DirectiveAction,
}

/// What an accepted directive does to its component.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DirectiveAction {
    /// Build a new object for it, which goes on with the data (`replace`). The child
    /// instance that runs the component plans it. For a component of the instance itself it
    /// says that there was no object to replace.
    Replace,
    /// Throw its data away and begin again (`begin_again`), as for `Replace`.
    BeginAgain,
    /// Stop the object that it has, because the change makes it wait, and start it again.
    Restart,
    /// Erase everything the deleted component holds.
    Erase,
}

impl AcceptedDirective {
    pub(crate) fn completion(&self) -> ComponentUpdateCompletion {
        ComponentUpdateCompletion {
            component_id: self.component_id.clone(),
            operation_id: self.operation_id.clone(),
        }
    }
}

/// Exact execution acknowledged after its hook completes and before processing resumes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentUpdateCompletion {
    /// Component whose accepted operation completed.
    pub component_id: ComponentId,
    /// The original accepted operation, never a new attempt identity.
    pub operation_id: String,
}
