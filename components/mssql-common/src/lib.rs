// Copyright 2025 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Shared SQL Server connection, mapping and command helpers.
//!
//! This crate contains the client connection, change-data-capture engine and
//! type conversion shared by SQL Server sources and bootstrap providers. The
//! `storedproc` feature also exposes the stored-procedure reaction's
//! rendering, routing, parameter binding and session. These use shared value
//! types and contracts, not a query engine or component runtime. Select
//! `native-tls` (default) or `rustls` for connections.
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
pub mod decoder;
pub mod lsn;
pub mod types;

pub mod client;

pub mod capture;

#[cfg(feature = "storedproc")]
pub mod storedproc;

// Re-export main types
pub use lsn::Lsn;
pub use types::{extract_column_value, value_to_string};
