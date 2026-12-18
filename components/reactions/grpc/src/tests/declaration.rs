// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Both kinds' lists, claims, refusals and change classes.

#[path = "../../../testing/declaration.rs"]
mod support;

use super::{inputs, Q};
use crate::{plugin, GrpcDeliveryReactionFactory, GrpcReactionFactory};
use drasi_plugin_sdk::contracts::{Capability, Claim, InstanceClaims, KindCapabilities, PortId};
use drasi_plugin_sdk::testing::network::{TestCa, Usage};
use serde_json::{json, Value};
use support::Kind;

fn reaction() -> Kind<'static> {
    Kind::of(plugin(), &GrpcReactionFactory).with_inputs(inputs())
}

fn delivery() -> Kind<'static> {
    Kind::of(plugin(), &GrpcDeliveryReactionFactory).with_inputs(inputs())
}

const ENDPOINT: &str = "grpcs://127.0.0.1:9";

#[test]
fn the_reaction_claims_nothing_and_the_delivery_reaction_exactly_once_inputs() {
    let reaction = reaction();
    reaction.assert_lists(KindCapabilities::new());
    reaction.assert_claims(
        &reaction.request(json!({"endpoint": ENDPOINT, "onPermanentFailure": "skip"})),
        InstanceClaims::new(),
    );
    let delivery = delivery();
    delivery.assert_lists(
        KindCapabilities::new().with_requires(Claim::any_input(Capability::ExactlyOnceDelivery)),
    );
    delivery.assert_claims(
        &delivery.request(json!({"endpoint": ENDPOINT})),
        InstanceClaims::new().requiring(Claim::input(
            Capability::ExactlyOnceDelivery,
            PortId::input(),
        )),
    );
}

#[test]
fn refusals_name_their_setting() {
    let unknown_route = json!({"routes": {"missing": {"added": {"template": "{}"}}}});
    for kind in [reaction(), delivery()] {
        for (configuration, field) in [
            (json!({"endpoint": "ftp://127.0.0.1:9"}), "endpoint"),
            (
                json!({"outputs": {"bad alias": {"component": Q}}}),
                "outputs",
            ),
            (
                json!({"outputs": {"q": {"component": "7d0e6d2c-5c4c-4f43-9a0e-0d1e2b3c4d5e"}}}),
                "outputs",
            ),
            (json!({"outputTemplates": unknown_route}), "outputTemplates"),
        ] {
            kind.assert_refused(&kind.request(configuration), field);
        }
    }
    let delivery = delivery();
    delivery.assert_refused(
        &delivery.request(json!({"maxBatchSize": 5})),
        "maxBatchSize",
    );
}

#[test]
fn change_classes_move_their_fingerprints_and_agree_with_update_planning() {
    let ca = TestCa::new("Drasi gRPC declaration fixture CA");
    let client = ca.issue(&["localhost"], Usage::Client);
    let other = TestCa::new("Drasi gRPC declaration other CA");
    let base = json!({"endpoint": ENDPOINT, "tlsDomainName": "localhost",
        "tlsCaPem": ca.certificate_pem(), "tlsClientCertificatePem": client.certificate,
        "tlsClientPrivateKeyPem": client.private_key, "secretMetadata": {"x-api-key": "one"}});
    let shared: Vec<(&str, Value)> = vec![
        ("endpoint", json!("grpcs://127.0.0.1:10")),
        ("tlsDomainName", json!("receiver.example")),
        ("metadata", json!({"x-tenant": "t"})),
        ("secretMetadata", json!({"x-api-key": "two"})),
        ("timeoutMs", json!(1234)),
        ("connectTimeoutMs", json!(5)),
        ("requireConnectedAtStart", json!(true)),
        ("onPermanentFailure", json!("skip")),
        ("keepAliveIntervalMs", json!(0)),
        ("keepAliveTimeoutMs", json!(1)),
        ("compression", json!("gzip")),
        (
            "outputTemplates",
            json!({"defaultTemplate": {"added": {"template": "{}"}}}),
        ),
        ("maxRequestBytes", json!(10_000)),
        ("outputFormat", json!("proto")),
        ("tlsCaPem", json!(other.certificate_pem())),
        (
            "tlsClientCertificatePem",
            json!(format!("\n{}", client.certificate)),
        ),
        (
            "tlsClientPrivateKeyPem",
            json!(format!("\n{}", client.private_key)),
        ),
    ];
    let mut changes = shared.clone();
    changes.extend([
        ("maxBatchSize", json!(5)),
        ("batchFlushTimeoutMs", json!(7)),
        ("adaptive", json!({"maxBatchSize": 20})),
        ("maxBatchBytes", json!(1024)),
    ]);
    reaction().assert_changes(&base, &changes);
    delivery().assert_changes(&base, &shared);
}

#[test]
fn outputs_is_the_derived_input_labels_setting() {
    reaction().assert_outputs_are_the_input_labels();
}
