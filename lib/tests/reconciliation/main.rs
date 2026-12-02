// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! DrasiLib integration tests: the controller, reconciliation, deployment, deferred dependencies and resources.

#[path = "../support/mod.rs"]
mod support;

mod addition_control;
mod controller;
mod deferred_dependencies;
mod deployment;
mod reconciliation;
mod resource_dependencies;
mod resource_observation;
