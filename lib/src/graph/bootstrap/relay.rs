// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `BootstrapRelay`: forwards bootstrap requests and replies through a stateless component.

use super::*;

/// Registers the live boundary for a seed that supplies no position of its
/// own. A paired reader's watermarks take precedence. Never sample the live
/// head after the provider has scanned the datastore.
pub(super) type BootstrapHandover =
    Arc<dyn Fn(&BootstrapRequest) -> anyhow::Result<Vec<BootstrapWatermark>> + Send + Sync>;

/// A source's bootstrap relay. It serves each downstream session from the
/// provider on the source's bootstrap input: one upstream session per
/// downstream session, forwarding records and failures, and completing with
/// the source's handover watermarks and the provider's completion state.
/// Without a bootstrap input the snapshot is unavailable. Use it as the source's
/// control handler, or call [`Self::relay`] from one.
///
/// A source starting for the very first time, with no saved live position,
/// calls [`Self::hold_live`] and delivers live changes only after
/// [`Self::live_released`]: the first relayed session's boundary, so it waits
/// for its first bootstrap. Later subscribers get their own session
/// and handover boundary while live changes continue, and skip the live
/// changes their snapshot covers.
pub struct BootstrapRelay {
    pub(super) ports: Mutex<BootstrapPorts>,
    pub(super) handover: BootstrapHandover,
    pub(super) released: tokio::sync::watch::Sender<bool>,
    /// Whether the source's bootstrap input is bound for serving requests.
    pub(super) active: tokio::sync::watch::Sender<bool>,
    /// Whether a relayed session completed during this activation.
    pub(super) boundary_reached: Mutex<bool>,
    /// The source's own answer to a catch-up its provider cannot serve.
    pub(super) reread: Mutex<Option<RereadCheck>>,
}

impl BootstrapRelay {
    pub fn new(handover: BootstrapHandover) -> Arc<Self> {
        Arc::new(Self {
            ports: Mutex::new(BootstrapPorts::default()),
            handover,
            released: tokio::sync::watch::channel(true).0,
            active: tokio::sync::watch::channel(true).0,
            boundary_reached: Mutex::new(false),
            reread: Mutex::new(None),
        })
    }

    /// Answer catch-up requests the provider cannot serve with the source's
    /// own re-read of its live stream: the session completes without records
    /// when `check` finds the subscriber's position still retained, and fails
    /// with [`CatchUpFailure::PositionUnavailable`] when it does not. The
    /// graph moves the source's port view back to that position, which asks
    /// the source to re-read; a source binds this only if it declares that it
    /// re-reads ([`crate::graph::ComponentDescription::rereads`]).
    pub fn bind_reread(&self, check: RereadCheck) {
        *lock(&self.reread) = Some(check);
    }

    /// Serve a catch-up request: from the provider's history when it answers
    /// one, otherwise through the source's own re-read.
    pub(super) async fn catch_up(
        &self,
        control: &ComponentControl,
        request: &BootstrapRequest,
        after: &SourceCatchUp,
        ports: &BootstrapPorts,
        reply: &mut BootstrapReply,
    ) -> anyhow::Result<(Vec<BootstrapWatermark>, Option<Bytes>)> {
        let inputs = ports.inputs();
        anyhow::ensure!(
            inputs.len() <= 1,
            "a source has at most one bootstrap provider"
        );
        anyhow::ensure!(
            &after.source == control.id(),
            "a catch-up request names source {}, not {}",
            after.source,
            control.id()
        );
        if let Some(edge) = inputs.into_iter().next() {
            let mut upstream = BootstrapSessionReader::new(ports.clone(), edge)
                .with_labels(request.labels.clone());
            upstream
                .catch_up(
                    control,
                    after.clone(),
                    request.state.clone(),
                    Some(request.origin().clone()),
                )
                .await?;
            loop {
                match upstream.next().await {
                    Ok(BootstrapSessionItem::Replay(record)) => reply.replay(&record).await?,
                    Ok(BootstrapSessionItem::State(intent)) => {
                        reply.state(intent.state().clone()).await?;
                        intent.acknowledge()?;
                    }
                    Ok(BootstrapSessionItem::Complete { watermarks, state }) => {
                        return Ok((watermarks, state))
                    }
                    Ok(_) => anyhow::bail!("a catch-up reply carried a snapshot"),
                    Err(error) if is_catch_up_failure(&error, CatchUpFailure::Unsupported) => break,
                    Err(error) => return Err(error),
                }
            }
        }
        match self.rereads_after(after).await? {
            Some(true) => Ok((Vec::new(), None)),
            Some(false) => Err(CatchUpFailure::PositionUnavailable.into()),
            None => Err(CatchUpFailure::Unsupported.into()),
        }
    }

    /// Ask the source's bound re-read check whether every change after
    /// `after` can still be re-read; `None` when the source binds no check.
    pub async fn rereads_after(&self, after: &SourceCatchUp) -> anyhow::Result<Option<bool>> {
        let check = lock(&self.reread).clone();
        match check {
            Some(check) => check(after.clone()).await.map(Some),
            None => Ok(None),
        }
    }

    /// Start a new activation: nothing is held and no boundary is reached.
    /// Requests deferred by [`Self::end_activation`] are served from here on.
    pub fn begin_activation(&self) {
        *lock(&self.boundary_reached) = false;
        self.released.send_replace(true);
        self.active.send_replace(true);
    }

    /// Defer bootstrap requests until the next [`Self::begin_activation`].
    ///
    /// A subscriber can start before its source does. Its request must not be
    /// answered before the source's activation binds the provider input, or
    /// the subscriber would complete an empty bootstrap.
    pub fn end_activation(&self) {
        self.active.send_replace(false);
    }

    pub fn bind(&self, ports: BootstrapPorts) {
        *lock(&self.ports) = ports;
    }

    /// Whether a provider is connected and at least one subscriber bootstraps
    /// from the source's bootstrap output, so a first boundary will come.
    pub fn relays_sessions(&self) -> bool {
        let ports = lock(&self.ports);
        !ports.inputs().is_empty() && !ports.outputs().is_empty()
    }

    /// Hold live delivery until the first relayed session of this activation
    /// completes. Without a connected provider and bootstrap subscriber there is
    /// no boundary to wait for, and once a session has completed there is
    /// nothing left to hold.
    pub fn hold_live(&self) {
        let reached = lock(&self.boundary_reached);
        if self.relays_sessions() && !*reached {
            self.released.send_replace(false);
        }
    }

    /// Release a hold without a completed session, for example when the
    /// source stops.
    pub fn release_live(&self) {
        self.released.send_replace(true);
    }

    /// Whether live delivery is currently held.
    pub fn is_live_held(&self) -> bool {
        !*self.released.borrow()
    }

    /// Wait until live delivery is not held.
    pub async fn live_released(&self) {
        let mut released = self.released.subscribe();
        // The sender lives as long as `self`, so the wait cannot fail.
        let _ = released.wait_for(|released| *released).await;
    }

    pub async fn relay(
        &self,
        control: &ComponentControl,
        request: &BootstrapRequest,
    ) -> anyhow::Result<()> {
        let mut active = self.active.subscribe();
        // The sender lives as long as `self`, so the wait cannot fail.
        let _ = active.wait_for(|active| *active).await;
        let ports = lock(&self.ports).clone();
        let mut reply = BootstrapReply::open(&ports, request)?;
        let abandoned = reply.lifetime.clone().ended();
        reply.begin().await?;
        let read = async {
            anyhow::ensure!(
                request.replay_after.is_none(),
                "a source handover cannot replay query output"
            );
            if let Some(after) = request.catch_up_after.as_deref() {
                return self
                    .catch_up(control, request, after, &ports, &mut reply)
                    .await;
            }
            let inputs = ports.inputs();
            anyhow::ensure!(
                inputs.len() <= 1,
                "a source has at most one bootstrap provider"
            );
            let edge = inputs.into_iter().next().ok_or_else(|| {
                anyhow::anyhow!("current state is unavailable: no bootstrap provider is bound")
            })?;
            let seed_cut = if request.resume {
                Vec::new()
            } else {
                (self.handover)(request)?
            };
            // The relay forwards its origin's declared labels unchanged.
            let mut upstream = BootstrapSessionReader::new(ports.clone(), edge)
                .with_labels(request.labels.clone());
            match (&request.state, request.resume) {
                (Some(state), true) => {
                    upstream
                        .resume(control, state.clone(), Some(request.origin().clone()))
                        .await?
                }
                _ => {
                    upstream
                        .request(
                            control,
                            request.persistent,
                            request.state.clone(),
                            Some(request.origin().clone()),
                        )
                        .await?
                }
            }
            loop {
                match upstream.next().await? {
                    BootstrapSessionItem::Record(record) => {
                        anyhow::ensure!(
                            !request.resume,
                            "a resumed bootstrap session produced records"
                        );
                        reply.record(&record).await?
                    }
                    BootstrapSessionItem::State(intent) => {
                        reply.state(intent.state().clone()).await?;
                        intent.acknowledge()?;
                    }
                    // A resumed subscriber keeps its live position; there is no
                    // new handover boundary.
                    BootstrapSessionItem::Complete { state, .. } if request.resume => {
                        return Ok((Vec::new(), state))
                    }
                    BootstrapSessionItem::Complete { watermarks, state } => {
                        let cut = if watermarks.is_empty() {
                            seed_cut
                        } else {
                            watermarks
                        };
                        return Ok((cut, state));
                    }
                    BootstrapSessionItem::Replay(_) | BootstrapSessionItem::OutputComplete(_) => {
                        anyhow::bail!("expected a source bootstrap provider, not an output reader")
                    }
                }
            }
        };
        let outcome = tokio::select! {
            biased;
            _ = abandoned => return Ok(()),
            outcome = read => outcome,
        };
        let completed = outcome.is_ok();
        let result = reply.finish(outcome).await;
        if completed && result.is_ok() {
            *lock(&self.boundary_reached) = true;
            self.release_live();
        }
        result
    }
}

#[async_trait]
impl ControlHandler for BootstrapRelay {
    async fn on_message(
        &self,
        message: PeerMessage,
        control: ComponentControl,
    ) -> anyhow::Result<()> {
        if let Some(request) = accept_request(&message) {
            if let Err(error) = self.relay(&control, request).await {
                log::warn!(
                    "Relayed bootstrap session {} for {} failed: {chain_error}",
                    request.session,
                    request.subscriber,
                    chain_error = drasi_contracts::ErrorChain(&error)
                );
            }
        }
        Ok(())
    }
}
