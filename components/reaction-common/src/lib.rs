// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Reaction configuration and rendering shared by the reaction plugins.
#![warn(unreachable_pub)]

pub mod config;
pub mod templates;

#[cfg(feature = "sse")]
pub mod sse;

pub use config::AdaptiveBatchConfig;
pub use templates::{
    input_alias, input_aliases, OperationType, QueryConfig, TemplateRouting, TemplateSpec,
};
