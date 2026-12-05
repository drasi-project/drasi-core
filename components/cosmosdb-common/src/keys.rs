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

//! Cosmos DB safe key hashing, sort-key formatting, and base64 encoding helpers.

use std::hash::Hash;

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use hashers::jenkins::spooky_hash::SpookyHasher;

/// Hash a string into a deterministic 32-char lowercase hex string (SpookyHash-128).
pub fn hash_str_128(value: &str) -> String {
    let mut hasher = SpookyHasher::default();
    value.hash(&mut hasher);
    let (h0, h1) = hasher.finish128();
    format!("{h0:016x}{h1:016x}")
}

/// Hash a byte slice into a deterministic 32-char lowercase hex string (SpookyHash-128).
pub fn hash_bytes_128(bytes: &[u8]) -> String {
    let mut hasher = SpookyHasher::default();
    bytes.hash(&mut hasher);
    let (h0, h1) = hasher.finish128();
    format!("{h0:016x}{h1:016x}")
}

/// Format a `u64` as a fixed-width 20-digit zero-padded decimal string so
/// lexicographic string ordering matches numeric `u64` ordering across `0..=u64::MAX`.
pub fn u64_sort_key(value: u64) -> String {
    format!("{value:020}")
}

/// Encode bytes using standard base64.
pub fn encode_b64(bytes: &[u8]) -> String {
    BASE64.encode(bytes)
}

/// Decode standard base64 into raw bytes.
pub fn decode_b64(encoded: &str) -> Result<Vec<u8>, base64::DecodeError> {
    BASE64.decode(encoded)
}
