// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `QueryReplayTransformer` and `CheckpointedSink` recovery scenarios over the
//! query plugin's own recovery reader: producer identity, retained-history
//! gaps, handling failures, query resets and graph handoff.

use super::retained_recovery::replay;
use super::*;
use drasi_computation_contracts::QueryRecoveryReader;
use drasi_core::computation::InMemoryComputationProvider;
use drasi_host_sdk::computation::NativeBootstrapResource;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

const TEXT: &str = "MATCH (p:Person) RETURN p.name AS name";
const IDENTITY_ANNOTATION: &str = "drasi.query-recovery-identity.v1";

fn change(sequence: u64, name: &str) -> Result<InputEnvelope> {
    let element = Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new("people", "one"),
            labels: Arc::from([Arc::from("Person")]),
            effective_from: sequence,
        },
        properties: ElementPropertyMap::from(json!({ "name": name })),
    };
    input(
        if sequence == 1 {
            SourceChange::Insert { element }
        } else {
            SourceChange::update(element)
        },
        sequence,
    )
}

fn envelope(envelope: ChangeEnvelope) -> InputEnvelope {
    InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in").expect("port"),
        envelope,
    }
}

/// A volatile plugin query, created in `generation` and started.
async fn query(capacity: usize, generation: u64) -> Result<NativeComponentProxy> {
    let mut query = factory()?.create_component_with_processing(
        component_id()?,
        json!({
            "query": TEXT, "stream": format!("{COMPONENT}/out"),
            "outboxCapacity": capacity, "volatile": true,
        }),
        scope(generation),
        Arc::new(InMemoryComputationProvider),
    )?;
    query.initialize(&crate::hooks::initialize_ctx()).await?;
    start(&mut query).await?;
    Ok(query)
}

/// Start `query` and complete its activation continuation.
async fn start(query: &mut NativeComponentProxy) -> Result<()> {
    query.start(&crate::hooks::start_ctx()).await?;
    while query.has_pending_emissions() {
        let output = query.continue_transform().await?;
        query.delivery_completed(&output).await?;
    }
    Ok(())
}

/// Evaluate one change and confirm its delivery; return its one output.
async fn emit(
    query: &mut NativeComponentProxy,
    sequence: u64,
    name: &str,
) -> Result<ChangeEnvelope> {
    let output = query.transform(change(sequence, name)?).await?;
    query.delivery_completed(&output).await?;
    anyhow::ensure!(output.len() == 1, "expected one output, got {output:?}");
    Ok(output.into_iter().next().expect("one output").envelope)
}

fn reader(query: &NativeComponentProxy) -> Result<Arc<dyn QueryRecoveryReader>> {
    query
        .query_api()
        .context("query API")?
        .recovery_reader()
        .context("query recovery reader")
}

async fn checkpoint(
    reader: &Arc<dyn QueryRecoveryReader>,
    sequence: u64,
) -> Result<ConsumerCheckpoint> {
    let view = reader.recovery_view(None).await?;
    Ok(ConsumerCheckpoint {
        sequence,
        generation: view.snapshot.generation,
        identity: view.identity,
    })
}

#[derive(Default)]
struct Handled {
    rows: Mutex<std::collections::HashMap<RecordId, Record>>,
    sequences: Mutex<Vec<u64>>,
    replacements: AtomicUsize,
    fail_snapshot: AtomicBool,
    fail_sequence: AtomicU64,
    block_snapshot: AtomicBool,
    entered: Notify,
    release: Notify,
}

impl Handled {
    fn apply(&self, envelope: &ChangeEnvelope, replace: bool) {
        let mut rows = self.rows.lock().expect("handled rows");
        if replace {
            rows.clear();
        }
        for operation in envelope.changes().operations() {
            match operation {
                ChangeOperation::Added { after, .. } | ChangeOperation::Updated { after, .. } => {
                    rows.insert(after.identity().clone(), after.clone());
                }
                ChangeOperation::Deleted { identity, .. } => {
                    rows.remove(identity.identity());
                }
            }
        }
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = self
            .rows
            .lock()
            .expect("handled rows")
            .values()
            .map(|row| {
                QueryChangeCodec::decode_row(row).expect("row").values["name"]
                    .to_string()
                    .trim_matches('"')
                    .to_owned()
            })
            .collect();
        names.sort();
        names
    }

    fn sequences(&self) -> Vec<u64> {
        self.sequences.lock().expect("handled sequences").clone()
    }
}

struct Destination {
    descriptor: ComponentDescriptor,
    state: Arc<Handled>,
}

#[async_trait]
impl ComputationComponent for Destination {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl EnvelopeSink for Destination {
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Handled
    }
    fn snapshot_consumer(&mut self, port: &PortId) -> Option<&mut dyn SnapshotConsumer> {
        (port.as_str() == "in").then_some(self as &mut dyn SnapshotConsumer)
    }
    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
        let sequence = QueryChangeCodec::query_sequence(&input.envelope)?;
        if self.state.fail_sequence.load(Ordering::Acquire) == sequence {
            self.state.fail_sequence.store(0, Ordering::Release);
            anyhow::bail!("injected handling failure");
        }
        self.state.apply(&input.envelope, false);
        self.state
            .sequences
            .lock()
            .expect("handled sequences")
            .push(sequence);
        Ok(())
    }
}

#[async_trait]
impl SnapshotConsumer for Destination {
    async fn replace_snapshot(&mut self, input: InputEnvelope) -> Result<()> {
        if self.state.block_snapshot.swap(false, Ordering::AcqRel) {
            self.state.entered.notify_one();
            self.state.release.notified().await;
        }
        if self.state.fail_snapshot.swap(false, Ordering::AcqRel) {
            self.state.rows.lock().expect("handled rows").clear();
            anyhow::bail!("injected partial snapshot failure");
        }
        self.state.apply(&input.envelope, true);
        self.state.replacements.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }
}

fn destination(state: Arc<Handled>) -> Result<Destination> {
    Ok(Destination {
        descriptor: ComponentDescriptor::try_new(
            ComponentId::try_new("6f8a6e68-eeee-539e-b571-5b0a05c0ea2f")?,
            vec![PortDescriptor::new(
                PortId::try_new("in")?,
                PortDirection::Input,
                QueryChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
        )?,
        state,
    })
}

fn checkpointed(
    progress: Arc<dyn ConsumerProgressStore>,
    state: Arc<Handled>,
    skips: bool,
) -> Result<CheckpointedSink> {
    let sink = CheckpointedSink::new(Box::new(destination(state)?), progress)?;
    Ok(if skips {
        sink.allow_skipped_resets()
    } else {
        sink
    })
}

async fn deliver(sink: &mut CheckpointedSink, outputs: Vec<OutputEnvelope>) -> Result<()> {
    for output in outputs {
        sink.handle(envelope(output.envelope)).await?;
    }
    Ok(())
}

/// Start `replay` and hand its initial snapshot to `sink`.
async fn initial(
    replay: &mut QueryReplayTransformer,
    sink: &mut CheckpointedSink,
) -> Result<ChangeEnvelope> {
    replay.start(&crate::hooks::start_ctx()).await?;
    let snapshot = replay
        .on_wakeup()
        .await?
        .pop()
        .context("initial snapshot")?
        .envelope;
    sink.handle(envelope(snapshot.clone())).await?;
    Ok(snapshot)
}

const POLICIES: [ConsumerRecoveryPolicy; 3] = [
    ConsumerRecoveryPolicy::Strict,
    ConsumerRecoveryPolicy::AutoReset,
    ConsumerRecoveryPolicy::AutoSkipGap,
];

#[tokio::test]
async fn recreated_volatile_producers_require_explicit_recovery_even_at_identical_positions(
) -> Result<()> {
    for empty in [false, true] {
        for policy in POLICIES {
            let mut old = query(4, 1).await?;
            let alice = emit(&mut old, 1, "Alice").await?;
            let progress = Arc::new(MemoryConsumerProgress::default());
            let handled = Arc::new(Handled::default());
            let mut sink = checkpointed(progress.clone(), handled.clone(), true)?;
            let mut first = replay(reader(&old)?, progress.clone(), policy)?;
            let old_snapshot = initial(&mut first, &mut sink).await?;
            let old_checkpoint = progress.load(&component_id()?).await?.context("handled")?;
            old.stop(&crate::hooks::stop_ctx()).await?;
            drop(old);

            let mut new = query(4, 2).await?;
            if !empty {
                emit(&mut new, 1, "Bob").await?;
            }
            let identity = reader(&new)?.recovery_view(None).await?.identity;
            assert_ne!(identity, old_checkpoint.identity);
            let mut restored = replay(reader(&new)?, progress.clone(), policy)?;
            restored.start(&crate::hooks::start_ctx()).await?;
            let output = restored.on_wakeup().await;
            if policy == ConsumerRecoveryPolicy::Strict {
                assert!(output
                    .expect_err("Strict refuses a recreated producer")
                    .downcast_ref::<QueryIdentityError>()
                    .is_some());
                assert_eq!(progress.load(&component_id()?).await?, Some(old_checkpoint));
                assert_eq!(handled.names(), ["Alice"]);
            } else {
                let output = output?;
                assert_eq!(output.len(), 1);
                if policy == ConsumerRecoveryPolicy::AutoSkipGap {
                    assert!(QueryChangeCodec::is_progress_only(&output[0].envelope));
                    assert!(output[0].envelope.changes().operations().is_empty());
                    let mut unwilling =
                        checkpointed(progress.clone(), Arc::new(Handled::default()), false)?;
                    assert!(unwilling
                        .handle(envelope(output[0].envelope.clone()))
                        .await
                        .is_err());
                } else {
                    assert!(QueryChangeCodec::is_snapshot(&output[0].envelope));
                }
                deliver(&mut sink, output).await?;
                let saved = progress.load(&component_id()?).await?.context("adopted")?;
                assert_eq!(saved.identity, identity);
                assert_eq!(saved.sequence, if empty { 0 } else { 1 });
                if policy == ConsumerRecoveryPolicy::AutoReset {
                    assert_eq!(
                        handled.names(),
                        if empty {
                            Vec::<String>::new()
                        } else {
                            vec!["Bob".to_owned()]
                        }
                    );
                } else {
                    assert_eq!(handled.names(), ["Alice"]);
                }
                assert!(sink.handle(envelope(alice.clone())).await.is_err());
                assert!(sink.handle(envelope(old_snapshot)).await.is_err());
                assert!(restored.transform(envelope(alice)).await.is_err());
                assert_eq!(progress.load(&component_id()?).await?, Some(saved));
            }
            new.stop(&crate::hooks::stop_ctx()).await?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_dropped_live_event_is_replayed_before_the_later_event_and_duplicates_are_ignored(
) -> Result<()> {
    let mut query = query(4, 1).await?;
    emit(&mut query, 1, "Alice").await?;
    let reader = reader(&query)?;
    let progress = Arc::new(MemoryConsumerProgress::default());
    let handled = Arc::new(Handled::default());
    let mut sink = checkpointed(progress.clone(), handled.clone(), false)?;
    let mut replay = replay(
        reader.clone(),
        progress.clone(),
        ConsumerRecoveryPolicy::Strict,
    )?;
    initial(&mut replay, &mut sink).await?;
    let second = emit(&mut query, 2, "Bob").await?;
    let third = emit(&mut query, 3, "Charlie").await?;
    let output = replay.transform(envelope(third.clone())).await?;
    assert_eq!(
        output
            .iter()
            .map(|output| QueryChangeCodec::query_sequence(&output.envelope))
            .collect::<Result<Vec<_>, _>>()?,
        [2, 3]
    );
    assert_eq!(
        progress
            .load(&component_id()?)
            .await?
            .context("handled")?
            .sequence,
        1,
        "reading cannot acknowledge delivery"
    );
    deliver(&mut sink, output).await?;
    assert_eq!(handled.names(), ["Charlie"]);
    assert_eq!(handled.sequences(), [2, 3]);
    assert_eq!(
        progress.load(&component_id()?).await?,
        Some(checkpoint(&reader, 3).await?)
    );
    assert!(replay.transform(envelope(second)).await?.is_empty());
    assert!(replay.transform(envelope(third)).await?.is_empty());
    query.stop(&crate::hooks::stop_ctx()).await?;
    Ok(())
}

#[tokio::test]
async fn live_retention_gaps_fail_reset_or_emit_an_explicit_skip_before_retained_deltas(
) -> Result<()> {
    for policy in POLICIES {
        let mut query = query(1, 1).await?;
        emit(&mut query, 1, "Alice").await?;
        let reader = reader(&query)?;
        let progress = Arc::new(MemoryConsumerProgress::default());
        let handled = Arc::new(Handled::default());
        let mut sink = checkpointed(progress.clone(), handled.clone(), true)?;
        let mut replay = replay(reader.clone(), progress.clone(), policy)?;
        initial(&mut replay, &mut sink).await?;
        emit(&mut query, 2, "Bob").await?;
        let third = emit(&mut query, 3, "Charlie").await?;
        let output = replay.transform(envelope(third.clone())).await;
        if policy == ConsumerRecoveryPolicy::Strict {
            assert!(output
                .expect_err("Strict refuses a retained-history gap")
                .downcast_ref::<QueryHistoryError>()
                .is_some());
            assert!(replay.transform(envelope(third)).await.is_err());
            assert_eq!(
                progress
                    .load(&component_id()?)
                    .await?
                    .context("handled")?
                    .sequence,
                1
            );
            assert_eq!(handled.names(), ["Alice"]);
        } else {
            let output = output?;
            if policy == ConsumerRecoveryPolicy::AutoReset {
                assert_eq!(output.len(), 1);
                assert!(QueryChangeCodec::is_snapshot(&output[0].envelope));
            } else {
                assert_eq!(output.len(), 2);
                assert!(QueryChangeCodec::is_progress_only(&output[0].envelope));
                assert_eq!(QueryChangeCodec::query_sequence(&output[0].envelope)?, 2);
                assert_eq!(
                    ConsumerRecoveryDecision::from_envelope(&output[0].envelope)?
                        .context("skip decision")?
                        .previous,
                    Some(checkpoint(&reader, 1).await?)
                );
                assert_eq!(QueryChangeCodec::query_sequence(&output[1].envelope)?, 3);
            }
            deliver(&mut sink, output).await?;
            assert_eq!(handled.names(), ["Charlie"]);
            assert_eq!(
                progress
                    .load(&component_id()?)
                    .await?
                    .context("handled")?
                    .sequence,
                3
            );
        }
        query.stop(&crate::hooks::stop_ctx()).await?;
    }
    Ok(())
}

#[tokio::test]
async fn partial_handling_failure_restarts_from_the_last_successfully_handled_delta() -> Result<()>
{
    let mut query = query(4, 1).await?;
    emit(&mut query, 1, "Alice").await?;
    let progress = Arc::new(MemoryConsumerProgress::default());
    let handled = Arc::new(Handled::default());
    let mut sink = checkpointed(progress.clone(), handled.clone(), false)?;
    let mut replay = replay(
        reader(&query)?,
        progress.clone(),
        ConsumerRecoveryPolicy::Strict,
    )?;
    initial(&mut replay, &mut sink).await?;
    emit(&mut query, 2, "Bob").await?;
    let third = emit(&mut query, 3, "Charlie").await?;
    let output = replay.transform(envelope(third)).await?;
    handled.fail_sequence.store(3, Ordering::Release);
    sink.handle(envelope(output[0].envelope.clone())).await?;
    assert!(sink
        .handle(envelope(output[1].envelope.clone()))
        .await
        .is_err());
    assert_eq!(
        progress
            .load(&component_id()?)
            .await?
            .context("handled")?
            .sequence,
        2
    );
    replay.stop(&crate::hooks::stop_ctx()).await?;
    replay.start(&crate::hooks::start_ctx()).await?;
    let retry = replay.on_wakeup().await?;
    assert_eq!(retry.len(), 1);
    assert_eq!(QueryChangeCodec::query_sequence(&retry[0].envelope)?, 3);
    deliver(&mut sink, retry).await?;
    assert_eq!(handled.names(), ["Charlie"]);
    assert_eq!(handled.sequences(), [2, 3]);
    query.stop(&crate::hooks::stop_ctx()).await?;
    Ok(())
}

#[tokio::test]
async fn failed_or_cancelled_replacement_never_adopts_the_new_producer_checkpoint() -> Result<()> {
    for cancel in [false, true] {
        let mut old = query(2, 1).await?;
        emit(&mut old, 1, "Alice").await?;
        let progress = Arc::new(MemoryConsumerProgress::default());
        let handled = Arc::new(Handled::default());
        let mut sink = checkpointed(progress.clone(), handled.clone(), false)?;
        let mut first = replay(
            reader(&old)?,
            progress.clone(),
            ConsumerRecoveryPolicy::AutoReset,
        )?;
        initial(&mut first, &mut sink).await?;
        let saved = progress.load(&component_id()?).await?;
        old.stop(&crate::hooks::stop_ctx()).await?;
        drop(old);
        let mut replacement = query(2, 2).await?;
        emit(&mut replacement, 1, "Bob").await?;
        let mut restored = replay(
            reader(&replacement)?,
            progress.clone(),
            ConsumerRecoveryPolicy::AutoReset,
        )?;
        restored.start(&crate::hooks::start_ctx()).await?;
        let reset = restored
            .on_wakeup()
            .await?
            .pop()
            .context("reset snapshot")?
            .envelope;
        if cancel {
            handled.block_snapshot.store(true, Ordering::Release);
            tokio::time::timeout(Duration::from_secs(5), async {
                let handling = sink.handle(envelope(reset));
                tokio::pin!(handling);
                tokio::select! {
                    _ = handled.entered.notified() => {},
                    result = &mut handling => panic!("snapshot completed before cancellation: {result:?}"),
                }
            })
            .await?;
        } else {
            handled.fail_snapshot.store(true, Ordering::Release);
            assert!(sink.handle(envelope(reset)).await.is_err());
        }
        assert_eq!(progress.load(&component_id()?).await?, saved);
        restored.stop(&crate::hooks::stop_ctx()).await?;
        restored.start(&crate::hooks::start_ctx()).await?;
        deliver(&mut sink, restored.on_wakeup().await?).await?;
        assert_eq!(handled.names(), ["Bob"]);
        assert_eq!(
            progress.load(&component_id()?).await?,
            Some(checkpoint(&reader(&replacement)?, 1).await?)
        );
        replacement.stop(&crate::hooks::stop_ctx()).await?;
    }
    Ok(())
}

struct MutableBootstrap(Arc<Mutex<Vec<ChangeEnvelope>>>);

#[async_trait]
impl ComputationBootstrapProvider for MutableBootstrap {
    async fn snapshot(&self) -> Result<ComputationBootstrapSnapshot> {
        let rows = self.0.lock().expect("bootstrap rows").clone();
        Ok(ComputationBootstrapSnapshot {
            changes: Box::pin(futures_util::stream::iter(rows.into_iter().map(Ok))),
            watermarks: Vec::new(),
        })
    }
}

#[tokio::test]
async fn live_query_reset_wakes_recovery_and_replaces_with_an_empty_snapshot() -> Result<()> {
    let rows = Arc::new(Mutex::new(vec![change(1, "Alice")?.envelope]));
    let mut query = factory()?.create_component_with_processing(
        component_id()?,
        json!({
            "query": TEXT, "stream": format!("{COMPONENT}/out"), "outboxCapacity": 2,
            "volatile": true, "bootstrap": true, "recovery": "auto_reset",
        }),
        scope(1),
        Arc::new(InMemoryComputationProvider),
    )?;
    query.bind_bootstrap_provider(Arc::new(NativeBootstrapResource(Arc::new(
        MutableBootstrap(rows.clone()),
    ))))?;
    query.initialize(&crate::hooks::initialize_ctx()).await?;
    start(&mut query).await?;
    let reader = reader(&query)?;
    let progress = Arc::new(MemoryConsumerProgress::default());
    let handled = Arc::new(Handled::default());
    let mut sink = checkpointed(progress.clone(), handled.clone(), false)?;
    let mut replay = replay(
        reader.clone(),
        progress.clone(),
        ConsumerRecoveryPolicy::AutoReset,
    )?;
    let initial = initial(&mut replay, &mut sink).await?;
    let old = emit(&mut query, 2, "Alicia").await?;
    deliver(&mut sink, replay.transform(envelope(old.clone())).await?).await?;
    let previous = progress.load(&component_id()?).await?.context("handled")?;
    rows.lock().expect("bootstrap rows").clear();
    // A query-result envelope is not a valid query input: the query fails and
    // AutoReset rebuilds it from the now empty bootstrap on restart.
    assert!(query.transform(envelope(initial)).await.is_err());
    query.stop(&crate::hooks::stop_ctx()).await?;
    start(&mut query).await?;
    let wakeup = replay.wakeup_source().context("replay wakeup")?;
    assert!(wakeup.has_pending().await?);
    tokio::time::timeout(Duration::from_secs(5), wakeup.wait()).await??;
    let output = replay.on_wakeup().await?;
    assert_eq!(output.len(), 1);
    assert!(QueryChangeCodec::is_snapshot(&output[0].envelope));
    assert!(output[0].envelope.changes().operations().is_empty());
    deliver(&mut sink, output).await?;
    // Each volatile initialization, including a reset, publishes a new
    // producer incarnation; the consumer adopts the reset view's position.
    let recovered = progress.load(&component_id()?).await?.context("reset")?;
    assert_ne!(recovered.identity, previous.identity);
    let view = reader.recovery_view(None).await?;
    assert_eq!(
        recovered,
        ConsumerCheckpoint {
            sequence: view.snapshot.as_of_sequence,
            generation: view.snapshot.generation,
            identity: view.identity,
        }
    );
    assert!(handled.names().is_empty());
    assert!(sink.handle(envelope(old)).await.is_err());
    query.stop(&crate::hooks::stop_ctx()).await?;
    Ok(())
}

fn without_identity(envelope: &ChangeEnvelope) -> Result<ChangeEnvelope> {
    let mut result = ChangeEnvelope::new(
        envelope.id().clone(),
        envelope.changes().clone(),
        envelope.system().as_ref().clone(),
    );
    let mut entries: Vec<_> = envelope.annotations().entries().collect();
    entries.reverse();
    for entry in entries {
        if entry.key() != IDENTITY_ANNOTATION {
            result.append_annotation(entry)?;
        }
    }
    Ok(result)
}

#[tokio::test]
async fn persistent_reopen_keeps_identity_and_rejects_unidentified_output_without_rewriting(
) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let persistent = |generation| {
        factory()?.create_component_with_processing(
            component_id()?,
            json!({"query": TEXT, "stream": format!("{COMPONENT}/out"), "outboxCapacity": 4}),
            scope(generation),
            provider(directory.path())?,
        )
    };
    let identity = {
        let mut first = persistent(1)?;
        first.initialize(&crate::hooks::initialize_ctx()).await?;
        start(&mut first).await?;
        let output = emit(&mut first, 1, "Alice").await?;
        let identity = reader(&first)?.recovery_view(None).await?.identity;
        assert!(identity.incarnation().is_none());
        assert_eq!(QueryRecoveryIdentity::from_envelope(&output)?, identity);
        first.stop(&crate::hooks::stop_ctx()).await?;
        identity
    };
    {
        let mut reopened = persistent(2)?;
        reopened.initialize(&crate::hooks::initialize_ctx()).await?;
        start(&mut reopened).await?;
        let view = reader(&reopened)?.recovery_view(Some(0)).await?;
        assert_eq!(view.identity, identity);
        assert_eq!(view.snapshot.as_of_sequence, 1);
        assert_eq!(
            QueryRecoveryIdentity::from_envelope(&view.retained.context("retained output")?[0])?,
            identity
        );
        reopened.stop(&crate::hooks::stop_ctx()).await?;
    }
    let codec = drasi_computation_plugin_sdk::wire::codec(&[QueryChangeCodec::schema()])?;
    let storage = provider(directory.path())?;
    let unidentified = {
        let owner = drasi_core::computation::ComputationTransaction::try_new(
            drasi_core::computation::ComputationIndexProvider::create_indexes(
                storage.as_ref(),
                GRAPH,
                &component_id()?,
            )
            .await?,
        )?;
        let partition = output_partition()?;
        let outbox = owner.resources().outbox_writer().context("outbox")?;
        let stored = outbox.read_from(&partition, 0).await?;
        let unidentified = codec.encode(&without_identity(&codec.decode(&stored[0].1)?)?)?;
        owner
            .run(async {
                outbox.append(&partition, 1, &unidentified).await?;
                Ok(())
            })
            .await?;
        owner.shutdown().await?;
        unidentified
    };
    for generation in [3, 4] {
        let mut rejected = persistent(generation)?;
        rejected.initialize(&crate::hooks::initialize_ctx()).await?;
        assert!(
            rejected.start(&crate::hooks::start_ctx()).await.is_err(),
            "Strict adopted output without a producer identity"
        );
        rejected.stop(&crate::hooks::stop_ctx()).await?;
    }
    let owner = drasi_core::computation::ComputationTransaction::try_new(
        drasi_core::computation::ComputationIndexProvider::create_indexes(
            storage.as_ref(),
            GRAPH,
            &component_id()?,
        )
        .await?,
    )?;
    let stored = owner
        .resources()
        .outbox_writer()
        .context("outbox")?
        .read_from(&output_partition()?, 0)
        .await?;
    assert_eq!(
        stored[0].1, unidentified,
        "unidentified persisted bytes must not be rewritten"
    );
    owner.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn checkpointed_snapshot_handler_is_port_scoped_and_keeps_the_checkpointed_workflow(
) -> Result<()> {
    let mut query = query(4, 1).await?;
    emit(&mut query, 1, "Alice").await?;
    let reader = reader(&query)?;
    let progress = Arc::new(MemoryConsumerProgress::default());
    let handled = Arc::new(Handled::default());
    let mut sink = checkpointed(progress.clone(), handled.clone(), false)?;
    let mut replay = replay(
        reader.clone(),
        progress.clone(),
        ConsumerRecoveryPolicy::Strict,
    )?;
    replay.start(&crate::hooks::start_ctx()).await?;
    let snapshot = replay
        .on_wakeup()
        .await?
        .pop()
        .context("snapshot")?
        .envelope;
    let live = emit(&mut query, 2, "Bob").await?;

    let port = PortId::try_new("in")?;
    assert!(sink.snapshot_consumer(&PortId::try_new("other")?).is_none());
    assert!(sink
        .snapshot_consumer(&port)
        .context("the inner sink handles snapshots on in")?
        .replace_snapshot(envelope(live))
        .await
        .is_err());
    assert_eq!(handled.replacements.load(Ordering::Acquire), 0);
    assert_eq!(progress.load(&component_id()?).await?, None);

    sink.snapshot_consumer(&port)
        .context("the inner sink handles snapshots on in")?
        .replace_snapshot(envelope(snapshot))
        .await?;
    assert_eq!(handled.replacements.load(Ordering::Acquire), 1);
    assert_eq!(handled.names(), ["Alice"]);
    assert_eq!(
        progress.load(&component_id()?).await?,
        Some(checkpoint(&reader, 1).await?)
    );
    query.stop(&crate::hooks::stop_ctx()).await?;
    Ok(())
}

/// The covered first live input after a bootstrap whose watermark includes it.
struct Seeded;

#[async_trait]
impl ComputationBootstrapProvider for Seeded {
    async fn snapshot(&self) -> Result<ComputationBootstrapSnapshot> {
        Ok(ComputationBootstrapSnapshot {
            changes: Box::pin(futures_util::stream::iter([Ok(
                change(1, "Alice")?.envelope
            )])),
            watermarks: vec![BootstrapWatermark {
                producer: None,
                stream: StreamId::try_new("source/out")?,
                source_id: None,
                sequence: 1,
                position: None,
            }],
        })
    }
}

/// A started volatile query bootstrapped from [`Seeded`].
async fn seeded() -> Result<NativeComponentProxy> {
    let mut query = factory()?.create_component_with_processing(
        component_id()?,
        json!({
            "query": TEXT, "stream": format!("{COMPONENT}/out"), "outboxCapacity": 2,
            "volatile": true, "bootstrap": true,
        }),
        scope(1),
        Arc::new(InMemoryComputationProvider),
    )?;
    query.bind_bootstrap_provider(Arc::new(NativeBootstrapResource(Arc::new(Seeded))))?;
    query.initialize(&crate::hooks::initialize_ctx()).await?;
    Ok(query)
}

#[tokio::test]
async fn failed_consumer_snapshot_does_not_seed_checkpoint_and_replay_handoff_is_lossless(
) -> Result<()> {
    let mut query = seeded().await?;
    start(&mut query).await?;
    let reader = reader(&query)?;
    let progress = Arc::new(MemoryConsumerProgress::default());
    let handled = Arc::new(Handled::default());
    handled.fail_snapshot.store(true, Ordering::Release);
    let mut sink = checkpointed(progress.clone(), handled.clone(), false)?;
    let mut replay = replay(
        reader.clone(),
        progress.clone(),
        ConsumerRecoveryPolicy::Strict,
    )?;
    replay.start(&crate::hooks::start_ctx()).await?;
    let snapshot = replay
        .on_wakeup()
        .await?
        .pop()
        .context("snapshot")?
        .envelope;
    assert!(sink.handle(envelope(snapshot)).await.is_err());
    assert_eq!(progress.load(&component_id()?).await?, None);
    replay.stop(&crate::hooks::stop_ctx()).await?;
    replay.start(&crate::hooks::start_ctx()).await?;
    let snapshot = replay
        .on_wakeup()
        .await?
        .pop()
        .context("snapshot retry")?
        .envelope;
    sink.handle(envelope(snapshot)).await?;
    assert_eq!(
        progress.load(&component_id()?).await?,
        Some(checkpoint(&reader, 0).await?)
    );
    let live = emit(&mut query, 2, "Alicia").await?;
    let forwarded = replay.transform(envelope(live.clone())).await?;
    assert_eq!(forwarded.len(), 1);
    deliver(&mut sink, forwarded).await?;
    assert!(
        replay.transform(envelope(live)).await?.is_empty(),
        "an overlapping live delivery is not handed off twice"
    );
    assert_eq!(
        progress.load(&component_id()?).await?,
        Some(checkpoint(&reader, 1).await?)
    );
    assert_eq!(handled.replacements.load(Ordering::Acquire), 1);
    assert_eq!(handled.names(), ["Alicia"]);
    query.stop(&crate::hooks::stop_ctx()).await?;
    Ok(())
}

#[tokio::test]
async fn retained_history_gap_policies_are_explicit_and_do_not_persist_staged_progress(
) -> Result<()> {
    let mut query = seeded().await?;
    start(&mut query).await?;
    for sequence in 2..=5 {
        emit(&mut query, sequence, &format!("name-{sequence}")).await?;
    }
    let reader = reader(&query)?;
    let handled = checkpoint(&reader, 1).await?;
    for policy in POLICIES {
        let progress = Arc::new(MemoryConsumerProgress::default());
        progress
            .commit_handled(&component_id()?, handled.clone())
            .await?;
        let mut replay = replay(reader.clone(), progress.clone(), policy)?;
        replay.start(&crate::hooks::start_ctx()).await?;
        let output = replay.on_wakeup().await;
        match policy {
            ConsumerRecoveryPolicy::Strict => assert!(output.is_err()),
            ConsumerRecoveryPolicy::AutoReset => {
                assert!(QueryChangeCodec::is_snapshot(&output?[0].envelope))
            }
            ConsumerRecoveryPolicy::AutoSkipGap => {
                let output = output?;
                assert_eq!(output.len(), 3);
                assert!(QueryChangeCodec::is_progress_only(&output[0].envelope));
            }
        }
        assert_eq!(
            progress.load(&component_id()?).await?,
            Some(handled.clone()),
            "reading never persists staged progress"
        );
    }
    query.stop(&crate::hooks::stop_ctx()).await?;
    Ok(())
}

struct LiveSource {
    descriptor: ComponentDescriptor,
    events: std::collections::VecDeque<ChangeEnvelope>,
}

#[async_trait]
impl ComputationComponent for LiveSource {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl EnvelopeSource for LiveSource {
    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        Ok(self.events.pop_front().map(|envelope| OutputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("out").expect("port"),
            envelope,
        }))
    }
}

/// A bootstrapped plugin query, its consumer replay and a checkpointed sink
/// run as graph components: the covered live input is filtered and the later
/// one handed off after the snapshot.
#[tokio::test(flavor = "current_thread")]
async fn graph_bootstrap_snapshot_and_live_handoff_run_through_real_components() -> Result<()> {
    let query = seeded().await?;
    let reader = reader(&query)?;
    let progress = Arc::new(MemoryConsumerProgress::default());
    let replay = replay(
        reader.clone(),
        progress.clone(),
        ConsumerRecoveryPolicy::AutoReset,
    )?;
    let handled = Arc::new(Handled::default());
    let sink = checkpointed(progress.clone(), handled.clone(), false)?;
    let source = ComponentId::try_new("1b0e2e7a-07a3-5b8c-9a54-0f4b3b0e5a01")?;
    let endpoint = |component: &ComponentId, port: &str| -> Result<Endpoint> {
        Ok(Endpoint::new(component.clone(), PortId::try_new(port)?))
    };
    let replay_id = ComponentId::try_new("5503cf54-4f17-5fb9-a8f7-7c39938da163")?;
    let sink_id = ComponentId::try_new("6f8a6e68-eeee-539e-b571-5b0a05c0ea2f")?;
    let mut graph = ComputationGraph::builder(GRAPH)
        .source(
            name("source")?,
            Box::new(LiveSource {
                descriptor: ComponentDescriptor::try_new(
                    source.clone(),
                    vec![PortDescriptor::new(
                        PortId::try_new("out")?,
                        PortDirection::Output,
                        GraphChangeCodec::schema().descriptor().clone(),
                        PipeRequirements::default(),
                    )],
                )?,
                events: [change(1, "Alice")?.envelope, change(2, "Alicia")?.envelope].into(),
            }),
        )
        .transformer(name("query")?, Box::new(query))
        .transformer(name("replay")?, Box::new(replay))
        .sink(name("sink")?, Box::new(sink))
        .bind_stream(endpoint(&source, "out")?, StreamId::try_new("source/out")?)
        .bind_stream(
            endpoint(&component_id()?, "out")?,
            StreamId::try_new(format!("{COMPONENT}/out"))?,
        )
        .bind_stream(
            endpoint(&replay_id, "out")?,
            StreamId::try_new("replay/out")?,
        )
        .connect(
            EdgeDefinition::new(endpoint(&source, "out")?, endpoint(&component_id()?, "in")?),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        )
        .connect(
            EdgeDefinition::new(
                endpoint(&component_id()?, "out")?,
                endpoint(&replay_id, "in")?,
            ),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        )
        .connect(
            EdgeDefinition::new(endpoint(&replay_id, "out")?, endpoint(&sink_id, "in")?),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        )
        .build()?;
    tokio::time::timeout(Duration::from_secs(15), graph.start()?)
        .await
        .context("handoff deadlocked")??;
    assert_eq!(handled.replacements.load(Ordering::Acquire), 1);
    assert_eq!(handled.names(), ["Alicia"]);
    assert_eq!(
        progress.load(&component_id()?).await?,
        Some(checkpoint(&reader, 1).await?)
    );
    Ok(())
}
