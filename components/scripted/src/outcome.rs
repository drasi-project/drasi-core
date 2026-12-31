// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use drasi_contracts::contract::{Error, Result};
use tokio::{sync::watch, time::timeout};

use crate::WAIT;

/// How a call ends.
#[derive(Debug, Clone)]
pub enum Outcome {
    /// It succeeds. `run` returns without an error.
    Succeed,
    /// It fails with this error, which says if trying again can help.
    Fail(Error),
    /// It panics.
    Panic,
    /// It waits until the test releases the gate, and then succeeds.
    Hold(Gate),
}

/// A place where a call waits until the test lets it go on.
///
/// ```no_run
/// # async fn a(audit: drasi_scripted_components::Script) -> drasi_contracts::contract::Result<()> {
/// let gate = audit.hold(drasi_scripted_components::Hook::Stop);
/// gate.entered().await?;
/// gate.release();
/// # Ok(()) }
/// ```
#[derive(Debug, Clone)]
pub struct Gate {
    what: String,
    entered: watch::Sender<bool>,
    released: watch::Sender<bool>,
}

impl Gate {
    pub(crate) fn new(what: String) -> Self {
        Self {
            what,
            entered: watch::Sender::new(false),
            released: watch::Sender::new(false),
        }
    }

    /// Waits until a call has reached the gate.
    ///
    /// # Errors
    ///
    /// Returns an error that names the call, when none came within [`WAIT`].
    pub async fn entered(&self) -> Result<()> {
        let mut entered = self.entered.subscribe();
        let waited = timeout(WAIT, entered.wait_for(|entered| *entered)).await;
        waited.map(drop).map_err(|_| {
            let what = &self.what;
            Error::permanent(format!("waited {WAIT:?} for {what} to reach its gate"))
        })
    }

    /// Lets the call go on, now or when it comes.
    pub fn release(&self) {
        self.released.send_replace(true);
    }

    /// Whether a call has reached the gate.
    pub(crate) fn is_entered(&self) -> bool {
        *self.entered.borrow()
    }

    pub(crate) fn is(&self, other: &Self) -> bool {
        self.entered.same_channel(&other.entered)
    }

    pub(crate) async fn pass(&self) {
        self.entered.send_replace(true);
        let mut released = self.released.subscribe();
        // The gate has the sender, so the wait ends only with a release.
        let _ = released.wait_for(|released| *released).await;
    }
}
