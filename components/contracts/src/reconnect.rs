// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The one retry and reconnect pacing policy of plugins, their `*-common`
//! crates and the graph's own delivery retries: exponential backoff with
//! "equal jitter", bounded by a total time budget and an optional attempt
//! count.
//!
//! * **Delay:** retry `n` (from 0) waits a uniformly random duration in
//!   `[ceiling / 2, ceiling]`, where the ceiling is `initial * 2^n`, capped
//!   at `max`. The jitter spreads out components retrying against one
//!   recovering server; the lower half-bound means a retry never follows a
//!   failure at once.
//! * **Requested delay:** a delay the other side asks for (HTTP
//!   `Retry-After`) raises the backoff: the wait is the larger of the two,
//!   so it honours the request and never undercuts the backoff.
//! * **Budget:** a delay that would end beyond the budget ends the sequence.
//!
//! The policy holds no task or timer of its own: callers sleep for the delay
//! it returns, so dropping the caller's future (Stop with `Abort`, a deadline)
//! cancels the wait.

use std::{
    collections::hash_map::RandomState,
    hash::{BuildHasher, Hasher},
    time::Duration,
};
use tokio::time::Instant;

/// Bounds for one reconnect or retry sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BackoffPolicy {
    /// Ceiling of the first delay; it doubles per attempt.
    pub initial: Duration,
    /// Largest delay ceiling.
    pub max: Duration,
    /// Total time from the first failure after which no attempt starts.
    pub budget: Duration,
    /// Most attempts, or `None` for as many as the budget allows.
    pub max_attempts: Option<u32>,
}

/// First reconnect delay ceiling of a database source.
pub const RECONNECT_INITIAL: Duration = Duration::from_millis(250);
/// Largest reconnect delay ceiling of a database source.
pub const RECONNECT_MAX: Duration = Duration::from_secs(30);

impl BackoffPolicy {
    /// The reconnect policy of the database sources (PostgreSQL, MySQL and
    /// SQL Server), bounded by their configured reconnect budget.
    pub fn reconnect(budget: Duration) -> Self {
        Self::with_budget(RECONNECT_INITIAL, RECONNECT_MAX, budget)
    }

    /// A policy bounded only by `budget`, with the given delay ceilings.
    pub fn with_budget(initial: Duration, max: Duration, budget: Duration) -> Self {
        Self {
            initial,
            max,
            budget,
            max_attempts: None,
        }
    }

    /// Starts a sequence now.
    pub fn start(self) -> Backoff {
        Backoff {
            policy: self,
            started: Instant::now(),
            attempt: 0,
        }
    }
}

/// Progress through one reconnect or retry sequence.
#[derive(Debug)]
pub struct Backoff {
    policy: BackoffPolicy,
    started: Instant,
    attempt: u32,
}

impl Backoff {
    /// Attempts already scheduled.
    pub fn attempt(&self) -> u32 {
        self.attempt
    }

    /// The delay before the next attempt, or `None` once the attempts or the
    /// budget are spent. A delay that would end beyond the budget also ends
    /// the sequence.
    pub fn next_delay(&mut self) -> Option<Duration> {
        self.next_delay_after(None)
    }

    /// [`Self::next_delay`] when the other side asked for a delay
    /// (`requested`, for example HTTP `Retry-After`): the wait is the larger
    /// of the backoff and the request.
    pub fn next_delay_after(&mut self, requested: Option<Duration>) -> Option<Duration> {
        if self
            .policy
            .max_attempts
            .is_some_and(|max| self.attempt >= max)
        {
            return None;
        }
        let remaining = self.policy.budget.checked_sub(self.started.elapsed())?;
        let delay = delay(
            self.policy.initial,
            self.policy.max,
            self.attempt,
            requested,
        );
        if delay >= remaining {
            return None;
        }
        self.attempt += 1;
        Some(delay)
    }

    /// Sleeps for the next delay; returns `false` once the sequence is over.
    pub async fn wait(&mut self) -> bool {
        self.wait_after(None).await
    }

    /// [`Self::wait`] with a requested delay (see [`Self::next_delay_after`]).
    pub async fn wait_after(&mut self, requested: Option<Duration>) -> bool {
        match self.next_delay_after(requested) {
            Some(delay) => {
                tokio::time::sleep(delay).await;
                true
            }
            None => false,
        }
    }
}

/// The delay before retry `attempt` (from 0) of an unbounded sequence: the
/// jittered backoff under `initial * 2^attempt` (capped at `max`), raised to
/// `requested` when the other side asked for a longer delay. A caller that
/// bounds a requested delay caps it before passing it.
pub fn delay(
    initial: Duration,
    max: Duration,
    attempt: u32,
    requested: Option<Duration>,
) -> Duration {
    let ceiling = initial.saturating_mul(1u32 << attempt.min(16)).min(max);
    jitter(ceiling).max(requested.unwrap_or_default())
}

/// A uniformly random duration in `[ceiling / 2, ceiling]` ("equal
/// jitter"), so many components retrying against one recovering server
/// spread out without ever retrying at once.
pub fn jitter(ceiling: Duration) -> Duration {
    let random = RandomState::new().build_hasher().finish();
    let half = ceiling / 2;
    let span = u64::try_from((ceiling - half).as_nanos()).unwrap_or(u64::MAX);
    half + Duration::from_nanos(random % span.saturating_add(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_stay_below_a_doubling_ceiling_and_attempts_are_bounded() {
        let mut backoff = BackoffPolicy {
            initial: Duration::from_millis(10),
            max: Duration::from_millis(40),
            budget: Duration::from_secs(600),
            max_attempts: Some(5),
        }
        .start();
        for ceiling in [10, 20, 40, 40, 40] {
            let delay = backoff.next_delay().expect("attempt");
            let ceiling = Duration::from_millis(ceiling);
            assert!(delay >= ceiling / 2 && delay <= ceiling, "{delay:?}");
        }
        assert!(backoff.next_delay().is_none());
        assert_eq!(backoff.attempt(), 5);
        assert_eq!(jitter(Duration::ZERO), Duration::ZERO);
        assert_eq!(
            BackoffPolicy::reconnect(Duration::from_secs(5)),
            BackoffPolicy::with_budget(RECONNECT_INITIAL, RECONNECT_MAX, Duration::from_secs(5))
        );
    }

    #[test]
    fn jitter_stays_in_the_upper_half_of_the_ceiling() {
        // The three former copies disagreed: full jitter ([0, ceiling]) in
        // the sources and network sinks, equal jitter in the graph, none in
        // the SQL Server cleanup.
        for ceiling in [1u64, 2, 3, 1_000, 30_000_000_000] {
            let ceiling = Duration::from_nanos(ceiling);
            for _ in 0..64 {
                let delay = jitter(ceiling);
                assert!(delay >= ceiling / 2 && delay <= ceiling, "{delay:?}");
            }
        }
        for attempt in 0..40 {
            let ceiling = Duration::from_millis(200)
                .saturating_mul(1 << attempt.min(16))
                .min(Duration::from_secs(30));
            let delay = delay(
                Duration::from_millis(200),
                Duration::from_secs(30),
                attempt,
                None,
            );
            assert!(
                delay >= ceiling / 2 && delay <= ceiling,
                "{attempt}: {delay:?}"
            );
        }
    }

    #[test]
    fn a_requested_delay_raises_the_backoff_but_never_lowers_it() {
        // network-common used to let a requested delay replace the backoff,
        // so `Retry-After: 0` retried at once.
        let initial = Duration::from_secs(1);
        let floor = delay(initial, initial, 0, Some(Duration::ZERO));
        assert!(floor >= initial / 2, "{floor:?}");
        assert_eq!(
            delay(initial, initial, 0, Some(Duration::from_secs(20))),
            Duration::from_secs(20)
        );
        let mut backoff =
            BackoffPolicy::with_budget(initial, initial, Duration::from_secs(10)).start();
        assert_eq!(
            backoff.next_delay_after(Some(Duration::from_secs(2))),
            Some(Duration::from_secs(2))
        );
        assert!(
            backoff
                .next_delay_after(Some(Duration::from_secs(60)))
                .is_none(),
            "a requested delay beyond the budget ends the sequence"
        );
        assert_eq!(backoff.attempt(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn the_budget_ends_the_sequence() {
        let mut backoff = BackoffPolicy::with_budget(
            Duration::from_millis(10),
            Duration::from_millis(10),
            Duration::from_millis(100),
        )
        .start();
        assert!(backoff.wait().await);
        tokio::time::advance(Duration::from_millis(101)).await;
        assert!(!backoff.wait().await);
        assert!(BackoffPolicy::with_budget(
            Duration::from_millis(10),
            Duration::from_millis(10),
            Duration::ZERO
        )
        .start()
        .next_delay()
        .is_none());
    }
}
