// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The kind's lists, claims, refusals and change classes.

#[path = "../../../testing/declaration.rs"]
mod support;

use crate::{plugin, ProfilerReactionFactory};
use drasi_plugin_sdk::contracts::{InstanceClaims, KindCapabilities};
use serde_json::json;
use support::Kind;

#[test]
fn the_reaction_claims_nothing_refuses_at_its_settings_and_changes_rebuild_it() {
    let kind = Kind::of(plugin(), &ProfilerReactionFactory);
    kind.assert_lists(KindCapabilities::new());
    kind.assert_claims(
        &kind.request(json!({"windowSize": 10})),
        InstanceClaims::new(),
    );
    for field in ["windowSize", "reportIntervalMs"] {
        kind.assert_refused(&kind.request(json!({field: 0})), field);
    }
    kind.assert_changes(
        &json!({}),
        &[
            ("windowSize", json!(10)),
            ("reportIntervalMs", json!(250)),
            ("onPermanentFailure", json!("skip")),
        ],
    );
}
