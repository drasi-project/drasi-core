// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::component::MockSource;
use crate::config::DataType;
use crate::generator::{initial_mesh_edges, Generator, TickTime};
use anyhow::Context;
use drasi_plugin_sdk::config::ensure_camel_case;
use drasi_plugin_sdk::contracts::{BootstrapLabels, ComponentId, OutputEnvelope, StreamId};
use drasi_plugin_sdk::lifecycle::{
    ApplyError, DisposeReason, FailureKind, StateIntent, StopMode, UpdateBoundary,
};
use drasi_plugin_sdk::testing::{contexts, update_request, Offer, SourceConformance, SourceProbe};
use drasi_plugin_sdk::types::models::{Element, ElementValue, SourceChange};
use drasi_plugin_sdk::types::schema::PropertyType;
use drasi_plugin_sdk::{
    wire::ApplyUpdateRequest, BootstrapFactory, BootstrapSession, ControlMessage,
    ControlNotification, PluginBootstrapProvider, PluginComponent, PluginControlHandler,
    PluginSource, ServedSource,
};
use futures::TryStreamExt;
use rand::{rngs::StdRng, SeedableRng};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::time::Duration;

fn id(suffix: u8) -> ComponentId {
    ComponentId::try_new(format!("6d0c1f3e-58a4-4c1b-9d7e-0000000000{suffix:02x}"))
        .expect("fixture UUID")
}

fn source(suffix: u8, configuration: Value) -> anyhow::Result<MockSource> {
    MockSource::new(
        MockSourceFactory.metadata().descriptor(id(suffix))?,
        configuration,
    )
}

fn change_of(output: &OutputEnvelope) -> anyhow::Result<SourceChange> {
    let mut changes = GraphChangeCodec::decode_changes(&output.envelope)?;
    anyhow::ensure!(changes.len() == 1, "one change per envelope");
    Ok(changes.remove(0))
}

async fn next_change(source: &mut MockSource) -> anyhow::Result<SourceChange> {
    let output = tokio::time::timeout(Duration::from_secs(60), source.next())
        .await
        .context("next timed out")??
        .context("the mock source is unbounded")?;
    change_of(&output)
}

fn element_of(change: &SourceChange) -> Option<&Element> {
    match change {
        SourceChange::Insert { element }
        | SourceChange::Update { element, .. }
        | SourceChange::Replace { element } => Some(element),
        _ => None,
    }
}

fn element_id(change: &SourceChange) -> String {
    match change {
        SourceChange::Delete { metadata } => metadata.reference.element_id.to_string(),
        _ => element_of(change)
            .expect("element change")
            .reference()
            .element_id
            .to_string(),
    }
}

fn label(change: &SourceChange) -> String {
    match change {
        SourceChange::Delete { metadata } => metadata.labels[0].to_string(),
        _ => element_of(change)
            .expect("element change")
            .metadata()
            .labels[0]
            .to_string(),
    }
}

fn property(change: &SourceChange, name: &str) -> Option<ElementValue> {
    element_of(change)?.properties().get(name).cloned()
}

async fn started(source: &mut MockSource) -> anyhow::Result<()> {
    source.initialize(&contexts::initialize()).await?;
    source.start(&mut contexts::start()).await?;
    Ok(())
}

fn inject_message(change: &SourceChange) -> anyhow::Result<ControlMessage> {
    Ok(ControlMessage {
        from: id(0xff),
        generation: 1,
        direction: drasi_plugin_sdk::ControlDirection::Upstream,
        notification: ControlNotification::Custom {
            kind: injection::INJECT_CONTROL.into(),
            payload: serde_json::to_value(change)?,
        },
    })
}

fn injected_node(name: &str) -> SourceChange {
    SourceChange::Insert {
        element: Element::Node {
            metadata: drasi_plugin_sdk::types::models::ElementMetadata {
                reference: drasi_plugin_sdk::types::models::ElementReference::new("injected", name),
                labels: std::sync::Arc::from([std::sync::Arc::from("Injected")]),
                effective_from: 7,
            },
            properties: Default::default(),
        },
    }
}

// Configuration

#[test]
fn configuration_is_camel_case_with_serde_defaults() -> anyhow::Result<()> {
    let definition = config::definition();
    ensure_camel_case(&definition.published())?;
    let details = definition.details();
    let parsed = MockSourceConfig::parse(json!({"stream": "mock"}))?;
    assert_eq!(parsed.data_type, DataType::Generic {});
    assert_eq!(parsed.interval_ms, DEFAULT_INTERVAL_MS);
    assert_eq!(
        details.fields["dataType"].default,
        Some(serde_json::to_value(&parsed.data_type)?)
    );
    assert_eq!(
        details.fields["intervalMs"].default,
        Some(json!(parsed.interval_ms))
    );
    let sensors =
        MockSourceConfig::parse(json!({"stream": "mock", "dataType": {"type": "sensorReading"}}))?;
    assert_eq!(
        sensors.data_type,
        DataType::SensorReading {
            sensor_count: DEFAULT_SENSOR_COUNT,
            mesh: false
        }
    );
    Ok(())
}

#[test]
fn configuration_rejects_invalid_values_and_unknown_keys() {
    for invalid in [
        json!({}),
        json!({"stream": "mock", "intervalMs": 0}),
        json!({"stream": "mock", "intervalMs": MAX_INTERVAL_MS + 1}),
        json!({"stream": "mock", "interval_ms": 10}),
        json!({"stream": "mock", "data_type": {"type": "counter"}}),
        json!({"stream": "mock", "dataType": {"type": "sensor_reading"}}),
        json!({"stream": "mock", "dataType": {"type": "sensorReading", "sensorCount": 0}}),
        json!({"stream": "mock", "dataType": {"type": "sensorReading", "sensorCount": MAX_SENSOR_COUNT + 1}}),
        json!({"stream": "mock", "dataType": {"type": "sensorReading", "sensor_count": 3}}),
        json!({"stream": "mock", "dataType": {"type": "counter", "mesh": true}}),
        json!({"stream": "mock", "dataType": {"type": "unknown"}}),
        json!({"stream": "mock", "extra": 1}),
    ] {
        assert!(
            MockSourceConfig::parse(invalid.clone()).is_err(),
            "{invalid} was accepted"
        );
    }
}

#[test]
fn plugin_definition_validates() -> anyhow::Result<()> {
    plugin()?;
    Ok(())
}

// Generation

#[test]
fn counter_and_generic_insert_numbered_nodes_with_a_timestamp() {
    let at = TickTime {
        millis: 1_700_000_000_000,
        timestamp: "2023-11-14T22:13:20+00:00".into(),
    };
    let mut rng = StdRng::seed_from_u64(1);
    let mut counter = Generator::new(DataType::Counter {}, "src");
    for tick in 1..=3i64 {
        let [change] = counter.tick(&mut rng, &at).try_into().expect("one change");
        assert!(matches!(change, SourceChange::Insert { .. }));
        assert_eq!(element_id(&change), format!("counter_{tick}"));
        assert_eq!(label(&change), COUNTER_LABEL);
        assert_eq!(
            property(&change, "value"),
            Some(ElementValue::Integer(tick))
        );
        assert_eq!(
            property(&change, "timestamp"),
            Some(ElementValue::String(at.timestamp.clone()))
        );
        let element = element_of(&change).expect("node");
        assert_eq!(element.metadata().effective_from, at.millis);
        assert_eq!(element.reference().namespace.as_ref(), "src");
    }
    let mut generic = Generator::new(DataType::Generic {}, "src");
    let [change] = generic.tick(&mut rng, &at).try_into().expect("one change");
    assert_eq!(element_id(&change), "generic_1");
    assert_eq!(label(&change), GENERIC_LABEL);
    assert!(matches!(
        property(&change, "value"),
        Some(ElementValue::Integer(value)) if i32::try_from(value).is_ok()
    ));
    assert_eq!(
        property(&change, "message"),
        Some(ElementValue::String(GENERIC_MESSAGE.into()))
    );
}

#[test]
fn sensors_are_inserted_once_then_updated() {
    let at = TickTime::now();
    let mut rng = StdRng::seed_from_u64(2);
    let mut generator = Generator::new(
        DataType::SensorReading {
            sensor_count: 3,
            mesh: false,
        },
        "src",
    );
    let mut seen = HashSet::new();
    for _ in 0..50 {
        let [change] = generator.tick(&mut rng, &at).try_into().expect("node only");
        let id = element_id(&change);
        assert!(["sensor_0", "sensor_1", "sensor_2"].contains(&id.as_str()));
        assert_eq!(
            matches!(change, SourceChange::Insert { .. }),
            seen.insert(id.clone())
        );
        assert_eq!(
            property(&change, "sensor_id"),
            Some(ElementValue::String(id.into()))
        );
        let Some(ElementValue::Float(temperature)) = property(&change, "temperature") else {
            panic!("temperature")
        };
        let Some(ElementValue::Float(humidity)) = property(&change, "humidity") else {
            panic!("humidity")
        };
        assert!((20.0..30.0).contains(&temperature.0));
        assert!((40.0..60.0).contains(&humidity.0));
    }
    assert_eq!(seen.len(), 3);
}

#[test]
fn sensor_mesh_inserts_sensors_then_a_ring_with_updated_and_rewired_chords() {
    let at = TickTime::now();
    let mut rng = StdRng::seed_from_u64(3);
    let mut generator = Generator::new(
        DataType::SensorReading {
            sensor_count: 5,
            mesh: true,
        },
        "src",
    );
    for sensor in 0..4 {
        let changes = generator.tick(&mut rng, &at);
        assert_eq!(changes.len(), 1);
        assert!(matches!(changes[0], SourceChange::Insert { .. }));
        assert_eq!(element_id(&changes[0]), format!("sensor_{sensor}"));
    }
    // The fifth sensor completes the nodes; the mesh is seeded in the same tick.
    let fifth = generator.tick(&mut rng, &at);
    assert_eq!(element_id(&fifth[0]), "sensor_4");
    let relations = &fifth[1..];
    let ids: Vec<_> = relations.iter().map(element_id).collect();
    assert_eq!(
        ids,
        [
            "mesh_ring_0",
            "mesh_ring_1",
            "mesh_ring_2",
            "mesh_ring_3",
            "mesh_ring_4",
            "mesh_chord_0"
        ]
    );
    for relation in relations {
        assert!(matches!(relation, SourceChange::Insert { .. }));
        assert_eq!(label(relation), CONNECTED_TO);
        let Some(ElementValue::Float(strength)) = property(relation, "strength") else {
            panic!("strength")
        };
        assert!((0.3..1.0).contains(&strength.0));
    }
    let Some(Element::Relation {
        in_node, out_node, ..
    }) = element_of(&relations[5])
    else {
        panic!("relation")
    };
    assert_eq!(
        (in_node.element_id.as_ref(), out_node.element_id.as_ref()),
        ("sensor_0", "sensor_2")
    );
    // Tick 6: a node update and, as a multiple of 3, a strength update.
    let sixth = generator.tick(&mut rng, &at);
    assert_eq!(sixth.len(), 2);
    assert!(matches!(sixth[0], SourceChange::Update { .. }));
    assert!(matches!(sixth[1], SourceChange::Update { .. }));
    assert_eq!(element_id(&sixth[1]), "mesh_ring_0");
    // Tick 7: the first chord is rewired.
    let seventh = generator.tick(&mut rng, &at);
    assert!(matches!(seventh[0], SourceChange::Update { .. }));
    assert!(matches!(&seventh[1], SourceChange::Delete { .. }));
    assert_eq!(element_id(&seventh[1]), "mesh_chord_0");
    assert_eq!(label(&seventh[1]), CONNECTED_TO);
    assert!(matches!(seventh[2], SourceChange::Insert { .. }));
    assert_eq!(element_id(&seventh[2]), "mesh_chord_1");
    for _ in 8..=100 {
        generator.tick(&mut rng, &at);
        let edges = generator.mesh_edges();
        let pairs: HashSet<_> = edges.iter().map(|edge| (edge.from, edge.to)).collect();
        assert_eq!(pairs.len(), edges.len(), "no duplicate links");
        assert!(edges.iter().all(|edge| edge.from != edge.to && edge.to < 5));
    }
}

#[test]
fn initial_mesh_has_a_ring_and_non_adjacent_chords() {
    assert!(initial_mesh_edges(1).is_empty());
    for count in 2..40 {
        let edges = initial_mesh_edges(count);
        assert_eq!(
            edges.iter().filter(|edge| !edge.chord).count(),
            count as usize
        );
        for chord in edges.iter().filter(|edge| edge.chord) {
            assert_ne!(chord.to, (chord.from + 1) % count);
            assert_ne!(chord.from, (chord.to + 1) % count);
        }
    }
}

#[test]
fn schema_matches_each_data_type() {
    let counter = schema(&DataType::Counter {});
    assert_eq!(counter.nodes[0].label, COUNTER_LABEL);
    assert!(counter.relations.is_empty());
    let generic = schema(&DataType::Generic {});
    assert_eq!(
        generic.nodes[0]
            .properties
            .iter()
            .map(|property| property.name.as_str())
            .collect::<Vec<_>>(),
        ["value", "message", "timestamp"]
    );
    let sensors = schema(&DataType::SensorReading {
        sensor_count: 2,
        mesh: false,
    });
    assert_eq!(sensors.nodes[0].label, SENSOR_LABEL);
    assert!(sensors.relations.is_empty());
    let mesh = schema(&DataType::SensorReading {
        sensor_count: 2,
        mesh: true,
    });
    assert_eq!(mesh.relations[0].label, CONNECTED_TO);
    assert_eq!(mesh.relations[0].from.as_deref(), Some(SENSOR_LABEL));
    assert_eq!(
        mesh.relations[0].properties[0].data_type,
        Some(PropertyType::Float)
    );
}

// The source

#[tokio::test(start_paused = true)]
async fn sensor_mesh_example_emits_sensors_then_relations_and_updates() -> anyhow::Result<()> {
    let mut source = source(
        1,
        json!({
            "stream": "sensors",
            "dataType": {"type": "sensorReading", "sensorCount": 5, "mesh": true},
            "intervalMs": 1000
        }),
    )?
    .with_seed(4);
    let reader = source.source_schema_reader().context("schema reader")?;
    assert_eq!(
        reader.describe_schema().await?,
        Some(schema(&DataType::SensorReading {
            sensor_count: 5,
            mesh: true
        }))
    );
    started(&mut source).await?;
    let start = tokio::time::Instant::now();
    let mut emitted = Vec::new();
    let mut sequences = Vec::new();
    while emitted.len() < 13 {
        let output = source.next().await?.context("unbounded")?;
        assert_eq!(output.port.as_str(), OUT_PORT);
        assert_eq!(
            output.envelope.system().stream(),
            &StreamId::try_new("sensors")?
        );
        sequences.push(output.envelope.system().sequence());
        emitted.push(change_of(&output)?);
    }
    // Five sensor inserts, six relation inserts, then the updates of tick 6.
    for (index, change) in emitted[..5].iter().enumerate() {
        assert!(matches!(change, SourceChange::Insert { .. }));
        assert_eq!(element_id(change), format!("sensor_{index}"));
    }
    assert!(emitted[5..11].iter().all(
        |change| matches!(change, SourceChange::Insert { .. }) && label(change) == CONNECTED_TO
    ));
    assert!(emitted[11..13]
        .iter()
        .all(|change| matches!(change, SourceChange::Update { .. })));
    assert_eq!(sequences, (1..=13).collect::<Vec<_>>());
    // Six ticks: the first is immediate, the others one interval apart.
    assert_eq!(start.elapsed(), Duration::from_millis(5000));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn lifecycle_gates_generation_and_restart_continues_element_ids() -> anyhow::Result<()> {
    let mut source = source(2, json!({"stream": "s", "dataType": {"type": "counter"}}))?;
    assert!(source.next().await.is_err(), "not started");
    source.initialize(&contexts::initialize()).await?;
    let cancelled = source
        .start(&mut contexts::cancelled_start())
        .await
        .expect_err("cancelled start");
    assert_eq!(cancelled.kind(), FailureKind::Cancelled);
    assert!(
        source.next().await.is_err(),
        "a cancelled start runs nothing"
    );
    source.start(&mut contexts::start()).await?;
    assert!(source.start(&mut contexts::start()).await.is_err());
    let start = tokio::time::Instant::now();
    assert_eq!(element_id(&next_change(&mut source).await?), "counter_1");
    assert_eq!(element_id(&next_change(&mut source).await?), "counter_2");
    assert_eq!(start.elapsed(), Duration::from_millis(DEFAULT_INTERVAL_MS));

    source.pause(&contexts::pause()).await?;
    assert!(
        tokio::time::timeout(Duration::from_secs(3600), source.next())
            .await
            .is_err(),
        "a paused source emits nothing"
    );
    source.resume(&contexts::resume()).await?;
    assert_eq!(element_id(&next_change(&mut source).await?), "counter_3");

    source.stop(&contexts::stop(StopMode::Drain)).await?;
    assert!(source.next().await.is_err(), "stopped");
    source.start(&mut contexts::start()).await?;
    assert_eq!(element_id(&next_change(&mut source).await?), "counter_4");
    source.stop(&contexts::stop(StopMode::Abort)).await?;
    for attempt in [1, 2] {
        source
            .dispose(&contexts::dispose(
                DisposeReason::Removal,
                StateIntent::Erase,
                attempt,
            )?)
            .await?;
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn injected_changes_precede_generated_ones_only_while_running() -> anyhow::Result<()> {
    let mut source = source(3, json!({"stream": "s", "intervalMs": 60_000}))?;
    let control = source.control();
    let injector = injection::injector(&id(3)).context("registered injector")?;
    let first = injected_node("first");
    assert!(!injector.inject(first.clone()), "refused before start");
    assert!(control
        .on_message(inject_message(&first)?, Default::default())
        .await
        .is_err());
    started(&mut source).await?;
    assert_eq!(element_id(&next_change(&mut source).await?), "generic_1");
    assert!(injector.inject(first.clone()));
    control
        .on_message(
            inject_message(&injected_node("second"))?,
            Default::default(),
        )
        .await?;
    let start = tokio::time::Instant::now();
    assert_eq!(next_change(&mut source).await?, first);
    assert_eq!(element_id(&next_change(&mut source).await?), "second");
    assert_eq!(start.elapsed(), Duration::ZERO, "no wait for the timer");
    source.pause(&contexts::pause()).await?;
    assert!(!injector.inject(injected_node("paused")));
    source.resume(&contexts::resume()).await?;
    let unknown = ControlMessage {
        notification: ControlNotification::Custom {
            kind: "drasi.mock.unknown".into(),
            payload: Value::Null,
        },
        ..inject_message(&first)?
    };
    assert!(control
        .on_message(unknown, Default::default())
        .await
        .is_err());
    source.stop(&contexts::stop(StopMode::Drain)).await?;
    assert!(!injector.inject(injected_node("stopped")));
    Ok(())
}

// Management

fn interval_update(current: Value, interval: u64) -> anyhow::Result<ApplyUpdateRequest> {
    let mut proposed = current.clone();
    proposed["intervalMs"] = json!(interval);
    let request = update_request(&MockSourceFactory, &id(4), current, proposed);
    let plan = crate::config::assess(&request)?
        .plan()
        .context("supported")?;
    Ok(ApplyUpdateRequest {
        operation_id: "interval".into(),
        request,
        plan,
        live_facts: None,
    })
}

#[tokio::test(start_paused = true)]
async fn interval_updates_apply_when_paused_or_stopped_and_refuse_otherwise() -> anyhow::Result<()>
{
    let current = json!({"stream": "s", "dataType": {"type": "counter"}, "intervalMs": 1000});
    let mut source = source(4, current.clone())?;
    started(&mut source).await?;
    next_change(&mut source).await?;
    let apply = contexts::apply(UpdateBoundary::Pause);
    let update = interval_update(current.clone(), 10)?;
    let management = source.management().context("management")?;
    let refused = management.apply(&apply, &update).await;
    assert!(matches!(
        refused,
        Err(ApplyError::Refused {
            now_requires: Some(UpdateBoundary::Pause),
            ..
        })
    ));

    source.pause(&contexts::pause()).await?;
    let mut forged = update.clone();
    forged.request.current.configuration["intervalMs"] = json!(5);
    let management = source.management().context("management")?;
    assert!(matches!(
        management.apply(&apply, &forged).await,
        Err(ApplyError::Refused { .. })
    ));
    let mut wrong_plan = update.clone();
    wrong_plan.plan.mode = ComponentUpdateMode::Restart;
    assert!(matches!(
        management.apply(&apply, &wrong_plan).await,
        Err(ApplyError::Refused { .. })
    ));
    management.apply(&apply, &update).await?;
    source.resume(&contexts::resume()).await?;
    assert_eq!(source.configuration()?["intervalMs"], json!(10));
    let start = tokio::time::Instant::now();
    assert_eq!(element_id(&next_change(&mut source).await?), "counter_2");
    assert_eq!(element_id(&next_change(&mut source).await?), "counter_3");
    assert_eq!(start.elapsed(), Duration::from_millis(10));

    source.stop(&contexts::stop(StopMode::Drain)).await?;
    let current = source.configuration()?;
    let update = interval_update(current, 20)?;
    source
        .management()
        .context("management")?
        .apply(&contexts::apply(UpdateBoundary::Pause), &update)
        .await?;
    assert_eq!(source.configuration()?["intervalMs"], json!(20));
    Ok(())
}

// Conformance kit

struct Probe(ComponentId);

#[async_trait::async_trait]
impl SourceProbe for Probe {
    async fn offer(&self, _configuration: &Value) -> anyhow::Result<Offer> {
        let injector = injection::injector(&self.0).context("no live mock source")?;
        Ok(if injector.inject(injected_node("probe")) {
            Offer::Accepted
        } else {
            Offer::Refused
        })
    }
}

async fn conformance(suffix: u8) -> anyhow::Result<()> {
    let id = id(suffix);
    let suite = SourceConformance::new(&MockSourceFactory, id.as_str())?;
    let probe = Probe(id);
    let configuration = json!({"stream": "mock", "intervalMs": 60_000});
    suite.lifecycle(configuration.clone(), &probe).await?;
    suite.cancelled_start(configuration.clone(), &probe).await?;
    suite.erase(configuration.clone()).await?;
    suite.dispose_matrix(configuration.clone()).await?;
    // `dispose_after_failed_initialize` does not apply: `initialize` does
    // nothing that can fail.
    suite.configuration_round_trip(&[
        json!({"stream": "mock"}),
        json!({"stream": "mock", "dataType": {"type": "counter"}, "intervalMs": 1}),
        json!({"stream": "mock", "dataType": {"type": "sensorReading", "sensorCount": 3, "mesh": true}}),
    ])?;
    suite.change_matrix(
        &configuration,
        &[
            (
                json!({"stream": "mock", "intervalMs": 5}),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::None),
            ),
            (
                json!({"stream": "mock", "intervalMs": 60_000}),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::None),
            ),
            (
                json!({"stream": "other", "intervalMs": 60_000}),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::None),
            ),
            (
                json!({"stream": "mock", "intervalMs": 60_000, "dataType": {"type": "counter"}}),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::State),
            ),
            (json!({"stream": "mock", "intervalMs": 0}), None),
        ],
    )?;
    suite
        .apply(
            configuration,
            json!({"stream": "mock", "intervalMs": 30_000}),
            &probe,
        )
        .await
}

#[tokio::test(flavor = "current_thread")]
async fn conformance_current_thread() -> anyhow::Result<()> {
    conformance(0x10).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conformance_multi_thread() -> anyhow::Result<()> {
    conformance(0x11).await
}

// Bootstrap

fn served() -> anyhow::Result<ServedSource> {
    Ok(ServedSource {
        source: id(0x20),
        stream: StreamId::try_new("mock/out")?,
    })
}

async fn bootstrap(session: BootstrapSession) -> anyhow::Result<Vec<SourceChange>> {
    let factory = MockBootstrapProviderFactory;
    let metadata = factory.metadata();
    let request = drasi_plugin_sdk::wire::CreateRequest {
        id: id(0x21),
        implementation: metadata.implementation,
        configuration_version: metadata.configuration_version,
        configuration: json!({}),
        inputs: Vec::new(),
        scope: Some(drasi_plugin_sdk::testing::host::scope()),
        activation_credentials_bound: false,
        update_directive: None,
    };
    let PluginBootstrapProvider::Quiescent(provider) = factory.create(&request, &session, None)?
    else {
        anyhow::bail!("the declared completion is quiescent")
    };
    let snapshot = provider.snapshot().await?;
    assert!(snapshot.watermarks.is_empty());
    let envelopes: Vec<_> = snapshot.changes.try_collect().await?;
    provider.stop().await?;
    let mut changes = Vec::new();
    for (envelope, sequence) in envelopes.iter().zip(1u64..) {
        assert_eq!(envelope.system().sequence(), sequence);
        assert_eq!(envelope.system().stream(), &served()?.stream);
        changes.extend(GraphChangeCodec::decode_changes(envelope)?);
    }
    Ok(changes)
}

#[test]
fn bootstrap_description_agrees_with_metadata() -> anyhow::Result<()> {
    let factory = MockBootstrapProviderFactory;
    let description = factory.describe(&json!({}))?;
    factory.metadata().validate_description(&description)?;
    ensure_camel_case(&factory.metadata().configuration)?;
    assert!(factory.describe(&json!({"count": 10})).is_err());
    Ok(())
}

#[tokio::test]
async fn bootstrap_emits_ten_deterministic_nodes_in_the_served_namespace() -> anyhow::Result<()> {
    let changes = bootstrap(BootstrapSession::new(Some(served()?), None)).await?;
    assert_eq!(changes.len() as u64, MOCK_BOOTSTRAP_EVENT_COUNT);
    assert_eq!(changes, bootstrap_changes(&served()?.source));
    for (change, sequence) in changes.iter().zip(1i64..) {
        assert!(matches!(change, SourceChange::Insert { .. }));
        let element = element_of(change).context("node")?;
        assert_eq!(
            element.reference().namespace.as_ref(),
            served()?.source.as_str()
        );
        assert_eq!(element_id(change), format!("bootstrap_{sequence}"));
        assert_eq!(label(change), BOOTSTRAP_LABEL);
        assert_eq!(
            property(change, "value"),
            Some(ElementValue::Integer(sequence))
        );
        assert_eq!(
            property(change, "name"),
            Some(ElementValue::String(format!("bootstrap_{sequence}").into()))
        );
    }
    let mut other = BootstrapLabels::default();
    other.nodes.insert("Other".into());
    assert!(
        bootstrap(BootstrapSession::new(Some(served()?), Some(other)))
            .await?
            .is_empty()
    );
    let mut requested = BootstrapLabels::default();
    requested.nodes.insert(BOOTSTRAP_LABEL.into());
    assert_eq!(
        bootstrap(BootstrapSession::new(Some(served()?), Some(requested)))
            .await?
            .len(),
        10
    );
    assert!(bootstrap(BootstrapSession::new(None, None)).await.is_err());
    Ok(())
}

/// The bootstrap kit: the provider takes no configuration, so it has no
/// refusals of its own beyond an unknown key and no setting changes, and its
/// stream holds no connection to drop beyond the first record.
#[tokio::test]
async fn bootstrap_conformance() -> anyhow::Result<()> {
    use drasi_plugin_sdk::testing::{BootstrapConformance, SnapshotExpectation};
    let suite = BootstrapConformance::new(&MockBootstrapProviderFactory)?;
    let records = usize::try_from(MOCK_BOOTSTRAP_EVENT_COUNT)?;
    suite.declaration(&[json!({})])?;
    suite.refusals(&[(json!({"count": 10}), None)])?;
    suite.relation_keys(&json!({}))?;
    suite.session_requirements(&json!({}))?;
    let mut requested = BootstrapLabels::default();
    requested.nodes.insert(BOOTSTRAP_LABEL.into());
    let mut other = BootstrapLabels::default();
    other.nodes.insert("Other".into());
    suite
        .snapshot(
            json!({}),
            &[
                SnapshotExpectation {
                    labels: None,
                    records,
                },
                SnapshotExpectation {
                    labels: Some(requested),
                    records,
                },
                SnapshotExpectation {
                    labels: Some(other),
                    records: 0,
                },
            ],
        )
        .await?;
    suite.dropped_stream(json!({}), records).await
}

mod declaration;

/// A mock source recreated in a running instance (a new object on the same
/// port) continues the numbering its port carried, which the host gives at
/// Start: the host refuses an output at or below it.
#[tokio::test(start_paused = true)]
async fn a_recreated_source_numbers_above_its_ports_floor() -> anyhow::Result<()> {
    let configuration = json!({"stream": "s", "dataType": {"type": "counter"}});
    let sequence = |output: &OutputEnvelope| output.envelope.system().sequence();
    let mut first = source(3, configuration.clone())?;
    first.initialize(&contexts::initialize()).await?;
    first.start(&mut contexts::start()).await?;
    let last = sequence(&first.next().await?.context("unbounded")?);
    assert_eq!(last, 1);
    first.stop(&contexts::stop(StopMode::Drain)).await?;

    let mut recreated = source(3, configuration)?;
    recreated.initialize(&contexts::initialize()).await?;
    let floors = std::collections::BTreeMap::from([(
        drasi_plugin_sdk::contracts::PortId::try_new(crate::OUT_PORT)?,
        last,
    )]);
    recreated
        .start(&mut contexts::start().with_output_sequence_floors(floors))
        .await?;
    assert_eq!(
        sequence(&recreated.next().await?.context("unbounded")?),
        last + 1
    );
    recreated.stop(&contexts::stop(StopMode::Abort)).await?;
    Ok(())
}
