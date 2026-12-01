// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Delivery retry policy for network sinks.
//!
//! Retries use the shared pacing policy (`drasi_contracts::reconnect`):
//! exponential backoff with equal jitter, raised to a delay the destination
//! requests (HTTP `Retry-After`), and stop when either the attempt count or
//! the total time budget is exhausted. A retry loop holds no
//! state outside its future, so the host cancelling an in-flight `handle`
//! (Stop with `Abort`, or a deadline) drops it immediately, including any
//! backoff sleep; a Drain stop waits at most for the remaining budget.

use drasi_contracts::reconnect::{Backoff, BackoffPolicy};
use std::time::Duration;

/// First backoff ceiling; doubles per attempt up to [`MAX_BACKOFF`].
pub const BASE_BACKOFF: Duration = Duration::from_millis(100);
/// Largest backoff ceiling between attempts.
pub const MAX_BACKOFF: Duration = Duration::from_secs(5);
/// Upper bound on a configured retry budget.
pub const MAX_RETRY_BUDGET_MS: u64 = 3_600_000;
/// Default total time allowed for retries of one delivery, in milliseconds.
pub const DEFAULT_RETRY_BUDGET_MS: u64 = 120_000;

/// Bounds for retrying one delivery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Additional attempts after the first.
    pub max_retries: u32,
    /// Total time from the first attempt after which no retry starts.
    pub budget: Duration,
}

impl RetryPolicy {
    /// The shared pacing policy with the network sinks' delay ceilings.
    pub fn backoff(self) -> BackoffPolicy {
        BackoffPolicy {
            initial: BASE_BACKOFF,
            max: MAX_BACKOFF,
            budget: self.budget,
            max_attempts: Some(self.max_retries),
        }
    }
}

/// Progress through one delivery's retries.
#[derive(Debug)]
pub struct Retry(Backoff);

impl Retry {
    pub fn new(policy: RetryPolicy) -> Self {
        Self(policy.backoff().start())
    }

    /// The number of retries already scheduled.
    pub fn attempt(&self) -> u32 {
        self.0.attempt()
    }

    /// The delay before the next attempt, or `None` when the attempts or the
    /// budget are exhausted. A `requested` delay from the destination raises
    /// the jittered backoff; one that would exceed the budget ends retrying.
    pub fn next_delay(&mut self, requested: Option<Duration>) -> Option<Duration> {
        self.0.next_delay_after(requested)
    }

    /// Sleeps for the next delay; returns `false` when retrying is over.
    pub async fn wait(&mut self, requested: Option<Duration>) -> bool {
        self.0.wait_after(requested).await
    }
}

/// Parses an HTTP `Retry-After` value: delay-seconds or an HTTP date.
pub fn parse_retry_after(value: &str) -> Option<Duration> {
    let value = value.trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let date = chrono::DateTime::parse_from_rfc2822(value).ok()?;
    let delay = date.signed_duration_since(chrono::Utc::now());
    Some(delay.to_std().unwrap_or(Duration::ZERO))
}

/// Applies a sink's declared `onPermanentFailure` to the changes of one
/// input, which a network sink delivers one request at a time.
///
/// * A transient failure stops the input at once; the graph retries the whole
///   input in place, and every request carries the same delivery identity.
/// * A permanent failure under `stall` stops the input at once; the graph
///   records a terminal failure on the node.
/// * A permanent failure under `skip` is logged, and the remaining changes of
///   the input are still delivered; the input then completes as permanently
///   failed so the graph counts it as skipped.
pub struct InputOutcome<'a> {
    policy: drasi_contracts::PermanentFailurePolicy,
    component: &'a drasi_contracts::ComponentId,
    permanent: Option<anyhow::Error>,
}

impl<'a> InputOutcome<'a> {
    pub fn new(
        policy: drasi_contracts::PermanentFailurePolicy,
        component: &'a drasi_contracts::ComponentId,
    ) -> Self {
        Self {
            policy,
            component,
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
        crate::diag!(
            Warn,
            "skipping an undeliverable change: component={} output={} sequence={sequence} error={}",
            self.component,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(max_retries: u32, budget_ms: u64) -> RetryPolicy {
        RetryPolicy {
            max_retries,
            budget: Duration::from_millis(budget_ms),
        }
    }

    #[test]
    fn backoff_is_jittered_below_a_doubling_ceiling() {
        let mut retry = Retry::new(policy(10, 600_000));
        for attempt in 0..10 {
            let ceiling = BASE_BACKOFF.saturating_mul(1 << attempt).min(MAX_BACKOFF);
            let delay = retry.next_delay(None).expect("retry");
            assert!(delay >= ceiling / 2 && delay <= ceiling, "{delay:?}");
        }
        assert!(retry.next_delay(None).is_none(), "attempts exhausted");
    }

    #[test]
    fn requested_delays_are_honoured_within_the_budget() {
        let mut retry = Retry::new(policy(5, 10_000));
        assert_eq!(
            retry.next_delay(Some(Duration::from_secs(2))),
            Some(Duration::from_secs(2))
        );
        // A shorter request never undercuts the backoff.
        let floor = retry.next_delay(Some(Duration::ZERO)).expect("retry");
        assert!(floor >= BASE_BACKOFF, "{floor:?}");
        assert!(
            retry.next_delay(Some(Duration::from_secs(60))).is_none(),
            "a requested delay beyond the budget ends retrying"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_budget_bounds_total_retry_time() {
        let mut retry = Retry::new(policy(100, 1_000));
        tokio::time::advance(Duration::from_millis(1_001)).await;
        assert!(retry.next_delay(None).is_none());
        assert_eq!(retry.attempt(), 0);
    }

    #[test]
    fn retry_after_accepts_seconds_and_dates() {
        assert_eq!(parse_retry_after(" 7 "), Some(Duration::from_secs(7)));
        assert_eq!(
            parse_retry_after("Wed, 21 Oct 2015 07:28:00 GMT"),
            Some(Duration::ZERO)
        );
        assert_eq!(parse_retry_after("soon"), None);
    }
}
