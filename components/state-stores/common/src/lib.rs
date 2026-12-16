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

//! Code shared by Drasi's external state stores (`drasi-state-store-rocksdb` and
//! `drasi-state-store-garnet`).
//!
//! [`storage_models`] defines the protobuf messages both backends persist for
//! element, value and accumulator data. Their encoding is a stored format:
//! changing a tag, a field type or the nested binary encoding breaks existing
//! databases. [`storage_keys`] reads an owner back from the storage key that
//! names its partition, for both backends' inventories.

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
pub mod storage_keys;
pub mod storage_models;

use std::hash::{Hash, Hasher};

use drasi_core::{
    hashing::SpookyHasher,
    interface::{ResultKey, ResultOwner},
};

/// The hash under which both backends store an owner's accumulator `key`.
/// It is part of the stored format: changing it breaks existing databases.
pub fn result_set_id(owner: &ResultOwner, key: &ResultKey) -> u64 {
    let mut hasher = SpookyHasher::default();
    owner.hash(&mut hasher);
    key.hash(&mut hasher);
    hasher.finish()
}
