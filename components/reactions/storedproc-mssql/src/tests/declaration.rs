// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The kind's lists, its own refusals, and its change classes. The shared
//! claims are checked once, in the PostgreSQL reaction.

#[path = "../../../testing/declaration.rs"]
mod support;

use super::{inputs, OUTPUT_ID};
use crate::{plugin, MsSqlStoredProcReactionFactory};
use drasi_plugin_sdk::testing::network::TestCa;
use serde_json::{json, Value};
use support::{merged, Kind};

fn kind() -> Kind<'static> {
    Kind::of(plugin(), &MsSqlStoredProcReactionFactory).with_inputs(inputs())
}

fn base() -> Value {
    json!({"host": "db.example", "database": "app", "user": "drasi", "password": "pw-one",
        "outputs": {"q": {"component": OUTPUT_ID, "port": "out"}},
        "defaultTemplate": {"added": {"template": "EXEC dbo.a {{param after.id}}"}}})
}

#[test]
fn lists_and_refusals() {
    let kind = kind();
    kind.assert_lists(drasi_storedproc_common::reaction::kind_capabilities());
    let ca = TestCa::new("Drasi SQL Server declaration CA").certificate_pem();
    for (patch, field) in [
        (json!({"host": ""}), "host"),
        (json!({"port": 0}), "port"),
        (json!({"progressTable": "Not A Table"}), "progressTable"),
        (json!({"tlsCaPem": "not pem"}), "tlsCaPem"),
        (
            json!({"trustServerCertificate": true, "tlsCaPem": ca}),
            "trustServerCertificate",
        ),
        (
            json!({"routes": {"missing": {"added": {"template": "EXEC dbo.a"}}}}),
            "routes",
        ),
    ] {
        kind.assert_refused(&kind.request(merged(base(), &patch)), field);
    }
}

#[test]
fn change_classes_move_their_fingerprints_and_agree_with_update_planning() {
    kind().assert_changes(
        &base(),
        &[
            ("host", json!("db2.example")),
            ("port", json!(1434)),
            ("database", json!("other")),
            ("progressTable", json!("progress_two")),
            ("deliveryGuarantee", json!("atLeastOnce")),
            ("user", json!("someone")),
            ("password", json!("pw-two")),
            ("encryption", json!("loginOnly")),
            ("trustServerCertificate", json!(true)),
            ("hostNameInCertificate", json!("db.internal")),
            (
                "tlsCaPem",
                json!(TestCa::new("Drasi SQL Server declaration CA").certificate_pem()),
            ),
            ("onPermanentFailure", json!("skip")),
            (
                "routes",
                json!({"q": {"added": {"template": "EXEC dbo.b {{param after.id}}"}}}),
            ),
            (
                "defaultTemplate",
                json!({"added": {"template": "EXEC dbo.c {{param after.id}}"}}),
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
