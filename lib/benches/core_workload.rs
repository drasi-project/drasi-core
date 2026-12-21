// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! In-process query/fan-out measurement with an independent per-query result oracle.
//! Arguments: events window queries payload-bytes application|plugins
//! current-thread|multi-thread projection|aggregate|join|persistent-aggregate|cpu-heavy [workers].

#![allow(clippy::print_stdout)]

use std::{
    num::NonZeroUsize,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use drasi_core::{
    graph::{InMemoryStateStore, StateStore},
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
};
use drasi_lib::application::{ApplicationReaction, ApplicationSource, ApplicationSourceHandle};
use drasi_lib::{
    config::{QueryJoinConfig, QueryJoinKeyConfig},
    definition::GraphDefinition,
    graph::*,
    management::Request,
    DrasiLib, Query,
};
use serde_json::{json, Value};
use tokio::sync::mpsc;

/// One query output: the producing query and its changed rows (`None` for a
/// deleted row).
struct QueryOutput {
    query_id: ComponentId,
    rows: Vec<Option<Value>>,
}

impl QueryOutput {
    fn decode(envelope: &ChangeEnvelope) -> Result<Self> {
        Ok(Self {
            query_id: QueryChangeCodec::metadata(envelope)?.query_id,
            rows: envelope
                .changes()
                .operations()
                .iter()
                .map(|operation| match operation {
                    ChangeOperation::Added { after, .. }
                    | ChangeOperation::Updated { after, .. } => {
                        Ok(Some(QueryChangeCodec::row_values_to_json(
                            &QueryChangeCodec::decode_row(after)?.values,
                        )))
                    }
                    ChangeOperation::Deleted { .. } => Ok(None),
                })
                .collect::<Result<_>>()?,
        })
    }
}

const KEYS: usize = 64;
const WARMUP: usize = 2_048;

struct Options {
    events: usize,
    window: usize,
    queries: usize,
    payload_bytes: usize,
    execution: String,
    runtime: String,
    workload: String,
    workers: usize,
}

impl Options {
    fn parse(args: &[String]) -> Result<Self> {
        ensure!(
            matches!(args.len(), 7 | 8),
            "expected events window queries payload-bytes execution runtime workload [workers]"
        );
        let options = Self {
            events: args[0].parse()?,
            window: args[1].parse()?,
            queries: args[2].parse()?,
            payload_bytes: args[3].parse()?,
            execution: args[4].clone(),
            runtime: args[5].clone(),
            workload: args[6].clone(),
            workers: args
                .get(7)
                .map(|value| value.parse())
                .transpose()?
                .unwrap_or(if args[5] == "multi-thread" { 2 } else { 1 }),
        };
        ensure!(
            (1..=10_000_000).contains(&options.events),
            "events must be 1..10000000"
        );
        ensure!((1..=64).contains(&options.window), "window must be 1..64");
        ensure!((1..=64).contains(&options.queries), "queries must be 1..64");
        ensure!(
            options.payload_bytes <= 1_048_576,
            "payload must not exceed 1048576 bytes"
        );
        ensure!(
            matches!(options.execution.as_str(), "application" | "plugins"),
            "unknown execution"
        );
        ensure!(
            matches!(options.runtime.as_str(), "current-thread" | "multi-thread"),
            "unknown runtime"
        );
        ensure!((1..=64).contains(&options.workers), "workers must be 1..64");
        ensure!(
            options.runtime != "current-thread" || options.workers == 1,
            "current-thread requires exactly one worker"
        );
        ensure!(
            matches!(
                options.workload.as_str(),
                "projection" | "aggregate" | "join" | "persistent-aggregate" | "cpu-heavy"
            ),
            "unknown workload"
        );
        ensure!(
            options.workload != "persistent-aggregate" || options.execution == "plugins",
            "persistent-aggregate requires the plugins execution"
        );
        Ok(options)
    }

    fn query(&self) -> &'static str {
        if self.is_aggregate() {
            "MATCH (n:Bench) RETURN sum(n.value) AS value"
        } else if self.workload == "join" {
            "MATCH (n:Bench)-[:FACTOR]->(r:Reference) RETURN n.value * r.factor AS value, n.payload AS payload"
        } else if self.workload == "cpu-heavy" {
            "MATCH (n:Bench) WITH n, range(1, 256) AS steps RETURN reduce(total = 0, x IN steps | total + n.value + x) AS value, n.payload AS payload"
        } else {
            "MATCH (n:Bench) RETURN n.value AS value, n.payload AS payload"
        }
    }

    fn is_aggregate(&self) -> bool {
        matches!(self.workload.as_str(), "aggregate" | "persistent-aggregate")
    }

    fn query_entry(&self, index: usize) -> Query {
        let mut query = Query::cypher(self.query())
            .id(query_component_id(index))
            .input("input")
            .bootstrap(false);
        if self.workload == "join" {
            query = query.joins(self.joins());
        }
        query
    }

    fn joins(&self) -> Vec<QueryJoinConfig> {
        if self.workload != "join" {
            return Vec::new();
        }
        vec![QueryJoinConfig {
            id: "FACTOR".into(),
            keys: ["Bench", "Reference"]
                .into_iter()
                .map(|label| QueryJoinKeyConfig {
                    label: label.into(),
                    property: "key".into(),
                })
                .collect(),
        }]
    }
}

enum Input {
    Application(ApplicationSourceHandle),
    Plugins(mpsc::Sender<SourceChange>),
}

impl Input {
    async fn send(&self, change: SourceChange) -> Result<()> {
        match self {
            Self::Application(input) => Ok(input.send(change).await?),
            Self::Plugins(input) => input.send(change).await.context("input closed"),
        }
    }
}

fn change(sequence: usize, payload: &str, join: bool) -> SourceChange {
    let mut properties = json!({ "value": sequence + 1, "payload": payload });
    if join {
        properties["key"] = json!(sequence % KEYS);
    }
    let element = Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new("input", &format!("key-{}", sequence % KEYS)),
            labels: Arc::from([Arc::from("Bench")]),
            effective_from: sequence as u64 + 1,
        },
        properties: ElementPropertyMap::from(properties),
    };
    if sequence < KEYS {
        SourceChange::Insert { element }
    } else {
        SourceChange::update(element)
    }
}

async fn exercise(
    options: &Options,
    input: Input,
    mut output: mpsc::Receiver<QueryOutput>,
) -> Result<Value> {
    let payload = "x".repeat(options.payload_bytes);
    if options.workload == "join" {
        let seed = async {
            for key in 0..KEYS {
                input
                    .send(SourceChange::Insert {
                        element: Element::Node {
                            metadata: ElementMetadata {
                                reference: ElementReference::new(
                                    "input",
                                    &format!("reference-{key}"),
                                ),
                                labels: Arc::from([Arc::from("Reference")]),
                                effective_from: 1,
                            },
                            properties: ElementPropertyMap::from(
                                json!({ "key": key, "factor": 2 }),
                            ),
                        },
                    })
                    .await?;
            }
            Ok::<_, anyhow::Error>(())
        };
        tokio::pin!(seed);
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                tokio::select! {
                    result = &mut seed => break result,
                    result = output.recv() => {
                        ensure!(result.context("output closed during join setup")?.rows.is_empty(), "unmatched reference produced a result");
                    }
                }
            }
        }).await.context("join initialization stalled")??;
    }
    let mut values = [0_u64; KEYS];
    let mut sum = 0_u64;
    let mut sequence = 0;
    let mut latencies = Vec::with_capacity(options.events);
    let mut seconds = 0.0;
    for (count, measured) in [(WARMUP, false), (options.events, true)] {
        let started = Instant::now();
        let mut processed = 0;
        while processed < count {
            let batch = options.window.min(count - processed);
            let mut starts = Vec::with_capacity(batch);
            let mut expected = Vec::with_capacity(batch);
            let mut remaining = vec![options.queries; batch];
            let mut positions = vec![0; options.queries];
            for _ in 0..batch {
                let key = sequence % KEYS;
                sum -= values[key];
                values[key] = sequence as u64 + 1;
                sum += values[key];
                expected.push(if options.is_aggregate() {
                    sum
                } else if options.workload == "join" {
                    values[key] * 2
                } else if options.workload == "cpu-heavy" {
                    values[key] * 256 + 32_896
                } else {
                    values[key]
                });
                starts.push(Instant::now());
                tokio::time::timeout(
                    Duration::from_secs(30),
                    input.send(change(sequence, &payload, options.workload == "join")),
                )
                .await
                .context("input admission stalled")??;
                sequence += 1;
            }
            let mut returned = 0;
            while returned < batch * options.queries {
                let result = tokio::time::timeout(Duration::from_secs(30), output.recv())
                    .await
                    .context("output stalled")?
                    .context("output closed")?;
                let query = (0..options.queries)
                    .find(|index| query_component_id(*index) == result.query_id)
                    .context("unexpected query ID")?;
                ensure!(query < options.queries, "unexpected query index");
                if options.workload == "join" && result.rows.is_empty() {
                    continue;
                }
                returned += 1;
                let position = positions[query];
                ensure!(position < batch, "duplicate output for {}", result.query_id);
                let row = match result.rows.as_slice() {
                    [Some(row)] => row,
                    rows => anyhow::bail!("expected exactly one changed row, got {rows:?}"),
                };
                ensure!(
                    row["value"].as_f64() == Some(expected[position] as f64),
                    "{} output mismatch at input {}: {row}",
                    result.query_id,
                    sequence - batch + position,
                );
                if !options.is_aggregate() {
                    ensure!(
                        row["payload"].as_str() == Some(payload.as_str()),
                        "payload mismatch"
                    );
                }
                positions[query] += 1;
                remaining[position] -= 1;
                if measured && remaining[position] == 0 {
                    latencies.push(starts[position].elapsed().as_nanos() as u64);
                }
            }
            ensure!(
                positions.iter().all(|position| *position == batch),
                "missing query output"
            );
            ensure!(
                matches!(output.try_recv(), Err(mpsc::error::TryRecvError::Empty)),
                "unexpected extra output"
            );
            processed += batch;
        }
        if measured {
            seconds = started.elapsed().as_secs_f64();
        }
    }
    ensure!(latencies.len() == options.events, "incomplete measurement");
    latencies.sort_unstable();
    Ok(json!({
        "events": options.events,
        "window": options.window,
        "queries": options.queries,
        "payload_bytes": options.payload_bytes,
        "execution": options.execution,
        "runtime": options.runtime,
        "workers": options.workers,
        "workload": options.workload,
        "keys": KEYS,
        "warmup_events": WARMUP,
        "verified_results": options.events * options.queries,
        "seconds": seconds,
        "events_per_second": options.events as f64 / seconds,
        "query_evaluations_per_second": (options.events * options.queries) as f64 / seconds,
        "latency_p50_ns": latencies[(options.events - 1) / 2],
        "latency_p99_ns": latencies[(options.events - 1) * 99 / 100],
    }))
}

/// The continuous query plugin, loaded statically.
/// The standard kinds plus the query plugin's kinds.
fn query_factories() -> Result<FactoryRegistry> {
    let mut factories = FactoryRegistry::standard();
    query_plugin()?.register_factories(&mut factories)?;
    Ok(factories)
}

fn query_plugin() -> Result<Arc<drasi_host_sdk::plugins::PluginLibrary>> {
    drasi_host_sdk::plugins::PluginLibrary::from_definition(drasi_continuous_model_query::plugin()?)
        .map_err(anyhow::Error::from)
}

async fn run_application(options: &Options) -> Result<Value> {
    let ids: Vec<_> = (0..options.queries).map(query_name).collect();
    let (output, receiver) = mpsc::channel(options.window * options.queries);
    let reaction = ApplicationReaction::callback(
        component_id(311),
        QueryChangeCodec::schema().descriptor().clone(),
        move |input| {
            let output = output.clone();
            async move {
                output
                    .send(QueryOutput::decode(&input.envelope)?)
                    .await
                    .context("output receiver closed")
            }
        },
    )?;
    let reaction_input = reaction.input();
    let core = DrasiLib::builder()
        .with_component_factories(query_factories()?)
        .with_management_resources(Arc::new(
            drasi_host_sdk::management::HostManagementResources::new(
                &drasi_host_sdk::PluginRegistry::new(),
                Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
            )?,
        ))
        .with_allow_external_component_ids(true)
        .with_id("core-workload")
        .build()
        .await?;
    let source_id = component_id(113);
    let stream = StreamId::try_new(format!("{source_id}/out"))?;
    let (source, input) = ApplicationSource::channel(
        "core-workload",
        ComponentBatch::GRAPH_ID,
        source_id,
        stream.clone(),
        NonZeroUsize::new(options.window).context("window")?,
    )?;
    let source_output = source.output();
    core.apply(Request::merge(GraphDefinition::new()))
        .provide(
            ComponentBatch::builder()
                .source(ComponentName::try_new("input")?, Box::new(source))
                .bind_stream(source_output, stream)
                .build()?,
        )
        .await?;
    for index in 0..options.queries {
        core.add_continuous_model(query_name(index).as_str(), options.query_entry(index))
            .await?;
    }
    let mut reaction_batch =
        ComponentBatch::builder().reaction(ComponentName::try_new("output")?, Box::new(reaction));
    for name in &ids {
        let query_id = query_component_id(ids.iter().position(|id| id == name).context("query")?);
        reaction_batch = reaction_batch.connect(
            EdgeDefinition::new(
                Endpoint::new(query_id, PortId::try_new("out")?),
                reaction_input.clone(),
            ),
            Box::new(BoundedPipeConfig {
                capacity: options.window,
            }),
        );
    }
    core.apply(Request::merge(GraphDefinition::new()))
        .provide(reaction_batch.build()?)
        .await?;
    core.start().await?;
    let measured = exercise(options, Input::Application(input), receiver).await;
    let stop = Instant::now();
    core.shutdown().await.result?;
    let mut measured = measured?;
    measured["shutdown_ns"] = json!(stop.elapsed().as_nanos() as u64);
    Ok(measured)
}

struct PluginSource {
    descriptor: ComponentDescriptor,
    receiver: mpsc::Receiver<SourceChange>,
    sequence: u64,
}

struct PluginReaction {
    descriptor: ComponentDescriptor,
    output: mpsc::Sender<QueryOutput>,
}

macro_rules! component {
    ($type:ty) => {
        #[async_trait]
        impl Component for $type {
            fn description(&self) -> drasi_lib::graph::ComponentDescription {
                drasi_lib::graph::ComponentDescription::undeclared()
            }
            fn descriptor(&self) -> &ComponentDescriptor {
                &self.descriptor
            }
            drasi_lib::passive_component_lifecycle!();
        }
    };
}
component!(PluginSource);
component!(PluginReaction);

#[async_trait]
impl Source for PluginSource {
    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        let Some(change) = self.receiver.recv().await else {
            return Ok(None);
        };
        self.sequence += 1;
        Ok(Some(OutputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("out")?,
            envelope: GraphChangeCodec::encode_change(
                change,
                StreamId::try_new("input")?,
                self.sequence,
                None,
            )?,
        }))
    }
}

#[async_trait]
impl Reaction for PluginReaction {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Accepted
    }
    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
        self.output
            .send(QueryOutput::decode(&input.envelope)?)
            .await
            .context("output receiver closed")
    }
}

fn component_id(value: u128) -> ComponentId {
    ComponentId::try_new(format!("{value:032x}")).expect("numeric fixture UUID")
}

fn query_name(index: usize) -> drasi_core_types::ComponentName {
    drasi_core_types::ComponentName::try_new(format!("query-{index}"))
        .expect("generated query name")
}

fn query_component_id(index: usize) -> ComponentId {
    component_id(index as u128 + 1_000)
}

fn named_component_id(name: &str) -> ComponentId {
    if name == "input" {
        return component_id(113);
    }
    if let Some(index) = name.strip_prefix("query-") {
        return query_component_id(index.parse().expect("query index"));
    }
    if let Some(index) = name.strip_prefix("reaction-") {
        return component_id(index.parse::<u128>().expect("reaction index") + 2_000);
    }
    panic!("missing explicit workload component ID for {name}");
}

fn descriptor(
    id: &str,
    port: &str,
    direction: PortDirection,
    schema: SchemaDescriptor,
) -> Result<ComponentDescriptor> {
    Ok(ComponentDescriptor::try_new(
        named_component_id(id),
        vec![PortDescriptor::new(
            PortId::try_new(port)?,
            direction,
            schema,
            PipeRequirements::default(),
        )],
    )?)
}

fn endpoint(id: &str, port: &str) -> Result<Endpoint> {
    Ok(Endpoint::new(
        named_component_id(id),
        PortId::try_new(port)?,
    ))
}

async fn run_plugins(options: &Options) -> Result<Value> {
    let directory = if options.workload == "persistent-aggregate" {
        Some(tempfile::tempdir()?)
    } else {
        None
    };
    let provider: Arc<dyn StateStore> = if let Some(directory) = &directory {
        Arc::new(
            drasi_state_store_rocksdb::provider::RocksDbGraphStateStore::new(
                directory.path(),
                drasi_state_store_rocksdb::RocksIndexOptions::new(
                    false,
                    false,
                    drasi_state_store_rocksdb::RocksDbMemoryBudget::from_total_budget_bytes(
                        32 << 20,
                    )?,
                ),
            ),
        )
    } else {
        Arc::new(InMemoryStateStore)
    };
    let factory = query_plugin()?.query_factory()?;
    let (input, receiver) = mpsc::channel(options.window);
    let (output, results) = mpsc::channel(options.window * options.queries);
    let mut builder = Graph::builder("core-workload")
        .source(
            ComponentName::try_new("input")?,
            Box::new(PluginSource {
                descriptor: descriptor(
                    "input",
                    "out",
                    PortDirection::Output,
                    GraphChangeCodec::schema().descriptor().clone(),
                )?,
                receiver,
                sequence: 0,
            }),
        )
        .bind_stream(endpoint("input", "out")?, StreamId::try_new("input")?);
    for index in 0..options.queries {
        let id = format!("query-{index}");
        let reaction = format!("reaction-{index}");
        let stream = StreamId::try_new(format!("{id}/out"))?;
        let mut query = factory.specification_from_config(
            query_component_id(index),
            json!({
                "query": options.query(),
                "stream": stream.as_str(),
                "outboxCapacity": options.window,
                // The graph connects the query's input itself, so only the
                // joins are execution settings here.
                "joins": options.joins(),
            })
            .into(),
        )?;
        let indexes = ResourceId::try_new(format!("{id}-indexes"))?;
        query
            .dependencies
            .insert(Arc::from("indexes"), vec![indexes.clone()]);
        builder = builder
            .declare_resource(ResourceSpecification {
                id: indexes.clone(),
                purpose: ResourcePurpose::StateStore,
                ownership: ResourceOwnership::Borrowed,
                binding: Arc::from(format!("{id}-indexes")),
            })?
            .provide_resource(
                indexes,
                QueryStateStoreResource::handle(ResourcePurpose::StateStore, provider.clone()),
            )?;
        builder = builder
            .component(ComponentName::try_new(id.as_str())?, query, factory.clone())
            .reaction(
                ComponentName::try_new(reaction.as_str())?,
                Box::new(PluginReaction {
                    descriptor: descriptor(
                        &reaction,
                        "in",
                        PortDirection::Input,
                        QueryChangeCodec::schema().descriptor().clone(),
                    )?,
                    output: output.clone(),
                }),
            )
            .bind_stream(endpoint(&id, "out")?, stream)
            .connect(
                EdgeDefinition::new(endpoint("input", "out")?, endpoint(&id, "in")?),
                Box::new(BoundedPipeConfig {
                    capacity: options.window,
                }),
            )
            .connect(
                EdgeDefinition::new(endpoint(&id, "out")?, endpoint(&reaction, "in")?),
                Box::new(BoundedPipeConfig {
                    capacity: options.window,
                }),
            );
    }
    drop(output);
    let mut graph = builder.build()?;
    let run = graph.start()?;
    let control = run.control();
    let (running, measured) = tokio::join!(run, async {
        let measured = exercise(options, Input::Plugins(input), results).await;
        let stop = Instant::now();
        control.cancel();
        (measured, stop)
    });
    let observed = graph.observed();
    graph.dispose().await?;
    ensure!(
        matches!(running, Ok(()) | Err(GraphError::Cancelled)),
        "graph failed: {running:?}"
    );
    let (measured, stop) = measured;
    let mut measured = measured.with_context(|| {
        let failures: Vec<_> = observed
            .components
            .iter()
            .filter_map(|(id, node)| node.failure.as_ref().map(|failure| (id, failure)))
            .collect();
        format!("component failures: {failures:?}")
    })?;
    measured["shutdown_ns"] = json!(stop.elapsed().as_nanos() as u64);
    Ok(measured)
}

fn main() -> Result<()> {
    let options = Options::parse(&std::env::args().skip(1).collect::<Vec<_>>())?;
    let mut runtime = if options.runtime == "multi-thread" {
        let mut runtime = tokio::runtime::Builder::new_multi_thread();
        runtime.worker_threads(options.workers);
        runtime
    } else {
        tokio::runtime::Builder::new_current_thread()
    };
    let value = runtime.enable_all().build()?.block_on(async {
        if options.execution == "plugins" {
            run_plugins(&options).await
        } else {
            run_application(&options).await
        }
    })?;
    println!("{value}");
    Ok(())
}
