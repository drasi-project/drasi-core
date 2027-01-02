// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! DrasiLib integration tests: logs, metrics, traces and telemetry.

#[path = "../support/mod.rs"]
mod support;

mod asynchronous_observability;
mod data_flow;
mod data_flow_spans;
mod execution_context;
mod flow_counters;
mod graph_observability;
mod metrics_e2e;
mod observability_foundations;
mod plugin_telemetry;
