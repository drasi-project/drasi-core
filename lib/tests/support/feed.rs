// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A graph input emitting change envelopes without a producer identity.
//!
//! Persistent queries accept it, whereas the built-in application channel
//! declares a volatile producer that persistent query storage refuses.

#![allow(dead_code)]

use std::sync::Arc;

use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};
use drasi_lib::graph::{
    Component, ComponentBatch, ComponentDescription, ComponentDescriptor, ComponentId,
    ComponentSemanticKind, Endpoint, EnvelopeSource, GraphChangeCodec, OutputEnvelope,
    PipeRequirements, PortDescriptor, PortDirection, PortId, StreamId,
};

struct Feed {
    descriptor: ComponentDescriptor,
    stream: StreamId,
    receiver: tokio::sync::mpsc::Receiver<SourceChange>,
    sequence: u64,
    claims: drasi_contracts::InstanceClaims,
}

#[async_trait::async_trait]
impl Component for Feed {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    fn claims(&self) -> drasi_contracts::InstanceClaims {
        self.claims.clone()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    /// A recreated feed continues the numbering its port carried in this
    /// process, as the graph requires.
    async fn start(&mut self, context: &drasi_lib::graph::StartContext) -> anyhow::Result<()> {
        if let Some(floor) = context
            .output_sequence_floors()
            .get(&PortId::try_new("out")?)
        {
            self.sequence = self.sequence.max(*floor);
        }
        Ok(())
    }
    drasi_lib::passive_component_lifecycle!(initialize, pause, resume, stop, dispose);
}

#[async_trait::async_trait]
impl EnvelopeSource for Feed {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        let Some(change) = self.receiver.recv().await else {
            return Ok(None);
        };
        self.sequence += 1;
        Ok(Some(OutputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("out")?,
            envelope: GraphChangeCodec::encode_changes(
                std::slice::from_ref(&change),
                self.stream.clone(),
                self.sequence,
                Some(chrono::Utc::now()),
            )?,
        }))
    }
}

/// Sends changes into a [`feed_source`].
#[derive(Clone)]
pub struct FeedHandle {
    namespace: Arc<str>,
    sender: tokio::sync::mpsc::Sender<SourceChange>,
}

impl FeedHandle {
    pub async fn send(&self, change: SourceChange) -> anyhow::Result<()> {
        self.sender
            .send(change)
            .await
            .map_err(|_| anyhow::anyhow!("feed closed"))
    }

    pub fn node(&self, id: &str, labels: &[&str], properties: ElementPropertyMap) -> Element {
        Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new(&self.namespace, id),
                labels: labels.iter().map(|label| Arc::from(*label)).collect(),
                effective_from: chrono::Utc::now().timestamp_millis() as u64,
            },
            properties,
        }
    }

    pub async fn send_node_insert(
        &self,
        id: &str,
        labels: Vec<&str>,
        properties: ElementPropertyMap,
    ) -> anyhow::Result<()> {
        let element = self.node(id, &labels, properties);
        self.send(SourceChange::Insert { element }).await
    }

    pub async fn send_node_update(
        &self,
        id: &str,
        labels: Vec<&str>,
        properties: ElementPropertyMap,
    ) -> anyhow::Result<()> {
        let element = self.node(id, &labels, properties);
        self.send(SourceChange::update(element)).await
    }

    pub async fn send_delete(&self, id: &str, labels: Vec<&str>) -> anyhow::Result<()> {
        let Element::Node { metadata, .. } = self.node(id, &labels, ElementPropertyMap::new())
        else {
            unreachable!("a node element");
        };
        self.send(SourceChange::Delete { metadata }).await
    }
}

/// A feed for the application source `context` describes, numbering its
/// changes from 1 in each construction. It claims what the application
/// source kind declares (a volatile output identity) but marks no changes.
pub fn feed_for(
    context: &drasi_lib::application::ApplicationContext,
) -> anyhow::Result<(Box<dyn EnvelopeSource>, FeedHandle)> {
    let stream = context
        .stream("out")
        .ok_or_else(|| anyhow::anyhow!("an application source has the output port `out`"))?
        .clone();
    let (sender, receiver) = tokio::sync::mpsc::channel(64);
    Ok((
        Box::new(Feed {
            descriptor: context.descriptor().clone(),
            stream,
            receiver,
            sequence: 0,
            claims: drasi_contracts::InstanceDeclaration::origin_outputs(
                context.descriptor(),
                false,
            )
            .claims(),
        }),
        FeedHandle {
            namespace: Arc::from(context.name.as_str()),
            sender,
        },
    ))
}

/// A feed named `name` with the fixed component `id`, ready to add to an
/// instance (which must allow external component IDs).
pub fn feed_source(name: &str, id: &str) -> (ComponentBatch, FeedHandle) {
    feed_source_after(name, id, 0)
}

/// Like [`feed_source`], but its first change has transport sequence
/// `sequence + 1`, as a durable source resuming after a restart would.
pub fn feed_source_after(name: &str, id: &str, sequence: u64) -> (ComponentBatch, FeedHandle) {
    let id = ComponentId::try_new(id).expect("fixture UUID");
    let stream = StreamId::try_new(format!("{id}/out")).expect("source stream");
    let port = PortId::try_new("out").expect("output port");
    let (sender, receiver) = tokio::sync::mpsc::channel(64);
    let feed = Feed {
        descriptor: ComponentDescriptor::try_new(
            id.clone(),
            vec![PortDescriptor::new(
                port.clone(),
                PortDirection::Output,
                GraphChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
        )
        .expect("source descriptor")
        .with_semantic_kind(ComponentSemanticKind::Source),
        stream: stream.clone(),
        receiver,
        sequence,
        claims: Default::default(),
    };
    let batch = ComponentBatch::builder()
        .source(
            drasi_core_types::ComponentName::try_new(name).expect("fixture component name"),
            Box::new(feed),
        )
        .bind_stream(Endpoint::new(id, port), stream)
        .build()
        .expect("source batch");
    (
        batch,
        FeedHandle {
            namespace: Arc::from(name),
            sender,
        },
    )
}
