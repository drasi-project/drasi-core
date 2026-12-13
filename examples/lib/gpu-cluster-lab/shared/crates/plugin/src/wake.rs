// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Time: the clock the simulator reads and the wakeup the host waits on.

use anyhow::Result;
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::WakeupSource;
use std::sync::Arc;
use tokio::{sync::watch, time::Instant};

/// The simulator's two clocks. Deadlines and acknowledgements are measured
/// on the monotonic one; reports carry wall-clock time.
pub(crate) trait Clock: Send + Sync {
    /// The monotonic time.
    fn now(&self) -> Instant;

    /// The wall-clock time in UTC milliseconds.
    ///
    /// # Errors
    ///
    /// Returns an error when the wall clock is before 1970.
    fn utc_ms(&self) -> Result<u64>;
}

/// The process's clocks.
pub(crate) struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn utc_ms(&self) -> Result<u64> {
        Ok(u64::try_from(chrono::Utc::now().timestamp_millis())?)
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct WakeState {
    /// Started, not paused, starting state loaded.
    open: bool,
    /// When the next piece of scheduled work is due.
    deadline: Option<Instant>,
}

/// The host's wakeup source: one deadline, the earliest scheduled work.
/// `wait` returns only while open and when that deadline has passed; a
/// closed or empty schedule keeps no timer.
pub(crate) struct Wake(watch::Sender<WakeState>);

impl Wake {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self(watch::Sender::new(WakeState::default())))
    }

    /// Replaces the schedule.
    pub(crate) fn schedule(&self, open: bool, deadline: Option<Instant>) {
        self.0.send_if_modified(|state| {
            let changed = state.open != open || state.deadline != deadline;
            state.open = open;
            state.deadline = deadline;
            changed
        });
    }

    /// The deadline `wait` is waiting for, if the source is open.
    #[cfg(test)]
    pub(crate) fn deadline(&self) -> Option<Instant> {
        let state = *self.0.borrow();
        state.deadline.filter(|_| state.open)
    }
}

#[async_trait]
impl WakeupSource for Wake {
    async fn wait(&self) -> Result<()> {
        let mut receiver = self.0.subscribe();
        loop {
            let state = *receiver.borrow_and_update();
            match state.deadline.filter(|_| state.open) {
                Some(deadline) => tokio::select! {
                    () = tokio::time::sleep_until(deadline) => return Ok(()),
                    changed = receiver.changed() => changed?,
                },
                None => receiver.changed().await?,
            }
        }
    }

    async fn has_pending(&self) -> Result<bool> {
        let state = *self.0.borrow();
        Ok(state.open && state.deadline.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    async fn waits(wake: &Arc<Wake>, limit: Duration) -> bool {
        tokio::time::timeout(limit, wake.wait()).await.is_err()
    }

    #[tokio::test(start_paused = true)]
    async fn the_wait_ends_at_the_deadline_and_not_before() -> Result<()> {
        let wake = Wake::new();
        let start = Instant::now();
        wake.schedule(true, Some(start + Duration::from_millis(250)));
        assert!(wake.has_pending().await?);
        assert!(waits(&wake, Duration::from_millis(249)).await);
        wake.wait().await?;
        assert_eq!(Instant::now() - start, Duration::from_millis(250));
        // A deadline in the past is due at once.
        wake.wait().await?;
        assert_eq!(Instant::now() - start, Duration::from_millis(250));
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn a_closed_or_empty_schedule_never_wakes() -> Result<()> {
        let wake = Wake::new();
        let start = Instant::now();
        assert!(!wake.has_pending().await?);
        assert!(waits(&wake, Duration::from_secs(3600)).await);
        // Closed: the deadline is kept but no timer runs.
        wake.schedule(false, Some(start));
        assert!(!wake.has_pending().await?);
        assert!(wake.deadline().is_none());
        assert!(waits(&wake, Duration::from_secs(3600)).await);
        wake.schedule(true, None);
        assert!(waits(&wake, Duration::from_secs(3600)).await);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn a_waiter_follows_a_schedule_that_changes_under_it() -> Result<()> {
        let wake = Wake::new();
        let start = Instant::now();
        wake.schedule(true, Some(start + Duration::from_secs(60)));
        let waiter = tokio::spawn({
            let wake = wake.clone();
            async move { wake.wait().await }
        });
        tokio::time::sleep(Duration::from_secs(1)).await;
        // An earlier deadline replaces the later one.
        wake.schedule(true, Some(start + Duration::from_secs(2)));
        waiter.await??;
        assert_eq!(Instant::now() - start, Duration::from_secs(2));

        // Reopening a closed source with an overdue deadline wakes at once.
        wake.schedule(false, Some(start + Duration::from_secs(3)));
        let waiter = tokio::spawn({
            let wake = wake.clone();
            async move { wake.wait().await }
        });
        tokio::time::sleep(Duration::from_secs(10)).await;
        assert!(!waiter.is_finished());
        wake.schedule(true, Some(start + Duration::from_secs(3)));
        waiter.await??;
        assert_eq!(Instant::now() - start, Duration::from_secs(12));
        Ok(())
    }
}
