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

//! MySQL code shared by the MySQL source and bootstrap plugins.
//!
//! This crate contains the binlog replication engine and the shared
//! configuration ([`capture`]), row-event decoding ([`decoder`]), key
//! formatting ([`keys`]), identifier validation ([`identifiers`]) and
//! value-formatting helpers ([`types`]) used by both `drasi-source-mysql` and
//! `drasi-bootstrap-provider-mysql`. The `storedproc` feature adds the
//! stored-procedure reaction's connection and session (`storedproc`).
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
#[doc(hidden)]
pub mod capture;
pub mod decoder;
pub mod identifiers;
pub mod keys;
#[cfg(feature = "storedproc")]
pub mod storedproc;
pub mod types;

// Re-export main types
pub use drasi_contracts::TableKey;
pub use identifiers::is_valid_identifier;
pub use keys::{escape_identifier, format_value_for_key, quote_identifier};
pub use types::{
    canonicalize_json_text, enum_label, format_datetime, format_time, format_timestamp_epoch,
    normalize_time_text, parse_fractional_to_micros, parse_timestamp_epoch_text, set_labels,
};
