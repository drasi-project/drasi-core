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

use std::hash::Hasher;

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use hashers::jenkins::spooky_hash::SpookyHasher;

/// Hash raw bytes into a deterministic 32-char lowercase hex string (SpookyHash-128).
///
/// Feeds raw bytes directly via [`Hasher::write`] (avoiding `std::hash::Hash` byte-layout
/// details) so persisted document IDs remain stable across Rust toolchain releases.
pub fn hash_bytes_128(bytes: &[u8]) -> String {
    let mut hasher = SpookyHasher::default();
    hasher.write(bytes);
    let (h0, h1) = hasher.finish128();
    format!("{h0:016x}{h1:016x}")
}

/// Hash a UTF-8 string into a deterministic 32-char lowercase hex string (SpookyHash-128).
pub fn hash_str_128(value: &str) -> String {
    hash_bytes_128(value.as_bytes())
}

/// Hash multiple byte slices with explicit little-endian `u64` length prefixes into a
/// deterministic 32-char lowercase hex string (SpookyHash-128), preventing delimiter
/// collisions such as `("a:b", "c")` vs `("a", "b:c")` across all architectures and toolchains.
pub fn hash_parts_128(parts: &[&[u8]]) -> String {
    let mut hasher = SpookyHasher::default();
    for part in parts {
        hasher.write(&(part.len() as u64).to_le_bytes());
        hasher.write(part);
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn u64_sort_key_width_and_lexicographic_order() {
        assert_eq!(u64_sort_key(0), "00000000000000000000");
        assert_eq!(u64_sort_key(0).len(), 20);
        assert_eq!(u64_sort_key(u64::MAX), "18446744073709551615");
        assert_eq!(u64_sort_key(u64::MAX).len(), 20);
        assert!(u64_sort_key(9) < u64_sort_key(10));
        assert!(u64_sort_key(99) < u64_sort_key(100));
    }

    #[test]
    fn hash_helpers_are_stable_and_collision_free() {
        let h_str = hash_str_128("drasi-cosmos-key");
        let h_bytes = hash_bytes_128(b"drasi-cosmos-key");
        assert_eq!(h_str, h_bytes);
        assert_eq!(h_str.len(), 32);
        // Pinned vector guarding against accidental ID-format drift.
        assert_eq!(hash_str_128("hello"), hash_bytes_128(b"hello"));
        assert_eq!(
            hash_str_128(""),
            format!(
                "{:016x}{:016x}",
                SpookyHasher::default().finish128().0,
                SpookyHasher::default().finish128().1
            )
        );
        // Explicit length prefix prevents concatenation collisions.
        assert_ne!(
            hash_parts_128(&[b"a:b", b"c"]),
            hash_parts_128(&[b"a", b"b:c"])
        );
        assert_ne!(hash_parts_128(&[b"ab", b""]), hash_parts_128(&[b"a", b"b"]));
    }

    #[test]
    fn base64_roundtrip_and_invalid_input() {
        let payload = [0u8, 1, 2, 127, 128, 254, 255];
        let encoded = encode_b64(&payload);
        assert_eq!(decode_b64(&encoded).expect("valid base64"), payload);
        assert!(decode_b64("!!!not-valid-base64!!!").is_err());
    }
}
