// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Graph-polled, in-process application input.

use std::{collections::HashMap, num::NonZeroUsize, sync::Arc};

use crate::graph::{
    Component, ComponentDescriptor, ComponentId, ComponentRecovery, ComponentSemanticKind,
    DisposeContext, Endpoint, EnvelopeSource, GraphChangeCodec, GraphProducerIdentity,
    GraphProducerProgress, OutputEnvelope, PipeRequirements, PortDescriptor, PortDirection, PortId,
    SourceAdmission, StartContext, StopContext, StreamId,
};
use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_core::models::SourceChange;
use tokio::sync::mpsc;

use super::ApplicationSourceHandle;

/// Application input driven directly by the graph.
///
/// Handles retain queued input across stop/start and apply backpressure while
/// stopped. This channel constructor does not claim WAL or process-restart
/// durability. Connect its output to graph pipes; it owns no subscription,
/// forwarding task, source dispatcher or private graph.
pub struct ApplicationSource {
    descriptor: ComponentDescriptor,
    construction_scope: String,
    graph_id: String,
    stream: StreamId,
    /// The output's identity: the admission journal's, or, for channel
    /// input, the one the graph assigns at start.
    identity: Option<GraphProducerIdentity>,
    input: Input,
    running: bool,
    capacity: NonZeroUsize,
    properties: HashMap<String, serde_json::Value>,
}

enum Input {
    Channel(Box<ChannelInput>),
    Admission(Arc<SourceAdmission>),
}

struct ChannelInput {
    receiver: mpsc::Receiver<SourceChange>,
    handle: ApplicationSourceHandle,
    pending: Option<SourceChange>,
    sequence: u64,
}

fn descriptor(id: ComponentId) -> Result<ComponentDescriptor> {
    Ok(ComponentDescriptor::try_new(
        id,
        vec![PortDescriptor::new(
            PortId::try_new("out")?,
            PortDirection::Output,
            GraphChangeCodec::schema().descriptor().clone(),
            PipeRequirements::default(),
        )],
    )?
    .with_semantic_kind(ComponentSemanticKind::Source))
}

impl ApplicationSource {
    /// Returns a volatile source fed through a bounded channel, and the handle
    /// the application sends changes with.
    ///
    /// # Errors
    ///
    /// Returns an error if `capacity` is larger than the runtime supports or
    /// the identities are invalid.
    pub fn channel(
        construction_scope: impl Into<String>,
        graph_id: impl Into<String>,
        id: ComponentId,
        stream: StreamId,
        capacity: NonZeroUsize,
    ) -> Result<(Self, ApplicationSourceHandle)> {
        anyhow::ensure!(
            capacity.get() <= tokio::sync::Semaphore::MAX_PERMITS,
            "application channel capacity exceeds the runtime maximum"
        );
        let (construction_scope, graph_id) = (construction_scope.into(), graph_id.into());
        crate::graph::validate_identifier("construction scope", &construction_scope)?;
        crate::graph::validate_identifier("graph", &graph_id)?;
        let descriptor = descriptor(id.clone())?;
        let (sender, receiver) = mpsc::channel(capacity.get());
        let handle = ApplicationSourceHandle::new(sender, id.clone());
        Ok((
            Self {
                descriptor,
                construction_scope,
                graph_id,
                stream: stream.clone(),
                identity: None,
                input: Input::Channel(Box::new(ChannelInput {
                    receiver,
                    handle: handle.clone(),
                    pending: None,
                    sequence: 0,
                })),
                running: false,
                capacity,
                properties: HashMap::new(),
            },
            handle,
        ))
    }

    /// Bind an existing persistent admission service, not another WAL.
    ///
    /// Register producer sessions and submit envelopes through `admission`.
    /// The graph owns admission validation, journal commits, replay and receipts.
    /// Calls reject before activation and while stopped; unknown acceptance must
    /// be resolved using the same session and sequence before advancing.
    pub fn durable(id: ComponentId, admission: Arc<SourceAdmission>) -> Result<Self> {
        anyhow::ensure!(
            admission.component_id() == &id && admission.port().as_str() == "out",
            "application admission must own this source's out port"
        );
        anyhow::ensure!(
            admission.identity().persistent(),
            "durable application admission requires a persistent producer identity"
        );
        Ok(Self {
            descriptor: descriptor(id)?,
            construction_scope: admission.identity().construction_scope().to_owned(),
            graph_id: admission.identity().graph_id().to_owned(),
            stream: admission.identity().stream().clone(),
            identity: Some(admission.identity().clone()),
            capacity: admission.channel().definition().capacity,
            input: Input::Admission(admission),
            running: false,
            properties: HashMap::new(),
        })
    }

    /// Returns a volatile source for the application component `context`
    /// describes, fed through a bounded channel, and its handle
    /// ([`Self::channel`] with the context's identities and `out` stream).
    ///
    /// # Errors
    ///
    /// Returns an error if the component is not a source with an `out` port,
    /// or as for [`Self::channel`].
    pub fn channel_for(
        context: &super::ApplicationContext,
        capacity: NonZeroUsize,
    ) -> Result<(Self, ApplicationSourceHandle)> {
        let stream = context
            .stream("out")
            .context("an application source has the output port `out`")?
            .clone();
        Self::channel(
            context.instance_id.clone(),
            context.graph_id.clone(),
            context.component_id.clone(),
            stream,
            capacity,
        )
    }

    /// Returns a durable source for the application component `context`
    /// describes, over its journal's admission service ([`Self::durable`]).
    ///
    /// # Errors
    ///
    /// Returns an error if the source has no `admission`, or as for
    /// [`Self::durable`].
    pub fn durable_for(context: &super::ApplicationContext) -> Result<Self> {
        let admission = context
            .admission
            .clone()
            .context("a durable application source needs `admission` in its definition")?;
        Self::durable(context.component_id.clone(), admission)
    }

    /// Sets the properties the source reports in its runtime information.
    pub fn with_properties(mut self, properties: HashMap<String, serde_json::Value>) -> Self {
        self.properties = properties;
        self
    }

    /// Returns the channel handle of a volatile source; `None` for a durable
    /// source, whose callers use their admission service.
    pub fn handle(&self) -> Option<ApplicationSourceHandle> {
        match &self.input {
            Input::Channel(input) => Some(input.handle.clone()),
            Input::Admission(_) => None,
        }
    }

    /// Returns the source's output endpoint, for connecting it to subscribers.
    pub fn output(&self) -> Endpoint {
        Endpoint::new(
            self.descriptor.id().clone(),
            self.descriptor.ports()[0].id().clone(),
        )
    }
}

#[async_trait]
impl Component for ApplicationSource {
    /// Admitted input publishes under the admission channel's restart-stable
    /// producer identity; channel input publishes under a new volatile
    /// identity on every construction.
    fn description(&self) -> crate::graph::ComponentDescription {
        crate::graph::ComponentDescription::undeclared()
    }
    fn claims(&self) -> drasi_contracts::InstanceClaims {
        drasi_contracts::InstanceDeclaration::origin_outputs(
            &self.descriptor,
            matches!(self.input, Input::Admission(_)),
        )
        .claims()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    fn recovery_contract(&self) -> ComponentRecovery {
        match &self.input {
            Input::Channel(_) => ComponentRecovery::default(),
            Input::Admission(admission) => {
                ComponentRecovery::admitted(admission.channel().durability())
                    .replay_to_durable_delivery()
            }
        }
    }

    fn configuration(&self) -> Result<serde_json::Value> {
        Ok(serde_json::json!({
            "kind": "application",
            "constructionScope": self.construction_scope,
            "graphId": self.graph_id,
            "stream": self.stream,
            "durable": matches!(self.input, Input::Admission(_)),
            "capacity": self.capacity.get(),
            "properties": self.properties,
        }))
    }

    crate::passive_component_lifecycle!(@hook initialize, InitializeContext);
    crate::passive_component_lifecycle!(@hook pause, PauseContext);
    crate::passive_component_lifecycle!(@hook resume, ResumeContext);

    async fn start(&mut self, context: &StartContext) -> Result<()> {
        anyhow::ensure!(!self.running, "application source is already running");
        if matches!(self.input, Input::Channel(_)) {
            let incarnation = context.output_incarnation(&PortId::try_new("out")?)?;
            if self
                .identity
                .as_ref()
                .is_none_or(|identity| identity.incarnation() != incarnation)
            {
                self.identity = Some(GraphProducerIdentity::volatile(
                    self.construction_scope.clone(),
                    self.graph_id.clone(),
                    self.descriptor.id().clone(),
                    self.stream.clone(),
                    incarnation,
                )?);
            }
        }
        self.running = true;
        Ok(())
    }

    async fn stop(&mut self, _context: &StopContext) -> Result<()> {
        self.running = false;
        Ok(())
    }

    /// The source keeps no state of its own: queued channel input is volatile
    /// and admitted input lives in the admission journal, which the graph
    /// erases with its owning source when the journal is graph-owned.
    async fn dispose(&mut self, _context: &DisposeContext) -> Result<()> {
        Ok(())
    }
}

#[async_trait]
impl EnvelopeSource for ApplicationSource {
    fn admission(&self) -> Option<Arc<SourceAdmission>> {
        match &self.input {
            Input::Channel(_) => None,
            Input::Admission(admission) => Some(admission.clone()),
        }
    }

    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        anyhow::ensure!(self.running, "application source is not running");
        let Input::Channel(input) = &mut self.input else {
            anyhow::bail!("the graph must drive durable admission instead of next")
        };
        if input.pending.is_none() {
            input.pending = input.receiver.recv().await;
        }
        let Some(change) = &input.pending else {
            return Ok(None);
        };
        let sequence = input
            .sequence
            .checked_add(1)
            .context("application sequence exhausted")?;
        let timestamp =
            chrono::DateTime::from_timestamp_millis(i64::try_from(change.transaction_time())?)
                .context("application event timestamp cannot be represented")?;
        let mut envelope = GraphChangeCodec::encode_changes(
            std::slice::from_ref(change),
            self.stream.clone(),
            sequence,
            Some(timestamp),
        )?;
        let identity = self
            .identity
            .as_ref()
            .context("application source has not started")?;
        GraphProducerProgress::annotate(&mut envelope, identity, sequence)?;
        input.sequence = sequence;
        input.pending = None;
        Ok(Some(OutputEnvelope {
            execution_context: Default::default(),
            port: self.descriptor.ports()[0].id().clone(),
            envelope,
        }))
    }
}

#[cfg(test)]
mod tests;
