// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The kind's lists, its own claims and refusals, and its change classes.
//! The shared claims are checked once, in the PostgreSQL reaction.

#[path = "../../../testing/declaration.rs"]
mod support;

use super::{inputs, OUTPUT_COMPONENT_ID};
use crate::{plugin, MySqlStoredProcReactionFactory};
use drasi_plugin_sdk::contracts::{Capability, Claim, InstanceClaims, PortId};
use drasi_plugin_sdk::testing::network::{TestCa, Usage};
use serde_json::{json, Value};
use support::{merged, Kind};

fn kind() -> Kind<'static> {
    Kind::of(plugin(), &MySqlStoredProcReactionFactory).with_inputs(inputs())
}

fn base() -> Value {
    json!({"host": "db.example", "database": "app", "user": "drasi", "password": "pw-one",
        "outputs": {"people": {"component": OUTPUT_COMPONENT_ID, "port": "out"}},
        "defaultTemplate": {"added": {"template": "CALL a({{param after.id}})"}}})
}

#[test]
fn an_account_from_the_bound_identity_requires_identity() {
    let kind = kind();
    kind.assert_lists(drasi_storedproc_common::reaction::kind_capabilities());
    let anonymous = merged(base(), &json!({"user": "", "password": null}));
    kind.assert_refused(&kind.request(anonymous.clone()), "user");
    let mut bound = kind.request(anonymous);
    bound.bound.insert("identity".into(), Vec::new());
    kind.assert_claims(
        &bound,
        InstanceClaims::new()
            .providing(Claim::component(Capability::ExactlyOnceDelivery))
            .requiring(Claim::input(
                Capability::ExactlyOnceDelivery,
                PortId::input(),
            ))
            .requiring(Claim::component(Capability::StableComponentIds))
            .requiring(Claim::component(Capability::Identity)),
    );
}

#[test]
fn refusals_name_their_setting() {
    let kind = kind();
    for (patch, field) in [
        (json!({"host": " "}), "host"),
        (json!({"database": "not-an-identifier"}), "database"),
        (json!({"sslMode": "prefer"}), "sslMode"),
        (json!({"progressTable": "Not A Table"}), "progressTable"),
        (json!({"maxProtocolBytes": 1}), "maxProtocolBytes"),
        (
            json!({"routes": {"missing": {"added": {"template": "CALL a()"}}}}),
            "routes",
        ),
    ] {
        kind.assert_refused(&kind.request(merged(base(), &patch)), field);
    }
}

#[test]
fn change_classes_move_their_fingerprints_and_agree_with_update_planning() {
    let ca = TestCa::new("Drasi MySQL reaction declaration CA");
    let client = ca.issue(&["drasi"], Usage::Client);
    let other = TestCa::new("Drasi MySQL reaction other CA");
    let base = merged(
        base(),
        &json!({"tlsCaPem": ca.certificate_pem(), "tlsClientCertificatePem": client.certificate,
            "tlsClientPrivateKeyPem": client.private_key}),
    );
    kind().assert_changes(
        &base,
        &[
            ("host", json!("db2.example")),
            ("port", json!(3307)),
            ("database", json!("other")),
            ("progressTable", json!("progress_two")),
            ("deliveryGuarantee", json!("atLeastOnce")),
            ("user", json!("someone")),
            ("password", json!("pw-two")),
            (
                "sslMode",
                json!({"sslMode": "disable", "allowRemotePlaintext": true, "tlsCaPem": null,
                    "tlsClientCertificatePem": null, "tlsClientPrivateKeyPem": null}),
            ),
            ("allowRemotePlaintext", json!(true)),
            ("tlsCaPem", json!(other.certificate_pem())),
            (
                "tlsClientCertificatePem",
                json!(format!("\n{}", client.certificate)),
            ),
            (
                "tlsClientPrivateKeyPem",
                json!(format!("\n{}", client.private_key)),
            ),
            ("maxProtocolBytes", json!(1_048_576)),
            ("onPermanentFailure", json!("skip")),
            (
                "routes",
                json!({"people": {"added": {"template": "CALL b({{param after.id}})"}}}),
            ),
            (
                "defaultTemplate",
                json!({"added": {"template": "CALL c({{param after.id}})"}}),
            ),
            ("maxStreams", json!(8)),
            ("commandTimeoutMs", json!(1000)),
            ("connectTimeoutMs", json!(2000)),
            ("shutdownTimeoutMs", json!(3000)),
        ],
    );
}

#[test]
fn outputs_is_the_derived_input_labels_setting() {
    kind().assert_outputs_are_the_input_labels();
}
