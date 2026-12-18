// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `BootstrapSnapshotServer`: answers bootstrap requests from a component's output snapshot.

use super::*;

pub(super) fn accept_request(message: &PeerMessage) -> Option<&BootstrapRequest> {
    let ControlNotification::BootstrapRequest(request) = &message.notification else {
        return None;
    };
    if message.from != request.subscriber {
        log::warn!(
            "Ignoring bootstrap request from {} on behalf of {}",
            message.from,
            request.subscriber
        );
        return None;
    }
    Some(request)
}

/// Control handler serving a component's committed output through its
/// bootstrap output port. Other control messages are ignored.
pub struct BootstrapSnapshotServer {
    pub(super) ports: Mutex<BootstrapPorts>,
    pub(super) snapshot: Arc<dyn SnapshotProvider>,
    pub(super) replay: Option<Arc<dyn ReplayProvider>>,
    pub(super) timeout: Duration,
}

impl BootstrapSnapshotServer {
    pub fn new(
        snapshot: Arc<dyn SnapshotProvider>,
        replay: Option<Arc<dyn ReplayProvider>>,
    ) -> Arc<Self> {
        Self::with_timeout(snapshot, replay, DEFAULT_SNAPSHOT_TIMEOUT)
    }

    /// `timeout` bounds the wait for the output to become ready.
    pub fn with_timeout(
        snapshot: Arc<dyn SnapshotProvider>,
        replay: Option<Arc<dyn ReplayProvider>>,
        timeout: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            ports: Mutex::new(BootstrapPorts::default()),
            snapshot,
            replay,
            timeout,
        })
    }

    pub fn bind(&self, ports: BootstrapPorts) {
        *lock(&self.ports) = ports;
    }

    pub async fn serve(&self, request: &BootstrapRequest) -> anyhow::Result<()> {
        let ports = lock(&self.ports).clone();
        let mut reply = BootstrapReply::open(&ports, request)?;
        serve_output_snapshot(
            &mut reply,
            request,
            self.snapshot.as_ref(),
            self.replay.as_deref(),
            self.timeout,
        )
        .await
    }
}

#[async_trait]
impl ControlHandler for BootstrapSnapshotServer {
    async fn on_message(&self, message: PeerMessage, _: ComponentControl) -> anyhow::Result<()> {
        anyhow::ensure!(
            !matches!(message.notification, ControlNotification::Custom { .. }),
            "component has no handler for a custom control message"
        );
        if let Some(request) = accept_request(&message) {
            if let Err(error) = self.serve(request).await {
                log::warn!(
                    "Bootstrap session {} for {} failed: {chain_error}",
                    request.session,
                    request.subscriber,
                    chain_error = drasi_contracts::ErrorChain(&error)
                );
            }
        }
        Ok(())
    }
}
