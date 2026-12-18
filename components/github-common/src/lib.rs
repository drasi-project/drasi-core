// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the GitHub plugins share.
//!
//! - [`model`] and [`ids`]: the GitHub domain model, its labels and element
//!   IDs. The source and its bootstrap provider both produce graph elements
//!   through them, so a snapshot and the live stream always agree. See the
//!   [domain model contract](https://github.com/drasi-project/drasi-core/blob/main-cg/components/github-common/DOMAIN-MODEL.md).
//! - [`rest`]: a REST client that pins the API version, follows pagination up
//!   to a limit, and tells a transient failure (connection loss, a 5xx, a 429
//!   or a rate-limited 403) from a refusal. It also runs GraphQL queries,
//!   classified the same way.
//! - [`auth`]: access tokens for a request's repository: a fixed token (a
//!   fine-grained personal access token), a GitHub App's installation tokens,
//!   or the Host's credential service.
//! - [`webhook`]: webhook signature verification (`X-Hub-Signature-256`,
//!   compared in constant time) and the delivery headers.
//! - [`reader`]: reads the current state of GitHub objects and repositories
//!   into the domain model.
//! - [`repository`]: repository names (`owner/name`) and the selectors a
//!   configuration lists (`owner/name` or `owner/*`).
//! - [`schema`]: the domain model's data schema, which the source publishes.
//! - [`coordination_protocol`] and [`element_identity`]: what pairs the
//!   source with its bootstrap provider.
//!
//! With the `test-support` feature, `testing` provides an in-process fake of
//! GitHub's REST and GraphQL API and webhook deliveries.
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

pub mod auth;
pub mod ids;
pub mod model;
pub mod reader;
pub mod repository;
pub mod rest;
pub mod schema;
#[cfg(any(test, feature = "test-support"))]
#[allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]
pub mod testing;
pub mod webhook;

pub use auth::{AccessToken, GitHubApp, StaticToken, TokenProvider, TokenScope};
pub use repository::{RepositoryName, RepositorySelector};
pub use rest::{GitHubClient, GitHubClientOptions, GitHubError};

/// The coordination protocol the GitHub source and its paired bootstrap
/// providers (`drasi.bootstrap-provider/github-coordinated`) implement.
pub const PROTOCOL_GITHUB_COORDINATED_SNAPSHOT: &str = "drasi.protocol.github.coordinated-snapshot";

/// Version of [`PROTOCOL_GITHUB_COORDINATED_SNAPSHOT`].
pub const PROTOCOL_VERSION: u32 = 1;

/// The element identity scheme of the GitHub domain model.
pub const PROTOCOL_GITHUB_ELEMENTS: &str = "drasi.protocol.github.elements";

/// The version of the domain model's element IDs ([`ids`]).
pub const ELEMENTS_VERSION: &str = "1";

/// The coordination protocol of the GitHub source and its paired providers.
pub fn coordination_protocol() -> drasi_plugin_sdk::contracts::BootstrapProtocol {
    drasi_plugin_sdk::contracts::BootstrapProtocol::new(
        PROTOCOL_GITHUB_COORDINATED_SNAPSHOT,
        PROTOCOL_VERSION,
    )
}

/// The element identities the GitHub source and its providers produce, as
/// the graph compares them.
pub fn element_identity() -> drasi_plugin_sdk::contracts::ElementIdentity {
    drasi_plugin_sdk::contracts::ElementIdentity {
        scheme: PROTOCOL_GITHUB_ELEMENTS.into(),
        binding: ELEMENTS_VERSION.into(),
    }
}
