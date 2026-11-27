// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    collections::BTreeMap,
    fs::OpenOptions,
    io::Write,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_core::{
    computation::ComputationIndexProvider,
    evaluation::variable_value::VariableValue,
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
};
use drasi_index_rocksdb::RocksDbIndexProvider;
use drasi_index_rocksdb::{computation::RocksDbComputationProvider, RocksIndexOptions};
use drasi_lib::computation::v1::*;

#[path = "computation_transaction_query/reliability.rs"]
mod reliability;

fn provider(root: &Path) -> Arc<dyn ComputationIndexProvider> {
    LegacyIndexProviderAdapter::new(Arc::new(RocksDbIndexProvider::new(root, false, false)))
}

fn component_id(value: u128) -> ComponentId {
    ComponentId::try_new(format!("{value:032x}")).expect("numeric fixture UUID")
}

type Query = drasi_host_sdk::computation::NativeComponentProxy;

/// A started persistent query from the continuous query plugin, configured as
/// the host configures one from its execution settings.
async fn plugin_query(
    root: &Path,
    graph: &str,
    id: ComponentId,
    text: &str,
    capacity: usize,
    execution: &QueryExecutionSettings,
    progress: Option<Arc<QuerySourceProgress>>,
) -> Result<Query> {
    let plugin = drasi_host_sdk::computation::NativePlugin::from_definition(
        drasi_computation_transformer_query::plugin()?,
    )?;
    let factory = plugin
        .factories()
        .iter()
        .find(|factory| factory.metadata().implementation.name.as_ref() == "drasi.query/indexed")
        .context("indexed query factory")?;
    let mut configuration = serde_json::json!({
        "query": text,
        "stream": "query/out",
        "outboxCapacity": capacity,
    });
    let settings = serde_json::to_value(execution)?;
    for (key, value) in settings
        .as_object()
        .context("execution settings")?
        .iter()
        .filter(|(_, value)| !value.is_null())
    {
        configuration[key] = value.clone();
    }
    let mut query = factory.create_component_with_processing_owner(
        id,
        configuration,
        drasi_computation_plugin_sdk::Scope {
            instance_id: graph.into(),
            graph_id: graph.into(),
            generation: 1,
        },
        provider(root),
        progress,
    )?;
    query.initialize(&lifecycle_contexts::initialize()).await?;
    query.start(&lifecycle_contexts::start()).await?;
    Ok(query)
}

/// The query's current results and retained output.
async fn results(
    query: &Query,
    after: Option<u64>,
) -> Result<drasi_computation_contracts::QueryRecoveryView> {
    Ok(query
        .query_api()
        .context("query API")?
        .recovery_reader()
        .context("query recovery reader")?
        .recovery_view(after)
        .await?)
}

async fn query(root: &Path) -> Result<Query> {
    plugin_query(
        root,
        "transaction-query",
        ComponentId::try_new("d873f787-5a45-5cc3-831e-0656a13f3a75")?,
        "MATCH (n:Item) RETURN count(n) AS total",
        8,
        &QueryExecutionSettings::default(),
        None,
    )
    .await
}

fn definition(key: &str, subscribers: &[&str]) -> QosChannelDefinition {
    QosChannelDefinition {
        stream: StreamId::try_new(format!("{key}/out")).expect("stream"),
        capacity: NonZeroUsize::new(8).expect("channel capacity"),
        durable: true,
        retention: RetentionPolicy::Backpressure,
        subscribers: subscribers
            .iter()
            .map(|name| (name.to_string(), SubscriptionStart::Earliest))
            .collect(),
    }
}

async fn channel(root: &Path, key: &str, subscribers: &[&str]) -> Result<Arc<QosChannel>> {
    Ok(QosChannel::persistent(
        definition(key, subscribers),
        provider(root)
            .create_indexes(
                "transaction-query",
                &component_id(match key {
                    "input" => 0x501,
                    "query" => 0x502,
                    _ => 0x503,
                }),
            )
            .await?,
        FactoryRegistry::standard()
            .envelope_codec(NonZeroUsize::new(1024 * 1024).expect("codec limit"))?,
        key,
    )
    .await?)
}

fn endpoint(
    channel: &Arc<QosChannel>,
    definition: &QosChannelDefinition,
    subscriber: &str,
) -> Result<ProvidedPipe> {
    let id = ResourceId::try_new("journal")?;
    Ok(definition
        .pipe(id.clone(), subscriber)
        .create_with_resources(&BTreeMap::from([(id, channel.resource())]))?)
}

fn input(sequence: u64) -> Result<ChangeEnvelope> {
    Ok(GraphChangeCodec::encode_change(
        SourceChange::Insert {
            element: Element::Node {
                metadata: ElementMetadata {
                    reference: ElementReference::new("source", &sequence.to_string()),
                    labels: Arc::from([Arc::from("Item")]),
                    effective_from: sequence,
                },
                properties: ElementPropertyMap::default(),
            },
        },
        StreamId::try_new("input/out")?,
        sequence,
        None,
    )?)
}

async fn total(query: &Query) -> Result<i64> {
    let snapshot = results(query, None).await?.snapshot;
    anyhow::ensure!(snapshot.rows.len() == 1, "expected one aggregate");
    let row =
        QueryChangeCodec::decode_row(snapshot.rows.values().next().context("aggregate row")?)?;
    match &row.values["total"] {
        VariableValue::Integer(value) => value.as_i64().context("aggregate integer"),
        value => anyhow::bail!("unexpected aggregate {value:?}"),
    }
}

struct Sink {
    descriptor: ComponentDescriptor,
    journal: PathBuf,
}
#[async_trait]
impl ComputationComponent for Sink {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl EnvelopeSink for Sink {
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.journal)?;
        writeln!(
            file,
            "{}",
            QueryChangeCodec::query_sequence(&input.envelope)?
        )?;
        file.sync_all()?;
        Ok(())
    }
}

async fn sink(
    root: &Path,
    name: &str,
    id: &ComponentId,
    store: &dyn ComputationIndexProvider,
) -> Result<CheckpointedSink> {
    let sink = Sink {
        descriptor: ComponentDescriptor::try_new(
            id.clone(),
            vec![PortDescriptor::new(
                PortId::try_new("in")?,
                PortDirection::Input,
                QueryChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
        )?,
        journal: root.join(format!("{name}.effects")),
    };
    let mut sink = CheckpointedSink::new(
        Box::new(sink),
        Arc::new(IndexConsumerProgress::open(store, "transaction-query", id).await?),
    )?;
    sink.start(&lifecycle_contexts::start()).await?;
    Ok(sink)
}

async fn consume(receiver: &mut dyn EnvelopeReceiver, sink: &mut CheckpointedSink) -> Result<()> {
    let delivery = tokio::time::timeout(Duration::from_secs(3), receiver.receive())
        .await??
        .context("expected output delivery")?;
    let (envelope, _, acknowledgement) = delivery.into_parts();
    sink.handle(InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in")?,
        envelope,
    })
    .await?;
    acknowledgement
        .context("QoS acknowledgement")?
        .complete(HandlingOutcome::Handled)
        .await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "real process-crash worker invoked by the parent test"]
async fn query_handoff_worker() -> Result<()> {
    let root = PathBuf::from(std::env::var("DRASI_QUERY_HANDOFF_ROOT")?);
    let phase = std::env::var("DRASI_QUERY_HANDOFF_PHASE")?;
    let boundary = std::env::var("DRASI_QUERY_HANDOFF_BOUNDARY")?;
    let incoming = channel(&root, "input", &["query"]).await?;
    let outgoing = channel(&root, "query", &["fast", "slow"]).await?;
    let mut input_endpoint = endpoint(&incoming, &definition("input", &["query"]), "query")?;
    let mut input_receiver = input_endpoint.pipe.take_receiver()?;
    let mut query = query(&root).await?;
    if phase == "seed" {
        incoming.publish(&input(1)?).await?;
        let (envelope, _, _unacknowledged) = input_receiver.receive().await?.unwrap().into_parts();
        let output = query
            .transform(InputEnvelope {
                execution_context: Default::default(),
                port: PortId::try_new("in")?,
                envelope,
            })
            .await?;
        assert_eq!(total(&query).await?, 1);
        assert_eq!(output.len(), 1);
        if boundary != "before-pipe" {
            outgoing.publish(&output[0].envelope).await?;
        }
        if boundary == "confirmed" {
            query.delivery_completed(&output).await?;
        }
        std::process::exit(86);
    }
    anyhow::ensure!(phase == "recover", "invalid worker phase");
    assert_eq!(
        total(&query).await?,
        1,
        "the query state was committed before process death"
    );
    if boundary == "confirmed" {
        // The plugin finishes its activation in a continuation; confirmed
        // output is not replayed.
        assert!(query.continue_transform().await?.is_empty());
        assert!(!query.has_pending_emissions());
    } else {
        assert!(query.has_pending_emissions());
        let replay = query.continue_transform().await?;
        assert_eq!(replay.len(), 1);
        assert_eq!(QueryChangeCodec::query_sequence(&replay[0].envelope)?, 1);
        assert!(
            replay[0].envelope.system().sequence() > 1,
            "replay has a new delivery number"
        );
        outgoing.publish(&replay[0].envelope).await?;
        query.delivery_completed(&replay).await?;
    }
    // The input acknowledgement was never committed, so the pipe redelivers.
    // Its query checkpoint must suppress reevaluation of the already committed input.
    let (envelope, _, acknowledgement) = input_receiver.receive().await?.unwrap().into_parts();
    assert!(query
        .transform(InputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("in")?,
            envelope
        })
        .await?
        .is_empty());
    acknowledgement
        .unwrap()
        .complete(HandlingOutcome::Handled)
        .await?;
    assert_eq!(total(&query).await?, 1);
    let store = RocksDbComputationProvider::new(
        root.join("consumers"),
        RocksIndexOptions::new(false, false, Default::default()),
    );
    for (name, id) in [("fast", component_id(0x504)), ("slow", component_id(0x505))] {
        let mut output_endpoint =
            endpoint(&outgoing, &definition("query", &["fast", "slow"]), name)?;
        let mut receiver = output_endpoint.pipe.take_receiver()?;
        let mut sink = sink(&root, name, &id, &store).await?;
        let count = outgoing.progress().await?.accepted;
        for _ in 0..count {
            consume(receiver.as_mut(), &mut sink).await?;
        }
        assert_eq!(
            std::fs::read_to_string(root.join(format!("{name}.effects")))?,
            "1\n"
        );
        sink.stop(&lifecycle_contexts::stop()).await?;
    }
    assert_eq!(incoming.progress().await?.processed["query"], 1);
    query.stop(&lifecycle_contexts::stop()).await?;
    incoming.shutdown().await?;
    outgoing.shutdown().await?;
    Ok(())
}

#[test]
fn process_crashes_preserve_atomic_query_state_and_every_durable_handoff() -> Result<()> {
    for boundary in ["before-pipe", "accepted", "confirmed"] {
        let directory = tempfile::tempdir()?;
        for phase in ["seed", "recover"] {
            let output = std::process::Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "query_handoff_worker",
                    "--ignored",
                    "--nocapture",
                ])
                .env("DRASI_QUERY_HANDOFF_ROOT", directory.path())
                .env("DRASI_QUERY_HANDOFF_PHASE", phase)
                .env("DRASI_QUERY_HANDOFF_BOUNDARY", boundary)
                .output()?;
            assert_eq!(
                output.status.code(),
                Some(if phase == "seed" { 86 } else { 0 }),
                "{boundary}/{phase}\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "scheduled query process worker invoked by the parent test"]
async fn scheduled_query_worker() -> Result<()> {
    let root = PathBuf::from(std::env::var("DRASI_QUERY_HANDOFF_ROOT")?);
    let phase = std::env::var("DRASI_QUERY_HANDOFF_PHASE")?;
    let boundary = std::env::var("DRASI_QUERY_HANDOFF_BOUNDARY")?;
    // The plugin schedules its own due work; `on_wakeup` processes it.
    let mut query = plugin_query(
        &root,
        "scheduled-query",
        ComponentId::try_new("d873f787-5a45-5cc3-831e-0656a13f3a75")?,
        "MATCH (n:Item) WHERE drasi.trueLater(true, 2000) RETURN n",
        8,
        &QueryExecutionSettings::default(),
        None,
    )
    .await?;
    if phase == "seed" {
        let initial = query
            .transform(InputEnvelope {
                execution_context: Default::default(),
                port: PortId::try_new("in")?,
                envelope: input(1)?,
            })
            .await?;
        assert!(initial.is_empty());
        if boundary == "after-due-commit" {
            assert_eq!(query.on_wakeup().await?.len(), 1);
        }
        std::process::exit(87);
    }
    if boundary == "after-due-commit" {
        assert!(
            query.has_pending_emissions(),
            "committed timer output awaits durable delivery"
        );
    }
    let recovered = query.continue_transform().await?;
    let output = if boundary == "after-due-commit" {
        recovered
    } else {
        assert!(recovered.is_empty());
        assert!(!query.has_pending_emissions());
        query.on_wakeup().await?
    };
    assert_eq!(output.len(), 1);
    assert_eq!(QueryChangeCodec::query_sequence(&output[0].envelope)?, 1);
    query.delivery_completed(&output).await?;
    assert!(
        query.on_wakeup().await?.is_empty(),
        "completed due work does not fire again"
    );
    let snapshot = results(&query, None).await?.snapshot;
    assert_eq!(snapshot.rows.len(), 1);
    assert_eq!(snapshot.as_of_sequence, 1);
    query.stop(&lifecycle_contexts::stop()).await?;
    Ok(())
}

#[test]
fn scheduled_work_and_its_committed_output_survive_process_crashes() -> Result<()> {
    for boundary in ["before-due", "after-due-commit"] {
        let directory = tempfile::tempdir()?;
        for phase in ["seed", "recover"] {
            let output = std::process::Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "scheduled_query_worker",
                    "--ignored",
                    "--nocapture",
                ])
                .env("DRASI_QUERY_HANDOFF_ROOT", directory.path())
                .env("DRASI_QUERY_HANDOFF_PHASE", phase)
                .env("DRASI_QUERY_HANDOFF_BOUNDARY", boundary)
                .output()?;
            assert_eq!(
                output.status.code(),
                Some(if phase == "seed" { 87 } else { 0 }),
                "{boundary}/{phase}\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
    Ok(())
}

fn scheduled_input(
    sequence: u64,
    active: bool,
    due: u64,
    effective_from: u64,
) -> Result<InputEnvelope> {
    scheduled_named_input("one", sequence, active, due, effective_from, sequence == 1)
}

fn scheduled_named_input(
    name: &str,
    sequence: u64,
    active: bool,
    due: u64,
    effective_from: u64,
    insert: bool,
) -> Result<InputEnvelope> {
    let element = Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new("source", name),
            labels: Arc::from([Arc::from("Item")]),
            effective_from,
        },
        properties: ElementPropertyMap::from(
            serde_json::json!({"active":active,"due":due,"name":name}),
        ),
    };
    Ok(InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in")?,
        envelope: GraphChangeCodec::encode_change(
            if insert {
                SourceChange::Insert { element }
            } else {
                SourceChange::update(element)
            },
            StreamId::try_new("input/out")?,
            sequence,
            None,
        )?,
    })
}

async fn scheduled_query(root: &Path, progress: Arc<QuerySourceProgress>) -> Result<Query> {
    plugin_query(
        root,
        "timer-pressure",
        ComponentId::try_new("d873f787-5a45-5cc3-831e-0656a13f3a75")?,
        "MATCH (n:Item) WHERE drasi.trueLater(n.active, n.due) RETURN n.name AS name",
        4,
        &QueryExecutionSettings::default(),
        Some(progress),
    )
    .await
}

async fn timer_burst_reconstruction() -> Result<()> {
    const COUNT: usize = 256;
    let directory = tempfile::tempdir()?;
    let progress = Arc::new(QuerySourceProgress::new(
        "timer-pressure",
        ComponentId::try_new("d873f787-5a45-5cc3-831e-0656a13f3a75")?,
    )?);
    let mut sequence = 0;
    {
        let mut query = scheduled_query(directory.path(), progress.clone()).await?;
        for index in 0..COUNT {
            sequence += 1;
            assert!(query
                .transform(scheduled_named_input(
                    &format!("item-{index}"),
                    sequence,
                    true,
                    2000,
                    1000,
                    true
                )?)
                .await?
                .is_empty());
        }
        for index in (0..COUNT).step_by(4) {
            sequence += 1;
            assert!(query
                .transform(scheduled_named_input(
                    &format!("item-{index}"),
                    sequence,
                    false,
                    2000,
                    1500,
                    false
                )?)
                .await?
                .is_empty());
        }
        query.stop(&lifecycle_contexts::stop()).await?;
    }
    let mut query = scheduled_query(directory.path(), progress.clone()).await?;
    let expected: std::collections::BTreeSet<_> = (0..COUNT)
        .filter(|index| index % 4 != 0)
        .map(|index| format!("item-{index}"))
        .collect();
    let mut seen = std::collections::BTreeSet::new();
    // Activation first, then the recovered due work the plugin schedules.
    let mut pending = query.continue_transform().await?;
    while seen.len() < expected.len() {
        if pending.is_empty() {
            pending = query.on_wakeup().await?;
        }
        loop {
            for output in &pending {
                let results = QueryChangeCodec::to_legacy_result(&output.envelope)?;
                for result in results.results {
                    let drasi_lib::channels::ResultDiff::Add { data, .. } = result else {
                        anyhow::bail!("unexpected scheduled result: {result:?}");
                    };
                    let name = data["name"].as_str().context("scheduled name")?.to_owned();
                    assert!(expected.contains(&name), "cancelled or unknown timer fired");
                    assert!(seen.insert(name), "duplicate timer result");
                }
            }
            query.delivery_completed(&pending).await?;
            pending = query.continue_transform().await?;
            if pending.is_empty() {
                break;
            }
        }
    }
    assert_eq!(seen, expected);
    assert_eq!(
        progress.snapshot().checkpoints
            [&SourceProgressKey::Stream(StreamId::try_new("input/out")?)]
            .sequence,
        sequence
    );
    assert_eq!(
        results(&query, None).await?.snapshot.rows.len(),
        expected.len()
    );
    assert!(
        query.on_wakeup().await?.is_empty(),
        "fired timers do not fire again"
    );
    assert!(!query.has_pending_emissions());
    query.stop(&lifecycle_contexts::stop()).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn timer_burst_reconstruction_current_thread() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(60), timer_burst_reconstruction()).await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn timer_burst_reconstruction_multi_thread() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(60), timer_burst_reconstruction()).await?
}

#[tokio::test]
async fn cancelled_timer_and_backpressured_live_output_recover_without_recalculation_or_cursor_confusion(
) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let progress = Arc::new(QuerySourceProgress::new(
        "timer-pressure",
        ComponentId::try_new("d873f787-5a45-5cc3-831e-0656a13f3a75")?,
    )?);
    let mut output_definition = definition("query", &["receiver"]);
    output_definition.capacity = NonZeroUsize::new(1).expect("one-slot output");
    let outgoing = QosChannel::persistent(
        output_definition.clone(),
        provider(directory.path())
            .create_indexes(
                "timer-pressure",
                &drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000137")
                    .expect("fixture UUID"),
            )
            .await?,
        FactoryRegistry::standard()
            .envelope_codec(NonZeroUsize::new(1024 * 1024).expect("codec limit"))?,
        "output",
    )
    .await?;
    let mut connection = endpoint(&outgoing, &output_definition, "receiver")?;
    let mut receiver = connection.pipe.take_receiver()?;
    {
        let mut query = scheduled_query(directory.path(), progress.clone()).await?;
        assert!(query
            .transform(scheduled_input(1, true, 2000, 1000)?)
            .await?
            .is_empty());
        assert!(query
            .transform(scheduled_input(2, false, 2000, 1500)?)
            .await?
            .is_empty());
        assert!(
            query.on_wakeup().await?.is_empty(),
            "a wakeup cannot revive cancelled work"
        );
        assert!(query.continue_transform().await?.is_empty());
        assert!(!query.has_pending_emissions());
        assert!(query
            .transform(scheduled_input(3, true, 3000, 2500)?)
            .await?
            .is_empty());
        let added = query.on_wakeup().await?;
        assert_eq!(added.len(), 1);
        let result = QueryChangeCodec::to_legacy_result(&added[0].envelope)?;
        assert!(
            matches!(result.results.as_slice(), [drasi_lib::channels::ResultDiff::Add { data, .. }] if data == &serde_json::json!({"name":"one"}))
        );
        outgoing.publish(&added[0].envelope).await?;
        query.delivery_completed(&added).await?;
        assert!(query.continue_transform().await?.is_empty());
        assert!(!query.has_pending_emissions());
        let deleted = query
            .transform(scheduled_input(4, false, 3000, 3500)?)
            .await?;
        assert_eq!(deleted.len(), 1);
        assert_eq!(QueryChangeCodec::query_sequence(&deleted[0].envelope)?, 2);
        {
            let blocked = outgoing.publish(&deleted[0].envelope);
            tokio::pin!(blocked);
            assert!(
                futures::poll!(blocked).is_pending(),
                "the prior output has not been handled"
            );
        }
        assert_eq!(outgoing.progress().await?.accepted, 1);
        assert_eq!(outgoing.progress().await?.processed["receiver"], 0);
        query.stop(&lifecycle_contexts::stop()).await?;
    }
    {
        let mut query = scheduled_query(directory.path(), progress.clone()).await?;
        assert_eq!(
            progress.snapshot().checkpoints
                [&SourceProgressKey::Stream(StreamId::try_new("input/out")?)]
                .sequence,
            4
        );
        assert!(query.has_pending_emissions());
        let early = query.transform(scheduled_input(5, true, 5000, 4500)?).await;
        assert!(
            format!("{:#}", early.err().context("early live input")?)
                .contains("must complete pending output before another input"),
            "recovered output must be drained before accepting new live input"
        );
        // The plugin fences a component after a failed call; a new instance
        // resumes from the same committed state.
        let _ = query.stop(&lifecycle_contexts::stop()).await;
        drop(query);
        let mut query = scheduled_query(directory.path(), progress.clone()).await?;
        assert!(query.has_pending_emissions());
        let replay = query.continue_transform().await?;
        assert_eq!(replay.len(), 1);
        assert_eq!(QueryChangeCodec::query_sequence(&replay[0].envelope)?, 2);
        assert_eq!(replay[0].envelope.system().sequence(), 3);
        let result = QueryChangeCodec::to_legacy_result(&replay[0].envelope)?;
        assert!(
            matches!(result.results.as_slice(), [drasi_lib::channels::ResultDiff::Delete { data, .. }] if data == &serde_json::json!({"name":"one"}))
        );
        let first = receiver.receive().await?.context("held timer output")?;
        assert_eq!(QueryChangeCodec::query_sequence(first.envelope())?, 1);
        first
            .into_parts()
            .2
            .context("timer output ack")?
            .complete(HandlingOutcome::Handled)
            .await?;
        outgoing.publish(&replay[0].envelope).await?;
        query.delivery_completed(&replay).await?;
        let second = receiver.receive().await?.context("replayed deletion")?;
        assert_eq!(QueryChangeCodec::query_sequence(second.envelope())?, 2);
        second
            .into_parts()
            .2
            .context("deletion ack")?
            .complete(HandlingOutcome::Handled)
            .await?;
        assert!(query.on_wakeup().await?.is_empty());
        assert_eq!(
            progress.snapshot().checkpoints
                [&SourceProgressKey::Stream(StreamId::try_new("input/out")?)]
                .sequence,
            4
        );
        let snapshot = results(&query, None).await?.snapshot;
        assert!(snapshot.rows.is_empty());
        assert_eq!(snapshot.as_of_sequence, 2);
        query.stop(&lifecycle_contexts::stop()).await?;
    }
    let mut query = scheduled_query(directory.path(), progress).await?;
    assert!(query.continue_transform().await?.is_empty());
    assert!(!query.has_pending_emissions());
    assert_eq!(
        results(&query, Some(0))
            .await?
            .retained
            .context("retained output")?
            .len(),
        2
    );
    query.stop(&lifecycle_contexts::stop()).await?;
    outgoing.shutdown().await?;
    Ok(())
}

#[allow(dead_code)]
mod lifecycle_contexts {
    use drasi_lib::computation::v1::{
        CancellationToken, DisposeContext, DisposeReason, InitializeContext, OperationScope,
        PauseContext, ResumeContext, StartContext, StateIntent, StopContext, StopMode,
    };

    fn scope() -> OperationScope {
        OperationScope::new("test", "component", 1, None, CancellationToken::new())
    }

    pub fn initialize() -> InitializeContext {
        InitializeContext::new(scope())
    }

    pub fn start() -> StartContext {
        StartContext::new(scope())
    }

    pub fn pause() -> PauseContext {
        PauseContext::new(scope())
    }

    pub fn resume() -> ResumeContext {
        ResumeContext::new(scope())
    }

    pub fn stop() -> StopContext {
        StopContext::new(scope(), StopMode::Drain)
    }

    pub fn dispose() -> DisposeContext {
        DisposeContext::new(scope(), DisposeReason::Shutdown, StateIntent::Preserve, 1)
            .expect("shutdown preserves state")
    }

    pub fn erase() -> DisposeContext {
        DisposeContext::new(scope(), DisposeReason::Removal, StateIntent::Erase, 1)
            .expect("removal may erase state")
    }
}
