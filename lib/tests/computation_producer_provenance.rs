// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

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
use drasi_lib::{
    channels::{SourceEvent, SourceEventWrapper},
    computation::v1::*,
};

fn change(id: &str, label: &str, value: i64) -> SourceChange {
    SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("records", id),
                labels: Arc::from([Arc::from(label)]),
                effective_from: 1000,
            },
            properties: ElementPropertyMap::from(serde_json::json!({"value":value})),
        },
    }
}

fn raw(emission: u64) -> ChangeEnvelope {
    GraphChangeCodec::encode_source_event(
        Arc::new(SourceEventWrapper {
            source_id: drasi_core_types::ComponentId::try_new(
                "00000000-0000-0000-0000-0000000002d8",
            )
            .expect("fixture UUID"),
            event: SourceEvent::Change(change("raw", "Raw", 1)),
            timestamp: chrono::DateTime::from_timestamp(1_700_000_000, 0).expect("timestamp"),
            sequence: 42,
            source_position: Some(Bytes::from_static(b"source-position")),
            profiling: None,
        }),
        &fixture_support::component_id(728),
        StreamId::try_new("postgres/out").expect("stream"),
        emission,
        None,
    )
    .expect("raw source event")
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

/// Derives two `Derived` records from each upstream result, keeping the
/// upstream result's source provenance.
struct Derive {
    descriptor: ComponentDescriptor,
    sequence: u64,
    provenance: Arc<Mutex<Vec<bool>>>,
}
#[async_trait]
impl ComputationComponent for Derive {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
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
impl Transformer for Derive {
    async fn transform(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        let cause = input.envelope;
        let mut output = Vec::new();
        for _ in 0..2 {
            self.sequence += 1;
            let derived = GraphChangeCodec::derive_changes_with_ordering(
                &cause,
                &[change(
                    &format!("derived-{}", self.sequence),
                    "Derived",
                    self.sequence as i64,
                )],
                StreamId::try_new("derived/out")?,
                self.sequence,
                ChangeOrdering::EventTime,
            )?;
            self.provenance.lock().unwrap().push(
                GraphChangeCodec::source_metadata(&derived)?
                    == GraphChangeCodec::source_metadata(&raw(1))?
                    && derived.system().source_position() == cause.system().source_position()
                    && derived.lineage().is_some(),
            );
            output.push(OutputEnvelope {
                execution_context: Default::default(),
                port: PortId::try_new("out")?,
                envelope: derived,
            });
        }
        Ok(output)
    }
}

fn ports(id: ComponentId, ports: &[(&str, PortDirection)]) -> ComponentDescriptor {
    ComponentDescriptor::try_new(
        id,
        ports
            .iter()
            .map(|(name, direction)| {
                PortDescriptor::new(
                    PortId::try_new(*name).unwrap(),
                    *direction,
                    GraphChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )
            })
            .collect(),
    )
    .unwrap()
}

fn definition(id: ComponentId, stream: &str, text: &str) -> ContinuousQueryDefinition {
    ContinuousQueryDefinition {
        graph_id: "provenance-diamond".into(),
        id,
        query: text.into(),
        language: ComputationQueryLanguage::Cypher,
        output_stream: StreamId::try_new(stream).expect("stream"),
        outbox_capacity: NonZeroUsize::new(8).expect("capacity"),
    }
}

/// A raw source feeds an upstream query and, directly, a downstream query;
/// records derived from the upstream results reach the downstream query
/// through a stateless relay. The derived records carry the raw source's
/// provenance, but their own progress: the raw input's source checkpoint
/// must not suppress them.
#[tokio::test]
async fn raw_and_derived_diamond_inputs_keep_distinct_progress_without_losing_provenance(
) -> anyhow::Result<()> {
    let source = fixture_support::component_id(728);
    let upstream = fixture_support::component_id(45);
    let downstream = fixture_support::component_id(46);
    let relay = fixture_support::component_id(729);
    let endpoint =
        |id: &ComponentId, port: &str| Endpoint::new(id.clone(), PortId::try_new(port).unwrap());
    let edge = |from: Endpoint, to: Endpoint| EdgeDefinition::new(from, to);
    let catalog = QueryResultsCatalog::new("provenance-diamond")?;
    let provenance = Arc::new(Mutex::new(Vec::new()));
    let mut builder = ComputationGraph::builder("provenance-diamond")
        .source(
            ComponentName::try_new("postgres")?,
            Box::new(Feed {
                descriptor: ports(source.clone(), &[("out", PortDirection::Output)]),
                events: VecDeque::from([raw(1)]),
            }),
        )
        .bind_stream(endpoint(&source, "out"), StreamId::try_new("postgres/out")?)
        .transformer(
            ComponentName::try_new("derive")?,
            Box::new(Derive {
                descriptor: ports(
                    relay.clone(),
                    &[("in", PortDirection::Input), ("out", PortDirection::Output)],
                ),
                sequence: 0,
                provenance: provenance.clone(),
            }),
        )
        .bind_stream(endpoint(&relay, "out"), StreamId::try_new("derived/out")?);
    builder = plugin_query::add(
        builder,
        ComponentName::try_new("upstream")?,
        &definition(
            upstream.clone(),
            "upstream/out",
            "MATCH (n:Raw) RETURN n.value AS value",
        ),
        plugin_query::Bindings::default(),
    )?;
    builder = plugin_query::add(
        builder,
        ComponentName::try_new("downstream")?,
        &definition(
            downstream.clone(),
            "downstream/out",
            "MATCH (n:Derived) RETURN n.value AS value",
        ),
        plugin_query::Bindings::default().catalog(catalog.clone()),
    )?
    .connect(
        edge(endpoint(&source, "out"), endpoint(&upstream, "in")),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    )
    .connect(
        edge(endpoint(&source, "out"), endpoint(&downstream, "in")),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    )
    .connect(
        edge(endpoint(&upstream, "out"), endpoint(&relay, "in")),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    )
    .connect(
        edge(endpoint(&relay, "out"), endpoint(&downstream, "in")),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    );
    let rows = graph_run::observe(builder, move |_| {
        Box::pin(async move {
            let mut rows = Vec::new();
            let reached = tokio::time::timeout(std::time::Duration::from_secs(15), async {
                loop {
                    rows = plugin_query::rows(&catalog, &downstream).await.unwrap();
                    if rows.len() == 2 {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            })
            .await;
            assert!(
                reached.is_ok(),
                "derived emission was suppressed by causal source progress: {rows:?}"
            );
            rows
        })
    })
    .await;
    assert_eq!(rows.len(), 2);
    assert_eq!(*provenance.lock().unwrap(), [true, true]);
    Ok(())
}
