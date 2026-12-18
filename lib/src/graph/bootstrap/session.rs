// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Bootstrap sessions as subscribers read them, and the intents that record their state.

use super::*;

/// One event read from a producer's reply.
#[derive(Debug)]
pub enum BootstrapSessionItem {
    Record(ChangeEnvelope),
    Replay(ChangeEnvelope),
    OutputComplete(OutputCursor),
    /// Provider state to retain durably; see [`BootstrapSessionEvent::State`].
    State(BootstrapStateIntent),
    Complete {
        watermarks: Vec<BootstrapWatermark>,
        state: Option<Bytes>,
    },
}

/// An opaque provider intent, acknowledged only after it has been durably
/// written by the subscriber (or that write has been confirmed through a relay).
pub struct BootstrapStateIntent {
    pub(super) state: Bytes,
    pub(super) session: BootstrapSessionId,
    pub(super) sequence: u64,
    pub(super) binding: Option<crate::graph::bootstrap::ports::SharedReceiver>,
}

impl std::fmt::Debug for BootstrapStateIntent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BootstrapStateIntent")
            .field("session", &self.session)
            .field("sequence", &self.sequence)
            .finish_non_exhaustive()
    }
}

impl BootstrapStateIntent {
    pub fn state(&self) -> &Bytes {
        &self.state
    }

    /// Confirm the subscriber's successful checkpoint write, never receipt of the marker.
    pub fn acknowledge(mut self) -> anyhow::Result<()> {
        self.binding
            .take()
            .context("unconsumed intent")?
            .confirm_intent(self.session, self.sequence)
    }
}

impl Drop for BootstrapStateIntent {
    fn drop(&mut self) {
        if let Some(binding) = &self.binding {
            binding.release(self.session);
        }
    }
}

/// The subscriber side of one session on one bootstrap input edge. Envelopes of
/// other (earlier, abandoned) sessions on the edge are discarded.
pub struct BootstrapSessionReader {
    pub(super) ports: BootstrapPorts,
    pub(super) binding: Option<crate::graph::bootstrap::ports::SharedReceiver>,
    pub(super) edge: BootstrapInputEdge,
    pub(super) session: BootstrapSessionId,
    pub(super) labels: Option<BootstrapLabels>,
    pub(super) began: bool,
    pub(super) done: bool,
}

impl BootstrapSessionReader {
    pub fn new(ports: BootstrapPorts, edge: BootstrapInputEdge) -> Self {
        let session = BootstrapSessionId::new();
        Self {
            binding: ports.begin_read(&edge, session),
            ports,
            edge,
            session,
            labels: None,
            began: false,
            done: false,
        }
    }

    /// Ask for only the elements carrying these labels (the origin's declared
    /// labels); `None` asks for everything the producer is configured for.
    pub fn with_labels(mut self, labels: Option<BootstrapLabels>) -> Self {
        self.labels = labels;
        self
    }

    pub fn edge(&self) -> &BootstrapInputEdge {
        &self.edge
    }

    pub fn session(&self) -> BootstrapSessionId {
        self.session
    }

    /// Ask the producer for this session's snapshot. `origin` names the
    /// component on whose behalf a relaying component asks.
    pub async fn request(
        &self,
        control: &ComponentControl,
        persistent: bool,
        state: Option<Bytes>,
        origin: Option<ComponentId>,
    ) -> anyhow::Result<()> {
        self.send(control, persistent, state, origin, false, None, None)
            .await
    }

    /// Ask the producer to restore the handover its saved `state` describes
    /// for a persistent subscriber that already completed its bootstrap. The
    /// session completes without records.
    pub async fn resume(
        &self,
        control: &ComponentControl,
        state: Bytes,
        origin: Option<ComponentId>,
    ) -> anyhow::Result<()> {
        self.send(control, true, Some(state), origin, true, None, None)
            .await
    }

    /// Ask the producer for the source's changes after `after`, for a
    /// returning persistent subscriber. They arrive as
    /// [`BootstrapSessionItem::Replay`]; the session completes with the
    /// handover watermark or fails with a typed [`CatchUpFailure`].
    pub async fn catch_up(
        &self,
        control: &ComponentControl,
        after: SourceCatchUp,
        state: Option<Bytes>,
        origin: Option<ComponentId>,
    ) -> anyhow::Result<()> {
        self.send(control, true, state, origin, false, None, Some(after))
            .await
    }

    pub(super) async fn replay_after(
        &mut self,
        control: &ComponentControl,
        after: &OutputCursor,
        replay: &mut Vec<ChangeEnvelope>,
    ) -> anyhow::Result<()> {
        self.send(control, true, None, None, false, Some(after.clone()), None)
            .await?;
        let mut sequence = after.sequence();
        loop {
            match self.next().await? {
                BootstrapSessionItem::Replay(record) => {
                    let position = GraphProducerProgress::from_envelope(&record)?
                        .ok_or_else(|| anyhow::anyhow!("output replay lacks producer progress"))?;
                    anyhow::ensure!(
                        position.identity() == after.producer()
                            && sequence.checked_add(1) == Some(position.sequence())
                            && record.changes().schema() == GraphChangeCodec::schema().descriptor(),
                        "invalid output replay after sequence {sequence}"
                    );
                    sequence = position.sequence();
                    replay.push(record);
                }
                BootstrapSessionItem::OutputComplete(head) => {
                    anyhow::ensure!(
                        head.producer() == after.producer() && sequence == head.sequence(),
                        "output replay did not reach its committed head"
                    );
                    return Ok(());
                }
                _ => anyhow::bail!("expected retained output, not a bootstrap snapshot"),
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn send(
        &self,
        control: &ComponentControl,
        persistent: bool,
        state: Option<Bytes>,
        origin: Option<ComponentId>,
        resume: bool,
        replay_after: Option<OutputCursor>,
        catch_up_after: Option<SourceCatchUp>,
    ) -> anyhow::Result<()> {
        let binding = self
            .binding
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("bootstrap input is not bound"))?;
        let request = BootstrapRequest {
            session: self.session,
            subscriber: control.id().clone(),
            input_port: self.edge.input_port.clone(),
            output_port: self.edge.producer.port.clone(),
            persistent,
            state,
            origin: origin.filter(|origin| origin != control.id()),
            resume,
            replay_after: replay_after.map(Box::new),
            labels: self.labels.clone(),
            catch_up_after: catch_up_after.map(Box::new),
        };
        request.validate()?;
        let mut backoff = super::REQUEST_RETRY.start();
        loop {
            anyhow::ensure!(
                self.ports.is_current(&self.edge, binding),
                "bootstrap binding was replaced"
            );
            match control.notify_neighbor(
                &self.edge.producer.component,
                ControlNotification::BootstrapRequest(request.clone()),
            ) {
                Ok(()) => return Ok(()),
                Err(ControlError::QueueFull { .. }) if backoff.wait().await => {}
                Err(error) => {
                    return Err(anyhow::Error::new(error).context(format!(
                        "request bootstrap from {}",
                        self.edge.producer.component
                    )))
                }
            }
        }
    }

    /// The next record, or the completion. A failed session is an error with
    /// the producer's reason.
    pub async fn next(&mut self) -> anyhow::Result<BootstrapSessionItem> {
        anyhow::ensure!(
            !self.done,
            "bootstrap session {} already finished",
            self.session
        );
        let binding = self
            .binding
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("bootstrap input is not bound"))?;
        loop {
            let Some(envelope) = self
                .ports
                .receive_on(&self.edge, binding, Some(self.session))
                .await?
            else {
                anyhow::bail!(
                    "bootstrap edge from {} closed before session {} completed",
                    self.edge.producer.component,
                    self.session
                );
            };
            let marker = BootstrapMarker::of(&envelope)?.ok_or_else(|| {
                anyhow::anyhow!(
                    "unframed envelope on the bootstrap edge from {}",
                    self.edge.producer.component
                )
            })?;
            if marker.session != self.session {
                continue;
            }
            match marker.event {
                BootstrapSessionEvent::Begin => {
                    anyhow::ensure!(!self.began, "bootstrap session began twice");
                    self.began = true;
                }
                BootstrapSessionEvent::Record => {
                    anyhow::ensure!(self.began, "bootstrap record before session begin");
                    return Ok(BootstrapSessionItem::Record(BootstrapMarker::untag_record(
                        &envelope,
                    )));
                }
                BootstrapSessionEvent::Replay { control } => {
                    anyhow::ensure!(self.began, "bootstrap replay before session begin");
                    return Ok(BootstrapSessionItem::Replay(BootstrapMarker::untag_replay(
                        &envelope, control,
                    )));
                }
                BootstrapSessionEvent::OutputComplete(cursor) => {
                    anyhow::ensure!(self.began, "output completion before session begin");
                    self.done = true;
                    return Ok(BootstrapSessionItem::OutputComplete(cursor));
                }
                BootstrapSessionEvent::ReplayFailed(error) => {
                    self.done = true;
                    return Err(OutputReadError::from(error).into());
                }
                BootstrapSessionEvent::State { state } => {
                    anyhow::ensure!(self.began, "bootstrap state before session begin");
                    return Ok(BootstrapSessionItem::State(BootstrapStateIntent {
                        state,
                        session: self.session,
                        sequence: envelope.system().sequence(),
                        binding: Some(binding.clone()),
                    }));
                }
                BootstrapSessionEvent::Complete { watermarks, state } => {
                    anyhow::ensure!(self.began, "bootstrap completion before session begin");
                    self.done = true;
                    return Ok(BootstrapSessionItem::Complete { watermarks, state });
                }
                BootstrapSessionEvent::Failed { reason, kind } => {
                    self.done = true;
                    let error = anyhow::anyhow!(
                        "bootstrap from {} failed: {reason}",
                        self.edge.producer.component
                    );
                    return Err(match kind {
                        Some(kind) => drasi_contracts::ClassifiedError::new(kind, error).into(),
                        None => error,
                    });
                }
                BootstrapSessionEvent::CatchUpFailed(failure) => {
                    self.done = true;
                    return Err(anyhow::Error::new(failure).context(format!(
                        "catch-up from {} failed",
                        self.edge.producer.component
                    )));
                }
            }
        }
    }
}

impl Drop for BootstrapSessionReader {
    fn drop(&mut self) {
        if let Some(binding) = &self.binding {
            binding.release(self.session);
        }
    }
}
