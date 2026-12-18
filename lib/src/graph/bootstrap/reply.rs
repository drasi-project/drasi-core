// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `BootstrapReply`: a provider's reply stream to one bootstrap request.

use super::*;

/// The producer side of one session: replies travel only on the bootstrap
/// edge to the requesting subscriber.
pub(crate) struct BootstrapReply {
    pub(super) session: BootstrapSessionId,
    pub(super) sender: Arc<dyn EnvelopeSender>,
    pub(super) lifetime: crate::graph::bootstrap::ports::ReadLifetime,
    pub(super) stream: StreamId,
    pub(super) sequence: Arc<AtomicU64>,
    pub(super) finished: bool,
}

/// Sends `state` markers on a reply while the reply is borrowed elsewhere.
#[derive(Clone)]
pub(super) struct ReplyStateSink {
    pub(super) session: BootstrapSessionId,
    pub(super) sender: Arc<dyn EnvelopeSender>,
    pub(super) lifetime: crate::graph::bootstrap::ports::ReadLifetime,
    pub(super) stream: StreamId,
    pub(super) sequence: Arc<AtomicU64>,
}

impl ReplyStateSink {
    pub(super) async fn send(&self, state: Bytes) -> anyhow::Result<()> {
        let sequence = self.sequence.fetch_add(1, Ordering::AcqRel) + 1;
        let envelope = BootstrapMarker::new(self.session, BootstrapSessionEvent::State { state })
            .envelope(
            self.stream.clone(),
            sequence,
            GraphChangeCodec::schema().descriptor().clone(),
        )?;
        tokio::select! {
            biased;
            _ = self.lifetime.clone().ended() => anyhow::bail!("bootstrap reader retired"),
            sent = self.sender.send(envelope) => sent.map_err(|failure| anyhow::anyhow!("send bootstrap state: {}", failure.error))?,
        };
        self.lifetime.clone().intent_committed(sequence).await
    }
}

impl BootstrapReply {
    /// Bind the reply to the edge named by `request`.
    pub(crate) fn open(ports: &BootstrapPorts, request: &BootstrapRequest) -> anyhow::Result<Self> {
        let edge = BootstrapOutputEdge {
            output_port: request.output_port.clone(),
            subscriber: request.subscriber.clone(),
            input_port: request.input_port.clone(),
        };
        let (sender, lifetime) = ports.reply_to(&edge, request.session).ok_or_else(|| {
            anyhow::anyhow!(
                "no active bootstrap session from output {} to {}.{}",
                request.output_port,
                request.subscriber,
                request.input_port
            )
        })?;
        Self::with_sender(request.session, sender, lifetime)
    }

    pub(super) fn with_sender(
        session: BootstrapSessionId,
        sender: Arc<dyn EnvelopeSender>,
        lifetime: crate::graph::bootstrap::ports::ReadLifetime,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            session,
            sender,
            lifetime,
            stream: StreamId::try_new(format!("bootstrap/{session}"))?,
            sequence: Arc::new(AtomicU64::new(0)),
            finished: false,
        })
    }

    pub(super) async fn send(&self, envelope: ChangeEnvelope) -> anyhow::Result<()> {
        tokio::select! {
            biased;
            _ = self.lifetime.clone().ended() => anyhow::bail!("bootstrap reader retired"),
            sent = self.sender.send(envelope) => sent
                .map(|_| ())
                .map_err(|failure| anyhow::anyhow!("send bootstrap reply: {}", failure.error)),
        }
    }

    pub(super) async fn marker(&mut self, event: BootstrapSessionEvent) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.finished,
            "bootstrap session {} already finished",
            self.session
        );
        let sequence = self.sequence.fetch_add(1, Ordering::AcqRel) + 1;
        let envelope = BootstrapMarker::new(self.session, event).envelope(
            self.stream.clone(),
            sequence,
            GraphChangeCodec::schema().descriptor().clone(),
        )?;
        self.send(envelope).await
    }

    pub(crate) async fn begin(&mut self) -> anyhow::Result<()> {
        self.marker(BootstrapSessionEvent::Begin).await
    }

    pub(crate) async fn record(&mut self, record: &ChangeEnvelope) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.finished,
            "bootstrap session {} already finished",
            self.session
        );
        self.send(BootstrapMarker::tag_record(self.session, record)?)
            .await
    }

    /// Send one of the source's own changes as input replay, for a
    /// catch-up request.
    pub(crate) async fn replay(&mut self, record: &ChangeEnvelope) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.finished,
            "bootstrap session {} already finished",
            self.session
        );
        self.send(BootstrapMarker::tag_replay(self.session, record)?)
            .await
    }

    pub(super) fn state_sink(&self) -> ReplyStateSink {
        ReplyStateSink {
            session: self.session,
            sender: self.sender.clone(),
            lifetime: self.lifetime.clone(),
            stream: self.stream.clone(),
            sequence: self.sequence.clone(),
        }
    }

    /// Ask the subscriber to retain `state` durably before the session goes on.
    pub(crate) async fn state(&mut self, state: Bytes) -> anyhow::Result<()> {
        anyhow::ensure!(!self.finished, "bootstrap session already finished");
        self.state_sink().send(state).await
    }

    pub(crate) async fn complete(
        &mut self,
        watermarks: Vec<BootstrapWatermark>,
        state: Option<Bytes>,
    ) -> anyhow::Result<()> {
        self.marker(BootstrapSessionEvent::Complete { watermarks, state })
            .await?;
        self.finished = true;
        Ok(())
    }

    pub(crate) async fn fail(&mut self, reason: impl std::fmt::Display) -> anyhow::Result<()> {
        self.fail_with(reason, None).await
    }

    /// Fail the session with the kind of the error that ended it.
    async fn fail_with(
        &mut self,
        reason: impl std::fmt::Display,
        kind: Option<drasi_contracts::FailureKind>,
    ) -> anyhow::Result<()> {
        let result = self
            .marker(BootstrapSessionEvent::Failed {
                reason: failure_reason(reason),
                kind,
            })
            .await;
        self.finished = true;
        result
    }

    /// Finish with `outcome`, reporting an error as the session failure. The
    /// returned error is the session's failure, after it was reported.
    pub(crate) async fn finish(
        &mut self,
        outcome: anyhow::Result<(Vec<BootstrapWatermark>, Option<Bytes>)>,
    ) -> anyhow::Result<()> {
        let error = match outcome {
            Ok((watermarks, state)) => match self.complete(watermarks, state).await {
                Ok(()) => return Ok(()),
                Err(error) => error,
            },
            Err(error) => error,
        };
        if !self.finished {
            let report = match error.downcast_ref::<CatchUpFailure>() {
                Some(failure) => {
                    let report = self
                        .marker(BootstrapSessionEvent::CatchUpFailed(*failure))
                        .await;
                    self.finished = true;
                    report
                }
                None => {
                    self.fail_with(
                        drasi_contracts::ErrorChain(&error),
                        drasi_contracts::failure_kind(&error),
                    )
                    .await
                }
            };
            if let Err(send) = report {
                log::debug!(
                    "Could not report bootstrap session failure: {chain_send}",
                    chain_send = drasi_contracts::ErrorChain(&send)
                );
            }
        }
        Err(error)
    }
}

impl BootstrapReply {
    pub(super) async fn retained(
        &self,
        after: &OutputCursor,
        suffix: OutputReplay,
    ) -> anyhow::Result<OutputCursor> {
        anyhow::ensure!(
            suffix.after() == after,
            "output replay answered a different cursor"
        );
        for retained in suffix.envelopes() {
            self.send(BootstrapMarker::tag_replay(self.session, retained)?)
                .await?;
        }
        Ok(suffix.head().clone())
    }

    pub(super) async fn finish_output(
        &mut self,
        request: &BootstrapRequest,
        read: anyhow::Result<OutputCursor>,
    ) -> anyhow::Result<()> {
        let outcome = match read {
            Ok(head) => {
                self.marker(BootstrapSessionEvent::OutputComplete(head))
                    .await
            }
            Err(error) => Err(error),
        };
        if let Err(error) = &outcome {
            let failure = request
                .replay_after
                .as_deref()
                .and_then(|after| {
                    BootstrapReplayError::from_read(error.downcast_ref::<OutputReadError>()?, after)
                })
                .map(BootstrapSessionEvent::ReplayFailed)
                .or_else(|| {
                    error
                        .downcast_ref::<CatchUpFailure>()
                        .map(|failure| BootstrapSessionEvent::CatchUpFailed(*failure))
                })
                .unwrap_or_else(|| BootstrapSessionEvent::Failed {
                    reason: failure_reason(drasi_contracts::ErrorChain(error).to_string()),
                    kind: drasi_contracts::failure_kind(error),
                });
            if let Err(send) = self.marker(failure).await {
                log::debug!(
                    "Could not report output read failure: {chain_send}",
                    chain_send = drasi_contracts::ErrorChain(&send)
                );
            }
        }
        self.finished = true;
        outcome
    }
}
