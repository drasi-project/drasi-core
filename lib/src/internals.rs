// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Enable `drasi-lib/internals`. What these names share with the interface of a program stays in
//! [`crate::graph`] and [`crate::management`].

use std::{collections::BTreeSet, sync::Arc};

use drasi_contracts::configuration_change::{ChangeDirective, ConfigurationOperation};

use crate::error::Result;
use crate::graph::ComponentId;
use crate::management::{isolation, AcceptanceReceipt, DesiredInstance};
use crate::observability::ComponentLogRegistry;
use crate::DrasiLib;

pub use crate::graph::names_of_the_engine::*;
pub use crate::management::runtime::ManagementStatus;

/// The control of the graph of `core`.
///
/// # Errors
///
/// When the instance is not initialized or is shut down.
pub fn graph_control(core: &DrasiLib) -> Result<GraphControl> {
    core.graph_control()
}

/// One pass of the reconciliation that the graph makes by itself, with its answer.
///
/// # Errors
///
/// When the instance is not initialized or is shut down.
pub async fn reconcile(core: &DrasiLib) -> Result<ManagementStatus> {
    core.management()?.reconcile().await.map_err(Into::into)
}

/// Gives `core` the configuration that `operations` make from its configuration of
/// `expected_revision`, by ID and without compiling a definition: so a child instance of an
/// isolation group gets its share. `core` plans each update itself. The components in `at_once`
/// stop at once when this change stops them; every other one finishes its work first.
///
/// # Errors
///
/// When the configuration is at another revision, an operation or a directive does not fit it,
/// or the change is refused as one of [`DrasiLib::apply`] is.
pub async fn apply_operations(
    core: &DrasiLib,
    expected_revision: u64,
    request_id: impl Into<String>,
    operations: &[ConfigurationOperation],
    directives: Vec<ChangeDirective>,
    at_once: BTreeSet<ComponentId>,
) -> Result<AcceptanceReceipt> {
    core.apply_operations(
        expected_revision,
        request_id,
        operations,
        directives,
        at_once,
    )
    .await
}

/// The isolation group that runs component `id` of `desired`; none for the instance itself.
pub fn group_of<'a>(desired: &'a DesiredInstance, id: &ComponentId) -> Option<&'a str> {
    isolation::group_of(desired, id)
}

/// The directives of `directives` for the components that `proposed` runs.
pub fn applicable_directives(
    proposed: &DesiredInstance,
    directives: &[ChangeDirective],
) -> Vec<ChangeDirective> {
    isolation::applicable_directives(proposed, directives)
}

/// The process-wide registry of component logs, which the default logging service fills.
pub fn get_or_init_global_registry() -> Arc<ComponentLogRegistry> {
    crate::observability::get_or_init_global_registry()
}
