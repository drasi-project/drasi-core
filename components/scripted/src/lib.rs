// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Scripted test components for a Computation Graph.
//!
//! Each component does what the script of a test says, and records every
//! call that the graph makes. They are written against the component
//! contract (`drasi_contracts::contract`) and need nothing else, so the tests
//! of the graph and the tests of a plugin use the same components.
//!
//! A test writes the script of a component by its name, and reads there what
//! the graph did. [`Scripts`] has the scripts of one instance, and [`Script`]
//! has every line that a script can have. This is one whole test, of a component
//! without a graph:
//!
//! ```
//! use drasi_contracts::contract::{prelude::*, testing::LoneComponent};
//! use drasi_scripted_components::{Hook, ScriptedReaction, Scripts};
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<()> {
//! let scripts = Scripts::new();
//! let audit = scripts.script("audit");
//! audit.fail_step(2, Error::retryable("no answer"));
//!
//! let settings = serde_json::json!({});
//! let mut lone =
//!     LoneComponent::named::<ScriptedReaction>(scripts.instance(), "audit", settings)?;
//! lone.start().await?;
//! // A change without a time would get the Graph Time of the test, which is 0.
//! let order = |id: &str| Change::insert(Node::new("Order", id)).at(SourceTime::default());
//! lone.step("in", order("1")).await?;
//! assert!(lone.step("in", order("2")).await.is_err());
//!
//! assert_eq!(audit.received(), [order("1")]);
//! let hooks = [(Hook::Build, 1), (Hook::Initialize, 1), (Hook::Start, 1)];
//! assert_eq!(audit.hooks(), hooks);
//! # Ok(())
//! # }
//! ```
//!
//! In a graph, the entry of a component has the kind `test.<role>/scripted`, and
//! names no script.
//!
//! [`ScriptedStateStore`] is a state store for the tests of a logged graph. Its script
//! makes a chosen write fail, ends the process at one, and holds the store back, so
//! that a test sees what the graph does then and what it finds after a restart. DrasiLib
//! takes it as any other state store, and gets the log store from it.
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

mod bootstrap_provider;
mod call;
mod continuous_model;
mod kept;
mod object;
mod outcome;
mod reaction;
mod script;
mod scripts;
mod settings;
mod source;
mod state_store;
mod world;

pub use bootstrap_provider::ScriptedBootstrapProvider;
pub use call::{Call, Hook, With};
pub use continuous_model::ScriptedModel;
pub use outcome::{Gate, Outcome};
pub use reaction::ScriptedReaction;
pub use script::{Keep, Script};
pub use scripts::{Scripts, WAIT};
pub use settings::ScriptedSettings;
pub use source::ScriptedSource;
pub use state_store::ScriptedStateStore;
