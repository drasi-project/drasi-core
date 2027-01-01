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

//! Component logs and tracing integration.
//!
//! These utilities observe components; they do not own component membership,
//! processing or lifecycle.

mod component_log;
mod flow;
mod log_runtime;
mod operations;
mod plugin_spans;
mod plugin_telemetry;
mod telemetry;
#[cfg(test)]
mod tests;
mod tracing_layer;
mod worker;

pub use component_log::{
    ComponentLogKey, ComponentLogRegistry, LogLevel, LogMessage, LogMetadata,
    DEFAULT_LOG_CHANNEL_CAPACITY, DEFAULT_MAX_LOGS_PER_COMPONENT,
};
pub(crate) use flow::{FlowCounters, GaugeTask};
pub use log_runtime::{
    get_or_init_global_registry, init_default_subscriber, ComponentLogRuntime, LogCaptureLosses,
    LogPolicy, LoggingError, LoggingResult, DEFAULT_CAPTURE_CAPACITY, PLUGIN_LOG_TARGET,
};
pub(crate) use operations::*;
pub use plugin_spans::{PluginSpanCollector, PluginTelemetryError};
// The telemetry contract (`drasi_contracts::telemetry`, with its facade)
// is part of DrasiLib's observability API for embedders.
pub use telemetry::*;
pub use tracing_layer::ComponentLogLayer;
pub use worker::{ReactionWork, WorkerObservation, WorkerTelemetry};
