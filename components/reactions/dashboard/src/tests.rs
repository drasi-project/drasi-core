// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use anyhow::Result;
use drasi_plugin_sdk::{
    contracts::{
        ComponentId, GraphChangeBatch, GraphChangeCodec, InputBinding, InputEnvelope,
        OutputEndpoint, PortId, ReactionOutputs, StreamId,
    },
    lifecycle::StopMode,
    testing::{contexts, create_reaction, network::free_port},
    types::models::{
        Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
    },
    Factory, PluginReaction,
};
use serde_json::{json, Value};

use crate::{
    snapshots::{Materialized, ReadFailure},
    DashboardReactionConfig, DashboardReactionFactory,
};

mod conformance;
mod declaration;
mod listener;

const ID: &str = "268e23f4-4a61-59ee-8d8f-0ab7a4b9f5c1";
const PRODUCER: &str = "76b8e87b-4275-567c-a37f-d48582112ba1";
const TOKEN: &str = "0123456789abcdef-token";
const WAIT: Duration = Duration::from_secs(5);

fn inputs() -> Vec<InputBinding> {
    vec![InputBinding {
        input_port: PortId::input(),
        output: OutputEndpoint::new(
            ComponentId::try_new(PRODUCER).unwrap(),
            PortId::try_new("out").unwrap(),
        ),
        stream: StreamId::try_new("q/out").unwrap(),
    }]
}

fn outputs() -> Value {
    json!({"q": {"component": PRODUCER, "port": "out"}})
}
fn base(port: u16) -> Value {
    json!({"outputs": outputs(), "port": port})
}
fn with(mut value: Value, extra: Value) -> Value {
    value
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    value
}
fn dashboard() -> Value {
    json!({"id":"warehouse","name":"Warehouse","widgets":[
        {"id":"table","type":"table","title":"Items","grid":{"x":0,"y":0,"w":12,"h":4},
         "config":{"query":"q","columns":["value"]}}
    ]})
}
fn metadata(id: &str) -> ElementMetadata {
    ElementMetadata {
        reference: ElementReference::new(PRODUCER, id),
        labels: Arc::from([Arc::from("Item")]),
        effective_from: 1,
    }
}
fn element(id: &str, values: &[(&str, i64)]) -> Element {
    let mut properties = ElementPropertyMap::new();
    for (key, value) in values {
        properties.insert(key, ElementValue::Integer(*value));
    }
    Element::Node {
        metadata: metadata(id),
        properties,
    }
}
fn insert(id: &str, value: i64) -> SourceChange {
    SourceChange::Insert {
        element: element(id, &[("value", value)]),
    }
}
fn input(changes: &[SourceChange], sequence: u64) -> InputEnvelope {
    InputEnvelope {
        execution_context: Default::default(),
        port: PortId::input(),
        envelope: GraphChangeCodec::encode_changes(
            changes,
            StreamId::try_new("q/out").unwrap(),
            sequence,
            None,
        )
        .unwrap(),
    }
}
fn apply(
    view: &Materialized,
    changes: &[SourceChange],
    sequence: u64,
    replace: bool,
    snapshot: bool,
) -> Result<()> {
    let input = input(changes, sequence);
    let batch = GraphChangeBatch::from_envelope(&input.envelope)?;
    view.apply("q", PRODUCER, "out", &batch, replace, snapshot)
}
async fn started(config: Value) -> Result<Box<dyn PluginReaction>> {
    let mut reaction = create_reaction(
        &DashboardReactionFactory,
        &ComponentId::try_new(ID)?,
        config,
        &inputs(),
    )?;
    reaction.initialize(&contexts::initialize()).await?;
    reaction.start(&mut contexts::start()).await?;
    reaction
        .snapshot_reader(&PortId::input())
        .unwrap()
        .complete_starting_state(&PortId::input())
        .await?;
    Ok(reaction)
}

#[test]
fn snapshots_and_tail_have_one_atomic_revision_boundary() -> Result<()> {
    let view = Arc::new(Materialized::new(["q"].into_iter(), 1000, 1000));
    apply(&view, &[insert("seed", 0)], 1, true, true)?;
    view.ready()?;
    let writer = view.clone();
    let thread = std::thread::spawn(move || {
        for index in 1..=100 {
            apply(
                &writer,
                &[insert(&format!("e{index}"), index)],
                index as u64 + 1,
                false,
                false,
            )
            .unwrap();
        }
    });
    let mut capture = view.subscribe(["q"].into_iter())?;
    thread.join().unwrap();
    let image = capture.snapshots.remove("q").unwrap();
    let mut revision = image.revision;
    let mut rows: BTreeMap<_, _> = image.rows.into_iter().collect();
    while let Ok(batch) = capture.changes.try_recv() {
        assert_eq!(batch.revision, revision + 1);
        revision = batch.revision;
        let value: Value = serde_json::from_str(&batch.message)?;
        for operation in value["results"].as_array().unwrap() {
            rows.insert(
                operation["k"].as_str().unwrap().to_owned(),
                operation["data"].clone(),
            );
        }
    }
    let expected = view
        .subscribe(["q"].into_iter())?
        .snapshots
        .remove("q")
        .unwrap();
    assert_eq!(rows, expected.rows.into_iter().collect());
    assert_eq!(rows.len(), 101);
    Ok(())
}

#[test]
fn lag_resynchronizes_to_the_complete_current_view() -> Result<()> {
    let view = Materialized::new(["q"].into_iter(), 10, 1);
    view.ready()?;
    let mut old = view.subscribe(["q"].into_iter())?;
    apply(&view, &[insert("a", 1)], 1, false, false)?;
    apply(&view, &[insert("b", 2)], 2, false, false)?;
    assert!(matches!(
        old.changes.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_))
    ));
    let mut fresh = view.subscribe(["q"].into_iter())?;
    assert_eq!(fresh.snapshots["q"].rows.len(), 2);
    apply(&view, &[insert("c", 3)], 3, false, false)?;
    assert_eq!(
        fresh.changes.try_recv()?.revision,
        fresh.snapshots["q"].revision + 1
    );
    Ok(())
}

#[test]
fn overflow_never_exposes_a_truncated_or_stale_successful_snapshot() -> Result<()> {
    for snapshot in [false, true] {
        let view = Materialized::new(["q"].into_iter(), 1, 2);
        apply(&view, &[insert("a", 1)], 1, true, snapshot)?;
        assert!(apply(&view, &[insert("b", 2)], 2, false, snapshot).is_err());
        view.ready()?;
        assert!(matches!(
            view.subscribe(["q"].into_iter()),
            Err(ReadFailure::TooLarge(1))
        ));
    }
    Ok(())
}

#[test]
fn replacement_patch_removed_properties_and_delete_preserve_row_semantics() -> Result<()> {
    let view = Materialized::new(["q"].into_iter(), 10, 10);
    apply(
        &view,
        &[SourceChange::Insert {
            element: element("a", &[("value", 1), ("old", 2)]),
        }],
        1,
        true,
        true,
    )?;
    apply(
        &view,
        &[SourceChange::Update {
            element: element("a", &[("value", 3)]),
            removed_properties: ["old".to_owned()].into_iter().collect(),
        }],
        2,
        false,
        false,
    )?;
    view.ready()?;
    assert_eq!(
        view.subscribe(["q"].into_iter())?.snapshots["q"].rows[0].1,
        json!({"value":3})
    );
    apply(
        &view,
        &[SourceChange::Replace {
            element: element("a", &[("next", 4)]),
        }],
        3,
        false,
        false,
    )?;
    assert_eq!(
        view.subscribe(["q"].into_iter())?.snapshots["q"].rows[0].1,
        json!({"next":4})
    );
    apply(
        &view,
        &[SourceChange::Delete {
            metadata: metadata("a"),
        }],
        4,
        false,
        false,
    )?;
    assert!(view.subscribe(["q"].into_iter())?.snapshots["q"]
        .rows
        .is_empty());
    assert_ne!(
        crate::rows::row_key("a/b", "c"),
        crate::rows::row_key("a", "b/c")
    );
    Ok(())
}

#[tokio::test]
async fn starting_state_is_chunked_and_rebuilt_on_each_activation() -> Result<()> {
    let port = free_port();
    let mut reaction = started(base(port)).await?;
    let reader = reaction.snapshot_reader(&PortId::input()).unwrap();
    reader.replace_snapshot(input(&[insert("a", 1)], 1)).await?;
    reader.replace_snapshot(input(&[insert("b", 2)], 2)).await?;
    reader.complete_starting_state(&PortId::input()).await?;
    let response: Value = listener::client()
        .get(listener::url(port, "/api/queries/q/snapshot"))
        .send()
        .await?
        .json()
        .await?;
    assert_eq!(response["rows"].as_array().unwrap().len(), 2);
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    reaction.start(&mut contexts::start()).await?;
    let response = listener::client()
        .get(listener::url(port, "/api/queries/q/snapshot"))
        .send()
        .await?;
    assert_eq!(response.status(), reqwest::StatusCode::SERVICE_UNAVAILABLE);
    reaction
        .snapshot_reader(&PortId::input())
        .unwrap()
        .complete_starting_state(&PortId::input())
        .await?;
    let response: Value = listener::client()
        .get(listener::url(port, "/api/queries/q/snapshot"))
        .send()
        .await?
        .json()
        .await?;
    assert_eq!(response["rows"], json!([]));
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    Ok(())
}

#[test]
fn strict_settings_refuse_unsafe_exposure_and_redact_secrets() -> Result<()> {
    let config = DashboardReactionConfig::parse(json!({}))?;
    assert_eq!(config.listener.host, "127.0.0.1");
    for bad in [
        json!({"host":"0.0.0.0"}),
        json!({"authToken":"short"}),
        json!({"maxSnapshotRows":0}),
        json!({"maxSubscribers":0}),
        json!({"broadcastCapacity":0}),
        json!({"maxConnections":0}),
        json!({"heartbeat_interval_ms":1}),
        json!({"unknown":true}),
        json!({"corsAllowedOrigins":["*", "https://example.com"]}),
        json!({"dashboards":[{"id":"a","name":"A","widgets":[],"unknown":true}]}),
        json!({"authTokenSecondary":TOKEN}),
        json!({"tlsClientCaPem":"bad"}),
    ] {
        assert!(
            DashboardReactionConfig::parse(bad.clone()).is_err(),
            "{bad}"
        );
    }
    let config = DashboardReactionConfig::parse(json!({"host":"0.0.0.0","authToken":TOKEN}))?;
    assert!(!format!("{config:?}").contains(TOKEN));
    DashboardReactionConfig::parse(json!({"host":"0.0.0.0","allowUnauthenticated":true}))?;
    let outputs = ReactionOutputs::from_inputs(&inputs(), &config.outputs)?;
    assert_eq!(outputs.iter().count(), 1);
    Ok(())
}

#[test]
fn malformed_widget_coordinates_are_refused_without_arithmetic_overflow() {
    let mut value = dashboard();
    value["widgets"][0]["grid"]["x"] = json!(u32::MAX);
    assert!(DashboardReactionConfig::parse(json!({"dashboards":[value]})).is_err());
}

#[tokio::test]
async fn an_unbound_stream_is_permanent_and_does_not_mutate_the_view() -> Result<()> {
    use drasi_plugin_sdk::contracts::{delivery_failure_class, DeliveryFailureClass};
    let port = free_port();
    let mut reaction = started(base(port)).await?;
    let mut unknown = input(&[insert("x", 1)], 1);
    unknown.envelope = GraphChangeCodec::encode_changes(
        &[insert("x", 1)],
        StreamId::try_new("not-bound")?,
        1,
        None,
    )?;
    let error = reaction.handle(unknown).await.unwrap_err();
    assert_eq!(
        delivery_failure_class(&error),
        Some(DeliveryFailureClass::Permanent)
    );
    reaction.handle(input(&[insert("ok", 1)], 2)).await?;
    let current: Value = listener::client()
        .get(listener::url(port, "/api/queries/q/snapshot"))
        .send()
        .await?
        .json()
        .await?;
    assert_eq!(current["rows"].as_array().unwrap().len(), 1);
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    Ok(())
}
