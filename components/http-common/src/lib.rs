// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! HTTP source message definitions and conversion shared by the HTTP plugins. This crate contains no listener, component factory or plugin SDK.
#![warn(unreachable_pub)]

#[cfg(feature = "adaptive")]
pub mod adaptive_batcher;
#[cfg(feature = "bootstrap")]
pub mod bootstrap;
#[cfg(feature = "client")]
pub mod client;
#[cfg(any(feature = "bootstrap", feature = "webhook"))]
pub mod content;
mod models;
#[cfg(feature = "reaction")]
pub mod reaction;
#[cfg(any(feature = "bootstrap", feature = "webhook"))]
pub mod template;
pub mod time;
#[cfg(feature = "webhook")]
pub mod webhook;

pub use models::{convert_http_to_source_change, HttpElement, HttpSourceChange};
