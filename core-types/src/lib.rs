// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Shared graph elements, result values and failure-survival descriptions.
//! There is no query evaluator, language parser, storage backend or runtime here.

pub mod component_identity;
pub mod data_value;
pub mod evaluation;
pub mod interface;
pub mod models;
pub mod profiling;
pub mod query;
pub mod schema;
pub mod storage_identity;
pub mod sync;

/// This crate's package version, published as the core version in plugin build
/// provenance.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub use component_identity::{ComponentId, ComponentIdentityError, ComponentName, StreamId};
pub use storage_identity::{CheckpointKey, OutputPartition, StorageScope, StorePartition};
