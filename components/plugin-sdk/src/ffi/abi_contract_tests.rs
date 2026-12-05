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
use std::mem::{align_of, offset_of, size_of};
use std::sync::Arc;

use chrono::TimeZone;
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use drasi_lib::channels::events::{
    BootstrapEvent, QueryResult, ResultDiff, SourceEvent, SourceEventWrapper,
};

use super::*;

#[test]
fn ffi_repr_c_layouts_and_vtable_contracts_match_declared_abi_version() {
    // Any change to `#[repr(C)]` envelopes, `ffi_vtable!` signatures/field order, or
    // serialized FFI wire formats MUST bump `[package.metadata.drasi] ffi-abi-version`
    // in `components/plugin-sdk/Cargo.toml` and update the pinned layouts here.
    assert_eq!(
        FFI_SDK_VERSION, "0.15.0",
        "Update pinned FFI layout expectations in abi_contract_tests.rs when bumping ffi-abi-version"
    );

    // Compile-time exhaustive field destructuring on FFI structs/vtables:
    // adding, removing, or changing the type of any field fails compilation immediately,
    // without breaking on harmless comments or `rustfmt` line-wrapping.
    #[allow(clippy::too_many_arguments)]
    fn assert_vtable_and_envelope_shapes(
        meta: &PluginMetadata,
        src_ev: &FfiSourceEvent,
        boot_ev: &FfiBootstrapEvent,
        qr_ev: &FfiQueryResult,
        src_vt: &SourceVtable,
        rx_vt: &ReactionVtable,
        boot_vt: &BootstrapProviderVtable,
        reg: &FfiPluginRegistration,
    ) {
        let PluginMetadata {
            sdk_version: _,
            core_version: _,
            lib_version: _,
            plugin_version: _,
            target_triple: _,
            git_commit: _,
            build_timestamp: _,
        } = meta;
        let FfiSourceEvent {
            payload_ptr: _,
            payload_len: _,
            payload_drop_fn: _,
            op: _,
            timestamp_us: _,
        } = src_ev;
        let FfiBootstrapEvent {
            payload_ptr: _,
            payload_len: _,
            payload_drop_fn: _,
            timestamp_us: _,
            sequence: _,
        } = boot_ev;
        let FfiQueryResult {
            payload_ptr: _,
            payload_len: _,
            payload_drop_fn: _,
        } = qr_ev;
        let SourceVtable {
            state: _,
            executor: _,
            id_fn: _,
            type_name_fn: _,
            auto_start_fn: _,
            dispatch_mode_fn: _,
            properties_fn: _,
            describe_schema_fn: _,
            start_fn: _,
            stop_fn: _,
            status_fn: _,
            deprovision_fn: _,
            initialize_fn: _,
            subscribe_fn: _,
            set_bootstrap_provider_fn: _,
            supports_replay_fn: _,
            remove_position_handle_fn: _,
            drop_fn: _,
        } = src_vt;
        let ReactionVtable {
            state: _,
            executor: _,
            id_fn: _,
            type_name_fn: _,
            auto_start_fn: _,
            query_ids_fn: _,
            properties_fn: _,
            start_fn: _,
            stop_fn: _,
            status_fn: _,
            deprovision_fn: _,
            initialize_fn: _,
            start_result_push_fn: _,
            is_durable_fn: _,
            needs_snapshot_on_fresh_start_fn: _,
            default_recovery_policy_fn: _,
            bootstrap_fn: _,
            drop_fn: _,
        } = rx_vt;
        let BootstrapProviderVtable {
            state: _,
            executor: _,
            bootstrap_fn: _,
            drop_fn: _,
        } = boot_vt;
        let FfiPluginRegistration {
            source_plugins: _,
            source_plugin_count: _,
            reaction_plugins: _,
            reaction_plugin_count: _,
            bootstrap_plugins: _,
            bootstrap_plugin_count: _,
            identity_provider_plugins: _,
            identity_provider_plugin_count: _,
            secret_store_plugins: _,
            secret_store_plugin_count: _,
            set_log_callback: _,
            set_lifecycle_callback: _,
            set_config_resolver: _,
            set_log_level: _,
        } = reg;
    }
    let _ = assert_vtable_and_envelope_shapes;

    #[cfg(target_pointer_width = "64")]
    {
        assert_eq!(
            (
                offset_of!(SourceVtable, subscribe_fn),
                offset_of!(SourceVtable, drop_fn),
                offset_of!(ReactionVtable, start_result_push_fn),
                offset_of!(ReactionVtable, bootstrap_fn),
                offset_of!(BootstrapProviderVtable, bootstrap_fn),
            ),
            (104, 136, 96, 128, 16)
        );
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
