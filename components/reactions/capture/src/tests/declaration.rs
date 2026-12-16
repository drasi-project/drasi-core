// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The kind's lists, claims, refusals and change classes.

#[path = "../../../testing/declaration.rs"]
mod support;

use crate::{plugin, CaptureReactionFactory};
use drasi_plugin_sdk::contracts::{InstanceClaims, KindCapabilities};
use serde_json::json;
use support::Kind;

#[test]
fn the_reaction_claims_nothing_refuses_at_its_settings_and_changes_rebuild_it() {
    let kind = Kind::of(plugin(), &CaptureReactionFactory);
    kind.assert_lists(KindCapabilities::new());
    kind.assert_claims(
        &kind.request(json!({"path": "capture.jsonl", "append": true})),
        InstanceClaims::new(),
    );
    kind.assert_refused(&kind.request(json!({"path": ""})), "path");
    kind.assert_changes(
        &json!({"path": "capture.jsonl"}),
        &[
            ("path", json!("other.jsonl")),
            ("append", json!(true)),
            ("onPermanentFailure", json!("skip")),
        ],
    );
}
