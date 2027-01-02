// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the tests of DrasiLib, of a host and of a plugin reach below the public
//! methods of [`crate::DrasiLib`].
//!
//! Enable `drasi-lib/test-support`.

use crate::graph::GraphInspection;

pub use crate::internals::{graph_control, reconcile};

pub mod reconciliation;

/// The items that `drasi.source/topology` sends for one publication of a graph, by their
/// ids.
pub fn topology_items(
    view: &GraphInspection,
) -> std::collections::BTreeMap<String, crate::contract::Item> {
    crate::graph::topology_items(view)
}

/// The telemetry of the graph of `core`, with what its builder resolved.
pub fn telemetry(core: &crate::DrasiLib) -> &crate::observability::GraphTelemetry {
    &core.graph_runtime.observability.telemetry
}

/// The log runtime that `core` was given or that its builder installed.
pub fn component_logging(
    core: &crate::DrasiLib,
) -> Option<&crate::observability::ComponentLogRuntime> {
    core.graph_runtime.observability.logging.as_ref()
}

/// Lets the instance that `builder` makes take component IDs and component objects
/// from the test, as `instance.allowExternalComponentIds` of a definition does.
pub fn with_external_component_ids(mut builder: crate::DrasiLibBuilder) -> crate::DrasiLibBuilder {
    builder.allow_external_component_ids = Some(true);
    builder
}
