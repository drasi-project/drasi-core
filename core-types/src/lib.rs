// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The shared value and identity types of Drasi: graph elements and source
//! changes, the values query expressions evaluate to and their lossless data
//! form, component and storage identities, source schemas, the index and store
//! interfaces providers implement, and storage durability declarations.
//!
//! There is no query evaluator, language parser, storage backend or runtime
//! here. Plugins reach this crate as `drasi_plugin_sdk::types`.

#![warn(unreachable_pub)]
#![warn(missing_docs)]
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
/// Component, name and stream identities.
pub mod component_identity;
pub mod data_value;
pub mod evaluation;
pub mod interface;
/// Graph elements, their values and source changes.
pub mod models;
pub mod profiling;
/// Query rows, row changes and `MATCH` slot graphs.
pub mod query;
pub mod schema;
pub mod storage_identity;
pub mod sync;

/// This crate's package version, published as the core version in plugin build
/// provenance.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub use component_identity::{ComponentId, ComponentIdentityError, ComponentName, StreamId};
pub use storage_identity::{CheckpointKey, OutputPartition, StorageScope, StorePartition};
