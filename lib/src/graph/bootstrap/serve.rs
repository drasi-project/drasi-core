// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Serving bootstrap sessions from providers, catch-up and materialized output snapshots.

use super::*;

/// Bootstrap state handed to a provider serving one session: the subscriber's
/// durability and the state it saved from an earlier session with this producer.
/// A persistent subscriber retains each write durably: the state is sent to it
/// as a `state` marker before the provider continues.
pub(super) struct SessionState {
    pub(super) persistent: bool,
    pub(super) saved: Option<Bytes>,
    pub(super) written: tokio::sync::Mutex<Option<Bytes>>,
    pub(super) replies: ReplyStateSink,
}

impl SessionState {
    pub(super) fn new(request: &BootstrapRequest, replies: ReplyStateSink) -> Self {
        Self {
            persistent: request.persistent,
            saved: request.state.clone(),
            written: Default::default(),
            replies,
        }
    }
}

#[async_trait]
impl BootstrapState for SessionState {
    fn durability(&self) -> StorageDurability {
        if self.persistent {
            StorageDurability::LOCAL_PROCESS_RESTART
        } else {
            StorageDurability::VOLATILE
        }
    }

    async fn read(&self) -> anyhow::Result<Option<Bytes>> {
        Ok(self
            .written
            .lock()
            .await
            .clone()
            .or_else(|| self.saved.clone()))
    }

    async fn write(&self, state: Bytes) -> anyhow::Result<()> {
        let mut written = self.written.lock().await;
        if self.persistent {
            self.replies.send(state.clone()).await?;
        }
        *written = Some(state);
        Ok(())
    }
}

pub(super) async fn stream_provider(
    reply: &mut BootstrapReply,
    request: &BootstrapRequest,
    provider: &dyn SubscriberBootstrapProvider,
) -> anyhow::Result<(Vec<BootstrapWatermark>, Option<Bytes>)> {
    anyhow::ensure!(
        request.replay_after.is_none(),
        "a bootstrap provider cannot replay query output"
    );
    if let Some(after) = request.catch_up_after.as_deref() {
        return stream_catch_up(reply, request, after, provider).await;
    }
    let mut state = SessionState::new(request, reply.state_sink());
    if request.resume {
        // Restore the handover for a subscriber that already has its snapshot.
        let preparation = provider.prepare_with_state(&state).await?;
        anyhow::ensure!(
            preparation == BootstrapPreparation::Ready,
            "bootstrap provider cannot resume this subscriber ({preparation:?})"
        );
        anyhow::ensure!(
            !matches!(provider.has_pending_snapshot(), Ok(true)),
            "bootstrap provider requires a new snapshot; the subscriber must be reset"
        );
        let completion = match provider.completion_state() {
            Ok(Some(state)) => Some(state),
            _ => state.read().await?,
        };
        return Ok((Vec::new(), completion));
    }
    let mut preparation = provider.prepare_with_state(&state).await?;
    if preparation == BootstrapPreparation::RefreshVolatile && !request.persistent {
        // The subscriber rebuilds from this snapshot; its earlier state is void.
        state = SessionState {
            saved: None,
            written: Default::default(),
            ..state
        };
        preparation = provider.prepare_with_state(&state).await?;
    }
    anyhow::ensure!(
        preparation == BootstrapPreparation::Ready,
        "bootstrap provider cannot serve this subscriber ({preparation:?})"
    );
    let state = Arc::new(state);
    let mut snapshot = provider.open_snapshot(state.clone()).await?;
    while let Some(record) = snapshot.changes.next().await {
        reply.record(&record?).await?;
    }
    let mut watermarks = std::mem::take(&mut snapshot.watermarks);
    drop(snapshot);
    watermarks.extend(provider.complete_snapshot().await?);
    let completion = if request.persistent {
        match provider.completion_state()? {
            Some(state) => Some(state),
            None => state.written.lock().await.take(),
        }
    } else {
        None
    };
    Ok((watermarks, completion))
}

/// Answer a catch-up request: the source's changes after the subscriber's
/// position as input replay, then the handover the provider read up to.
pub(super) async fn stream_catch_up(
    reply: &mut BootstrapReply,
    request: &BootstrapRequest,
    after: &SourceCatchUp,
    provider: &dyn SubscriberBootstrapProvider,
) -> anyhow::Result<(Vec<BootstrapWatermark>, Option<Bytes>)> {
    if !provider.catches_up() {
        return Err(CatchUpFailure::Unsupported.into());
    }
    let state = SessionState::new(request, reply.state_sink());
    match provider.prepare_with_state(&state).await? {
        BootstrapPreparation::Ready => {}
        BootstrapPreparation::ResetRequired => {
            return Err(CatchUpFailure::PositionUnavailable.into())
        }
        preparation => {
            anyhow::bail!("bootstrap provider cannot catch up this subscriber ({preparation:?})")
        }
    }
    let state = Arc::new(state);
    let mut read = provider.open_catch_up(after, state.clone()).await?;
    while let Some(record) = read.changes.next().await {
        reply.replay(&record?).await?;
    }
    let mut watermarks = std::mem::take(&mut read.watermarks);
    drop(read);
    watermarks.extend(provider.complete_snapshot().await?);
    let completion = match provider.completion_state()? {
        Some(state) => Some(state),
        None => state.written.lock().await.take(),
    };
    Ok((watermarks, completion))
}

/// Serve one session from `provider` and stop it. A provider error is
/// reported to the subscriber as the session failure and returned.
#[cfg(test)]
pub(crate) async fn serve_bootstrap_session(
    reply: &mut BootstrapReply,
    request: &BootstrapRequest,
    provider: &dyn SubscriberBootstrapProvider,
) -> anyhow::Result<()> {
    run_provider(reply, request, provider, std::future::pending()).await?
}

// A failed read belongs to the requester, who learns of it before the
// provider stops, so a slow stop never holds the failure back; a completion
// waits for the stop, whose failure fails the session instead. A failed stop
// also leaves the provider owned by the node until cleanup can be retried.
pub(super) async fn run_provider(
    reply: &mut BootstrapReply,
    request: &BootstrapRequest,
    provider: &dyn SubscriberBootstrapProvider,
    stopping: impl std::future::Future<Output = ()>,
) -> anyhow::Result<anyhow::Result<()>> {
    let lifetime = reply.lifetime.clone();
    let outcome = tokio::select! {
        biased;
        _ = lifetime.ended() => None,
        _ = stopping => Some(Err(anyhow::anyhow!("bootstrap provider stopped"))),
        result = async {
            reply.begin().await?;
            stream_provider(reply, request, provider).await
        } => Some(result),
    };
    let (completed, reported) = match outcome {
        Some(Ok(completed)) => (Some(completed), None),
        Some(Err(error)) => (None, Some(reply.finish(Err(error)).await)),
        None => (None, None),
    };
    if let Err(error) = provider.stop().await {
        if completed.is_some() {
            if let Err(report) = reply
                .fail(format!(
                    "bootstrap provider cleanup failed: {chain_error}",
                    chain_error = drasi_contracts::ErrorChain(&error)
                ))
                .await
            {
                log::debug!(
                    "Could not report bootstrap cleanup failure: {chain_report}",
                    chain_report = drasi_contracts::ErrorChain(&report)
                );
            }
        }
        return Err(error.context("bootstrap provider cleanup failed"));
    }
    Ok(match (completed, reported) {
        (Some(completed), _) => reply.finish(Ok(completed)).await,
        (None, Some(reported)) => reported,
        (None, None) => Ok(()),
    })
}

pub(super) async fn read_when_ready<
    T,
    F: std::future::Future<Output = std::result::Result<T, OutputReadError>>,
>(
    mut read: impl FnMut() -> F,
    timeout: Duration,
) -> anyhow::Result<T> {
    tokio::time::timeout(timeout, async {
        loop {
            match read().await {
                Err(OutputReadError::NotReady(_)) => {
                    tokio::time::sleep(Duration::from_millis(20)).await
                }
                result => return result.map_err(anyhow::Error::from),
            }
        }
    })
    .await
    .map_err(|_| anyhow::anyhow!("output was not ready within {timeout:?}"))?
}

/// An initial read serves rows and their cut. A persistent restart reads
/// only the retained suffix; its head is not a new bootstrap watermark.
pub(crate) async fn serve_output_snapshot(
    reply: &mut BootstrapReply,
    request: &BootstrapRequest,
    provider: &dyn SnapshotProvider,
    replay: Option<&dyn ReplayProvider>,
    timeout: Duration,
) -> anyhow::Result<()> {
    reply.begin().await?;
    let outcome = async {
        anyhow::ensure!(
            !request.resume,
            "query output requires an applied replay cursor, not provider state"
        );
        if request.catch_up_after.is_some() {
            return Err(CatchUpFailure::Unsupported.into());
        }
        let head = if let Some(after) = request.replay_after.as_deref() {
            let replay =
                replay.ok_or_else(|| anyhow::anyhow!("output does not provide retained replay"))?;
            let suffix = read_when_ready(|| replay.replay_after(after), timeout).await?;
            reply.retained(after, suffix).await?
        } else {
            let snapshot = read_when_ready(|| provider.snapshot(), timeout).await?;
            anyhow::ensure!(
                snapshot.schema() == GraphChangeCodec::schema().descriptor(),
                "bootstrap requires graph-change output"
            );
            anyhow::ensure!(
                !request.persistent
                    || (snapshot.cursor().producer().persistent() && replay.is_some()),
                "persistent bootstrap requires a durable, replayable output"
            );
            let stream = StreamId::try_new(format!("bootstrap/{}", uuid::Uuid::new_v4()))?;
            for batch in SnapshotBatches::new(&snapshot, stream, SnapshotBatchLimits::default()) {
                reply.record(&batch?).await?;
            }
            snapshot.cursor().clone()
        };
        Ok(head)
    }
    .await;
    reply.finish_output(request, outcome).await
}

/// A registered materialized reader is addressed by its actual data port.
/// Capture the binding's sender once; this job never takes the live instance.
pub(in crate::graph) fn materialized_session(
    ports: &BootstrapPorts,
    catalogue: &OutputCatalogue,
    producer: &ComponentId,
    message: &PeerMessage,
) -> Option<futures::future::BoxFuture<'static, ()>> {
    use futures::FutureExt;
    let request = accept_request(message)?;
    if message.direction != ControlDirection::Upstream {
        return None;
    }
    let edge = BootstrapOutputEdge {
        output_port: request.output_port.clone(),
        subscriber: request.subscriber.clone(),
        input_port: request.input_port.clone(),
    };
    let delivery = ports.materialized_output(&edge, request.session)?;
    let crate::graph::bootstrap::ports::StateDelivery::Open {
        sender,
        options,
        lifetime,
    } = delivery
    else {
        return Some(futures::future::ready(()).boxed());
    };
    let endpoint = OutputEndpoint::new(producer.clone(), request.output_port.clone());
    let catalogue = catalogue.clone();
    let request = request.clone();
    Some(
        async move {
            let abandoned = lifetime.clone().ended();
            let serve = async {
                let mut reply = BootstrapReply::with_sender(request.session, sender, lifetime)?;
                reply.begin().await?;
                let read = async {
                    request.validate()?;
                    anyhow::ensure!(
                        !request.resume,
                        "materialized output needs an applied replay cursor"
                    );
                    if let Some(after) = request.replay_after.as_deref() {
                        let suffix = catalogue
                            .read_when_ready(&endpoint, |handle| async move {
                                handle.replay_after(after).await
                            })
                            .await?;
                        return reply.retained(after, suffix).await;
                    }
                    let persistent = request.persistent;
                    let mut state = catalogue
                        .read_when_ready(&endpoint, |handle| async move {
                            if persistent && !handle.provides_replay() {
                                return Err(OutputReadError::invalid(
                                    "persistent bootstrap requires retained replay",
                                ));
                            }
                            handle.current_state(options).await
                        })
                        .await?;
                    let cut = state
                        .cursor()
                        .ok_or_else(|| {
                            anyhow::anyhow!("materialized bootstrap requires a logical output cut")
                        })?
                        .clone();
                    anyhow::ensure!(
                        !persistent || cut.producer().persistent(),
                        "persistent bootstrap from a volatile output"
                    );
                    while let Some(batch) = state.next_batch().await? {
                        reply.record(&batch).await?;
                    }
                    Ok(cut)
                }
                .await;
                reply.finish_output(&request, read).await
            };
            let result = tokio::select! {
                biased;
                _ = abandoned => return,
                result = serve => result,
            };
            if let Err(error) = result {
                log::warn!(
                    "State session {} on {endpoint} failed: {chain_error}",
                    request.session,
                    chain_error = drasi_contracts::ErrorChain(&error)
                );
            }
        }
        .boxed(),
    )
}
