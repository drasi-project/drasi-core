// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

#[path = "support/mod.rs"]
mod fixture_support;
use fixture_support::graph_run;
#[path = "query_support/mod.rs"]
mod query_support;
use query_support::plugin_query;

use std::{
    collections::VecDeque,
    io::Write,
    num::NonZeroUsize,
    sync::{Arc, Mutex},
    time::Instant,
};

use async_trait::async_trait;

use drasi_core::{
    computation::{ComputationIndexProvider, InMemoryComputationProvider},
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
};
use drasi_lib::computation::v1::*;
use serde_json::{json, Value};

const TEXT: &str = "MATCH (w:Workload) OPTIONAL MATCH (p:Plan) OPTIONAL MATCH (r:Readiness)
WITH w, r.ready = true AND p.version > 0 AS confirmed
RETURN w.id AS id, sum(CASE WHEN confirmed THEN w.replicas ELSE 0 END) AS ready";

struct Feed {
    descriptor: ComponentDescriptor,
    events: VecDeque<ChangeEnvelope>,
}
#[async_trait]
impl ComputationComponent for Feed {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl EnvelopeSource for Feed {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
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

struct Collect {
    descriptor: ComponentDescriptor,
    events: Arc<Mutex<Vec<ChangeEnvelope>>>,
}
#[async_trait]
impl ComputationComponent for Collect {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl EnvelopeSink for Collect {
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        self.events.lock().expect("results").push(input.envelope);
        Ok(())
    }
}

fn descriptor(
    id: ComponentId,
    port: &str,
    direction: PortDirection,
    schema: &Schema,
) -> ComponentDescriptor {
    ComponentDescriptor::try_new(
        id,
        vec![PortDescriptor::new(
            PortId::try_new(port).expect("port"),
            direction,
            schema.descriptor().clone(),
            PipeRequirements::default(),
        )],
    )
    .expect("descriptor")
}

fn change(
    sequence: u64,
    id: &str,
    label: &str,
    properties: Value,
    update: bool,
) -> anyhow::Result<ChangeEnvelope> {
    let element = Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new("source", id),
            labels: Arc::from([Arc::from(label)]),
            effective_from: 1000 + sequence,
        },
        properties: ElementPropertyMap::from(properties),
    };
    let change = if update {
        SourceChange::update(element)
    } else {
        SourceChange::Insert { element }
    };
    Ok(GraphChangeCodec::encode_change(
        change,
        StreamId::try_new("source/out")?,
        sequence,
        None,
    )?)
}

async fn measure(
    id: ComponentId,
    name: &str,
    provider: Arc<dyn ComputationIndexProvider>,
) -> anyhow::Result<Value> {
    assert!(
        provider.is_volatile(),
        "the demo's query-state comparison must be in memory"
    );
    let mut events = VecDeque::new();
    let mut sequence = 0;
    for number in 0..12 {
        sequence += 1;
        events.push_back(change(
            sequence,
            &format!("workload-{number}"),
            "Workload",
            json!({"id":number,"replicas":2}),
            false,
        )?);
    }
    sequence += 1;
    events.push_back(change(
        sequence,
        "plan",
        "Plan",
        json!({"version":1}),
        false,
    )?);
    sequence += 1;
    events.push_back(change(
        sequence,
        "ready",
        "Readiness",
        json!({"ready":false}),
        false,
    )?);
    for iteration in 0..40 {
        sequence += 1;
        events.push_back(change(
            sequence,
            "ready",
            "Readiness",
            json!({"ready":iteration % 2 == 0}),
            true,
        )?);
    }
    let last = sequence;
    let source = fixture_support::component_id(2);
    let sink = fixture_support::component_id(3);
    let owner = Arc::new(QuerySourceProgress::new(
        "memory-provider-isolation",
        id.clone(),
    )?);
    let catalog = QueryResultsCatalog::new("memory-provider-isolation")?;
    let results = Arc::new(Mutex::new(Vec::new()));
    let source_out = Endpoint::new(source.clone(), PortId::try_new("out")?);
    let builder = plugin_query::add(
        ComputationGraph::builder("memory-provider-isolation")
            .source(
                ComponentName::try_new("source")?,
                Box::new(Feed {
                    descriptor: descriptor(
                        source,
                        "out",
                        PortDirection::Output,
                        &GraphChangeCodec::schema(),
                    ),
                    events,
                }),
            )
            .bind_stream(source_out.clone(), StreamId::try_new("source/out")?),
        ComponentName::try_new(name)?,
        &ContinuousQueryDefinition {
            graph_id: "memory-provider-isolation".into(),
            id: id.clone(),
            query: TEXT.into(),
            language: ComputationQueryLanguage::Cypher,
            output_stream: StreamId::try_new(format!("{name}/out"))?,
            outbox_capacity: NonZeroUsize::new(8).expect("capacity"),
        },
        plugin_query::Bindings::default()
            .provider(provider)
            .publication(QueryPublicationMode::NonAtomic)
            .progress(owner.clone())
            .catalog(catalog.clone()),
    )?
    .sink(
        ComponentName::try_new("sink")?,
        Box::new(Collect {
            descriptor: descriptor(
                sink.clone(),
                "in",
                PortDirection::Input,
                &QueryChangeCodec::schema(),
            ),
            events: results.clone(),
        }),
    )
    .connect(
        EdgeDefinition::new(
            source_out,
            Endpoint::new(id.clone(), PortId::try_new("in")?),
        ),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    )
    .connect(
        EdgeDefinition::new(
            Endpoint::new(id.clone(), PortId::try_new("out")?),
            Endpoint::new(sink, PortId::try_new("in")?),
        ),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    );
    let start = Instant::now();
    let snapshot = graph_run::observe(builder, move |_| {
        Box::pin(async move {
            graph_run::eventually("every update to be committed", || {
                owner
                    .snapshot()
                    .checkpoints
                    .values()
                    .any(|checkpoint| checkpoint.sequence == last)
            })
            .await;
            catalog
                .snapshot(&id, std::time::Duration::from_secs(5))
                .await
                .expect("snapshot")
        })
    })
    .await;
    let wall_ns = start.elapsed().as_nanos();
    assert_eq!(snapshot.rows.len(), 12);
    for record in snapshot.rows.values() {
        let row = QueryChangeCodec::decode_row(record)?;
        let value = serde_json::to_value(row.values)?;
        assert_eq!(value["ready"].as_f64(), Some(0.0));
    }
    // Each readiness update changes every workload's readiness total.
    let results = results.lock().expect("results").clone();
    assert!(results.len() >= 40);
    for (iteration, envelope) in results[results.len() - 40..].iter().enumerate() {
        let ready = if iteration % 2 == 0 { 2.0 } else { 0.0 };
        let changes = QueryChangeCodec::to_query_result(envelope)?.results;
        assert_eq!(changes.len(), 12, "update {iteration}: {changes:?}");
        for change in changes {
            let drasi_lib::channels::ResultDiff::Aggregation { after, .. } = change else {
                panic!("update {iteration}: expected an aggregate row update, got {change:?}");
            };
            assert_eq!(after["ready"].as_f64(), Some(ready));
        }
    }
    Ok(json!({
        "provider":name,"updates":40,"validated_rows_per_update":12,
        "wall_ns":wall_ns.to_string(),
        "scope":"graph processing through the query plugin, including startup",
    }))
}

#[tokio::test]
async fn bare_memory_provider_processes_validated_context_updates() -> anyhow::Result<()> {
    write_report(
        &measure(
            fixture_support::component_id(1),
            "bare-memory",
            Arc::new(InMemoryComputationProvider),
        )
        .await?,
    )
}

fn write_report(report: &Value) -> anyhow::Result<()> {
    let mut output = std::io::stdout().lock();
    serde_json::to_writer(&mut output, report)?;
    output.write_all(b"\n")?;
    Ok(())
}
