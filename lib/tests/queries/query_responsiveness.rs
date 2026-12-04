// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

#![allow(clippy::print_stdout)]

use crate::support as fixture_support;
use crate::support::query as query_support;
use query_support::plugin_query;

use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};
use drasi_lib::graph::*;
use std::{
    collections::{BTreeMap, VecDeque},
    num::NonZeroUsize,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

/// The timers the burst schedules in each trial, all due at once.
const SCHEDULED: u64 = 4096;

/// Only a hang guard: every assertion counts outputs instead of timing them.
const HANG_GUARD: Duration = Duration::from_secs(60);

fn component_id(name: &str) -> ComponentId {
    let value = match name {
        "timers" => 1,
        "live" => 2,
        "clock" => 3,
        "live-reaction" => 4,
        "timers-reaction" => 5,
        "timer-input" => 6,
        name if name.starts_with("source-") => {
            name["source-".len()..]
                .parse::<u128>()
                .expect("fixture source index")
                + 100
        }
        name if name.starts_with("reaction-") => {
            name["reaction-".len()..]
                .parse::<u128>()
                .expect("fixture reaction index")
                + 1_000
        }
        other => panic!("missing explicit fixture component ID for {other}"),
    };
    fixture_support::component_id(value)
}

fn descriptor(id: &str, output: bool) -> Result<ComponentDescriptor> {
    Ok(ComponentDescriptor::try_new(
        component_id(id),
        vec![PortDescriptor::new(
            PortId::try_new(if output { "out" } else { "in" })?,
            if output {
                PortDirection::Output
            } else {
                PortDirection::Input
            },
            if output {
                GraphChangeCodec::schema()
            } else {
                QueryChangeCodec::schema()
            }
            .descriptor()
            .clone(),
            PipeRequirements::default(),
        )],
    )?)
}

fn endpoint(id: &str, port: &str) -> Result<Endpoint> {
    Ok(Endpoint::new(component_id(id), PortId::try_new(port)?))
}

fn event(source: &str, key: &str, sequence: u64, timer: bool) -> Result<ChangeEnvelope> {
    let element = Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new(source, key),
            labels: Arc::from([Arc::from("Item")]),
            effective_from: 1000,
        },
        properties: ElementPropertyMap::from(
            serde_json::json!({"producer":source, "value":sequence}),
        ),
    };
    Ok(GraphChangeCodec::encode_change(
        if timer || sequence == 1 {
            SourceChange::Insert { element }
        } else {
            SourceChange::update(element)
        },
        StreamId::try_new(format!("{source}/out"))?,
        sequence,
        None,
    )?)
}

struct ReadySource {
    descriptor: ComponentDescriptor,
    namespace: String,
    produced: Arc<AtomicU64>,
}
#[async_trait]
impl Component for ReadySource {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl EnvelopeSource for ReadySource {
    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        let sequence = self.produced.fetch_add(1, Ordering::Relaxed) + 1;
        Ok(Some(OutputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("out")?,
            envelope: event(&self.namespace, "live", sequence, false)?,
        }))
    }
}

struct Counter {
    descriptor: ComponentDescriptor,
    count: Arc<AtomicU64>,
    producers: Option<Arc<Mutex<BTreeMap<String, u64>>>>,
}
#[async_trait]
impl Component for Counter {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl EnvelopeReaction for Counter {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
        if let Some(producers) = &self.producers {
            let output = QueryChangeCodec::to_query_result(&input.envelope)?;
            let mut producers = producers.lock().expect("producer observations");
            for result in output.results {
                let row = match result {
                    drasi_lib::channels::ResultDiff::Add { data, .. }
                    | drasi_lib::channels::ResultDiff::Update { after: data, .. } => data,
                    other => anyhow::bail!("unexpected live result: {other:?}"),
                };
                let producer = row["producer"]
                    .as_str()
                    .context("missing result producer")?;
                *producers.entry(producer.to_owned()).or_default() += 1;
            }
        }
        self.count.fetch_add(1, Ordering::Release);
        Ok(())
    }
}

/// Emits a fixed burst once, then stays open.
struct BurstSource {
    descriptor: ComponentDescriptor,
    events: VecDeque<ChangeEnvelope>,
}
#[async_trait]
impl Component for BurstSource {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl EnvelopeSource for BurstSource {
    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        match self.events.pop_front() {
            Some(envelope) => Ok(Some(OutputEnvelope {
                execution_context: Default::default(),
                port: PortId::try_new("out")?,
                envelope,
            })),
            None => std::future::pending().await,
        }
    }
}

fn query(id: &str, timer: bool) -> Result<ContinuousQueryDefinition> {
    Ok(ContinuousQueryDefinition {
        graph_id: "responsiveness".into(),
        id: component_id(id),
        query: if timer {
            "MATCH (n:Item) WHERE drasi.trueLater(true, 2000) RETURN n.value AS value"
        } else {
            "MATCH (n:Item) RETURN n.producer AS producer, n.value AS value"
        }
        .into(),
        language: GraphQueryLanguage::Cypher,
        output_stream: StreamId::try_new(format!("{id}/out"))?,
        outbox_capacity: NonZeroUsize::new(64).expect("nonzero capacity"),
    })
}

async fn responsiveness(runtime: &str) -> Result<()> {
    let mut measurements = Vec::new();
    for _ in 0..8 {
        let scheduling = Arc::new(QuerySchedulingResource::default());
        let live_count = Arc::new(AtomicU64::new(0));
        let timer_count = Arc::new(AtomicU64::new(0));
        let processed = Arc::new(Mutex::new(BTreeMap::<String, u64>::new()));
        // The stop drains the buffered live work within the graph's cleanup
        // budget; under load that takes longer than the default, and the
        // test checks what the stop drains, not how long it takes.
        let mut builder = plugin_query::add(
            Graph::builder("responsiveness").cleanup_timeout(HANG_GUARD),
            ComponentName::try_new("live")?,
            &query("live", false)?,
            plugin_query::Bindings::default(),
        )?;
        // The timer query is driven by its own wakeup path; its 4096 timers are
        // scheduled by a burst on a separate input.
        builder = plugin_query::add(
            builder,
            ComponentName::try_new("timers")?,
            &query("timers", true)?,
            plugin_query::Bindings::default().scheduling(scheduling.clone()),
        )?
        .source(
            ComponentName::try_new("clock")?,
            Box::new(QueryScheduledSource::new(
                component_id("clock"),
                StreamId::try_new("clock/out")?,
                scheduling,
            )?),
        )
        .bind_stream(endpoint("clock", "out")?, StreamId::try_new("clock/out")?)
        .connect(
            EdgeDefinition::new(endpoint("clock", "out")?, endpoint("timers", "in")?),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        )
        .source(
            ComponentName::try_new("timer-input")?,
            Box::new(BurstSource {
                descriptor: descriptor("timer-input", true)?,
                events: (1..=SCHEDULED)
                    .map(|sequence| event("timer-input", &sequence.to_string(), sequence, true))
                    .collect::<Result<_>>()?,
            }),
        )
        .bind_stream(
            endpoint("timer-input", "out")?,
            StreamId::try_new("timer-input/out")?,
        )
        .connect(
            EdgeDefinition::new(endpoint("timer-input", "out")?, endpoint("timers", "in")?),
            Box::new(BoundedPipeConfig { capacity: 64 }),
        );
        let mut producers = Vec::new();
        for index in 0..8 {
            let id = format!("source-{index}");
            let count = Arc::new(AtomicU64::new(0));
            builder = builder
                .source(
                    ComponentName::try_new(id.as_str())?,
                    Box::new(ReadySource {
                        descriptor: descriptor(&id, true)?,
                        namespace: id.clone(),
                        produced: count.clone(),
                    }),
                )
                .bind_stream(
                    endpoint(&id, "out")?,
                    StreamId::try_new(format!("{id}/out"))?,
                )
                .connect(
                    EdgeDefinition::new(endpoint(&id, "out")?, endpoint("live", "in")?),
                    Box::new(BoundedPipeConfig { capacity: 64 }),
                );
            producers.push(count);
        }
        for (id, count) in [("live", live_count.clone()), ("timers", timer_count.clone())] {
            let reaction = format!("{id}-reaction");
            builder = builder
                .reaction(
                    ComponentName::try_new(reaction.as_str())?,
                    Box::new(Counter {
                        descriptor: descriptor(&reaction, false)?,
                        count,
                        producers: (id == "live").then(|| processed.clone()),
                    }),
                )
                .connect(
                    EdgeDefinition::new(endpoint(id, "out")?, endpoint(&reaction, "in")?),
                    Box::new(BoundedPipeConfig { capacity: 64 }),
                );
        }
        let mut graph = builder.build()?;
        let run = graph.start()?;
        let control = run.control();
        let (running, result) = tokio::join!(run, async {
            let result = tokio::time::timeout(HANG_GUARD, async {
                while live_count.load(Ordering::Acquire) < 256
                    || timer_count.load(Ordering::Acquire) < 16
                {
                    tokio::task::yield_now().await;
                }
                ensure!(
                    producers
                        .iter()
                        .all(|count| count.load(Ordering::Acquire) > 0),
                    "a ready producer was starved"
                );
                {
                    let processed = processed.lock().expect("producer observations");
                    ensure!(
                        (0..8).all(|index| processed
                            .get(&format!("source-{index}"))
                            .copied()
                            .unwrap_or(0)
                            > 0),
                        "query results starved a producer: {processed:?}"
                    );
                }
                let live = live_count.load(Ordering::Acquire);
                let timers = timer_count.load(Ordering::Acquire);
                ensure!(timers < SCHEDULED, "live work waited for timer exhaustion");
                let before = Instant::now();
                let stopped = control
                    .stop_components(GraphRevision(1), GraphSelection::All)
                    .await?;
                let elapsed = before.elapsed();
                ensure!(
                    stopped.summary == OperationSummary::Completed,
                    "stop failed"
                );
                // Stopping drains only what the pipes already hold; it must not
                // wait for the rest of the scheduled timers to fire.
                let stopped_timers = timer_count.load(Ordering::Acquire);
                ensure!(
                    stopped_timers < SCHEDULED,
                    "stop waited for timer exhaustion: {stopped_timers} timer outputs"
                );
                Ok::<_, anyhow::Error>((live, timers, stopped_timers, elapsed.as_nanos()))
            })
            .await;
            control.cancel();
            result
        });
        graph.dispose().await?;
        ensure!(
            matches!(running, Ok(()) | Err(GraphError::Cancelled)),
            "graph failed: {running:?}"
        );
        let (live, timers, stopped_timers, stop_ns) = result??;
        measurements.push(serde_json::json!({
            "live_outputs":live, "timer_outputs":timers,
            "timer_outputs_after_stop":stopped_timers, "stop_ns":stop_ns,
        }));
    }
    println!(
        "{}",
        serde_json::json!({
            "runtime":runtime, "producers":8, "scheduled_per_trial":SCHEDULED,
            "trials":measurements,
        })
    );
    Ok(())
}

#[tokio::test]
async fn ready_queries_and_timer_bursts_remain_responsive_current_thread() -> Result<()> {
    responsiveness("current-thread").await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ready_queries_and_timer_bursts_remain_responsive_multi_thread() -> Result<()> {
    responsiveness("multi-thread").await
}
