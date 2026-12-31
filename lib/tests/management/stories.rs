// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The 17 stories of `lib/spec/background/tutorial-stories.md`, each as a program that
//! uses DrasiLib would do it: the graph is a definition file under
//! `lib/tests/fixtures/stories/`, and each step is a call of `DrasiLib`.
//!
//! An outside system is not there. Its source is the scripted source, with a
//! [`host::Database`] behind it, or the input of the program. A reaction that prints is
//! the scripted reaction, and a dashboard is a results view.

mod host;

mod building_comfort;
mod curbside_pickup;
mod getting_started;
mod high_risk_containers;
mod no_tutorial;
mod trading;
