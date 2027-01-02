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

//! What an operator sees of a graph: the logs of its components, its metrics and its traces.
//!
//! - `component_log`, `log_runtime` and `tracing_layer`: the log lines of each component.
//! - `operations`: the calls, the times, the failures and the spans of the hooks, and the span of a
//!   request.
//! - `flow`: what moves through a component (records, steps, loads, refused pushes) with its spans,
//!   and once a second what goes up and down.
//! - `worker`, `plugin_telemetry` and `plugin_spans`: what the code of a component reports itself.
//! - `telemetry`: the settings, and what the others share.
//!
//! All of this observes the components. It changes nothing of what they do, and no failure of it
//! stops one.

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

pub use component_log::{ComponentLogKey, ComponentLogRegistry, LogLevel, LogMessage, LogMetadata};
pub(crate) use flow::{FlowCounters, GaugeTask};
pub(crate) use log_runtime::get_or_init_global_registry;
use log_runtime::PLUGIN_LOG_TARGET;
pub use log_runtime::{
    init_default_subscriber, ComponentLogRuntime, LogCaptureLosses, LogPolicy, LoggingError,
    LoggingResult,
};
pub(crate) use operations::*;
pub use plugin_spans::{PluginSpanCollector, PluginTelemetryError};
// The telemetry contract (`drasi_contracts::telemetry`, with its facade)
// is part of DrasiLib's observability API for embedders.
pub use telemetry::*;
use tracing_layer::ComponentLogLayer;
pub use worker::{ReactionWork, WorkerObservation, WorkerTelemetry};
