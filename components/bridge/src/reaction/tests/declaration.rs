// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The sender's lists, claims, refusals and change classes.

#[path = "../../../../reactions/testing/declaration.rs"]
mod support;

use crate::{built_in, BridgeReactionFactory};
use drasi_plugin_sdk::contracts::{
    Capability, Claim, ComponentId, InputBinding, InstanceClaims, KindCapabilities, OutputEndpoint,
    PortId, StreamId,
};
use serde_json::{json, Value};
use support::{merged, Kind, ID};

fn kind() -> Kind<'static> {
    Kind::of(built_in(), &BridgeReactionFactory).with_inputs(vec![InputBinding {
        input_port: PortId::input(),
        output: OutputEndpoint::new(
            ComponentId::try_new("7d0e6d2c-5c4c-4f43-9a0e-0d1e2b3c4d5e").expect("id"),
            PortId::output(),
        ),
        stream: StreamId::try_new("sender/out").expect("stream"),
    }])
}

fn tls(role: &str) -> Value {
    json!({"kind": "bridgeTls", "version": 1, "role": role, "trustRoots": ["roots.der"],
        "certificateChain": ["chain.der"], "privateKey": "key.der",
        "peerCertificateSha256": "a".repeat(64)})
}

/// A durable sender over mutual TLS.
fn durable() -> Value {
    json!({"linkId": "link", "senderInstance": "left", "receiverInstance": "right",
        "senderEndpoint": ID, "receiverEndpoint": "4ea31e22-2f20-57c8-8999-97cd2abc9ed0",
        "peerStream": "receiver/in", "delivery": "events", "profile": "durable",
        "namespace": {"version": 1, "sourcePrefixes": ["source/"]},
        "transport": {"kind": "tls", "dataAddress": "127.0.0.1:9001",
            "controlAddress": "127.0.0.1:9002", "serverName": "receiver"},
        "tls": tls("client"), "mappingDirectory": "mappings"})
}

fn volatile() -> Value {
    merged(
        durable(),
        &json!({"profile": "volatile", "mappingDirectory": null}),
    )
}

#[test]
fn a_durable_sender_keeps_a_mapping_keyed_by_its_id_and_a_volatile_one_nothing() {
    let kind = kind();
    kind.assert_lists(
        KindCapabilities::new()
            .with_may_provide(Claim::component(Capability::Persistence))
            .with_may_require(Claim::any_input(Capability::ExactlyOnceDelivery))
            .with_may_require(Claim::component(Capability::StableComponentIds)),
    );
    kind.assert_claims(
        &kind.request(durable()),
        InstanceClaims::new()
            .providing(Claim::component(Capability::Persistence))
            .requiring(Claim::input(
                Capability::ExactlyOnceDelivery,
                PortId::input(),
            ))
            .requiring(Claim::component(Capability::StableComponentIds)),
    );
    kind.assert_claims(&kind.request(volatile()), InstanceClaims::new());
}

#[test]
fn refusals_name_their_setting() {
    let kind = kind();
    for (configuration, field) in [
        (
            merged(durable(), &json!({"mappingDirectory": null})),
            "mappingDirectory",
        ),
        (
            merged(volatile(), &json!({"mappingDirectory": "mappings"})),
            "mappingDirectory",
        ),
        (
            merged(durable(), &json!({"mappingDirectory": "../up"})),
            "mappingDirectory",
        ),
        (merged(durable(), &json!({"tls": tls("server")})), "tls"),
        (merged(durable(), &json!({"tls": null})), "tls"),
        (
            merged(
                durable(),
                &json!({"tls": merged(tls("client"), &json!({"peerCertificateSha256": "short"}))}),
            ),
            "tls",
        ),
        (merged(durable(), &json!({"linkId": ""})), "linkId"),
        (
            merged(durable(), &json!({"senderInstance": " left"})),
            "senderInstance",
        ),
        (
            merged(durable(), &json!({"receiverInstance": ""})),
            "receiverInstance",
        ),
        (
            merged(
                durable(),
                &json!({"namespace": {"version": 2, "sourcePrefixes": ["source/"]}}),
            ),
            "namespace",
        ),
        (
            merged(
                durable(),
                &json!({"namespace": {"version": 1, "sourcePrefixes": []}}),
            ),
            "namespace.sourcePrefixes",
        ),
        (
            merged(
                durable(),
                &json!({"transport": {"kind": "tls", "dataAddress": "127.0.0.1:9001",
                    "controlAddress": "127.0.0.1:9001", "serverName": "receiver"}}),
            ),
            "transport",
        ),
        (
            merged(durable(), &json!({"limits": {"timeoutMs": 0}})),
            "limits",
        ),
    ] {
        kind.assert_refused(&kind.request(configuration), field);
    }
}

/// Persistence has one grade, so a link has no `failureScope`.
#[test]
fn failure_scope_is_an_unknown_setting() {
    let kind = kind();
    let refusal = kind
        .declare(&kind.request(merged(
            durable(),
            &json!({"failureScope": "processRestart"}),
        )))
        .expect_err("failureScope is refused");
    assert!(
        refusal.to_string().contains("unknown field `failureScope`"),
        "{refusal}"
    );
}

#[test]
fn change_classes_move_their_fingerprints() {
    kind().assert_changes(
        &durable(),
        &[
            ("linkId", json!("other-link")),
            ("receiverInstance", json!("elsewhere")),
            (
                "receiverEndpoint",
                json!("5fb42f33-3031-48d9-9aaa-a8de3bcd0ae1"),
            ),
            ("peerStream", json!("receiver/other")),
            ("delivery", json!("completeTransactions")),
            (
                "profile",
                json!({"profile": "volatile", "mappingDirectory": null}),
            ),
            (
                "namespace",
                json!({"version": 1, "sourcePrefixes": ["other/"]}),
            ),
            ("limits", json!({"queueCapacity": 7})),
            (
                "transport",
                json!({"kind": "tls", "dataAddress": "127.0.0.1:9003",
                    "controlAddress": "127.0.0.1:9004", "serverName": "receiver"}),
            ),
            (
                "tls",
                merged(tls("client"), &json!({"privateKey": "other-key.der"})),
            ),
            ("mappingDirectory", json!("other-mappings")),
            ("onPermanentFailure", json!("skip")),
        ],
    );
}
