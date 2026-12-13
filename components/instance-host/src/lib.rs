// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A host process for DrasiLib instances, and the supervisor that runs child
//! instances as owned processes.
//!
//! [`main_entry`] runs the same executable at any level of an instance
//! hierarchy: it reads a [`HostConfig`] manifest, builds the instance from the
//! manifest's graph definition with the manifest's plugins and providers, and
//! serves a local control channel ([`ControlClient`]). The supervisor
//! component (`drasi.host/local-child`, [`SupervisorFactory`]) starts and
//! stops child instances, each from a nested definition the child compiles.
//! Process supervision is a portless service; data flows only through
//! separately configured components, such as the bridge source and reaction.
//! Hosting child processes requires Unix.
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
mod platform;
#[cfg(unix)]
pub mod protocol;
pub mod resources;
#[cfg(unix)]
mod state;
#[cfg(unix)]
pub mod supervisor;
#[cfg(not(unix))]
mod unsupported;

pub use config::{HostConfig, RuntimeBudget, StopStage};
#[cfg(unix)]
pub use host::{run, HostObservation, HostPhase};
#[cfg(unix)]
pub use protocol::{ControlClient, ControlCommand, ControlReply, Credentials, OperationStatus};
pub use resources::InstanceResources;
#[cfg(unix)]
pub use supervisor::{
    ChildObservation, ChildPhase, ChildSupervisor, ChildSupervisorResource, SupervisorFactory,
};
#[cfg(not(unix))]
pub use unsupported::SupervisorFactory;

/// Returns the component factories this crate provides: the supervisor.
///
/// Its `owner` slot is bound to the graph's `childSupervisor` entry, which
/// an embedding host resolves with
/// [`InstanceResources::with_child_supervisor`]; no process-global owner is
/// created.
pub fn factories() -> Vec<std::sync::Arc<dyn drasi_lib::graph::ComponentFactory>> {
    vec![std::sync::Arc::new(SupervisorFactory::default())]
}

/// The version of the local control protocol.
pub const CONTROL_VERSION: u32 = 1;
/// The factory kind of the child-instance supervisor.
pub const HOST_LOCAL_CHILD: &str = "drasi.host/local-child";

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
