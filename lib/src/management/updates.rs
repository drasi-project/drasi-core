// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Durable author-assessed update intent, separate from authoring input.

use serde::{Deserialize, Serialize};

use crate::graph::{ComponentId, ComponentSpecification, ComponentUpdatePlan};

/// Authoring description retained to resolve an interrupted accepted update.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "definition",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum ComponentUpdateDefinition {
    /// A registered factory recipe, without resolved secrets or runtime handles.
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
    /// Exact author-provided strategy accepted by the owner.
    pub plan: ComponentUpdatePlan,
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
        anyhow::ensure!(
            self.plan.data == crate::graph::ComponentUpdateData::Preserve
                || self.plan.mode == crate::graph::ComponentUpdateMode::Recreate,
            "stored data reconstruction requires Recreate"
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
/// component the request deletes holds, and the `replace` or `restart`
/// directive (7.5) of a component the request gives no planned update (a
/// planned update carries those itself). Like an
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
    /// Recreate it (`replace`).
    Replace,
    /// Restart it without reconstruction (`restart`).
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
