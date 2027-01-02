// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at http://www.apache.org/licenses/LICENSE-2.0
// Unless required by applicable law or agreed to in writing, software distributed
// under the License is distributed on an "AS IS" BASIS, WITHOUT WARRANTIES OR
// CONDITIONS OF ANY KIND, either express or implied. See the License for the
// specific language governing permissions and limitations under the License.

use crate::support::graph_fixtures as graph_support;

use std::{collections::BTreeSet, sync::Arc};

use drasi_contracts::{
    error::ContractError, graph::ports::validate_connection, validate_reaction_completion,
};
use drasi_lib::graph::*;
use graph_support::*;

const CAPABILITIES: [PipeCapability; 9] = [
    PipeCapability::FifoPerStream,
    PipeCapability::RankedEventOrder,
    PipeCapability::Backpressure,
    PipeCapability::DurableAcceptance,
    PipeCapability::ExplicitAcknowledgement,
    PipeCapability::Replay,
    PipeCapability::RetainedHistory,
    PipeCapability::Transactions,
    PipeCapability::ExactlyOnce,
];

fn capability_set(mask: usize) -> BTreeSet<PipeCapability> {
    CAPABILITIES
        .into_iter()
        .enumerate()
        .filter_map(|(bit, capability)| (mask & (1 << bit) != 0).then_some(capability))
        .collect()
}

#[test]
fn every_reaction_completion_requirement_combination_is_checked() {
    for mask in 0..512 {
        let required = capability_set(mask);
        let handling_required = [
            PipeCapability::ExplicitAcknowledgement,
            PipeCapability::Transactions,
            PipeCapability::ExactlyOnce,
        ]
        .into_iter()
        .any(|capability| required.contains(&capability));
        let requirements = PipeRequirements::new(required);
        assert!(validate_reaction_completion(ReactionCompletion::Handled, &requirements).is_ok());
        assert_eq!(
            validate_reaction_completion(ReactionCompletion::Accepted, &requirements).is_ok(),
            !handling_required
        );
    }
}

#[test]
fn descriptor_roundtrips_revalidate_all_schema_and_component_fields() {
    let original = descriptor(
        &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
            .expect("fixture UUID"),
        &[],
        &["out"],
    )
    .with_plugin_identity(PluginIdentity {
        id: Arc::from("test/plugin"),
        version: Arc::from("1"),
    })
    .expect("identity")
    .with_continuous_query();
    let value = serde_json::to_value(&original).expect("serialized descriptor");
    let restored: ComponentDescriptor = serde_json::from_value(value.clone()).expect("roundtrip");
    assert_eq!(restored, original);
    assert!(restored.is_continuous_query());
    assert_eq!(
        restored.plugin_identity().expect("plugin").version.as_ref(),
        "1"
    );
    for (field, invalid) in [
        ("id", serde_json::json!("")),
        ("version", serde_json::json!(0)),
        ("encoding", serde_json::json!("invalid encoding")),
        ("definition", serde_json::json!([])),
    ] {
        let mut changed = value.clone();
        changed["ports"][0]["schema"][field] = invalid;
        assert!(
            serde_json::from_value::<ComponentDescriptor>(changed).is_err(),
            "{field}"
        );
    }
    for field in ["id", "version"] {
        for invalid in ["", "with space", "with\ncontrol"] {
            let mut changed = value.clone();
            changed["plugin_identity"][field] = serde_json::json!(invalid);
            assert!(serde_json::from_value::<ComponentDescriptor>(changed).is_err());
        }
    }
    let mut duplicate = value.clone();
    duplicate["ports"] = serde_json::json!([value["ports"][0], value["ports"][0]]);
    assert!(serde_json::from_value::<ComponentDescriptor>(duplicate).is_err());
    let error = RecordValidationError::new("bad-record", "identity does not match payload");
    assert_eq!(error.code(), "bad-record");
    assert_eq!(error.message(), "identity does not match payload");
}

#[test]
fn all_port_direction_pairs_and_schema_dimensions_are_checked() {
    for output in [PortDirection::Input, PortDirection::Output] {
        for input in [PortDirection::Input, PortDirection::Output] {
            let descriptor = |direction| {
                PortDescriptor::new(
                    port("p"),
                    direction,
                    schema_descriptor(),
                    PipeRequirements::default(),
                )
            };
            assert_eq!(
                validate_connection(&descriptor(output), &descriptor(input)).is_ok(),
                output == PortDirection::Output && input == PortDirection::Input
            );
        }
    }
    let schema = schema_descriptor();
    for changed in [
        named_schema("different"),
        SchemaDescriptor::try_new(
            schema.id().clone(),
            SchemaVersion::try_new(2).expect("version"),
            schema.encoding(),
            schema.definition().clone(),
        )
        .expect("version variant"),
        SchemaDescriptor::try_new(
            schema.id().clone(),
            schema.version(),
            "different",
            schema.definition().clone(),
        )
        .expect("encoding variant"),
        SchemaDescriptor::try_new(
            schema.id().clone(),
            schema.version(),
            schema.encoding(),
            bytes::Bytes::from_static(b"different"),
        )
        .expect("definition variant"),
    ] {
        let output = PortDescriptor::new(
            port("out"),
            PortDirection::Output,
            schema.clone(),
            PipeRequirements::default(),
        );
        let input = PortDescriptor::new(
            port("in"),
            PortDirection::Input,
            changed.clone(),
            PipeRequirements::default(),
        );
        match validate_connection(&output, &input) {
            Err(ContractError::SchemaMismatch { expected, actual }) => {
                assert_eq!(*expected, schema);
                assert_eq!(*actual, changed);
            }
            other => panic!("expected exact descriptor mismatch, got {other:?}"),
        }
    }
}
