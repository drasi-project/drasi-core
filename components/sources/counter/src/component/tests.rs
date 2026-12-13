// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::CounterSourceFactory;
use drasi_plugin_sdk::contracts::ComponentId;
use drasi_plugin_sdk::lifecycle::{DisposeReason, StateIntent, StopMode};
use drasi_plugin_sdk::testing::contexts;
use drasi_plugin_sdk::{wire::CreateRequest, Factory};
use serde_json::json;

fn request(configuration: serde_json::Value) -> anyhow::Result<CreateRequest> {
    let metadata = CounterSourceFactory.metadata();
    Ok(CreateRequest {
        id: ComponentId::try_new("08f93596-5c0d-4c5d-890a-cf015bb3d809")?,
        implementation: metadata.implementation,
        configuration_version: metadata.configuration_version,
        configuration,
        inputs: Vec::new(),
        scope: None,
        activation_credentials_bound: false,
        update_directive: None,
    })
}

fn value(output: &OutputEnvelope) -> anyhow::Result<i64> {
    let changes = GraphChangeCodec::decode_changes(&output.envelope)?;
    let [SourceChange::Insert {
        element: Element::Node { properties, .. },
    }] = changes.as_slice()
    else {
        anyhow::bail!("counter did not emit one inserted node")
    };
    let Some(ElementValue::Integer(value)) = properties.get("value") else {
        anyhow::bail!("counter did not emit an integer")
    };
    Ok(*value)
}

#[tokio::test]
async fn interval_update_retains_identity_sequence_and_emitted_values() -> anyhow::Result<()> {
    let current = request(json!({"stream": "counter-stream", "count": 3, "start": 10}))?;
    let mut proposed = current.clone();
    proposed.configuration["intervalMs"] = json!(1);
    let update = UpdateRequest {
        current: current.clone(),
        proposed,
    };
    // `intervalMs` is live: neither fingerprint moves, and the live counter
    // applies it in place.
    assert_eq!(
        drasi_plugin_sdk::testing::change_class(
            &CounterSourceFactory,
            current.configuration.clone(),
            update.proposed.configuration.clone(),
        )?,
        drasi_plugin_sdk::contracts::FingerprintChange::None
    );
    let plan = plan_update(&update)?;
    assert_eq!(plan.mode, ComponentUpdateMode::InPlace);
    assert_eq!(plan.data, ComponentUpdateData::Preserve);
    let (mut counter, control) = CounterSource::new(
        CounterSourceFactory
            .metadata()
            .descriptor(current.id.clone())?,
        current.configuration.clone(),
    )?;
    counter.initialize(&contexts::initialize()).await?;
    counter.start(&mut contexts::start()).await?;
    let first = counter
        .next()
        .await?
        .ok_or_else(|| anyhow::anyhow!("first value missing"))?;
    assert_eq!(value(&first)?, 10);
    assert_eq!(first.envelope.system().sequence(), 1);
    assert_eq!(counter.emitted, 1);
    counter.pause(&contexts::pause()).await?;
    control.0.send_replace(true);
    counter
        .apply(
            &contexts::apply(ComponentUpdateMode::InPlace.into()),
            &ApplyUpdateRequest {
                operation_id: "change-interval".into(),
                request: update,
                plan,
                live_facts: None,
            },
        )
        .await?;
    counter.resume(&contexts::resume()).await?;
    assert!(*counter.paused.borrow());
    control.0.send_replace(false);
    assert_eq!(counter.descriptor.id(), &current.id);
    assert_eq!(counter.emitted, 1);
    let second = counter
        .next()
        .await?
        .ok_or_else(|| anyhow::anyhow!("second value missing"))?;
    assert_eq!(value(&second)?, 11);
    assert_eq!(second.envelope.system().sequence(), 2);
    assert_eq!(counter.emitted, 2);
    counter.stop(&contexts::stop(StopMode::Drain)).await?;
    counter.start(&mut contexts::start()).await?;
    let third = counter
        .next()
        .await?
        .ok_or_else(|| anyhow::anyhow!("third value missing"))?;
    assert_eq!(value(&third)?, 12);
    assert_eq!(third.envelope.system().sequence(), 3);
    assert!(counter.next().await?.is_none());
    counter.stop(&contexts::stop(StopMode::Drain)).await?;
    counter
        .dispose(&contexts::dispose(
            DisposeReason::Shutdown,
            StateIntent::Preserve,
            1,
        )?)
        .await?;
    Ok(())
}

/// Every other change is a state change (the counted range) or a runtime
/// change (`paused`) by the fingerprints, which the live counter does not
/// apply in place.
#[test]
fn other_changes_rebuild_the_counter_and_the_live_counter_refuses_them() -> anyhow::Result<()> {
    use drasi_plugin_sdk::contracts::FingerprintChange::{Runtime, State};
    let current = request(json!({"stream": "counter-stream"}))?;
    for (field, replacement, class) in [
        ("count", json!(20), State),
        ("start", json!(50), State),
        ("step", json!(2), State),
        ("paused", json!(true), Runtime),
    ] {
        let mut proposed = current.clone();
        proposed.configuration[field] = replacement;
        assert_eq!(
            drasi_plugin_sdk::testing::change_class(
                &CounterSourceFactory,
                current.configuration.clone(),
                proposed.configuration.clone(),
            )?,
            class,
            "{field}"
        );
        assert!(
            plan_update(&UpdateRequest {
                current: current.clone(),
                proposed,
            })
            .is_err(),
            "{field} was accepted as an interval-only update"
        );
    }
    let mut proposed = current.clone();
    proposed.configuration["stream"] = json!("different-stream");
    assert!(plan_update(&UpdateRequest {
        current: current.clone(),
        proposed,
    })
    .is_err());
    let mut proposed = current.clone();
    proposed.id = ComponentId::generate();
    assert!(plan_update(&UpdateRequest { current, proposed }).is_err());
    Ok(())
}

#[tokio::test]
async fn stale_or_forged_update_does_not_change_the_counter() -> anyhow::Result<()> {
    let current = request(json!({"stream": "counter-stream"}))?;
    let mut proposed = current.clone();
    proposed.configuration["intervalMs"] = json!(1);
    let (mut counter, _control) = CounterSource::new(
        CounterSourceFactory
            .metadata()
            .descriptor(current.id.clone())?,
        current.configuration.clone(),
    )?;
    counter.initialize(&contexts::initialize()).await?;
    counter.start(&mut contexts::start()).await?;
    let mut update = ApplyUpdateRequest {
        operation_id: "unsupported-reset".into(),
        request: UpdateRequest { current, proposed },
        plan: ComponentUpdatePlan {
            mode: ComponentUpdateMode::InPlace,
            data: ComponentUpdateData::Rebootstrap,
        },
        live_facts: None,
    };
    assert!(counter
        .apply(
            &contexts::apply(ComponentUpdateMode::InPlace.into()),
            &update
        )
        .await
        .is_err());
    assert_eq!(counter.configuration.interval_ms, 0);
    update.plan.data = ComponentUpdateData::Preserve;
    update.request.current.configuration["count"] = json!(50);
    update.request.proposed.configuration["count"] = json!(50);
    assert!(counter
        .apply(
            &contexts::apply(ComponentUpdateMode::InPlace.into()),
            &update
        )
        .await
        .is_err());
    assert_eq!(counter.configuration.count, 10);
    counter.stop(&contexts::stop(StopMode::Drain)).await?;
    counter
        .dispose(&contexts::dispose(
            DisposeReason::Shutdown,
            StateIntent::Preserve,
            1,
        )?)
        .await?;
    Ok(())
}

#[test]
fn configuration_keys_are_camel_case() -> anyhow::Result<()> {
    drasi_plugin_sdk::config::ensure_camel_case(&crate::config::definition().published())?;
    let parsed = Configuration::parse(json!({"stream": "counter/out", "intervalMs": 7}))?;
    assert_eq!(parsed.interval_ms, 7);
    assert!(Configuration::parse(json!({"stream": "counter/out", "interval_ms": 7})).is_err());
    Ok(())
}
