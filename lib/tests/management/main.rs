// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! DrasiLib integration tests: DrasiLib management and configuration: identities, snapshots, selectors and reconstruction.

#[path = "../support/mod.rs"]
mod support;

mod apply_definition;
mod component_api_parity;
mod component_creation_identity;
mod configuration_batch_identity;
mod configuration_changes;
mod configuration_graph_wiring;
mod configuration_snapshot;
mod definition_compile;
mod drasilib_api;
mod drasilib_unit;
mod host_components;
mod instance;
mod isolated_scope;
mod larger_graphs;
mod managed_identity;
mod public_component_selectors;
mod reconciliation_order;
mod reconstruction_definitions;
mod reset;
