// Copyright 2026 The Drasi Authors.
// SPDX-License-Identifier: Apache-2.0

//! Shared Kubernetes discovery, connectivity and graph mapping for the
//! Kubernetes source and snapshot provider.
//!
//! The source and the provider must produce identical elements for the same
//! Kubernetes object, so everything that decides element identity and shape
//! lives here and nowhere else:
//!
//! - [`config`]: the selection and mapping options both components publish
//!   and parse, and the element identity the graph compares when a provider
//!   is connected to a source;
//! - [`mapping`]: element IDs, labels, properties and `OWNS` relations;
//! - [`targets`]: resolving configured `apiVersion`/`kind` pairs through API
//!   discovery into concrete list/watch targets;
//! - [`access`] and [`errors`]: RBAC preflight and the fatal/transient
//!   classification of API failures;
//! - [`clock`]: the observation clock that stamps every element.
//!
//! This crate registers no factories.
#![warn(unreachable_pub)]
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

pub mod access;
pub mod client;
pub mod clock;
pub mod config;
pub mod errors;
pub mod mapping;
mod properties;
pub mod targets;
#[cfg(feature = "test-support")]
pub mod testing;

pub use client::{ClientProvider, ConnectionConfig, DefaultClientProvider, SharedClientProvider};
pub use config::{NamespaceScope, ResourceSpec, Selection};
pub use errors::ApiFailure;
pub use mapping::{Mapper, MappingOptions, Owner, OWNS};
pub use targets::Target;
