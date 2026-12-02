// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The pause gate of a network listener: Pause refuses new gated requests
//! and returns once the requests already inside have ended.

use drasi_plugin_sdk::lifecycle::{run_within, CancellationToken, LifecycleError, LifecycleResult};
use std::{future::Future, sync::Arc};
use tokio::{
    sync::{watch, OwnedRwLockReadGuard, RwLock},
    time::Instant,
};

/// Gates the requests a paused listener refuses (source admissions, SSE
/// subscriptions and snapshot reads). A request holds the guard from
/// [`RequestGate::enter`] while it runs; [`RequestGate::pause`] sets the flag,
/// then takes the write side, so it returns only once every request that
/// entered before it has ended. An incomplete Pause opens the gate again.
#[derive(Debug)]
pub struct RequestGate {
    paused: watch::Sender<bool>,
    section: Arc<RwLock<()>>,
}

impl Default for RequestGate {
    fn default() -> Self {
        Self {
            paused: watch::channel(false).0,
            section: Arc::default(),
        }
    }
}

impl RequestGate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_paused(&self) -> bool {
        *self.paused.borrow()
    }

    /// Enters the gated section, or `None` while paused. Keep the guard for
    /// as long as the request runs.
    pub async fn enter(&self) -> Option<OwnedRwLockReadGuard<()>> {
        if self.is_paused() {
            return None;
        }
        // Tokio's RwLock is write-preferring: a request that arrives after
        // Pause queued its write guard waits, then observes the flag below.
        let guard = self.section.clone().read_owned().await;
        (!self.is_paused()).then_some(guard)
    }

    /// Resolves once Pause has been requested.
    pub fn pause_requested(&self) -> impl Future<Output = ()> + Send + 'static {
        let mut paused = self.paused.subscribe();
        async move {
            if paused.wait_for(|paused| *paused).await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }

    /// Refuses new requests, runs `interrupt` (for example to end
    /// long-running requests) and returns once the requests inside have
    /// ended, within `cancellation` and `deadline`. On failure the gate is
    /// open again.
    pub async fn pause(
        &self,
        cancellation: &CancellationToken,
        deadline: Option<Instant>,
        interrupt: impl FnOnce(),
    ) -> LifecycleResult {
        self.paused.send_replace(true);
        interrupt();
        let settled = async {
            drop(self.section.write().await);
            Ok::<_, LifecycleError>(())
        };
        let outcome = run_within(Some(cancellation), deadline, settled).await;
        if outcome.is_err() {
            self.resume();
        }
        outcome
    }

    pub fn resume(&self) {
        self.paused.send_replace(false);
    }
}
