// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The tests of the flow core: the runs of the model replayed on it, the
//! table of actions compared with the model's text, and a test for each rule.
//! The properties of the models are checked after every step of those runs and
//! of random scripts.

mod actions;
mod changes;
mod in_place;
mod joint_run;
mod logged;
mod logged_begins;
mod logged_changes;
mod logged_run;
mod logged_states;
mod model_run;
mod properties;
mod random_scripts;
mod random_states;
mod replay;
mod rules;
mod states;
mod store;
mod view;
mod watch;
mod who_leaves;
mod writes;
