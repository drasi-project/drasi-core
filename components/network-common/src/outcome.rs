// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Per-input delivery outcome for network reactions.
//!
//! A network reaction makes one delivery attempt per request and classifies a
//! failure with `DeliveryFailure`; the graph owns retries (backoff, the
//! destination's requested delay, pause and stop).

/// Applies a reaction's declared `onPermanentFailure` to the changes of one
/// input, which a network reaction delivers one request at a time.
///
/// * A transient failure stops the input at once; the graph retries the whole
///   input in place, and every request carries the same delivery identity.
/// * A permanent failure under `stall` stops the input at once; the graph
///   records a terminal failure on the node.
/// * A permanent failure under `skip` is logged, and the remaining changes of
///   the input are still delivered; the input then completes as permanently
///   failed so the graph counts it as skipped.
pub struct InputOutcome {
    policy: drasi_contracts::PermanentFailurePolicy,
    permanent: Option<anyhow::Error>,
}

impl InputOutcome {
    /// The skip is logged in the reaction's component scope, which names it.
    pub fn new(policy: drasi_contracts::PermanentFailurePolicy) -> Self {
        Self {
            policy,
            permanent: None,
        }
    }

    /// Records one classified delivery result; an error stops the input.
    pub fn record(
        &mut self,
        result: anyhow::Result<()>,
        output: &str,
        sequence: u64,
    ) -> anyhow::Result<()> {
        use drasi_contracts::{delivery_failure_class, PermanentFailurePolicy};
        let Err(error) = result else {
            return Ok(());
        };
        let permanent = delivery_failure_class(&error).is_some_and(|class| class.is_permanent());
        if !permanent || self.policy == PermanentFailurePolicy::Stall {
            return Err(error);
        }
        log::warn!(
            "skipping an undeliverable change: output={} sequence={sequence} error={}",
            crate::config::sanitize(output),
            crate::config::sanitize(&format!("{error:#}"))
        );
        self.permanent.get_or_insert(error);
        Ok(())
    }

    /// Completes the input: permanently failed if any change was skipped.
    pub fn finish(self) -> anyhow::Result<()> {
        self.permanent.map_or(Ok(()), Err)
    }
}
