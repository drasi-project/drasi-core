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

use std::collections::HashMap;
use std::fs;
use std::mem::{align_of, size_of};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::TimeZone;
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use drasi_lib::channels::events::{
    BootstrapEvent, QueryResult, ResultDiff, SourceEvent, SourceEventWrapper,
};

use super::*;

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn collect_ffi_contract_tokens(dir: &Path, out: &mut String) {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .collect();
    paths.sort();

    for path in paths {
        if path.is_dir() {
            collect_ffi_contract_tokens(&path, out);
            continue;
        }
        if path.extension().is_none_or(|ext| ext != "rs") {
            continue;
        }
        if path
            .file_name()
            .is_some_and(|n| n == "abi_contract_tests.rs")
        {
            continue;
        }
        let src = fs::read_to_string(&path).unwrap();
        let prod = src.split("#[cfg(test)]").next().unwrap_or(&src);

        // Hash every `#[repr(C)]` item and `ffi_vtable!` declaration normalized across
        // comments and whitespace so layout/signature edits require an ABI version bump.
        let mut lines = prod.lines().peekable();
        while let Some(line) = lines.next() {
            let trimmed = line.trim();
            if trimmed.starts_with("#[repr(C)]") || trimmed.contains("ffi_vtable!") {
                out.push_str(trimmed);
                out.push('\n');
                let mut brace_depth: i32 = trimmed
                    .chars()
                    .map(|c| match c {
                        '{' => 1,
                        '}' => -1,
                        _ => 0,
                    })
                    .sum();
                let mut entered_block = trimmed.contains('{');
                for next_line in lines.by_ref() {
                    let t = next_line.trim();
                    if t.is_empty() || t.starts_with("//") {
                        continue;
                    }
                    let code_only = t.split("//").next().unwrap_or(t).trim();
                    if code_only.is_empty() {
                        continue;
                    }
                    for token in code_only.split_whitespace() {
                        out.push_str(token);
                        out.push(' ');
                    }
                    out.push('\n');
                    for ch in code_only.chars() {
                        if ch == '{' {
                            entered_block = true;
                            brace_depth += 1;
                        } else if ch == '}' {
                            brace_depth -= 1;
                        }
                    }
                    if entered_block && brace_depth <= 0 {
                        break;
                    }
                }
            }
        }
    }
}

#[test]
fn ffi_repr_c_layouts_and_vtable_contracts_match_declared_abi_version() {
    // Any change to `#[repr(C)]` envelopes, `ffi_vtable!` signatures, or serialized
    // FFI wire formats MUST bump `[package.metadata.drasi] ffi-abi-version` in
    // `components/plugin-sdk/Cargo.toml` and update the pinned expectations here.
    assert_eq!(
        FFI_SDK_VERSION, "0.15.0",
        "Update pinned FFI layout expectations in abi_contract_tests.rs when bumping ffi-abi-version"
    );

    let sdk_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let primitives_dir = sdk_dir.parent().unwrap().join("ffi-primitives/src");
    let mut normalized = String::new();
    collect_ffi_contract_tokens(&primitives_dir, &mut normalized);
    collect_ffi_contract_tokens(&sdk_dir.join("src/ffi"), &mut normalized);

    assert_eq!(
        fnv1a64(normalized.as_bytes()),
        14_493_760_643_690_538_864,
        "A `#[repr(C)]` FFI type or `ffi_vtable!` signature changed without bumping \
         `[package.metadata.drasi] ffi-abi-version` in `components/plugin-sdk/Cargo.toml`!"
    );

    #[cfg(target_pointer_width = "64")]
    {
        let actual_layouts = [
            ("FfiStr", size_of::<FfiStr>(), align_of::<FfiStr>()),
            (
                "FfiOwnedStr",
                size_of::<FfiOwnedStr>(),
                align_of::<FfiOwnedStr>(),
            ),
            ("FfiResult", size_of::<FfiResult>(), align_of::<FfiResult>()),
            (
                "PluginMetadata",
                size_of::<PluginMetadata>(),
                align_of::<PluginMetadata>(),
            ),
            (
                "FfiSourceEvent",
                size_of::<FfiSourceEvent>(),
                align_of::<FfiSourceEvent>(),
            ),
            (
                "FfiBootstrapEvent",
                size_of::<FfiBootstrapEvent>(),
                align_of::<FfiBootstrapEvent>(),
            ),
            (
                "FfiQueryResult",
                size_of::<FfiQueryResult>(),
                align_of::<FfiQueryResult>(),
            ),
            (
                "SourceVtable",
                size_of::<SourceVtable>(),
                align_of::<SourceVtable>(),
            ),
            (
                "ReactionVtable",
                size_of::<ReactionVtable>(),
                align_of::<ReactionVtable>(),
            ),
            (
                "BootstrapProviderVtable",
                size_of::<BootstrapProviderVtable>(),
                align_of::<BootstrapProviderVtable>(),
            ),
            (
                "StateStoreVtable",
                size_of::<StateStoreVtable>(),
                align_of::<StateStoreVtable>(),
            ),
        ];
        assert_eq!(
            actual_layouts,
            [
                ("FfiStr", 16, 8),
                ("FfiOwnedStr", 24, 8),
                ("FfiResult", 16, 8),
                ("PluginMetadata", 112, 8),
                ("FfiSourceEvent", 40, 8),
                ("FfiBootstrapEvent", 40, 8),
                ("FfiQueryResult", 24, 8),
                ("SourceVtable", 144, 8),
                ("ReactionVtable", 144, 8),
                ("BootstrapProviderVtable", 32, 8),
                ("StateStoreVtable", 112, 8),
            ]
        );
    }
}

#[test]
fn ffi_messagepack_payloads_round_trip_every_wire_variant() {
    let mut props = ElementPropertyMap::new();
    props.insert("count", ElementValue::Integer(7));
    let node = Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new("src-1", "node-1"),
            labels: Arc::new([Arc::from("Sensor")]),
            effective_from: 1_700_000_000_000,
        },
        properties: props,
    };
    let ts = chrono::Utc.timestamp_millis_opt(1_700_000_000_123).unwrap();

    let wrapper = SourceEventWrapper::new(
        "src-1".to_string(),
        SourceEvent::Change(SourceChange::Insert {
            element: node.clone(),
        }),
        ts,
        42,
    )
    .with_source_position(bytes::Bytes::from_static(&[0, 1, 2, 3]));

    let payload = SourceEventPayload::from_wrapper(&wrapper);
    let encoded = rmp_serde::to_vec_named(&payload).expect("serialize SourceEventPayload");
    let decoded: SourceEventPayload =
        rmp_serde::from_slice(&encoded).expect("deserialize SourceEventPayload");
    assert_eq!(decoded, payload);

    let boot = BootstrapEvent {
        source_id: "src-1".to_string(),
        change: SourceChange::Update { element: node },
        timestamp: ts,
        sequence: 9,
    };
    let boot_payload = BootstrapEventPayload::from_event(&boot);
    let boot_bytes =
        rmp_serde::to_vec_named(&boot_payload).expect("serialize BootstrapEventPayload");
    let boot_decoded: BootstrapEventPayload =
        rmp_serde::from_slice(&boot_bytes).expect("deserialize BootstrapEventPayload");
    assert_eq!(boot_decoded, boot_payload);

    // Exhaustive `ResultDiff` wire-schema coverage for `QueryResult` crossing FFI.
    let all_diffs = vec![
        ResultDiff::Add {
            data: serde_json::json!({"id": 1}),
            row_signature: 11,
        },
        ResultDiff::Delete {
            data: serde_json::json!({"id": 1}),
            row_signature: 11,
        },
        ResultDiff::Update {
            data: serde_json::json!({"id": 1}),
            before: serde_json::json!({"v": 1}),
            after: serde_json::json!({"v": 2}),
            grouping_keys: Some(vec!["id".to_string()]),
            row_signature: 11,
        },
        ResultDiff::Aggregation {
            before: None,
            after: serde_json::json!({"sum": 10}),
            row_signature: 22,
        },
        ResultDiff::Noop,
    ];
    for diff in &all_diffs {
        // Exhaustive match so adding a `ResultDiff` variant forces an ABI review.
        match diff {
            ResultDiff::Add { .. }
            | ResultDiff::Delete { .. }
            | ResultDiff::Update { .. }
            | ResultDiff::Aggregation { .. }
            | ResultDiff::Noop => {}
        }
    }

    let qr = QueryResult::new("q-1".to_string(), 5, ts, all_diffs.clone(), HashMap::new());
    let qr_bytes = rmp_serde::to_vec_named(&qr).expect("serialize QueryResult");
    let qr_decoded: QueryResult =
        rmp_serde::from_slice(&qr_bytes).expect("deserialize QueryResult");
    assert_eq!(qr_decoded.query_id, "q-1");
    assert_eq!(qr_decoded.sequence, 5);
    assert_eq!(qr_decoded.results, all_diffs);
}
