// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! DrasiLib integration tests: component lifecycle, task execution, worker failures and graceful stop.

#[path = "../support/mod.rs"]
mod support;

mod application_reaction_lifecycle;
mod component_object_lifecycle;
mod failure_policy;
mod graceful_stop;
mod runtime_lifecycle;
mod task_execution;
mod worker_failures;
