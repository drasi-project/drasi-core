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

//! Deterministic, Cosmos-DB-safe document IDs and order-preserving sort keys.
//!
//! Cosmos DB forbids `/`, `\`, `?`, `#` in item `id` values and enforces a
//! length limit (255 characters for broad compatibility across the service and
//! emulators). Arbitrary Drasi `source_id`, `element_id`, and join property
//! values are hashed with SpookyHash-128 so every generated document ID is
//! short, ASCII-safe, and deterministic.

use std::hash::{Hash, Hasher};

use drasi_core::models::ElementReference;
use hashers::jenkins::spooky_hash::SpookyHasher;
use ordered_float::OrderedFloat;

use crate::storage_models::{StoredElementReference, StoredValue};

/// Hash two string components with length prefixes into a 32-char lowercase hex string.
pub(crate) fn hash_element_ref_parts(source_id: &str, element_id: &str) -> String {
    let mut hasher = SpookyHasher::default();
    source_id.len().hash(&mut hasher);
    source_id.hash(&mut hasher);
    element_id.len().hash(&mut hasher);
    element_id.hash(&mut hasher);
    let (h0, h1) = hasher.finish128();
    format!("{h0:016x}{h1:016x}")
}

pub(crate) fn hash_element_ref(element_ref: &ElementReference) -> String {
    hash_element_ref_parts(
        element_ref.source_id.as_ref(),
        element_ref.element_id.as_ref(),
    )
}

pub(crate) fn hash_stored_element_ref(element_ref: &StoredElementReference) -> String {
    hash_element_ref_parts(&element_ref.source_id, &element_ref.element_id)
}

pub(crate) fn hash_str_128(value: &str) -> String {
    let mut hasher = SpookyHasher::default();
    value.hash(&mut hasher);
    let (h0, h1) = hasher.finish128();
    format!("{h0:016x}{h1:016x}")
}

pub(crate) fn hash_bytes_128(bytes: &[u8]) -> String {
    let mut hasher = SpookyHasher::default();
    bytes.hash(&mut hasher);
    let (h0, h1) = hasher.finish128();
    format!("{h0:016x}{h1:016x}")
}

pub(crate) fn hash_partial_join_key(
    join_label: &str,
    field_value: &StoredValue,
    label: &str,
    property: &str,
) -> String {
    let mut hasher = SpookyHasher::default();
    join_label.len().hash(&mut hasher);
    join_label.hash(&mut hasher);
    field_value.hash(&mut hasher);
    label.len().hash(&mut hasher);
    label.hash(&mut hasher);
    property.len().hash(&mut hasher);
    property.hash(&mut hasher);
    let (h0, h1) = hasher.finish128();
    format!("{h0:016x}{h1:016x}")
}

/// Format a `u64` as a fixed-width 20-digit zero-padded decimal string so
/// lexicographic string ordering in Cosmos DB matches numeric `u64` ordering
/// across the full `0..=u64::MAX` range (avoiding IEEE-754 `2^53` precision loss).
pub(crate) fn u64_sort_key(value: u64) -> String {
    format!("{value:020}")
}

/// Encode an `OrderedFloat<f64>` into a 16-character lowercase hex string whose
/// lexicographic order matches `OrderedFloat<f64>::cmp` for all values:
/// `-inf < negative < (-0.0 == +0.0) < positive < +inf < NaN`.
pub(crate) fn f64_sort_key(value: OrderedFloat<f64>) -> String {
    let ordered = if value.is_nan() {
        u64::MAX
    } else {
        // Normalize -0.0 to +0.0 because OrderedFloat(-0.0) == OrderedFloat(0.0).
        let normalized = if value.0 == 0.0 { 0.0_f64 } else { value.0 };
        let bits = normalized.to_bits();
        if (bits & (1u64 << 63)) != 0 {
            !bits
        } else {
            bits ^ (1u64 << 63)
        }
    };
    format!("{ordered:016x}")
}

/// Decode a 16-character hex sort key produced by [`f64_sort_key`] back to `OrderedFloat<f64>`.
pub(crate) fn f64_from_sort_key(sort_key: &str) -> Option<OrderedFloat<f64>> {
    let ordered = u64::from_str_radix(sort_key, 16).ok()?;
    if ordered == u64::MAX {
        return Some(OrderedFloat(f64::NAN));
    }
    let bits = if (ordered & (1u64 << 63)) != 0 {
        ordered ^ (1u64 << 63)
    } else {
        !ordered
    };
    Some(OrderedFloat(f64::from_bits(bits)))
}

// --- Document ID builders ---

pub(crate) fn element_doc_id(element_key: &str) -> String {
    format!("el:{element_key}")
}

pub(crate) fn slot_in_doc_id(slot: usize, target_key: &str, rel_key: &str) -> String {
    format!("si:{slot}:{target_key}:{rel_key}")
}

pub(crate) fn slot_out_doc_id(slot: usize, target_key: &str, rel_key: &str) -> String {
    format!("so:{slot}:{target_key}:{rel_key}")
}

pub(crate) fn partial_join_doc_id(join_key: &str, element_key: &str) -> String {
    format!("pj:{join_key}:{element_key}")
}

pub(crate) fn archive_doc_id(element_key: &str, effective_from: u64) -> String {
    format!("ar:{element_key}:{}", u64_sort_key(effective_from))
}

pub(crate) fn accumulator_doc_id(set_id: u64) -> String {
    format!("acc:{set_id}")
}

pub(crate) fn lss_doc_id(set_id: u64, sort_key: &str) -> String {
    format!("lss:{set_id}:{sort_key}")
}

pub(crate) fn result_seq_doc_id() -> &'static str {
    "meta:result_seq"
}

pub(crate) fn future_doc_id(
    position_in_query: usize,
    group_signature: u64,
    future_ref_hash: &str,
) -> String {
    format!("fq:{position_in_query}:{group_signature}:{future_ref_hash}")
}

pub(crate) fn checkpoint_doc_id(source_id: &str) -> String {
    format!("cp:src:{}", hash_str_128(source_id))
}

pub(crate) fn checkpoint_config_hash_doc_id() -> &'static str {
    "cp:config_hash"
}

pub(crate) fn checkpoint_result_seq_doc_id() -> &'static str {
    "cp:result_seq"
}

pub(crate) fn checkpoint_output_gen_doc_id() -> &'static str {
    "cp:output_gen"
}

pub(crate) fn outbox_doc_id(sequence: u64) -> String {
    format!("ob:{}", u64_sort_key(sequence))
}

pub(crate) fn live_result_doc_id(row_signature: u64) -> String {
    format!("lr:{row_signature}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn element_ref_hashes_are_safe_and_distinct() {
        let a = hash_element_ref_parts("src/with?forbidden#chars\\here", "id/1\\2?3#4");
        let b = hash_element_ref_parts("src/with?forbidden#chars\\here", "id/1\\2?3#5");
        assert_ne!(a, b);
        assert_eq!(a.len(), 32);

        // Length prefix prevents delimiter collision ("a:b","c") vs ("a","b:c")
        assert_ne!(
            hash_element_ref_parts("a:b", "c"),
            hash_element_ref_parts("a", "b:c")
        );

        let doc_id = element_doc_id(&a);
        assert!(doc_id.len() < 255);
        assert!(!doc_id.contains('/'));
        assert!(!doc_id.contains('\\'));
        assert!(!doc_id.contains('?'));
        assert!(!doc_id.contains('#'));
    }

    #[test]
    fn long_keys_stay_within_cosmos_id_limit() {
        let huge = "x".repeat(10_000);
        let key = hash_element_ref_parts(&huge, &huge);
        assert!(element_doc_id(&key).len() < 64);
        assert!(slot_in_doc_id(999, &key, &key).len() < 80);
        assert!(archive_doc_id(&key, u64::MAX).len() < 64);
        assert!(checkpoint_doc_id(&huge).len() < 64);
    }

    #[test]
    fn u64_sort_key_preserves_order() {
        let values = [0u64, 1, 9, 10, 99, 100, (1u64 << 53) + 1, u64::MAX];
        let keys: Vec<String> = values.iter().copied().map(u64_sort_key).collect();
        for pair in keys.windows(2) {
            assert!(pair[0] < pair[1], "{} should be < {}", pair[0], pair[1]);
        }
    }

    #[test]
    fn f64_sort_key_preserves_ordered_float_order_and_roundtrips() {
        let values = [
            OrderedFloat(f64::NEG_INFINITY),
            OrderedFloat(-1e100),
            OrderedFloat(-10.5),
            OrderedFloat(-1.0),
            OrderedFloat(-f64::MIN_POSITIVE),
            OrderedFloat(0.0),
            OrderedFloat(f64::MIN_POSITIVE),
            OrderedFloat(1.0),
            OrderedFloat(10.5),
            OrderedFloat(1e100),
            OrderedFloat(f64::INFINITY),
            OrderedFloat(f64::NAN),
        ];

        // -0.0 and +0.0 must map to the identical key
        assert_eq!(
            f64_sort_key(OrderedFloat(-0.0)),
            f64_sort_key(OrderedFloat(0.0))
        );

        let keys: Vec<String> = values.iter().copied().map(f64_sort_key).collect();
        for pair in keys.windows(2) {
            assert!(pair[0] < pair[1], "{} should be < {}", pair[0], pair[1]);
        }

        for (v, k) in values.iter().zip(keys.iter()) {
            let decoded = f64_from_sort_key(k).expect("valid sort key");
            assert_eq!(decoded, *v);
        }
    }
}
