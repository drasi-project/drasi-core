// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A reaction's starting state: each of its snapshot inputs
//! (`Capabilities::snapshot_inputs`) has a bootstrap input, which the graph
//! connects to the current contents of the input's producers exactly as it
//! does a continuous model's bootstrap. At each start the proxy reads them and
//! hands them to the plugin's snapshot handler before any change, then ends
//! each input's starting state; changes the read already covered are then
//! skipped.

use super::*;
use crate::plugins::bootstrap::subscriber::FreshRead;
use futures::StreamExt;

impl PluginComponentProxy {
    /// The data input whose bootstrap input is `port`.
    fn snapshot_input_of(&self, port: &PortId) -> anyhow::Result<PortId> {
        self.metadata
            .capabilities
            .snapshot_inputs
            .iter()
            .find(|input| {
                self.descriptor
                    .state_port_for(input)
                    .is_some_and(|state| state.id() == port)
            })
            .cloned()
            .with_context(|| format!("bootstrap input {port} belongs to no snapshot input"))
    }

    /// The stream the changes of `origin` arrive on at `port`: a snapshot
    /// read from an output reaches the subscriber on a session stream of its
    /// own.
    fn live_stream(
        &self,
        port: &PortId,
        origin: &OutputEndpoint,
        stream: &StreamId,
    ) -> anyhow::Result<StreamId> {
        let candidates: Vec<&InputBinding> = self
            .input_bindings
            .iter()
            .filter(|binding| {
                &binding.input_port == port && binding.output.component == origin.component
            })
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
            _ => anyhow::bail!(
                "the snapshot of {origin} could be for any of its outputs bound to {port}"
            ),
        }
    }

    /// Hands the plugin its starting state, then ends the starting state of
    /// each of its snapshot inputs, including one whose producers gave none.
    pub(super) async fn deliver_starting_state(&mut self) -> anyhow::Result<()> {
        self.read_starting_state().await?;
        for port in self.metadata.capabilities.snapshot_inputs.clone() {
            self.complete_starting_state(&port).await?;
        }
        Ok(())
    }

    /// Reads the current contents of every producer connected to a snapshot
    /// input and hands them to the plugin: per stream, its snapshot
    /// envelopes in order, or one envelope with no operations when the
    /// producer holds nothing. Installs the read's cuts for the changes
    /// that follow.
    async fn read_starting_state(&mut self) -> anyhow::Result<()> {
        self.starting_cuts.clear();
        let Some(ports) = self.starting_state.clone() else {
            return Ok(());
        };
        let edges = ports.inputs();
        if edges.is_empty() {
            return Ok(());
        }
        let control = self
            .graph_control
            .clone()
            .context("a reaction's starting state requires its graph control")?;
        let graph = self
            .construction_scope
            .as_ref()
            .context("a reaction's starting state requires its construction scope")?
            .graph_id
            .clone();
        let provider = PipeBootstrapProvider::new(graph, ports, control, None)?;
        anyhow::ensure!(
            provider.prepare_with_state(&FreshRead).await? == BootstrapPreparation::Ready,
            "a reaction's starting state requires a fresh snapshot"
        );
        let result = async {
            let mut snapshot = provider.open_snapshot(Arc::new(FreshRead)).await?;
            let mut delivered = std::collections::BTreeSet::new();
            while let Some(envelope) = snapshot.changes.next().await {
                let mut envelope = envelope?;
                let mut stream = envelope.system().stream().clone();
                let port = match provider.input_origin(&stream)? {
                    Some(origin) => {
                        let edge = edges
                            .iter()
                            .find(|edge| edge.producer == origin)
                            .with_context(|| format!("snapshot from an unbound producer {origin}"))?;
                        let port = self.snapshot_input_of(&edge.input_port)?;
                        let live = self.live_stream(&port, &origin, &stream)?;
                        if live != stream {
                            let mut identity = live.as_str().as_bytes().to_vec();
                            identity.push(0);
                            identity.extend_from_slice(envelope.id().namespace().as_bytes());
                            identity.push(0);
                            identity.extend_from_slice(envelope.id().value());
                            let system = SystemMetadata::new(live.clone(), envelope.system().sequence());
                            envelope = envelope.try_derive(
                                EnvelopeId::try_new("drasi.starting-state", bytes::Bytes::from(identity))?,
                                envelope.changes().clone(),
                                system,
                            )?;
                            stream = live;
                        }
                        port
                    }
                    None => match self.metadata.capabilities.snapshot_inputs.as_slice() {
                        [input] => input.clone(),
                        _ => anyhow::bail!(
                            "a bootstrap provider cannot seed a reaction with several snapshot inputs"
                        ),
                    },
                };
                delivered.insert(stream);
                self.replace_snapshot(InputEnvelope {
                    port,
                    envelope,
                    execution_context: drasi_lib::observability::ExecutionContext::current(),
                })
                .await?;
            }
            let mut watermarks = std::mem::take(&mut snapshot.watermarks);
            drop(snapshot);
            watermarks.extend(provider.complete_snapshot().await?);
            for edge in &edges {
                let port = self.snapshot_input_of(&edge.input_port)?;
                let empty: Vec<_> = self
                    .input_bindings
                    .iter()
                    .filter(|binding| {
                        binding.input_port == port
                            && binding.output.component == edge.producer.component
                            && !delivered.contains(&binding.stream)
                    })
                    .map(|binding| binding.stream.clone())
                    .collect();
                for stream in empty {
                    let schema = self
                        .descriptor
                        .ports()
                        .iter()
                        .find(|candidate| candidate.id() == &port)
                        .context("snapshot input port")?
                        .schema()
                        .clone();
                    let sequence = watermarks
                        .iter()
                        .find(|watermark| watermark.stream == stream)
                        .map_or(0, |watermark| watermark.sequence);
                    let identity = bytes::Bytes::from(format!("{}/{stream}", self.descriptor.id()));
                    let envelope = ChangeEnvelope::new(
                        EnvelopeId::try_new("drasi.starting-state", identity.clone())?,
                        ChangeSet::try_new(
                            ChangeSetId::try_new("drasi.starting-state", identity)?,
                            schema,
                            Vec::new(),
                        )?,
                        SystemMetadata::new(stream.clone(), sequence),
                    );
                    delivered.insert(stream);
                    self.replace_snapshot(InputEnvelope {
                        port: port.clone(),
                        envelope,
                        execution_context: drasi_lib::observability::ExecutionContext::current(),
                    })
                    .await?;
                }
            }
            Ok::<_, anyhow::Error>(watermarks)
        }
        .await;
        let stopped = provider.stop().await;
        let watermarks = result?;
        stopped?;
        for watermark in watermarks {
            watermark.validate()?;
            let producer = watermark
                .producer
                .context("a reaction's starting state accepts only its producers' output cuts")?;
            let cut = OutputCursor::try_new(producer, watermark.sequence)?;
            anyhow::ensure!(
                self.starting_cuts.insert(watermark.stream, cut).is_none(),
                "ambiguous starting-state cuts on one input stream"
            );
        }
        Ok(())
    }

    /// Whether the starting state already covered `input`: a change of the
    /// same producer output at or before the cut. The first change past the
    /// cut, or of another output epoch (the producer was restarted or
    /// replaced and continues from its contents), ends the cut.
    pub(super) fn covered(&mut self, input: &InputEnvelope) -> anyhow::Result<bool> {
        let stream = input.envelope.system().stream();
        let Some(cut) = self.starting_cuts.get(stream) else {
            return Ok(false);
        };
        let covered =
            GraphProducerProgress::from_envelope(&input.envelope)?.is_some_and(|position| {
                position.identity() == cut.producer() && position.sequence() <= cut.sequence()
            });
        if !covered {
            self.starting_cuts.remove(stream);
        }
        Ok(covered)
    }
}
