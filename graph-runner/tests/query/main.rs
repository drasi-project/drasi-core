// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The real Continuous Query in the real runner, with scripted components around it:
//! `orders` and `customers` are sources, `big-orders` and `rush-orders` are queries,
//! and `email` and `audit` are reactions. But for `volume`, no wait takes real time.

mod delayed_work;
mod graph;
/// The controller, as the tests of the runner play it.
#[path = "../runner/host.rs"]
#[allow(dead_code)]
mod host;
mod index_store;
mod restart;
mod rows;
mod slow_reader;
mod start;
mod volume;
mod whole_steps;
