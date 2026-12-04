// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The stop signal a component sends its long-lived worker.

use tokio::sync::watch;

use crate::component::lifecycle::StopMode;

/// What a component asks its worker to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shutdown {
    /// Keep working.
    Running,
    /// Finish the work in flight, then exit.
    Drain,
    /// Exit at the next suspension point.
    Abort,
}

impl From<StopMode> for Shutdown {
    fn from(mode: StopMode) -> Self {
        match mode {
            StopMode::Drain => Self::Drain,
            StopMode::Abort => Self::Abort,
        }
    }
}

/// The component's side of its worker's stop signal.
///
/// One signal serves every activation: Start arms it and hands the worker a
/// [`StopRequest`]; Stop sends the stop mode.
#[derive(Debug)]
pub struct StopSignal {
    sender: watch::Sender<Shutdown>,
}

impl Default for StopSignal {
    fn default() -> Self {
        Self {
            sender: watch::channel(Shutdown::Running).0,
        }
    }
}

impl StopSignal {
    /// Arms the signal for a new activation and returns the worker's side.
    pub fn arm(&self) -> StopRequest {
        self.sender.send_replace(Shutdown::Running);
        StopRequest {
            receiver: self.sender.subscribe(),
        }
    }

    /// Asks the worker to stop as `mode` says, and returns what was asked.
    pub fn stop(&self, mode: impl Into<Shutdown>) -> Shutdown {
        let mode = mode.into();
        self.sender.send_replace(mode);
        mode
    }

    /// True once a stop was asked since the signal was last armed.
    pub fn is_requested(&self) -> bool {
        *self.sender.borrow() != Shutdown::Running
    }
}

/// The worker's side of a [`StopSignal`].
#[derive(Clone, Debug)]
pub struct StopRequest {
    receiver: watch::Receiver<Shutdown>,
}

impl StopRequest {
    /// Returns what the component asks now.
    pub fn current(&self) -> Shutdown {
        *self.receiver.borrow()
    }

    /// True once the component has asked the worker to stop.
    pub fn is_requested(&self) -> bool {
        self.current() != Shutdown::Running
    }

    /// Waits until the component asks the worker to stop, and returns how.
    /// A dropped signal asks for [`Shutdown::Abort`].
    pub async fn requested(&mut self) -> Shutdown {
        match self
            .receiver
            .wait_for(|mode| *mode != Shutdown::Running)
            .await
        {
            Ok(mode) => *mode,
            Err(_) => Shutdown::Abort,
        }
    }

    /// Waits until the component asks the worker to abort, including after
    /// an earlier drain. A dropped signal asks for [`Shutdown::Abort`].
    pub async fn aborted(&mut self) {
        let _ = self
            .receiver
            .wait_for(|mode| *mode == Shutdown::Abort)
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_worker_sees_each_activation_s_stop_mode() {
        let signal = StopSignal::default();
        let mut first = signal.arm();
        assert!(!first.is_requested());
        assert_eq!(signal.stop(StopMode::Drain), Shutdown::Drain);
        assert_eq!(first.requested().await, Shutdown::Drain);
        let mut second = signal.arm();
        assert_eq!(second.current(), Shutdown::Running);
        signal.stop(StopMode::Drain);
        assert_eq!(second.requested().await, Shutdown::Drain);
        signal.stop(StopMode::Abort);
        second.aborted().await;
        assert_eq!(second.requested().await, Shutdown::Abort);
    }

    #[tokio::test]
    async fn a_dropped_signal_aborts_its_worker() {
        let signal = StopSignal::default();
        let mut request = signal.arm();
        drop(signal);
        assert_eq!(request.requested().await, Shutdown::Abort);
        request.aborted().await;
    }
}
