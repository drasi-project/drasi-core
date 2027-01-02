// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Tests a component in the real Computation Graph.
//!
//! A [`TestGraph`] is an instance of DrasiLib in the memory of the test. It carries data
//! between the component under test and test components, whose [`Script`] says how each hook
//! and each step ends and records every call.
//!
//! ```
//! use drasi_test_graph::prelude::*;
//!
//! /// Passes on each order of at least `min`.
//! #[derive(Settings)]
//! struct AtLeast {
//!     min: f64,
//! }
//!
//! #[component("example/at-least")]
//! impl ContinuousModel for AtLeast {
//!     fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
//!         ports.input("in");
//!         ports.output("out");
//!         Ok(())
//!     }
//!
//!     async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
//!         let is_big = |order: &&Change| order.number("total").is_some_and(|it| it >= self.min);
//!         let big: Changes = record.changes().iter().filter(is_big).cloned().collect();
//!         step.push("out", big)?;
//!         Ok(())
//!     }
//! }
//!
//! fn order(id: &str, total: i64) -> Change {
//!     Change::insert(Node::new("Order", id).set("total", total))
//! }
//!
//! # #[tokio::main]
//! # async fn main() -> Result<()> {
//! let graph = TestGraph::of::<AtLeast>(json!({ "min": 100.0 })).await?;
//! graph.send("in", order("1", 250)).await?;
//! graph.send("in", order("2", 20)).await?;
//! graph.settled().await?;
//! assert_eq!(graph.sent("out"), [order("1", 250)]);
//! # Ok(())
//! # }
//! ```
//!
//! # The test components
//!
//! [`TestGraph::of`] puts a test source on each IN port and a test reaction on each OUT
//! port. A larger graph is a definition ([`TestGraph::from_yaml`]), and any component of it
//! can be a test component:
//!
//! | Kind | What it does without a script |
//! |---|---|
//! | `test.source/scripted` | sends what the test sends through it, from the port `out` |
//! | `test.continuous-model/scripted` | passes on each record, from the port `in` to the port `out` |
//! | `test.reaction/scripted` | takes each record, from the port `in` |
//! | `test.bootstrap-provider/scripted` | gives no starting data |
//! | `test.state-store/scripted` | stores each write of a logged graph at once, and keeps them over a restart |
//!
//! ```
//! use drasi_test_graph::prelude::*;
//!
//! # #[tokio::main]
//! # async fn main() -> Result<()> {
//! let graph = TestGraph::from_yaml(
//!     "
//! version: 1
//! sources:   { orders: { kind: test.source/scripted } }
//! reactions: { audit: { kind: test.reaction/scripted, inputs: [orders] } }
//! ",
//! )
//! .await?;
//! graph.script("audit").fail_step(2, Error::permanent("the disk is gone"));
//! for id in ["1", "2", "3"] {
//!     graph.send("orders", Change::insert(Node::new("Order", id))).await?;
//! }
//! graph.settled().await?;
//! assert_eq!(graph.sent("audit").len(), 1);
//! let audit = graph.core().component("audit").await?;
//! assert_eq!(audit.state, LifecycleState::Failed);
//! # Ok(())
//! # }
//! ```
//!
//! # A logged graph
//!
//! With [`Setup::logged`] the graph stores each step of every component in the test store
//! `disk`. [`TestGraph::restart`] ends the instance and begins the next one on what the store
//! has, also after a crash that the script of `disk` plays.
//!
//! Nothing goes on after a crash, so each wait of the [`TestGraph`] ends with an error at once.
//! A component has to be right whichever write is the last one. A test sees that when it runs
//! its script once for each write: with `crash_at_write(1)`, then with `crash_at_write(2)`, and
//! so on until [`Script::writes`] says that a run has fewer writes. The old objects get their
//! hooks also after a crash, so a test does not show what a component loses that it does only in
//! `stop` or `dispose`.
//!
//! # The time
//!
//! The Graph Time begins at [`BEGINNING`] and moves only when the test moves it
//! ([`TestGraph::set_graph_time`], [`TestGraph::advance`]), so no test depends on the day or
//! on the speed of the machine. What waits for a time waits until the test moves it: a
//! notice, and a record that a join holds back for `reorderWindowMs`.
//!
//! The time of the runtime is not touched: a `sleep` in a component, such as one in the
//! `run` of a source, takes its time.
#![cfg_attr(
    not(test),
    warn(
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented,
        clippy::undocumented_unsafe_blocks,
        clippy::print_stderr
    )
)]
#![warn(missing_docs, unreachable_pub)]

mod clock;
mod graph;
mod sent;
mod setup;
mod stores;

pub use clock::BEGINNING;
pub use drasi_scripted_components::{Call, Gate, Hook, Keep, Outcome, Script, With, WAIT};
pub use graph::TestGraph;
pub use sent::Sent;
pub use setup::{Setup, UNDER_TEST};

/// What a test of a component needs: the graph, the scripts, and the component contract.
pub mod prelude {
    pub use crate::{Gate, Hook, Keep, Outcome, Script, Sent, TestGraph};
    pub use drasi_contracts::contract::prelude::*;
    pub use drasi_lib::graph::LifecycleState;
    pub use serde_json::json;
}
