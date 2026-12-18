// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The kind's lists, each instance's declaration, the fingerprints of the
//! configuration and the refusals, through the checks a host makes.

use super::*;
use drasi_plugin_sdk::contracts::{
    ComponentId, ConfigurationRefusal, FingerprintChange, InstanceDeclaration,
};
use drasi_plugin_sdk::wire::{DeclareRequest, DeclareResponse};
use serde_json::{json, Value};

const ID: &str = "08f93596-5c0d-4c5d-890a-cf015bb3d809";

fn declared(configuration: Value) -> Result<InstanceDeclaration, ConfigurationRefusal> {
    let metadata = CounterSourceFactory.metadata();
    let id = ComponentId::try_new(ID).unwrap();
    let request = DeclareRequest {
        request: drasi_plugin_sdk::testing::create_request(
            &CounterSourceFactory,
            &id,
            configuration,
        ),
        descriptor: metadata.descriptor(id).unwrap(),
        bound: Default::default(),
        unresolved: Vec::new(),
    };
    match drasi_plugin_sdk::checked_declaration(&CounterSourceFactory, &metadata, &request)
        .expect("the declaration is within the kind's lists")
    {
        DeclareResponse::Declared(declaration) => Ok(declaration),
        DeclareResponse::Refused(refusal) => Err(refusal),
    }
}

fn with(extra: Value) -> Value {
    let mut value = json!({"stream": "counter/out"});
    value
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    value
}

/// The counter provides and requires nothing: its output carries no
/// producer identity and is numbered again in every process, so a subscriber
/// that keeps its position cannot restart from it.
#[test]
fn the_kind_and_every_instance_claim_nothing() {
    plugin().unwrap();
    let metadata = CounterSourceFactory.metadata();
    assert!(metadata.kind_capabilities.is_empty());
    for configuration in [with(json!({})), with(json!({"paused": true, "count": 0}))] {
        let declaration = declared(configuration).unwrap();
        assert!(declaration.claims().is_empty());
        assert_eq!(
            declaration.relations,
            drasi_plugin_sdk::contracts::ComponentDescription::undeclared()
        );
    }
}

#[test]
fn fingerprints_follow_the_change_class_of_each_field() {
    let fingerprints =
        |configuration: Value| declared(configuration).unwrap().fingerprints.unwrap();
    let current = with(json!({}));
    for (to, expected) in [
        (json!({}), FingerprintChange::None),
        (json!({"stream": "other/out"}), FingerprintChange::None),
        (json!({"intervalMs": 10}), FingerprintChange::None),
        (json!({"paused": true}), FingerprintChange::Runtime),
        (json!({"count": 3}), FingerprintChange::State),
        (json!({"start": 3}), FingerprintChange::State),
        (json!({"step": 3}), FingerprintChange::State),
    ] {
        assert_eq!(
            fingerprints(with(to.clone())).change_from(&fingerprints(current.clone())),
            expected,
            "{to}"
        );
    }
}

/// The range rule refuses at `count`, and an interval above the fixed
/// one-day maximum at `intervalMs`.
#[test]
fn refusals_name_their_setting() {
    for (configuration, field) in [
        (json!({"start": i64::MAX, "count": 2}), "count"),
        (json!({"start": i64::MIN, "step": -1, "count": 2}), "count"),
        (json!({"intervalMs": 86_400_001}), "intervalMs"),
        (json!({"intervalMs": u64::MAX}), "intervalMs"),
    ] {
        let refusal = declared(with(configuration.clone())).unwrap_err();
        assert_eq!(
            refusal.field.as_deref(),
            Some(field),
            "{configuration}: {refusal}"
        );
    }
}

/// The maximum is a published constant, so the same configuration declares
/// the same way on every platform and at every time.
#[test]
fn the_interval_maximum_is_published_and_accepted() {
    declared(with(json!({"intervalMs": 86_400_000}))).unwrap();
    let definition = CounterSourceFactory.configuration();
    let schema =
        drasi_plugin_sdk::config::json_schema(&definition.published(), Some(&definition.details()));
    assert_eq!(
        schema["properties"]["intervalMs"]["maximum"],
        json!(86_400_000),
        "{schema}"
    );
}

#[test]
fn the_settings_structs_are_current() -> anyhow::Result<()> {
    drasi_plugin_sdk::settings::check(
        &plugin()?,
        concat!(env!("CARGO_MANIFEST_DIR"), "/src/settings.rs"),
    )
}

/// The counter needs no outside input: every offer is accepted, and `next`
/// returns the next value, also for an offer made while paused or stopped.
struct Emits;

#[async_trait::async_trait]
impl drasi_plugin_sdk::testing::SourceProbe for Emits {
    async fn offer(
        &self,
        _configuration: &Value,
    ) -> anyhow::Result<drasi_plugin_sdk::testing::Offer> {
        Ok(drasi_plugin_sdk::testing::Offer::Accepted)
    }
}

async fn conformance() -> anyhow::Result<()> {
    let suite = drasi_plugin_sdk::testing::SourceConformance::new(&CounterSourceFactory, ID)?;
    let base = with(json!({}));
    suite.lifecycle(base.clone(), &Emits).await?;
    suite.cancelled_start(base.clone(), &Emits).await?;
    // `dispose_after_failed_initialize` does not apply: construction validates
    // the configuration and `initialize` has nothing that can fail.
    suite.erase(base.clone()).await?;
    suite.dispose_matrix(base.clone()).await?;
    suite.configuration_round_trip(&[
        base.clone(),
        with(json!({"count": 0, "start": -3, "step": -2, "intervalMs": 5, "paused": true})),
    ])?;
    suite.change_matrix(
        &base,
        &[
            (
                with(json!({"intervalMs": 10})),
                Some(FingerprintChange::None),
            ),
            (
                with(json!({"paused": true})),
                Some(FingerprintChange::Runtime),
            ),
            (with(json!({"count": 3})), Some(FingerprintChange::State)),
            (with(json!({"start": 3})), Some(FingerprintChange::State)),
            (with(json!({"step": 3})), Some(FingerprintChange::State)),
            (with(json!({"start": i64::MAX, "count": 2})), None),
        ],
    )?;
    suite
        .apply(base.clone(), with(json!({"intervalMs": 1})), &Emits)
        .await
}

#[tokio::test(flavor = "current_thread")]
async fn conformance_current_thread() -> anyhow::Result<()> {
    conformance().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conformance_multi_thread() -> anyhow::Result<()> {
    conformance().await
}
