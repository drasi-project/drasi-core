// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Host services a plugin component reaches through its context: admission,
//! durable component state, source progress, scheduling, the processing and
//! source transactions, and output snapshots.

pub(crate) mod admission;
pub(crate) mod component_state;
pub(crate) mod output_snapshots;
pub(crate) mod processing;
pub(crate) mod progress;
pub(crate) mod scheduling;
pub(crate) mod transaction;
