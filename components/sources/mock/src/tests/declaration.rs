// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The kind's lists, each instance's declaration, the fingerprints of the
//! configuration and the refusals, through the checks a host makes.

use super::*;
use drasi_plugin_sdk::contracts::{
    ComponentDescription, ConfigurationRefusal, FingerprintChange, InstanceDeclaration,
};
use drasi_plugin_sdk::wire::{DeclareRequest, DeclareResponse};

fn declared(configuration: Value) -> Result<InstanceDeclaration, ConfigurationRefusal> {
    let metadata = MockSourceFactory.metadata();
    let request = DeclareRequest {
        request: drasi_plugin_sdk::testing::create_request(
            &MockSourceFactory,
            &id(1),
            configuration,
        ),
        descriptor: metadata.descriptor(id(1)).unwrap(),
        bound: Default::default(),
        unresolved: Vec::new(),
    };
    match drasi_plugin_sdk::checked_declaration(&MockSourceFactory, &metadata, &request)
        .expect("the declaration is within the kind's lists")
    {
        DeclareResponse::Declared(declaration) => Ok(declaration),
        DeclareResponse::Refused(refusal) => Err(refusal),
    }
}

fn with(extra: Value) -> Value {
    let mut value = json!({"stream": "mock/out"});
    value
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    value
}

/// The mock provides and requires nothing: its output carries no producer
/// identity and is generated again in every process.
#[test]
fn the_kind_and_every_instance_claim_nothing() {
    assert!(MockSourceFactory.metadata().kind_capabilities.is_empty());
    for configuration in [
        with(json!({})),
        with(json!({"dataType": {"type": "sensorReading", "mesh": true}})),
    ] {
        let declaration = declared(configuration).unwrap();
        assert!(declaration.claims().is_empty());
        assert_eq!(declaration.relations, ComponentDescription::undeclared());
    }
}

#[test]
fn fingerprints_follow_the_change_class_of_each_field() {
    let fingerprints =
        |configuration: Value| declared(configuration).unwrap().fingerprints.unwrap();
    let current = with(json!({}));
    for (to, expected) in [
        (json!({}), FingerprintChange::None),
        (json!({"stream": "other/out"}), FingerprintChange::None),
        (json!({"intervalMs": 10}), FingerprintChange::None),
        (
            json!({"dataType": {"type": "counter"}}),
            FingerprintChange::State,
        ),
        (
            json!({"dataType": {"type": "sensorReading", "sensorCount": 7}}),
            FingerprintChange::State,
        ),
    ] {
        assert_eq!(
            fingerprints(with(to.clone())).change_from(&fingerprints(current.clone())),
            expected,
            "{to}"
        );
    }
}

#[test]
fn refusals_name_their_setting() {
    for (configuration, field) in [
        (json!({"intervalMs": 0}), "intervalMs"),
        (
            json!({"dataType": {"type": "sensorReading", "sensorCount": 0}}),
            "dataType.sensorCount",
        ),
    ] {
        let refusal = declared(with(configuration.clone())).unwrap_err();
        assert_eq!(
            refusal.field.as_deref(),
            Some(field),
            "{configuration}: {refusal}"
        );
    }
}
