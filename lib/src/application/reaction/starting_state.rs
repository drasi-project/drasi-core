// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! An application reaction's starting state: when its input is a snapshot
//! input, its bootstrap input is connected to the current contents of the
//! input's producers, exactly as a continuous model's bootstrap is. At each start
//! the reaction reads them and hands them to the application before any
//! change; changes the read already covered are then skipped, or handed over
//! on the `covered` port when the reaction asks for them.

use std::{collections::BTreeMap, sync::Arc};

use anyhow::Context as _;
use futures::StreamExt;

use super::ApplicationReaction;
use crate::graph::{
    BootstrapPreparation, BootstrapState, ChangeEnvelope, ChangeOperation, ChangeSet, ChangeSetId,
    ChangeSetRef, EnvelopeId, GraphProducerProgress, InputEnvelope, OutputCursor, OutputEndpoint,
    PipeBootstrapProvider, StreamId, SubscriberBootstrapProvider, SystemMetadata,
};

/// A fresh read of the producers' current contents, with no checkpoint to
/// restore or store.
struct FreshRead;

#[async_trait::async_trait]
impl BootstrapState for FreshRead {
    fn durability(&self) -> drasi_core::interface::StorageDurability {
        drasi_core::interface::StorageDurability::VOLATILE
    }
    async fn read(&self) -> anyhow::Result<Option<bytes::Bytes>> {
        Ok(None)
    }
    async fn write(&self, _: bytes::Bytes) -> anyhow::Result<()> {
        anyhow::bail!("a reaction's starting state keeps no provider handover state")
    }
}

impl ApplicationReaction {
    /// The stream the changes of `origin` arrive on: a snapshot read from an
    /// output reaches the subscriber on a session stream of its own.
    fn live_stream(&self, origin: &OutputEndpoint, stream: &StreamId) -> anyhow::Result<StreamId> {
        let candidates: Vec<_> = self
            .starting
            .bindings
            .iter()
            .filter(|binding| binding.output.component == origin.component)
            .collect();
        if candidates.iter().any(|binding| &binding.stream == stream) {
            return Ok(stream.clone());
        }
        if let Some(binding) = candidates.iter().find(|binding| &binding.output == origin) {
            return Ok(binding.stream.clone());
        }
        match candidates.as_slice() {
            [binding] => Ok(binding.stream.clone()),
            [] => Ok(stream.clone()),
            _ => anyhow::bail!("the snapshot of {origin} could be for any of its bound outputs"),
        }
    }

    /// Reads the current contents of every connected producer and hands them
    /// to the application on the bootstrap input port: for each input
    /// stream, exactly one envelope holding the stream's whole current
    /// contents (with no operations when the producer holds nothing), which
    /// replaces what the application holds for that stream. Installs the
    /// read's cuts for the changes that follow.
    pub(super) async fn deliver_starting_state(&mut self) -> anyhow::Result<()> {
        self.starting.cuts.clear();
        let (Some(port), Some(ports)) = (self.starting.port.clone(), self.starting.ports.clone())
        else {
            return Ok(());
        };
        let edges = ports.inputs();
        if edges.is_empty() {
            return Ok(());
        }
        let control = self
            .starting
            .control
            .clone()
            .context("a reaction's starting state requires its component control")?;
        let graph = self
            .starting
            .graph
            .clone()
            .context("a reaction's starting state requires its graph")?;
        let provider = PipeBootstrapProvider::new(graph, ports, control, None)?;
        anyhow::ensure!(
            provider.prepare_with_state(&FreshRead).await? == BootstrapPreparation::Ready,
            "a reaction's starting state requires a fresh snapshot"
        );
        let result = async {
            let mut snapshot = provider.open_snapshot(Arc::new(FreshRead)).await?;
            let mut read: BTreeMap<StreamId, Vec<ChangeEnvelope>> = BTreeMap::new();
            while let Some(envelope) = snapshot.changes.next().await {
                let mut envelope = envelope?;
                let mut stream = envelope.system().stream().clone();
                if let Some(origin) = provider.input_origin(&stream)? {
                    anyhow::ensure!(
                        edges.iter().any(|edge| edge.producer == origin),
                        "snapshot from an unbound producer {origin}"
                    );
                    let live = self.live_stream(&origin, &stream)?;
                    if live != stream {
                        envelope = derived(&envelope, &live, envelope.changes().clone())?;
                        stream = live;
                    }
                }
                read.entry(stream).or_default().push(envelope);
            }
            let mut watermarks = std::mem::take(&mut snapshot.watermarks);
            drop(snapshot);
            watermarks.extend(provider.complete_snapshot().await?);
            Ok::<_, anyhow::Error>((read, watermarks))
        }
        .await;
        let stopped = provider.stop().await;
        let (mut read, watermarks) = result?;
        stopped?;
        let schema = self.descriptor.ports()[0].schema().clone();
        for binding in &self.starting.bindings {
            if edges
                .iter()
                .any(|edge| edge.producer.component == binding.output.component)
                && !read.contains_key(&binding.stream)
            {
                let sequence = watermarks
                    .iter()
                    .find(|watermark| watermark.stream == binding.stream)
                    .map_or(0, |watermark| watermark.sequence);
                let identity =
                    bytes::Bytes::from(format!("{}/{}", self.descriptor.id(), binding.stream));
                let envelope = ChangeEnvelope::new(
                    EnvelopeId::try_new("drasi.starting-state", identity.clone())?,
                    ChangeSet::try_new(
                        ChangeSetId::try_new("drasi.starting-state", identity)?,
                        schema.clone(),
                        Vec::new(),
                    )?,
                    SystemMetadata::new(binding.stream.clone(), sequence),
                );
                read.insert(binding.stream.clone(), vec![envelope]);
            }
        }
        for (stream, envelopes) in read {
            let envelope = whole(&stream, envelopes)?;
            self.deliver(InputEnvelope {
                port: port.clone(),
                envelope,
                execution_context: crate::observability::ExecutionContext::current(),
            })
            .await?;
        }
        for watermark in watermarks {
            watermark.validate()?;
            let producer = watermark
                .producer
                .context("a reaction's starting state accepts only its producers' output cuts")?;
            let cut = OutputCursor::try_new(producer, watermark.sequence)?;
            anyhow::ensure!(
                self.starting.cuts.insert(watermark.stream, cut).is_none(),
                "ambiguous starting-state cuts on one input stream"
            );
        }
        Ok(())
    }

    /// Whether the starting state already covered `input`: a change of the
    /// same producer output at or before the cut. The first change past the
    /// cut, or of another output epoch, ends the cut.
    pub(super) fn covered(&mut self, input: &InputEnvelope) -> anyhow::Result<bool> {
        let stream = input.envelope.system().stream();
        let Some(cut) = self.starting.cuts.get(stream) else {
            return Ok(false);
        };
        let covered =
            GraphProducerProgress::from_envelope(&input.envelope)?.is_some_and(|position| {
                position.identity() == cut.producer() && position.sequence() <= cut.sequence()
            });
        if !covered {
            self.starting.cuts.remove(stream);
        }
        Ok(covered)
    }
}

/// `envelope` on `stream`, carrying `changes`, under an identity of its own.
fn derived(
    envelope: &ChangeEnvelope,
    stream: &StreamId,
    changes: ChangeSetRef,
) -> anyhow::Result<ChangeEnvelope> {
    let mut identity = stream.as_str().as_bytes().to_vec();
    identity.push(0);
    identity.extend_from_slice(envelope.id().namespace().as_bytes());
    identity.push(0);
    identity.extend_from_slice(envelope.id().value());
    let system = SystemMetadata::new(stream.clone(), envelope.system().sequence());
    Ok(envelope.try_derive(
        EnvelopeId::try_new("drasi.starting-state", bytes::Bytes::from(identity))?,
        changes,
        system,
    )?)
}

/// One envelope with every operation of `envelopes`, the starting state of
/// `stream`, in order.
fn whole(stream: &StreamId, mut envelopes: Vec<ChangeEnvelope>) -> anyhow::Result<ChangeEnvelope> {
    if envelopes.len() == 1 {
        return envelopes.pop().context("one starting-state envelope");
    }
    let last = envelopes
        .last()
        .context("a stream's starting state has an envelope")?;
    let schema = last.changes().schema().clone();
    let mut operations = Vec::new();
    for envelope in &envelopes {
        for operation in envelope.changes().operations() {
            let ordinal = operations.len() as u64;
            operations.push(match operation.clone() {
                ChangeOperation::Added { after, .. } => ChangeOperation::Added { ordinal, after },
                ChangeOperation::Updated {
                    before,
                    after,
                    semantics,
                    ..
                } => ChangeOperation::Updated {
                    ordinal,
                    before,
                    after,
                    semantics,
                },
                ChangeOperation::Deleted {
                    identity, before, ..
                } => ChangeOperation::Deleted {
                    ordinal,
                    identity,
                    before,
                },
            });
        }
    }
    let changes = ChangeSet::try_new(
        ChangeSetId::try_new(
            "drasi.starting-state",
            bytes::Bytes::from(stream.as_str().as_bytes().to_vec()),
        )?,
        schema,
        operations,
    )?;
    derived(last, stream, changes)
}
