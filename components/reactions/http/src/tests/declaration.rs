// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Both kinds' lists, claims, refusals and change classes.

#[path = "../../../testing/declaration.rs"]
mod support;

use super::{inputs, OUTPUT_ID};
use crate::{plugin, HttpDeliveryReactionFactory, HttpReactionFactory};
use drasi_plugin_sdk::contracts::{Capability, Claim, InstanceClaims, KindCapabilities, PortId};
use drasi_plugin_sdk::testing::network::{TestCa, Usage};
use serde_json::{json, Value};
use support::{merged, Kind};

fn reaction() -> Kind<'static> {
    Kind::of(plugin(), &HttpReactionFactory).with_inputs(inputs())
}

fn delivery() -> Kind<'static> {
    Kind::of(plugin(), &HttpDeliveryReactionFactory)
}

/// TLS settings, and an equivalent encoding of the client identity (the
/// same key and certificate after a blank line), so each can change alone.
fn tls() -> (Value, Value) {
    let ca = TestCa::new("Drasi HTTP declaration fixture CA");
    let client = ca.issue(&["localhost"], Usage::Client);
    let other = TestCa::new("Drasi HTTP declaration other CA");
    (
        json!({"tlsCaPem": ca.certificate_pem(), "tlsClientCertificatePem": client.certificate,
            "tlsClientPrivateKeyPem": client.private_key}),
        json!({"tlsCaPem": other.certificate_pem(),
            "tlsClientCertificatePem": format!("\n{}", client.certificate),
            "tlsClientPrivateKeyPem": format!("\n{}", client.private_key)}),
    )
}

#[test]
fn the_reaction_claims_nothing_and_the_delivery_reaction_exactly_once_inputs() {
    let reaction = reaction();
    reaction.assert_lists(KindCapabilities::new());
    for configuration in [
        json!({"url": "http://127.0.0.1:9/events"}),
        json!({"url": "http://127.0.0.1:9/events", "onPermanentFailure": "skip",
            "outputs": {"q": {"component": OUTPUT_ID}}}),
    ] {
        reaction.assert_claims(&reaction.request(configuration), InstanceClaims::new());
    }
    let delivery = delivery();
    delivery.assert_lists(
        KindCapabilities::new().with_requires(Claim::any_input(Capability::ExactlyOnceDelivery)),
    );
    delivery.assert_claims(
        &delivery.request(json!({"url": "http://127.0.0.1:9/delivery"})),
        InstanceClaims::new().requiring(Claim::input(
            Capability::ExactlyOnceDelivery,
            PortId::input(),
        )),
    );
}

#[test]
fn refusals_name_their_setting() {
    let reaction = reaction();
    let url = json!("http://127.0.0.1:9/events");
    for (configuration, field) in [
        (json!({}), "url"),
        (json!({"url": "ftp://x/y"}), "url"),
        (json!({"url": url, "token": ""}), "token"),
        (
            json!({"url": url, "batchEndpoint": "/batch"}),
            "batchEndpoint",
        ),
        (
            json!({"url": url, "outputs": {"bad alias": {"component": OUTPUT_ID}}}),
            "outputs",
        ),
        (
            json!({"url": url, "outputs": {"q": {"component": "7d0e6d2c-5c4c-4f43-9a0e-0d1e2b3c4d5e"}}}),
            "outputs",
        ),
        (
            json!({"url": url, "outputTemplates": {"routes": {"missing": {"added": {"template": "x"}}}}}),
            "outputTemplates",
        ),
        (
            json!({"url": url, "successStatusCodes": [500]}),
            "successStatusCodes",
        ),
    ] {
        reaction.assert_refused(&reaction.request(configuration), field);
    }
    let delivery = delivery();
    for (configuration, field) in [
        (json!({"url": "ftp://x/y"}), "url"),
        (json!({"url": url, "timeoutMs": 600_000}), "timeoutMs"),
        (json!({"url": url, "token": ""}), "token"),
    ] {
        delivery.assert_refused(&delivery.request(configuration), field);
    }
}

#[test]
fn change_classes_move_their_fingerprints_and_agree_with_update_planning() {
    let (tls, other) = tls();
    let tls_changes = [
        "tlsCaPem",
        "tlsClientCertificatePem",
        "tlsClientPrivateKeyPem",
    ]
    .map(|name| (name, other[name].clone()));
    let base = merged(
        json!({"baseUrl": "https://127.0.0.1:9", "batchEndpoint": "/batch",
            "adaptive": {"maxBatchSize": 10}, "token": "token-one"}),
        &tls,
    );
    let mut changes = vec![
        ("url", json!("https://127.0.0.1:9/events")),
        ("baseUrl", json!("https://127.0.0.1:10")),
        ("token", json!("token-two")),
        ("headers", json!({"x-tenant": "t"})),
        ("secretHeaders", json!({"x-api-key": "k"})),
        (
            "outputTemplates",
            json!({"defaultTemplate": {"added": {"template": "{{json after}}"}}}),
        ),
        ("adaptive", json!({"maxBatchSize": 20})),
        ("batchEndpoint", json!("/batches")),
        ("maxBatchBytes", json!(1024)),
        ("maxRequestBytes", json!(10)),
        ("timeoutMs", json!(5000)),
        ("connectTimeoutMs", json!(5)),
        ("poolIdleTimeoutMs", json!(1000)),
        ("poolMaxIdlePerHost", json!(1)),
        ("onPermanentFailure", json!("skip")),
        ("successStatusCodes", json!([202])),
        ("unroutedChanges", json!("ignore")),
    ];
    changes.extend(tls_changes.clone());
    reaction().assert_changes(&base, &changes);

    let base = merged(
        json!({"url": "https://127.0.0.1:9/delivery", "token": "token-one"}),
        &tls,
    );
    let mut changes = vec![
        ("url", json!("https://127.0.0.1:9/other")),
        ("token", json!("token-two")),
        ("timeoutMs", json!(5000)),
        ("connectTimeoutMs", json!(5)),
        ("maxMessageBytes", json!(1024)),
        ("onPermanentFailure", json!("skip")),
    ];
    changes.extend(tls_changes);
    delivery().assert_changes(&base, &changes);
}

#[test]
fn outputs_is_the_derived_input_labels_setting() {
    reaction().assert_outputs_are_the_input_labels();
}
