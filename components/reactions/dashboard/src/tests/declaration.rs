// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

#[path = "../../../testing/declaration.rs"]
mod support;

use super::*;
use drasi_plugin_sdk::{
    contracts::{InstanceClaims, KindCapabilities},
    testing::network::{TestCa, Usage},
};
use support::Kind;

fn kind() -> Kind<'static> {
    Kind::of(crate::plugin(), &DashboardReactionFactory).with_inputs(inputs())
}

#[test]
fn lists_claims_and_named_refusals() {
    let kind = kind();
    kind.assert_lists(KindCapabilities::new());
    kind.assert_claims(&kind.request(base(3000)), InstanceClaims::new());
    kind.assert_outputs_are_the_input_labels();
    for (config, field) in [
        (json!({"host":"0.0.0.0"}), "host"),
        (json!({"authToken":"short"}), "authToken"),
        (json!({"maxSnapshotRows":0}), "maxSnapshotRows"),
        (json!({"maxDraftDashboards":257}), "maxDraftDashboards"),
        (json!({"corsAllowedOrigins":["bad"]}), "corsAllowedOrigins"),
        (
            json!({"outputs":{"q":{"component":"7d0e6d2c-5c4c-4f43-9a0e-0d1e2b3c4d5e"}}}),
            "outputs",
        ),
        (
            json!({"dashboards":[{"id":"x","name":"X","widgets":[
                {"id":"w","type":"table","title":"","grid":{"x":0,"y":0,"w":1,"h":1},"config":{"query":"missing"}}
            ]}]}),
            "dashboards",
        ),
    ] {
        kind.assert_refused(&kind.request(config), field);
    }
}

#[test]
fn every_setting_marks_its_fingerprint_change() {
    let ca = TestCa::new("Dashboard CA");
    let server = ca.issue(&["localhost"], Usage::Server);
    let other = TestCa::new("Other Dashboard CA");
    let base = with(
        base(3000),
        json!({"authToken":TOKEN,"rateLimitPerSecond":10,
        "tlsCertificatePem":server.certificate,"tlsPrivateKeyPem":server.private_key,"tlsClientCaPem":ca.certificate_pem()}),
    );
    kind().assert_changes(
        &base,
        &[
            ("port", json!(3001)),
            ("heartbeatIntervalMs", json!(500)),
            ("dashboards", json!([dashboard()])),
            ("maxDraftDashboards", json!(3)),
            ("maxSnapshotRows", json!(3)),
            ("broadcastCapacity", json!(3)),
            ("maxSubscribers", json!(3)),
            ("allowQueryToken", json!(false)),
            ("corsAllowedOrigins", json!(["https://example.com"])),
            ("onPermanentFailure", json!("skip")),
            ("host", json!("::1")),
            ("maxConnections", json!(3)),
            ("headerReadTimeoutMs", json!(500)),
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
