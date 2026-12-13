// Copyright 2026 The Drasi Authors.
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

//! Redb-based configuration store for managed DrasiLib instances.
//!
//! [`RedbConfigurationStore`] is a transactional, encrypted desired-state store
//! for DrasiLib management. One cloned store supports multiple instance IDs.
//! The application supplies an external encryption key; definitions, journal
//! entries, receipts and snapshots are protected, and commits use immediate
//! durability.
//!
//! Each accepted configuration change is written as an immutable journal entry
//! in the transaction that stores the target definition and the receipt, and
//! every entry is kept. Accepted component-update plans and operation
//! identities are the planned updates of those entries; they survive receipt
//! expiry and are complete once an exact, revision-checked completion
//! acknowledgment marks them. Completion does not rewrite journal entries,
//! retry receipts or saved snapshots. Configuration formats 11 (indefinite
//! receipts) and 12 (opt-in receipt expiry) include this journal; other formats
//! are rejected without migration or deletion of existing records.
//!
//! ```no_run
//! use drasi_config_store_redb::RedbConfigurationStore;
//! use std::sync::Arc;
//!
//! # fn main() -> anyhow::Result<()> {
//! # let key = [0u8; 32];
//! // `key` comes from outside the database, for example a secret store.
//! let store = Arc::new(RedbConfigurationStore::new("configuration.redb", key)?);
//! # Ok(())
//! # }
//! ```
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
mod configuration;

pub use configuration::{ConfigurationStoreOptions, RedbConfigurationStore};
