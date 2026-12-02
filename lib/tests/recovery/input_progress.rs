// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::support as fixture_support;
use fixture_support::FixtureGraphBuilderExt as _;

use crate::support::computation as computation_support;
use crate::support::query as query_support;

use anyhow::Result;
use async_trait::async_trait;
use computation_support::*;
use drasi_lib::computation::v1::*;

fn named_component(name: &str) -> ComponentId {
    fixture_support::component_id(match name {
        "transform" => 429,
        "direct" => 461,
        "left" => 743,
        "right" => 465,
        "wrong" => 5,
        "sink" => 101,
        "source" => 77,
        "relay" => 462,
        "expand" => 428,
        other => panic!("missing explicit fixture component ID for {other}"),
    })
}
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::{mpsc, Notify};

const GRAPH: &str = "handled-inputs";

struct Tracked<T> {
    inner: T,
    progress: Option<Arc<QuerySourceProgress>>,
}

#[async_trait]
impl<T: ComputationComponent> ComputationComponent for Tracked<T> {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        self.inner.descriptor()
    }

    fn recovery_contract(&self) -> ComponentRecovery {
        let mut contract = self.inner.recovery_contract();
        if let Some(progress) = &self.progress {
            contract = contract.with_volatile_input_progress(progress.clone());
        }
        contract
    }

    async fn start(&mut self, context: &drasi_lib::computation::v1::StartContext) -> Result<()> {
        self.inner.start(context).await
    }

    async fn stop(&mut self, context: &drasi_lib::computation::v1::StopContext) -> Result<()> {
        self.inner.stop(context).await
    }
    drasi_lib::passive_component_lifecycle!(@hook initialize, InitializeContext);
    drasi_lib::passive_component_lifecycle!(@hook pause, PauseContext);
    drasi_lib::passive_component_lifecycle!(@hook resume, ResumeContext);
    async fn dispose(
        &mut self,
        context: &drasi_lib::computation::v1::DisposeContext,
    ) -> anyhow::Result<()> {
        if context.erases_owned_state() {
            anyhow::bail!("this component does not support permanent state removal");
        }
        Ok(())
    }
}

#[async_trait]
impl<T: EnvelopeSource> EnvelopeSource for Tracked<T> {
    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        self.inner.next().await
    }
}

#[async_trait]
impl<T: Transformer> Transformer for Tracked<T> {
    async fn transform(&mut self, input: InputEnvelope) -> Result<Vec<OutputEnvelope>> {
        self.inner.transform(input).await
    }

    fn has_pending_emissions(&self) -> bool {
        self.inner.has_pending_emissions()
    }

    async fn continue_transform(&mut self) -> Result<Vec<OutputEnvelope>> {
        self.inner.continue_transform().await
    }

    async fn delivery_completed(&mut self, output: &[OutputEnvelope]) -> Result<()> {
        self.inner.delivery_completed(output).await
    }
}

#[async_trait]
impl<T: EnvelopeSink> EnvelopeSink for Tracked<T> {
    fn completion(&self) -> SinkCompletion {
        self.inner.completion()
    }

    fn batching(&self) -> Result<Option<SinkBatching>> {
        self.inner.batching()
    }

    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
        self.inner.handle(input).await
    }

    async fn handle_batch(&mut self, inputs: Vec<InputEnvelope>) -> Result<()> {
        self.inner.handle_batch(inputs).await
    }
}

fn progress(id: &str) -> Arc<QuerySourceProgress> {
    Arc::new(QuerySourceProgress::new(GRAPH, named_component(id)).expect("progress"))
}

fn replayed_inputs() -> Result<Vec<OutputEnvelope>> {
    let identity = GraphProducerIdentity::volatile(
        "scope".into(),
        GRAPH.into(),
        component(77),
        stream("source"),
    )?;
    let mut first = root(
        &drasi_lib::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
            .expect("fixture UUID"),
        "source",
        1,
        &[10],
    );
    GraphProducerProgress::annotate(&mut first, &identity, 1)?;
    let duplicate = first.reemit(2)?;
    let mut second = root(
        &drasi_lib::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
            .expect("fixture UUID"),
        "source",
        3,
        &[20],
    );
    GraphProducerProgress::annotate(&mut second, &identity, 2)?;
    Ok(vec![output(first), output(duplicate), output(second)])
}

type Batches = Arc<Mutex<Vec<Vec<InputEnvelope>>>>;

struct BatchSink {
    descriptor: ComponentDescriptor,
    batches: Batches,
}

#[async_trait]
impl ComputationComponent for BatchSink {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl EnvelopeSink for BatchSink {
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Handled
    }
    fn batching(&self) -> Result<Option<SinkBatching>> {
        Ok(Some(SinkBatching {
            max_inputs: 3,
            max_operations: 3,
            max_bytes: 64 * 1024,
            max_delay_ms: 100,
        }))
    }
    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
        self.batches.lock().expect("batches").push(vec![input]);
        Ok(())
    }
    async fn handle_batch(&mut self, inputs: Vec<InputEnvelope>) -> Result<()> {
        self.batches.lock().expect("batches").push(inputs);
        Ok(())
    }
}

async fn fanout(batched: bool) -> Result<()> {
    let transform_progress = progress("transform");
    let direct_progress = progress("direct");
    let left_progress = progress("left");
    let right_progress = progress("right");
    let left = Received::default();
    let right = Received::default();
    let direct = Batches::default();
    let invocations = Arc::new(AtomicUsize::new(0));
    let calls = invocations.clone();
    let identity = GraphProducerIdentity::volatile(
        "scope".into(),
        GRAPH.into(),
        component(429),
        stream("transform"),
    )?;
    let transformer = PluginTransform::new(
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001ad")
            .expect("fixture UUID"),
        move |input| {
            let sequence = calls.fetch_add(1, Ordering::SeqCst) as u64 + 1;
            let values: Vec<_> = values(&input.envelope)
                .iter()
                .map(|value| value * 2)
                .collect();
            let mut envelope = derived(
                &input.envelope,
                &drasi_lib::ComponentId::try_new("00000000-0000-0000-0000-0000000001ad")
                    .expect("fixture UUID"),
                "transform",
                sequence,
                changes("transform", sequence, &values),
            );
            GraphProducerProgress::annotate(&mut envelope, &identity, sequence)?;
            Ok(vec![output(envelope)])
        },
    )
    .with_output_progress(OutputProgress::Origin);
    assert_eq!(transformer.descriptor().semantic_kind(), None);
    let mut builder = ComputationGraph::builder(GRAPH)
        .fixture_source(Box::new(Tracked {
            inner: FiniteSource::new(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                    .expect("fixture UUID"),
                replayed_inputs()?,
            ),
            progress: None,
        }))
        .fixture_transformer(Box::new(Tracked {
            inner: transformer,
            progress: Some(transform_progress.clone()),
        }))
        .fixture_sink(Box::new(Tracked {
            inner: CollectSink::new(
                drasi_lib::ComponentId::try_new("00000000-0000-0000-0000-0000000002e7")
                    .expect("fixture UUID"),
                "left",
                &["in"],
                left.clone(),
            ),
            progress: Some(left_progress.clone()),
        }))
        .fixture_sink(Box::new(Tracked {
            inner: CollectSink::new(
                drasi_lib::ComponentId::try_new("00000000-0000-0000-0000-0000000001d1")
                    .expect("fixture UUID"),
                "right",
                &["in"],
                right.clone(),
            ),
            progress: Some(right_progress.clone()),
        }));
    let direct_received = Received::default();
    if batched {
        builder = builder.fixture_sink(Box::new(Tracked {
            inner: BatchSink {
                descriptor: descriptor(
                    &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001cd")
                        .expect("fixture UUID"),
                    &["in"],
                    &[],
                ),
                batches: direct.clone(),
            },
            progress: Some(direct_progress.clone()),
        }));
    } else {
        builder = builder.fixture_sink(Box::new(Tracked {
            inner: CollectSink::new(
                drasi_lib::ComponentId::try_new("00000000-0000-0000-0000-0000000001cd")
                    .expect("fixture UUID"),
                "direct",
                &["in"],
                direct_received.clone(),
            ),
            progress: Some(direct_progress.clone()),
        }));
    }
    let mut graph = builder
        .bind_stream(
            endpoint(
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                    .expect("fixture UUID"),
                "out",
            ),
            stream("source"),
        )
        .bind_stream(
            endpoint(
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001ad")
                    .expect("fixture UUID"),
                "out",
            ),
            stream("transform"),
        )
        .connect(
            edge(
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                    .expect("fixture UUID"),
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001ad")
                    .expect("fixture UUID"),
            ),
            Box::new(BoundedPipeConfig { capacity: 4 }),
        )
        .connect(
            edge(
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                    .expect("fixture UUID"),
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001cd")
                    .expect("fixture UUID"),
            ),
            Box::new(BoundedPipeConfig { capacity: 4 }),
        )
        .connect(
            edge(
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001ad")
                    .expect("fixture UUID"),
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000002e7")
                    .expect("fixture UUID"),
            ),
            Box::new(BoundedPipeConfig { capacity: 4 }),
        )
        .connect(
            edge(
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001ad")
                    .expect("fixture UUID"),
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001d1")
                    .expect("fixture UUID"),
            ),
            Box::new(BoundedPipeConfig { capacity: 4 }),
        )
        .build()?;
    graph.start()?.await?;
    assert_eq!(
        invocations.load(Ordering::SeqCst),
        2,
        "duplicates must not rerun transformation"
    );
    for received in [left, right] {
        let received = received.lock().expect("received");
        assert_eq!(
            received
                .iter()
                .flat_map(|input| values(&input.envelope))
                .collect::<Vec<_>>(),
            [20, 40]
        );
    }
    if batched {
        let batches = direct.lock().expect("batches");
        assert_eq!(batches.len(), 1);
        assert_eq!(
            batches[0].len(),
            2,
            "duplicates within a batch are not delivered twice"
        );
        assert_eq!(
            batches[0]
                .iter()
                .flat_map(|input| values(&input.envelope))
                .collect::<Vec<_>>(),
            [10, 20]
        );
    } else {
        assert_eq!(direct_received.lock().expect("direct").len(), 2);
    }
    for (owner, producer, transport) in [
        (transform_progress, "source", 3),
        (direct_progress, "source", 3),
        (left_progress, "transform", 2),
        (right_progress, "transform", 2),
    ] {
        let snapshot = owner.snapshot();
        assert_eq!(
            snapshot.checkpoints[&SourceProgressKey::Stream(stream(producer))].sequence,
            2
        );
        assert_eq!(snapshot.transport_sequences[&stream(producer)], transport);
        assert!(
            !snapshot.persistent,
            "handled input must not become durable"
        );
        assert!(
            !snapshot.ready && !snapshot.admitting,
            "completed graph awaits owned stop"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn source_transformer_and_sink_groups_use_actual_volatile_boundaries_current_thread(
) -> Result<()> {
    for batched in [false, true] {
        tokio::time::timeout(Duration::from_secs(10), fanout(batched)).await??;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_transformer_and_sink_groups_use_actual_volatile_boundaries_multi_thread(
) -> Result<()> {
    for batched in [false, true] {
        tokio::time::timeout(Duration::from_secs(10), fanout(batched)).await??;
    }
    Ok(())
}

struct Continued {
    descriptor: ComponentDescriptor,
    input: Option<ChangeEnvelope>,
    sequence: u64,
    completed: mpsc::Sender<u64>,
    release: Arc<Notify>,
}

#[async_trait]
impl ComputationComponent for Continued {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl Transformer for Continued {
    async fn transform(&mut self, input: InputEnvelope) -> Result<Vec<OutputEnvelope>> {
        self.input = Some(input.envelope.clone());
        self.sequence += 1;
        Ok(vec![output(derived(
            &input.envelope,
            &drasi_lib::ComponentId::try_new("00000000-0000-0000-0000-0000000001ad")
                .expect("fixture UUID"),
            "transform",
            self.sequence,
            changes("transform", self.sequence, &[1]),
        ))])
    }
    fn has_pending_emissions(&self) -> bool {
        self.input.is_some()
    }
    async fn continue_transform(&mut self) -> Result<Vec<OutputEnvelope>> {
        let input = self.input.take().expect("continuation");
        self.sequence += 1;
        Ok(vec![output(derived(
            &input,
            &drasi_lib::ComponentId::try_new("00000000-0000-0000-0000-0000000001ad")
                .expect("fixture UUID"),
            "transform",
            self.sequence,
            changes("transform", self.sequence, &[2]),
        ))])
    }
    async fn delivery_completed(&mut self, _: &[OutputEnvelope]) -> Result<()> {
        self.completed.send(self.sequence).await?;
        self.release.notified().await;
        Ok(())
    }
}

#[tokio::test(flavor = "current_thread")]
async fn handled_progress_waits_for_every_output_and_continuation_callback() -> Result<()> {
    let owner = progress("transform");
    let (completed, mut completion) = mpsc::channel(2);
    let release = Arc::new(Notify::new());
    let received = Received::default();
    let mut graph = ComputationGraph::builder(GRAPH)
        .fixture_source(Box::new(FiniteSource::new(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                .expect("fixture UUID"),
            vec![output(root(
                &drasi_lib::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                    .expect("fixture UUID"),
                "source",
                1,
                &[1],
            ))],
        )))
        .fixture_transformer(Box::new(Tracked {
            inner: Continued {
                descriptor: descriptor(
                    &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001ad")
                        .expect("fixture UUID"),
                    &["in"],
                    &["out"],
                ),
                input: None,
                sequence: 0,
                completed,
                release: release.clone(),
            },
            progress: Some(owner.clone()),
        }))
        .fixture_sink(Box::new(CollectSink::new(
            drasi_lib::ComponentId::try_new("00000000-0000-0000-0000-000000000065")
                .expect("fixture UUID"),
            "sink",
            &["in"],
            received.clone(),
        )))
        .bind_stream(
            endpoint(
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                    .expect("fixture UUID"),
                "out",
            ),
            stream("source"),
        )
        .bind_stream(
            endpoint(
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001ad")
                    .expect("fixture UUID"),
                "out",
            ),
            stream("transform"),
        )
        .connect(
            edge(
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                    .expect("fixture UUID"),
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001ad")
                    .expect("fixture UUID"),
            ),
            Box::new(BoundedPipeConfig { capacity: 2 }),
        )
        .connect(
            edge(
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001ad")
                    .expect("fixture UUID"),
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000065")
                    .expect("fixture UUID"),
            ),
            Box::new(BoundedPipeConfig { capacity: 2 }),
        )
        .build()?;
    let run = graph.start()?;
    let (result, ()) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(run, async {
            for expected in 1..=2 {
                assert_eq!(completion.recv().await, Some(expected));
                assert!(
                    owner.snapshot().checkpoints.is_empty(),
                    "uncompleted output is not handled input"
                );
                release.notify_one();
            }
        })
    })
    .await?;
    result?;
    assert_eq!(
        owner.snapshot().checkpoints[&SourceProgressKey::Stream(stream("source"))].sequence,
        1
    );
    assert_eq!(received.lock().expect("sink").len(), 2);
    Ok(())
}

#[test]
fn invalid_volatile_input_roles_scopes_and_double_publication_are_rejected() {
    for (owner, accepted, component_owned) in [
        (progress("wrong"), false, false),
        (progress("sink"), true, false),
        (progress("sink"), false, true),
    ] {
        struct InvalidSink {
            descriptor: ComponentDescriptor,
            progress: Arc<QuerySourceProgress>,
            accepted: bool,
            component_owned: bool,
        }
        #[async_trait]
        impl ComputationComponent for InvalidSink {
            fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
                drasi_lib::computation::v1::ComponentDescription::undeclared()
            }
            fn descriptor(&self) -> &ComponentDescriptor {
                &self.descriptor
            }
            fn recovery_contract(&self) -> ComponentRecovery {
                let contract = ComponentRecovery::default()
                    .with_volatile_input_progress(self.progress.clone());
                if self.component_owned {
                    contract.with_committed_progress(self.progress.clone())
                } else {
                    contract
                }
            }
            async fn start(
                &mut self,
                _context: &drasi_lib::computation::v1::StartContext,
            ) -> Result<()> {
                panic!("invalid owner cannot start")
            }
            async fn stop(
                &mut self,
                _context: &drasi_lib::computation::v1::StopContext,
            ) -> Result<()> {
                Ok(())
            }
            drasi_lib::passive_component_lifecycle!(@hook initialize, InitializeContext);
            drasi_lib::passive_component_lifecycle!(@hook pause, PauseContext);
            drasi_lib::passive_component_lifecycle!(@hook resume, ResumeContext);
            async fn dispose(
                &mut self,
                context: &drasi_lib::computation::v1::DisposeContext,
            ) -> anyhow::Result<()> {
                if context.erases_owned_state() {
                    anyhow::bail!("this component does not support permanent state removal");
                }
                Ok(())
            }
        }
        #[async_trait]
        impl EnvelopeSink for InvalidSink {
            fn completion(&self) -> SinkCompletion {
                if self.accepted {
                    SinkCompletion::Accepted
                } else {
                    SinkCompletion::Handled
                }
            }
            async fn handle(&mut self, _: InputEnvelope) -> Result<()> {
                panic!("invalid input")
            }
        }
        assert!(ComputationGraph::builder(GRAPH)
            .fixture_sink(Box::new(InvalidSink {
                descriptor: descriptor(
                    &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000065")
                        .expect("fixture UUID"),
                    &["in"],
                    &[]
                ),
                progress: owner,
                accepted,
                component_owned,
            }))
            .build()
            .is_err());
    }

    assert!(ComputationGraph::builder(GRAPH)
        .fixture_source(Box::new(Tracked {
            inner: FiniteSource::new(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                    .expect("fixture UUID"),
                Vec::new()
            ),
            progress: Some(progress("source")),
        }))
        .build()
        .is_err());
    let foreign = Arc::new(QuerySourceProgress::new("foreign", component(101)).expect("foreign"));
    assert!(ComputationGraph::builder(GRAPH)
        .fixture_sink(Box::new(Tracked {
            inner: CollectSink::new(
                named_component("sink"),
                "sink",
                &["in"],
                Received::default(),
            ),
            progress: Some(foreign),
        }))
        .build()
        .is_err());
}

struct InterruptedSink {
    descriptor: ComponentDescriptor,
    entered: mpsc::Sender<&'static str>,
    processing: Arc<Notify>,
    stopping: Arc<Notify>,
}

#[async_trait]
impl ComputationComponent for InterruptedSink {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    async fn start(&mut self, _context: &drasi_lib::computation::v1::StartContext) -> Result<()> {
        Ok(())
    }
    async fn stop(&mut self, _context: &drasi_lib::computation::v1::StopContext) -> Result<()> {
        self.entered.send("stop").await?;
        self.stopping.notified().await;
        Ok(())
    }
    drasi_lib::passive_component_lifecycle!(@hook initialize, InitializeContext);
    drasi_lib::passive_component_lifecycle!(@hook pause, PauseContext);
    drasi_lib::passive_component_lifecycle!(@hook resume, ResumeContext);
    async fn dispose(
        &mut self,
        context: &drasi_lib::computation::v1::DisposeContext,
    ) -> anyhow::Result<()> {
        if context.erases_owned_state() {
            anyhow::bail!("this component does not support permanent state removal");
        }
        Ok(())
    }
}

#[async_trait]
impl EnvelopeSink for InterruptedSink {
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Handled
    }
    async fn handle(&mut self, _: InputEnvelope) -> Result<()> {
        self.entered.send("handle").await?;
        self.processing.notified().await;
        // Permanent under the default stall policy: the node fails.
        Err(DeliveryFailure::permanent(anyhow::anyhow!("effect failed")).into())
    }
}

async fn interrupted(fail: bool) -> Result<()> {
    let owner = progress("sink");
    let (entered, mut events) = mpsc::channel(2);
    let processing = Arc::new(Notify::new());
    let stopping = Arc::new(Notify::new());
    let mut graph = ComputationGraph::builder(GRAPH)
        .fixture_source(Box::new(FiniteSource::new(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                .expect("fixture UUID"),
            vec![output(root(
                &drasi_lib::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                    .expect("fixture UUID"),
                "source",
                1,
                &[1],
            ))],
        )))
        .fixture_sink(Box::new(Tracked {
            inner: InterruptedSink {
                descriptor: descriptor(
                    &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000065")
                        .expect("fixture UUID"),
                    &["in"],
                    &[],
                ),
                entered,
                processing: processing.clone(),
                stopping: stopping.clone(),
            },
            progress: Some(owner.clone()),
        }))
        .bind_stream(
            endpoint(
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                    .expect("fixture UUID"),
                "out",
            ),
            stream("source"),
        )
        .connect(
            edge(
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                    .expect("fixture UUID"),
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000065")
                    .expect("fixture UUID"),
            ),
            Box::new(BoundedPipeConfig { capacity: 2 }),
        )
        .build()?;
    let run = graph.start()?;
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        assert_eq!(events.recv().await, Some("handle"));
        assert!(owner.snapshot().ready);
        assert!(owner.snapshot().checkpoints.is_empty());
        if fail {
            let mut publication = owner.subscribe();
            processing.notify_one();
            publication
                .wait_for(|state| state.failure.is_some())
                .await
                .expect("failure");
        }
        control.cancel();
        assert_eq!(events.recv().await, Some("stop"));
        let snapshot = owner.snapshot();
        assert!(!snapshot.ready && !snapshot.admitting);
        assert!(
            snapshot.failure.is_some(),
            "failed/cancelled handling must fence its owner"
        );
        assert!(
            snapshot.checkpoints.is_empty(),
            "uncompleted effects cannot acknowledge input"
        );
        stopping.notify_one();
    });
    assert!(result.is_err());
    assert!(!owner.snapshot().ready);
    assert!(owner.snapshot().checkpoints.is_empty());
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn failed_and_cancelled_handlers_fence_progress_until_owned_cleanup_current_thread(
) -> Result<()> {
    for fail in [false, true] {
        tokio::time::timeout(Duration::from_secs(10), interrupted(fail)).await??;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_and_cancelled_handlers_fence_progress_until_owned_cleanup_multi_thread(
) -> Result<()> {
    for fail in [false, true] {
        tokio::time::timeout(Duration::from_secs(10), interrupted(fail)).await??;
    }
    Ok(())
}

mod query_row_provenance {
    use super::*;
    use drasi_core::{
        computation::InMemoryComputationProvider,
        models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
    };

    fn descriptor(name: &str, input: bool, output: bool) -> ComponentDescriptor {
        ComponentDescriptor::try_new(
            named_component(name),
            [(input, "in", PortDirection::Input), (output, "out", PortDirection::Output)]
                .into_iter()
                .filter(|(include, _, _)| *include)
                .map(|(_, name, direction)| {
                    PortDescriptor::new(
                        port(name),
                        direction,
                        QueryChangeCodec::schema().descriptor().clone(),
                        PipeRequirements::default(),
                    )
                })
                .collect(),
        )
        .expect("query row descriptor")
    }
    struct Source {
        descriptor: ComponentDescriptor,
        outputs: std::collections::VecDeque<OutputEnvelope>,
    }
    struct Expand {
        descriptor: ComponentDescriptor,
        sequence: u64,
        /// Declare an ordering rule over its own output positions.
        positions: Option<Arc<InputPositionPolicy>>,
    }
    struct Sink {
        descriptor: ComponentDescriptor,
        received: Received,
        batching: bool,
    }
    macro_rules! lifecycle {
        ($type:ty) => {
            #[async_trait]
            impl ComputationComponent for $type {
                fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
                    drasi_lib::computation::v1::ComponentDescription::undeclared()
                }
                fn descriptor(&self) -> &ComponentDescriptor {
                    &self.descriptor
                }
                drasi_lib::passive_component_lifecycle!();
            }
        };
    }
    lifecycle!(Source);
    lifecycle!(Sink);
    #[async_trait]
    impl ComputationComponent for Expand {
        fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
            drasi_lib::computation::v1::ComponentDescription::undeclared()
        }
        fn descriptor(&self) -> &ComponentDescriptor {
            &self.descriptor
        }
        fn recovery_contract(&self) -> ComponentRecovery {
            self.positions
                .as_ref()
                .map_or_else(ComponentRecovery::default, |policy| {
                    ComponentRecovery::default().with_consumer_positions(policy.clone())
                })
        }
        drasi_lib::passive_component_lifecycle!();
    }

    struct Ordinal;
    impl InputPositionComparator for Ordinal {
        fn is_after(&self, event: &[u8], handled: &[u8]) -> Result<bool> {
            Ok(u64::from_be_bytes(event.try_into()?) > u64::from_be_bytes(handled.try_into()?))
        }
    }
    fn ordinal(key: SourceProgressKey) -> Arc<InputPositionPolicy> {
        Arc::new(InputPositionPolicy::new(key, Arc::new(Ordinal)).expect("ordering rule"))
    }
    #[async_trait]
    impl EnvelopeSource for Source {
        async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
            Ok(self.outputs.pop_front())
        }
    }
    #[async_trait]
    impl Transformer for Expand {
        async fn transform(&mut self, input: InputEnvelope) -> Result<Vec<OutputEnvelope>> {
            let mut outputs = Vec::new();
            for _ in 0..2 {
                self.sequence += 1;
                let mut system = SystemMetadata::new(stream("expand"), self.sequence);
                if self.positions.is_some() {
                    system = system.with_source_position(bytes::Bytes::copy_from_slice(
                        &self.sequence.to_be_bytes(),
                    ));
                }
                outputs.push(output(input.envelope.derive(
                    emission_id(&stream("expand"), self.sequence)?,
                    input.envelope.changes().clone(),
                    system,
                )));
            }
            Ok(outputs)
        }
    }
    #[async_trait]
    impl EnvelopeSink for Sink {
        fn completion(&self) -> SinkCompletion {
            SinkCompletion::Handled
        }
        fn batching(&self) -> Result<Option<SinkBatching>> {
            Ok(self.batching.then_some(SinkBatching {
                max_inputs: 2,
                max_operations: 2,
                max_bytes: 64 * 1024,
                max_delay_ms: 20,
            }))
        }
        async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
            self.received.lock().expect("rows").push(input);
            Ok(())
        }
        async fn handle_batch(&mut self, inputs: Vec<InputEnvelope>) -> Result<()> {
            self.received.lock().expect("rows").extend(inputs);
            Ok(())
        }
    }

    /// One actual output of the query plugin, evaluated in a graph.
    async fn query_outputs() -> Result<Vec<OutputEnvelope>> {
        let input = GraphChangeCodec::encode_change(
            SourceChange::Insert {
                element: Element::Node {
                    metadata: ElementMetadata {
                        reference: ElementReference::new("data", "item"),
                        labels: Arc::from([Arc::from("Item")]),
                        effective_from: 1000,
                    },
                    properties: ElementPropertyMap::from(serde_json::json!({"value":1})),
                },
            },
            stream("data"),
            1,
            None,
        )?;
        let received = Received::default();
        let builder = ComputationGraph::builder(GRAPH)
            .fixture_source(Box::new(Source {
                descriptor: ComponentDescriptor::try_new(
                    component(45),
                    vec![PortDescriptor::new(
                        port("out"),
                        PortDirection::Output,
                        GraphChangeCodec::schema().descriptor().clone(),
                        PipeRequirements::default(),
                    )],
                )?,
                outputs: vec![output(input)].into(),
            }))
            .fixture_sink(Box::new(Sink {
                descriptor: ComponentDescriptor::try_new(
                    component(47),
                    vec![PortDescriptor::new(
                        port("in"),
                        PortDirection::Input,
                        QueryChangeCodec::schema().descriptor().clone(),
                        PipeRequirements::default(),
                    )],
                )?,
                received: received.clone(),
                batching: false,
            }))
            .bind_stream(endpoint(&component(45), "out"), stream("data"))
            .connect(
                edge(&component(45), &component(46)),
                Box::new(BoundedPipeConfig { capacity: 2 }),
            )
            .connect(
                edge(&component(46), &component(47)),
                Box::new(BoundedPipeConfig { capacity: 2 }),
            );
        let mut graph = super::query_support::add_query(
            builder,
            fixture_support::component_name(),
            &ContinuousQueryDefinition {
                graph_id: GRAPH.into(),
                id: component(46),
                query: "MATCH (n:Item) RETURN n.value AS value".into(),
                language: ComputationQueryLanguage::Cypher,
                output_stream: stream("query"),
                outbox_capacity: std::num::NonZeroUsize::new(8).expect("capacity"),
            },
            Arc::new(InMemoryComputationProvider),
            QueryPublicationMode::Atomic,
        )?
        .build()?;
        graph.start()?.await?;
        graph.shutdown().await?;
        let outputs: Vec<_> = received
            .lock()
            .expect("rows")
            .drain(..)
            .map(|input| output(input.envelope))
            .collect();
        anyhow::ensure!(outputs.len() == 1, "one actual query output");
        Ok(outputs)
    }

    #[tokio::test(flavor = "current_thread")]
    async fn inherited_query_positions_do_not_drop_a_transformers_distinct_outputs() -> Result<()> {
        let outputs = query_outputs().await?;
        // `ruled`: the transformer declares an ordering rule, which its
        // subscriber receives when the edge is installed.
        for (expand, ruled, batching) in [
            (false, false, false),
            (false, false, true),
            (true, false, false),
            (true, false, true),
            (true, true, false),
            (true, true, true),
        ] {
            let received = Received::default();
            let owner = progress("sink");
            let mut builder = ComputationGraph::builder(GRAPH)
                .fixture_source(Box::new(Source {
                    descriptor: descriptor("source", false, true),
                    outputs: if expand {
                        outputs.clone().into()
                    } else {
                        vec![outputs[0].clone(), output(outputs[0].envelope.reemit(2)?)].into()
                    },
                }))
                .fixture_sink(Box::new(Tracked {
                    inner: Sink {
                        descriptor: descriptor("sink", true, false),
                        received: received.clone(),
                        batching,
                    },
                    progress: Some(owner.clone()),
                }))
                .bind_stream(
                    endpoint(
                        &drasi_core_types::ComponentId::try_new(
                            "00000000-0000-0000-0000-00000000004d",
                        )
                        .expect("fixture UUID"),
                        "out",
                    ),
                    stream("query"),
                );
            if expand {
                builder = builder
                    .fixture_transformer(Box::new(Tracked {
                        inner: Expand {
                            descriptor: descriptor("expand", true, true),
                            sequence: 0,
                            positions: ruled
                                .then(|| ordinal(SourceProgressKey::Stream(stream("expand")))),
                        },
                        progress: None,
                    }))
                    .bind_stream(
                        endpoint(
                            &drasi_core_types::ComponentId::try_new(
                                "00000000-0000-0000-0000-0000000001ac",
                            )
                            .expect("fixture UUID"),
                            "out",
                        ),
                        stream("expand"),
                    )
                    .connect(
                        edge(
                            &drasi_core_types::ComponentId::try_new(
                                "00000000-0000-0000-0000-00000000004d",
                            )
                            .expect("fixture UUID"),
                            &drasi_core_types::ComponentId::try_new(
                                "00000000-0000-0000-0000-0000000001ac",
                            )
                            .expect("fixture UUID"),
                        ),
                        Box::new(BoundedPipeConfig { capacity: 2 }),
                    );
            }
            let producer = if expand { "expand" } else { "source" };
            let mut graph = builder
                .connect(
                    edge(
                        &named_component(producer),
                        &drasi_core_types::ComponentId::try_new(
                            "00000000-0000-0000-0000-000000000065",
                        )
                        .expect("fixture UUID"),
                    ),
                    Box::new(BoundedPipeConfig { capacity: 2 }),
                )
                .build()?;
            graph.start()?.await?;
            assert_eq!(
                received.lock().expect("rows").len(),
                if expand { 2 } else { 1 }
            );
            assert_eq!(
                owner.snapshot().checkpoints
                    [&SourceProgressKey::Stream(stream(if expand { "expand" } else { "query" }))]
                    .sequence,
                if expand { 2 } else { 1 },
            );
            assert_eq!(
                owner.snapshot().transport_sequences
                    [&stream(if expand { "expand" } else { "query" })],
                2
            );
        }
        Ok(())
    }

    /// A source with an ordering rule feeding a stateless relay.
    struct PositionedSource {
        descriptor: ComponentDescriptor,
        outputs: std::collections::VecDeque<OutputEnvelope>,
        positions: Arc<InputPositionPolicy>,
    }
    #[async_trait]
    impl ComputationComponent for PositionedSource {
        fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
            drasi_lib::computation::v1::ComponentDescription::undeclared()
        }
        fn descriptor(&self) -> &ComponentDescriptor {
            &self.descriptor
        }
        fn recovery_contract(&self) -> ComponentRecovery {
            ComponentRecovery::default().with_consumer_positions(self.positions.clone())
        }
        drasi_lib::passive_component_lifecycle!();
    }
    #[async_trait]
    impl EnvelopeSource for PositionedSource {
        async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
            Ok(self.outputs.pop_front())
        }
    }
    struct Relay {
        descriptor: ComponentDescriptor,
        sequence: u64,
    }
    #[async_trait]
    impl ComputationComponent for Relay {
        fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
            drasi_lib::computation::v1::ComponentDescription::undeclared()
        }
        fn descriptor(&self) -> &ComponentDescriptor {
            &self.descriptor
        }
        fn recovery_contract(&self) -> ComponentRecovery {
            ComponentRecovery::stateless()
        }
        drasi_lib::passive_component_lifecycle!();
    }
    #[async_trait]
    impl Transformer for Relay {
        async fn transform(&mut self, input: InputEnvelope) -> Result<Vec<OutputEnvelope>> {
            self.sequence += 1;
            Ok(vec![output(input.envelope.derive(
                emission_id(&stream("relay"), self.sequence)?,
                input.envelope.changes().clone(),
                SystemMetadata::new(stream("relay"), self.sequence),
            ))])
        }
    }

    fn graph_descriptor(name: &str, input: bool, output: bool) -> ComponentDescriptor {
        ComponentDescriptor::try_new(
            named_component(name),
            [(input, "in", PortDirection::Input), (output, "out", PortDirection::Output)]
                .into_iter()
                .filter(|(include, _, _)| *include)
                .map(|(_, name, direction)| {
                    PortDescriptor::new(
                        port(name),
                        direction,
                        GraphChangeCodec::schema().descriptor().clone(),
                        PipeRequirements::default(),
                    )
                })
                .collect(),
        )
        .expect("graph descriptor")
    }

    /// A sink behind a stateless relay keeps the source's original position
    /// and logical sequence, not the relay's or the replay's transport, and
    /// a re-emitted change reaches it once: the edge drops the repeat.
    #[tokio::test(flavor = "current_thread")]
    async fn validated_stateless_paths_keep_original_source_positions_not_replay_transport(
    ) -> Result<()> {
        use drasi_lib::channels::{SourceEvent, SourceEventWrapper};
        let source = named_component("source");
        let event = GraphChangeCodec::encode_source_event(
            Arc::new(
                SourceEventWrapper::new(
                    source.clone(),
                    SourceEvent::Change(SourceChange::Insert {
                        element: Element::Node {
                            metadata: ElementMetadata {
                                reference: ElementReference::new("data", "item"),
                                labels: Arc::from([Arc::from("Item")]),
                                effective_from: 1000,
                            },
                            properties: ElementPropertyMap::from(serde_json::json!({"value":1})),
                        },
                    }),
                    chrono::Utc::now(),
                    1,
                )
                .with_source_position(bytes::Bytes::copy_from_slice(&7_u64.to_be_bytes())),
            ),
            &source,
            stream("source"),
            1,
            None,
        )?;
        for batching in [false, true] {
            let received = Received::default();
            let owner = progress("sink");
            let mut graph = ComputationGraph::builder(GRAPH)
                .fixture_source(Box::new(PositionedSource {
                    descriptor: graph_descriptor("source", false, true),
                    outputs: vec![output(event.clone()), output(event.reemit(2)?)].into(),
                    positions: ordinal(SourceProgressKey::Source(source.clone())),
                }))
                .fixture_transformer(Box::new(Relay {
                    descriptor: graph_descriptor("relay", true, true),
                    sequence: 0,
                }))
                .fixture_sink(Box::new(Tracked {
                    inner: Sink {
                        descriptor: graph_descriptor("sink", true, false),
                        received: received.clone(),
                        batching,
                    },
                    progress: Some(owner.clone()),
                }))
                .bind_stream(endpoint(&source, "out"), stream("source"))
                .bind_stream(endpoint(&named_component("relay"), "out"), stream("relay"))
                .connect(
                    edge(&source, &named_component("relay")),
                    Box::new(BoundedPipeConfig { capacity: 2 }),
                )
                .connect(
                    edge(&named_component("relay"), &named_component("sink")),
                    Box::new(BoundedPipeConfig { capacity: 2 }),
                )
                .build()?;
            graph.start()?.await?;
            assert_eq!(received.lock().expect("rows").len(), 1);
            let state = owner.snapshot();
            // The source's original position, under the sink's entry for its
            // path through the relay.
            let checkpoint = &state.checkpoints[&SourceProgressKey::Path {
                producer: source.clone(),
                streams: vec![stream("source"), stream("relay")],
            }];
            assert_eq!(checkpoint.sequence, 1);
            assert_eq!(
                checkpoint.source_position.as_deref(),
                Some(&7_u64.to_be_bytes()[..])
            );
            assert!(!state
                .checkpoints
                .contains_key(&SourceProgressKey::Stream(stream("relay"))));
            assert_eq!(state.transport_sequences[&stream("source")], 1);
            assert_eq!(state.transport_sequences[&stream("relay")], 1);
        }
        Ok(())
    }
}
