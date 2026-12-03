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

//! Component logs, tracing integration and bounded lifecycle-event history.
//!
//! These utilities observe components; they do not own component membership,
//! processing or lifecycle.

#[cfg(test)]
#[cfg(feature = "otel-context")]
mod async_tests;
mod bootstrap;
mod component_log;
mod detail_metrics;
mod event_history;
mod handled_branch;
mod log_runtime;
#[cfg(test)]
mod metric_tests;
mod operations;
mod plugin_spans;
mod plugin_telemetry;
mod query_transaction;
mod queues;
mod telemetry;
mod tracing_layer;
mod worker;

pub use bootstrap::{BootstrapTrace, SnapshotRead};
pub use component_log::{
    ComponentLogBinding, ComponentLogKey, ComponentLogRegistry, LogLevel, LogMessage, LogMetadata,
    DEFAULT_LOG_CHANNEL_CAPACITY, DEFAULT_MAX_LOGS_PER_COMPONENT,
};
pub(crate) use detail_metrics::*;
pub use event_history::{
    ComponentEventHistory, DEFAULT_EVENT_CHANNEL_CAPACITY, DEFAULT_MAX_EVENTS_PER_COMPONENT,
};
pub use log_runtime::{
    default_log_level, get_or_init_global_registry, init_component_logging,
    init_default_subscriber, ComponentLogRuntime, LogCaptureLosses, LogPolicy, LoggingError,
    LoggingResult, DEFAULT_CAPTURE_CAPACITY, PLUGIN_LOG_TARGET,
};
pub(crate) use operations::*;
pub use plugin_spans::{PluginSpanCollector, PluginTelemetryError};
pub use query_transaction::QueryTransactionScope;
pub use queues::QueueObservations;
pub(crate) use queues::{discarded_pending, pending_depth, QueueBinding};
// The telemetry contract (`drasi_contracts::telemetry`, with its facade)
// is part of DrasiLib's observability API for embedders.
pub use telemetry::*;
pub use tracing_layer::ComponentLogLayer;
pub use worker::{ReactionInput, ReactionWork, WorkerObservation, WorkerTelemetry};
