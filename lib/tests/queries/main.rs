// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! DrasiLib integration tests: continuous queries and their results.

#[path = "../support/mod.rs"]
mod support;

mod aggregate_snapshot_e2e;
mod builder_entries;
mod memory_query_provider_isolation;
mod mutation_integrity;
mod pipeline_assembly;
mod plugin_set;
mod producer_provenance;
mod queries;
mod query_codec;
mod query_configuration;
mod query_definition_wakeup;
mod query_factory_registration;
mod query_faults;
mod query_input_ports;
mod query_output_wipe_e2e;
mod query_recovery;
mod query_responsiveness;
mod query_storage;
mod query_test_control;
