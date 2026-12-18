// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The kind's lists, claims, refusals and change classes.

#[path = "../../../testing/declaration.rs"]
mod support;

use super::{inputs, SOURCE};
use crate::{plugin, LogReactionFactory};
use drasi_plugin_sdk::contracts::{InstanceClaims, KindCapabilities};
use serde_json::json;
use support::Kind;

fn kind() -> Kind<'static> {
    Kind::of(plugin(), &LogReactionFactory).with_inputs(inputs())
}

#[test]
fn the_reaction_claims_nothing() {
    let kind = kind();
    kind.assert_lists(KindCapabilities::new());
    kind.assert_claims(
        &kind.request(json!({"onPermanentFailure": "skip"})),
        InstanceClaims::new(),
    );
}

#[test]
fn refusals_name_their_setting() {
    let kind = kind();
    for (configuration, field) in [
        (
            json!({"outputs": {"bad alias": {"component": SOURCE}}}),
            "outputs",
        ),
        (
            json!({"outputs": {"q": {"component": "7d0e6d2c-5c4c-4f43-9a0e-0d1e2b3c4d5e"}}}),
            "outputs",
        ),
        (
            json!({"routes": {"missing": {"added": {"template": "x"}}}}),
            "routes",
        ),
        (json!({"target": "a\u{7}b"}), "target"),
    ] {
        kind.assert_refused(&kind.request(configuration), field);
    }
}

#[test]
fn change_classes_move_their_fingerprints_and_agree_with_update_planning() {
    kind().assert_changes(
        &json!({"outputs": {"q": {"component": SOURCE}}}),
        &[
            ("routes", json!({"q": {"added": {"template": "x"}}})),
            ("defaultTemplate", json!({"added": {"template": "x"}})),
            ("format", json!("compact")),
            ("includeHeader", json!(true)),
            ("level", json!("warn")),
            ("target", json!("other")),
            ("output", json!("stderr")),
            ("renderFailurePolicy", json!("strict")),
            ("onPermanentFailure", json!("skip")),
        ],
    );
}

#[test]
fn outputs_is_the_derived_input_labels_setting() {
    kind().assert_outputs_are_the_input_labels();
}
