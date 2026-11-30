// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A source's progress-only record (`GraphChangeCodec::encode_source_progress`)
//! is committed by a query as that source's checkpoint, without results.

#![cfg(test)]

#[path = "support/mod.rs"]
mod fixture_support;
use fixture_support::graph_run;
#[path = "query_support/mod.rs"]
mod query_support;
use query_support::plugin_query;

use std::{
    collections::VecDeque,
    num::NonZeroUsize,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;

use bytes::Bytes;
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};
use drasi_lib::computation::v1::*;

fn stream() -> StreamId {
    StreamId::try_new("source/out").unwrap()
}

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
            PortId::try_new(port).unwrap(),
            direction,
            schema.descriptor().clone(),
            PipeRequirements::default(),
        )],
    )
    .unwrap()
}

#[tokio::test(flavor = "current_thread")]
async fn a_query_commits_a_source_progress_record_as_that_sources_checkpoint_without_results() {
    let source = fixture_support::component_id(4);
    let query_id = fixture_support::component_id(1);
    let sink = fixture_support::component_id(2);
    let owner = Arc::new(QuerySourceProgress::new("query-graph", query_id.clone()).unwrap());
    let catalog = QueryResultsCatalog::new("query-graph").unwrap();
    let key = SourceProgressKey::Source(source.clone());
    let at = chrono::DateTime::from_timestamp_millis(1000).unwrap();

    let change = drasi_lib::channels::SourceEventWrapper::new(
        source.clone(),
        drasi_lib::channels::SourceEvent::Change(SourceChange::Insert {
            element: Element::Node {
                metadata: ElementMetadata {
                    reference: ElementReference::new("people", "one"),
                    labels: Arc::from([Arc::from("Person")]),
                    effective_from: 1000,
                },
                properties: ElementPropertyMap::from(serde_json::json!({"name": "Alice"})),
            },
        }),
        at,
        1,
    )
    .with_source_position(Bytes::from_static(b"position-1"));
    let input = GraphChangeCodec::encode_source_event(Arc::new(change), &source, stream(), 1, None)
        .unwrap();
    let record = GraphChangeCodec::encode_source_progress(
        &source,
        stream(),
        2,
        Bytes::from_static(b"position-2"),
        at,
    )
    .unwrap();
    assert!(record.changes().operations().is_empty());

    let definition = ContinuousQueryDefinition {
        graph_id: "query-graph".into(),
        id: query_id.clone(),
        query: "MATCH (n:Person) RETURN n.name AS name".into(),
        language: ComputationQueryLanguage::Cypher,
        output_stream: StreamId::try_new("query/out").unwrap(),
        outbox_capacity: NonZeroUsize::new(8).unwrap(),
    };
    let events = Arc::new(Mutex::new(Vec::new()));
    let source_out = Endpoint::new(source.clone(), PortId::try_new("out").unwrap());
    let builder = plugin_query::add(
        ComputationGraph::builder("query-graph")
            .source(
                ComponentName::try_new("source").unwrap(),
                Box::new(Feed {
                    descriptor: descriptor(
                        source.clone(),
                        "out",
                        PortDirection::Output,
                        &GraphChangeCodec::schema(),
                    ),
                    events: VecDeque::from([input, record]),
                }),
            )
            .bind_stream(source_out.clone(), stream()),
        ComponentName::try_new("query").unwrap(),
        &definition,
        plugin_query::Bindings::default()
            .progress(owner.clone())
            .catalog(catalog.clone()),
    )
    .unwrap()
    .sink(
        ComponentName::try_new("sink").unwrap(),
        Box::new(Collect {
            descriptor: descriptor(
                sink.clone(),
                "in",
                PortDirection::Input,
                &QueryChangeCodec::schema(),
            ),
            events: events.clone(),
        }),
    )
    .connect(
        EdgeDefinition::new(
            source_out,
            Endpoint::new(query_id.clone(), PortId::try_new("in").unwrap()),
        ),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    )
    .connect(
        EdgeDefinition::new(
            Endpoint::new(query_id.clone(), PortId::try_new("out").unwrap()),
            Endpoint::new(sink, PortId::try_new("in").unwrap()),
        ),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    );
    let checkpoints = owner.clone();
    let delivered = events.clone();
    let rows = graph_run::observe(builder, move |_| {
        Box::pin(async move {
            graph_run::eventually("the progress record's checkpoint", || {
                !delivered.lock().unwrap().is_empty()
                    && checkpoints
                        .snapshot()
                        .checkpoints
                        .get(&key)
                        .is_some_and(|checkpoint| checkpoint.sequence == 2)
            })
            .await;
            let checkpoint = checkpoints.snapshot().checkpoints[&key].clone();
            assert_eq!(
                checkpoint.source_position.as_deref(),
                Some(&b"position-2"[..])
            );
            catalog
                .snapshot(&query_id, std::time::Duration::from_secs(5))
                .await
                .unwrap()
                .rows
                .len()
        })
    })
    .await;
    assert_eq!(rows, 1);
    let results = events
        .lock()
        .unwrap()
        .iter()
        .filter(|event| !event.changes().operations().is_empty())
        .count();
    assert_eq!(results, 1, "a progress record produced results");
}
