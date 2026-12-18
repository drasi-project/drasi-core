// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The kind's lists, claims, refusals and change classes.

#[path = "../../../testing/declaration.rs"]
mod support;

use super::{inputs, q_outputs, OUTPUT_COMPONENT_ID, TOKEN};
use crate::{plugin, SseReactionFactory};
use drasi_plugin_sdk::contracts::{InstanceClaims, KindCapabilities};
use drasi_plugin_sdk::testing::network::{TestCa, Usage};
use serde_json::json;
use support::Kind;

fn kind() -> Kind<'static> {
    Kind::of(plugin(), &SseReactionFactory).with_inputs(inputs())
}

#[test]
fn the_reaction_claims_nothing() {
    let kind = kind();
    kind.assert_lists(KindCapabilities::new());
    kind.assert_claims(
        &kind.request(json!({"outputs": q_outputs(), "onPermanentFailure": "skip"})),
        InstanceClaims::new(),
    );
}

#[test]
fn refusals_name_their_setting() {
    let kind = kind();
    for (configuration, field) in [
        (
            json!({"outputs": {"bad alias": {"component": OUTPUT_COMPONENT_ID}}}),
            "outputs",
        ),
        (
            json!({"outputs": {"q": {"component": "7d0e6d2c-5c4c-4f43-9a0e-0d1e2b3c4d5e"}}}),
            "outputs",
        ),
        (json!({"routes": {"missing": {}}}), "routes"),
        (json!({"host": "0.0.0.0"}), "host"),
        (json!({"authToken": "short"}), "authToken"),
    ] {
        kind.assert_refused(&kind.request(configuration), field);
    }
}

#[test]
fn change_classes_move_their_fingerprints_and_agree_with_update_planning() {
    let ca = TestCa::new("Drasi SSE declaration fixture CA");
    let server = ca.issue(&["localhost"], Usage::Server);
    let other = TestCa::new("Drasi SSE declaration other CA");
    let base = json!({"outputs": q_outputs(), "port": 9100, "authToken": TOKEN,
        "rateLimitPerSecond": 10, "tlsCertificatePem": server.certificate,
        "tlsPrivateKeyPem": server.private_key, "tlsClientCaPem": ca.certificate_pem()});
    kind().assert_changes(
        &base,
        &[
            ("port", json!(9101)),
            ("ssePath", json!("/other")),
            ("heartbeatIntervalMs", json!(1234)),
            ("keepAliveIntervalMs", json!(1234)),
            ("eventIds", json!(true)),
            ("broadcastCapacity", json!(7)),
            ("routes", json!({"q": {"added": {"template": "x"}}})),
            ("defaultTemplate", json!({"added": {"template": "x"}})),
            ("maxPaths", json!(3)),
            ("maxSubscribers", json!(3)),
            ("allowQueryToken", json!(false)),
            ("corsAllowedOrigins", json!(["https://app.example"])),
            ("onPermanentFailure", json!("skip")),
            ("host", json!("::1")),
            ("maxConnections", json!(3)),
            ("headerReadTimeoutMs", json!(1234)),
            ("authToken", json!("fedcba9876543210-token")),
            ("authTokenSecondary", json!("abcdef0123456789-token")),
            ("allowUnauthenticated", json!(true)),
            ("rateLimitPerSecond", json!(5)),
            ("rateLimitBurst", json!(5)),
            (
                "tlsCertificatePem",
                json!(format!("\n{}", server.certificate)),
            ),
            (
                "tlsPrivateKeyPem",
                json!(format!("\n{}", server.private_key)),
            ),
            ("tlsClientCaPem", json!(other.certificate_pem())),
        ],
    );
}

#[test]
fn outputs_is_the_derived_input_labels_setting() {
    kind().assert_outputs_are_the_input_labels();
}
