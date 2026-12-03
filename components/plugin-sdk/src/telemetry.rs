// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Shared scoped telemetry APIs for static and components, and the plugin
//! side of the telemetry and logging bridge.

pub(crate) mod bridge;
pub(crate) mod capture;

pub use bridge::plugin_telemetry_losses;
pub use drasi_contracts::telemetry::facade::*;
pub use drasi_contracts::telemetry::*;
pub use metrics::{Counter, Gauge, Histogram, Recorder};
