// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The kind's lists, claims, refusals and change classes. The claims are
//! the shared stored-procedure reaction's (`drasi_storedproc_common`), so
//! they are checked once, here.

#[path = "../../../testing/declaration.rs"]
mod support;

use super::{inputs, OUTPUT_COMPONENT_ID};
use crate::{plugin, PostgresStoredProcFactory};
use drasi_plugin_sdk::contracts::{
    Capability, Claim, IdentityGrade, InstanceClaims, KindCapabilities, PortId,
};
use drasi_plugin_sdk::testing::network::{TestCa, Usage};
use serde_json::{json, Value};
use support::{merged, Kind};

fn kind() -> Kind<'static> {
    Kind::of(plugin(), &PostgresStoredProcFactory).with_inputs(inputs())
}

fn base() -> Value {
    json!({"host": "db.example", "database": "app", "user": "drasi", "password": "pw-one",
        "outputs": {"people": {"component": OUTPUT_COMPONENT_ID, "port": "out"}},
        "defaultTemplate": {"added": {"template": "CALL a({{param after.id}})"}}})
}

#[test]
fn claims_follow_the_guarantee_and_the_identity_binding() {
    let kind = kind();
    kind.assert_lists(
        KindCapabilities::new()
            .with_requires(Claim::component(Capability::StableComponentIds))
            .with_may_require(Claim::any_input(Capability::ExactlyOnceDelivery))
            .with_may_require(Claim::any_input(Capability::OutputIdentity(
                IdentityGrade::Volatile,
            )))
            .with_may_require(Claim::component(Capability::Identity))
            .with_may_provide(Claim::component(Capability::ExactlyOnceDelivery)),
    );
    let input = |capability| Claim::input(capability, PortId::input());
    let exactly_once = InstanceClaims::new()
        .providing(Claim::component(Capability::ExactlyOnceDelivery))
        .requiring(input(Capability::ExactlyOnceDelivery))
        .requiring(Claim::component(Capability::StableComponentIds));
    let at_least_once = InstanceClaims::new()
        .requiring(input(Capability::OutputIdentity(IdentityGrade::Volatile)))
        .requiring(Claim::component(Capability::StableComponentIds));
    let with_identity = |claims: &InstanceClaims| {
        claims
            .clone()
            .requiring(Claim::component(Capability::Identity))
    };
    let at_least_once_config = merged(base(), &json!({"deliveryGuarantee": "atLeastOnce"}));
    for (configuration, expected) in [
        (base(), exactly_once.clone()),
        (at_least_once_config.clone(), at_least_once.clone()),
    ] {
        kind.assert_claims(&kind.request(configuration.clone()), expected.clone());
        // Bound at configuration, or marked by the Host at construction.
        let mut bound = kind.request(configuration.clone());
        bound.bound.insert("identity".into(), Vec::new());
        kind.assert_claims(&bound, with_identity(&expected));
        let mut constructed = kind.request(configuration);
        constructed.request.activation_credentials_bound = true;
        kind.assert_claims(&constructed, with_identity(&expected));
    }
}

#[test]
fn refusals_name_their_setting() {
    let kind = kind();
    for (patch, field) in [
        (json!({"host": ""}), "host"),
        (json!({"port": 0}), "port"),
        (json!({"database": ""}), "database"),
        (json!({"user": ""}), "user"),
        (json!({"sslMode": "prefer"}), "sslMode"),
        (json!({"sslMode": "disable"}), "sslMode"),
        (json!({"progressTable": "Not A Table"}), "progressTable"),
        (json!({"commandTimeoutMs": 0}), "commandTimeoutMs"),
        (json!({"maxStreams": 0}), "maxStreams"),
        (
            json!({"outputs": {"bad alias": {"component": OUTPUT_COMPONENT_ID}}}),
            "outputs",
        ),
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
    let ca = TestCa::new("Drasi PostgreSQL reaction declaration CA");
    let client = ca.issue(&["drasi"], Usage::Client);
    let other = TestCa::new("Drasi PostgreSQL reaction other CA");
    let base = merged(
        base(),
        &json!({"tlsCaPem": ca.certificate_pem(), "tlsClientCertificatePem": client.certificate,
            "tlsClientPrivateKeyPem": client.private_key}),
    );
    kind().assert_changes(
        &base,
        &[
            ("host", json!("db2.example")),
            ("port", json!(6543)),
            ("database", json!("other")),
            ("progressTable", json!("drasi.progress")),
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
