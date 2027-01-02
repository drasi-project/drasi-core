// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The tests of the runner. `orders` is a source, `big-orders` a continuous
//! model, and `email` and `audit` are reactions. `joined` reads `left` and
//! `right`. A test plays the controller
//! with [`host::Host`], and no wait in it takes real time.

mod author;
mod begins_from_store;
mod busy;
mod changes;
mod data_stays;
mod edges;
mod end;
mod exchange;
mod exchange_logged;
mod failure;
mod fit;
mod follows;
mod host;
mod idle;
mod index;
mod join;
mod life;
mod line;
mod loads_logged;
mod logged;
mod notices;
mod object;
mod observed;
mod one_write;
mod process;
mod replan;
mod scope;
mod sender;
mod sender_back;
mod slow_reader;
mod start;
mod store;
mod switch;
mod together;
mod transforms;
mod turns;
mod wakes;
mod watch;
