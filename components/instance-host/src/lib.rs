// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A host process for DrasiLib instances, and the supervisor that runs the
//! child instances of isolation groups as owned processes.
//!
//! [`main_entry`] runs the same executable for an instance and for each of
//! its children: it reads a [`HostConfig`] manifest, builds the instance from
//! the manifest's graph definition with the manifest's plugins and
//! providers, and serves a local control channel ([`ControlClient`]). The
//! components of an isolation group (4.6) run in a child instance the host
//! starts and supervises ([`ChildInstances`]); the parent sends each child
//! its share of the one configuration, and data crosses between them through
//! the bridge source and reaction DrasiLib generates. Hosting child
//! processes requires Unix.
#![warn(unreachable_pub)]
// No panics in library code (see the root AGENTS.md); test code is exempt.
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
pub mod config;
#[cfg(unix)]
mod host;
#[cfg(unix)]
pub mod isolation;
#[cfg(unix)]
mod platform;
#[cfg(unix)]
pub mod protocol;
pub mod resources;
#[cfg(unix)]
mod state;
#[cfg(unix)]
pub mod supervisor;

pub use config::{HostConfig, RuntimeBudget, StopStage};
#[cfg(unix)]
pub use host::{run, HostObservation, HostPhase};
#[cfg(unix)]
pub use isolation::ChildInstances;
#[cfg(unix)]
pub use protocol::{ControlClient, ControlCommand, ControlReply, Credentials, OperationStatus};
pub use resources::InstanceResources;
#[cfg(unix)]
pub use supervisor::{ChildEnvironment, ChildObservation, ChildPhase, ChildSupervisor};

/// The version of the local control protocol.
pub const CONTROL_VERSION: u32 = 2;

/// Runs the instance host, parsing the process's command line; the same
/// executable runs at any level of an instance hierarchy.
///
/// # Errors
///
/// Returns an error for invalid arguments or a failed host, and always on
/// platforms other than Unix.
pub fn main_entry() -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        host::main_entry()
    }
    #[cfg(not(unix))]
    {
        anyhow::bail!("owned local instance hosting currently requires Unix lifetime pipes and process groups")
    }
}
