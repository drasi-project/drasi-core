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

use std::collections::BTreeMap;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;

use chrono::{FixedOffset, NaiveDate, TimeZone};
use hashers::jenkins::spooky_hash::SpookyHasher;
use ordered_float::OrderedFloat;

use crate::evaluation::variable_value::{float::Float, integer::Integer, VariableValue};
use crate::interface::{FutureElementRef, ResultKey};
use crate::path_solver::solution::MatchPathSolution;

use super::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};

fn spooky_hash<T: Hash>(value: &T) -> u64 {
    let mut hasher = SpookyHasher::default();
    value.hash(&mut hasher);
    hasher.finish()
}

fn typespec_field_for_element_value(value: &ElementValue) -> &'static str {
    // Exhaustive match: adding or removing an `ElementValue` variant fails compilation
    // until `typespec/core-types.tsp` and this contract are updated together.
    match value {
        ElementValue::Null => "null:",
        ElementValue::Bool(_) => "boolean:",
        ElementValue::Integer(_) => "integer:",
        ElementValue::Float(_) => "float:",
        ElementValue::String(_) => "string:",
        ElementValue::List(_) => "list:",
        ElementValue::Object(_) => "object:",
        ElementValue::LocalDateTime(_) => "localDateTime:",
        ElementValue::ZonedDateTime(_) => "zonedDateTime:",
    }
}

fn typespec_field_for_element(element: &Element) -> &'static str {
    match element {
        Element::Node { .. } => "node: Node",
        Element::Relation { .. } => "relation: Relation",
    }
}

fn typespec_field_for_source_change(change: &SourceChange) -> &'static str {
    match change {
        SourceChange::Insert { .. } => "insert: \"insert\"",
        SourceChange::Update { .. } => "update: \"update\"",
        SourceChange::Delete { .. } => "delete: \"delete\"",
        SourceChange::Future { .. } => "future: \"future\"",
    }
}

#[test]
fn core_models_stay_in_sync_with_typespec_contract() {
    let Some(tsp_path) = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(|root| root.join("typespec/core-types.tsp"))
        .filter(|path| path.is_file())
    else {
        // Extracted `.crate` package verification builds `drasi-core` in isolation
        // without workspace-level `typespec/`; workspace CI enforces file presence via `xtask`.
        return;
    };
    let tsp = fs::read_to_string(&tsp_path)
        .unwrap_or_else(|e| panic!("Failed to read {}: {e}", tsp_path.display()));

    assert!(
        tsp.contains("milliseconds"),
        "typespec/core-types.tsp must document epoch milliseconds for ElementTimestamp"
    );
    assert!(
        !tsp.to_ascii_lowercase().contains("nanosecond"),
        "typespec/core-types.tsp must not claim nanosecond ElementTimestamp values"
    );

    let naive = NaiveDate::from_ymd_opt(2026, 1, 2)
        .unwrap()
        .and_hms_opt(3, 4, 5)
        .unwrap();
    let tz = FixedOffset::east_opt(0).unwrap();
    let zoned = tz.from_utc_datetime(&naive);

    let all_values = [
        ElementValue::Null,
        ElementValue::Bool(true),
        ElementValue::Integer(42),
        ElementValue::Float(OrderedFloat(3.5)),
        ElementValue::String(Arc::from("v")),
        ElementValue::List(vec![]),
        ElementValue::Object(ElementPropertyMap::new()),
        ElementValue::LocalDateTime(naive),
        ElementValue::ZonedDateTime(zoned),
    ];
    for val in &all_values {
        let marker = typespec_field_for_element_value(val);
        assert!(
            tsp.contains(marker),
            "typespec/core-types.tsp is missing ElementValue variant `{marker}`"
        );
    }

    let meta = ElementMetadata {
        reference: ElementReference::new("src", "id"),
        labels: Arc::new([Arc::from("Node")]),
        effective_from: 1_700_000_000_000,
    };
    let node = Element::Node {
        metadata: meta.clone(),
        properties: ElementPropertyMap::new(),
    };
    let rel = Element::Relation {
        metadata: meta.clone(),
        in_node: ElementReference::new("src", "a"),
        out_node: ElementReference::new("src", "b"),
        properties: ElementPropertyMap::new(),
    };
    for elem in [&node, &rel] {
        let marker = typespec_field_for_element(elem);
        assert!(
            tsp.contains(marker),
            "typespec/core-types.tsp is missing Element variant `{marker}`"
        );
    }

    let changes = [
        SourceChange::Insert {
            element: node.clone(),
        },
        SourceChange::Update {
            element: rel.clone(),
        },
        SourceChange::Delete {
            metadata: meta.clone(),
        },
        SourceChange::Future {
            future_ref: FutureElementRef {
                element_ref: meta.reference,
                original_time: 10,
                due_time: 20,
                group_signature: 30,
            },
        },
    ];
    for change in &changes {
        let marker = typespec_field_for_source_change(change);
        assert!(
            tsp.contains(marker),
            "typespec/core-types.tsp is missing SourceChange operation `{marker}`"
        );
    }
}

#[test]
fn persisted_spooky_hash_signatures_remain_stable() {
    // External index backends (RocksDB, Garnet) persist SpookyHash signatures as DB keys.
    // Changing the hash algorithm, seed, hashed fields, or field order breaks upgrades.
    let elem_ref = ElementReference::new("orders-source", "order-42");
    assert_eq!(
        spooky_hash(&elem_ref),
        spooky_hash(&ElementReference::new("orders-source", "order-42"))
    );

    let node_a = Arc::new(Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new("orders-source", "order-42"),
            labels: Arc::new([Arc::from("Order")]),
            effective_from: 1_700_000_000_000,
        },
        properties: ElementPropertyMap::new(),
    });

    let mut solution = MatchPathSolution::new(2, 0);
    solution.mark_slot_solved(0, Some(node_a));
    solution.mark_slot_solved(1, None);
    let sig = solution.get_solution_signature().expect("all slots solved");

    // Recompute expected SpookyHash explicitly from (slot_num, source_id, element_id) / (slot_num, 0i32)
    // to guard the exact field order and optional-slot sentinel encoding.
    let mut expected_hasher = SpookyHasher::default();
    0usize.hash(&mut expected_hasher);
    Arc::<str>::from("orders-source").hash(&mut expected_hasher);
    Arc::<str>::from("order-42").hash(&mut expected_hasher);
    1usize.hash(&mut expected_hasher);
    0i32.hash(&mut expected_hasher);
    assert_eq!(
        sig,
        expected_hasher.finish(),
        "MatchPathSolution signature field order or sentinel encoding changed"
    );

    // Grouping-key parity: integral floats and exact integers must hash identically.
    let int_group = ResultKey::GroupBy(Arc::new(vec![
        VariableValue::Integer(Integer::from(42)),
        VariableValue::String("north".to_string()),
    ]));
    let float_group = ResultKey::GroupBy(Arc::new(vec![
        VariableValue::Float(Float::from(42.0)),
        VariableValue::String("north".to_string()),
    ]));
    assert_eq!(
        spooky_hash(&int_group),
        spooky_hash(&float_group),
        "Integral float and integer grouping keys must produce identical SpookyHash values"
    );

    let mut obj = BTreeMap::new();
    obj.insert("k".to_string(), VariableValue::Bool(true));
    let compound_key = ResultKey::GroupBy(Arc::new(vec![
        VariableValue::Null,
        VariableValue::List(vec![VariableValue::Integer(Integer::from(-7))]),
        VariableValue::Object(obj),
    ]));
    assert_ne!(spooky_hash(&compound_key), spooky_hash(&int_group));

    // Pin exact 64-bit little-endian golden constants so hashers/seed changes fail loudly.
    #[cfg(all(target_pointer_width = "64", target_endian = "little"))]
    {
        assert_eq!(
            (
                spooky_hash(&elem_ref),
                sig,
                spooky_hash(&int_group),
                spooky_hash(&compound_key),
            ),
            (
                18_060_885_284_831_853_935,
                8_923_897_508_824_161_889,
                8_313_207_867_224_918_792,
                16_237_626_520_851_624_234,
            )
        );
    }
}
