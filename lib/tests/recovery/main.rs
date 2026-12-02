// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! DrasiLib integration tests: bootstrap, input progress and consumer recovery.

#[path = "../support/mod.rs"]
mod support;

mod bootstrap_binding;
mod bootstrap_failure_e2e;
mod consumer_recovery;
mod graph_bootstrap;
mod input_progress;
mod recovery_contracts;
mod source_progress_record;
