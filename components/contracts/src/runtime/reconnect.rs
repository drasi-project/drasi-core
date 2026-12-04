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
//!
//! [`reconnect_loop`] is the one reconnect loop of the database sources
//! (PostgreSQL, MySQL and SQL Server) built on this policy.

use std::{
    collections::hash_map::RandomState,
    future::Future,
    hash::{BuildHasher, Hasher},
    time::Duration,
};
use tokio::time::Instant;

use crate::runtime::pause::{PauseGate, PauseState};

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
    /// Returns the reconnect policy of the database sources (PostgreSQL, MySQL and
    /// SQL Server), bounded by their configured reconnect budget.
    pub fn reconnect(budget: Duration) -> Self {
        Self::with_budget(RECONNECT_INITIAL, RECONNECT_MAX, budget)
    }

    /// Returns a policy bounded only by `budget`, with the given delay ceilings.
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

    /// Returns the delay before the next attempt, or `None` once the attempts or the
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

/// Returns the delay before retry `attempt` (from 0) of an unbounded sequence: the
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

/// Pacing of an unbounded retry loop, such as a listener's accept loop after
/// accept errors: each consecutive failure waits [`delay`] for its attempt,
/// and a success starts again from `initial`.
#[derive(Clone, Copy, Debug)]
pub struct Pacing {
    initial: Duration,
    max: Duration,
    failures: u32,
}

impl Pacing {
    /// Returns pacing whose delay ceiling starts at `initial` and stops
    /// doubling at `max`.
    pub const fn new(initial: Duration, max: Duration) -> Self {
        Self {
            initial,
            max,
            failures: 0,
        }
    }

    /// Records a failure and returns the delay before the next attempt.
    pub fn failed(&mut self) -> Duration {
        let delay = delay(self.initial, self.max, self.failures, None);
        self.failures = self.failures.saturating_add(1);
        delay
    }

    /// Records a success: the next failure waits from `initial` again.
    pub fn succeeded(&mut self) {
        self.failures = 0;
    }
}

/// Returns a uniformly random duration in `[ceiling / 2, ceiling]` ("equal
/// jitter"), so many components retrying against one recovering server
/// spread out without ever retrying at once.
pub fn jitter(ceiling: Duration) -> Duration {
    let random = RandomState::new().build_hasher().finish();
    let half = ceiling / 2;
    let span = u64::try_from((ceiling - half).as_nanos()).unwrap_or(u64::MAX);
    half + Duration::from_nanos(random % span.saturating_add(1))
}

/// Readiness changes [`reconnect_loop`] reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReconnectStatus {
    /// A transport failure interrupted the connection; reconnecting. Holds
    /// the failure's text.
    Reconnecting(String),
    /// The connection is open again.
    Ready,
}

/// What a database source's worker provides to [`reconnect_loop`].
pub trait Reconnect: Send {
    /// Returns the worker's pause gate. The loop acknowledges a Pause while it
    /// waits and reopens nothing until Resume.
    fn pause_gate(&mut self) -> &mut PauseGate;

    /// Returns whether a new connection may cure `error`: a transport failure
    /// ([`crate::is_transport_failure`]) or one of the database's own
    /// transient server errors, and never a [`crate::SourceFailure`].
    fn is_transient(&self, error: &anyhow::Error) -> bool;

    /// Drops or closes the interrupted connection.
    fn disconnect(&mut self) -> impl Future<Output = ()> + Send;

    /// Opens a new connection at the worker's cursor, revalidating what the
    /// activation bound.
    fn reopen(&mut self) -> impl Future<Output = anyhow::Result<()>> + Send;

    /// Reports a readiness change as status. The loop logs the outage, each
    /// delayed attempt and the reconnection (in the worker's component
    /// scope), so this does not log.
    fn report(&mut self, status: ReconnectStatus);
}

/// Settings of one [`reconnect_loop`] call.
#[derive(Clone, Copy, Debug)]
pub struct Reconnection {
    /// The database's name in log lines and errors, for example
    /// `"PostgreSQL"`.
    pub database: &'static str,
    /// The configured reconnect budget (`reconnectBudgetMs`); zero disables
    /// reconnecting after a failure.
    pub budget: Duration,
    /// Bound of one reopen attempt.
    pub reopen_timeout: Duration,
    /// The worker closed its connection on purpose (for example while
    /// paused): the first reopen starts at once, and the loop neither checks
    /// the failure nor reports `Reconnecting`.
    pub deliberate: bool,
}

/// Reconnects `worker` after `failure` interrupted its connection.
///
/// A failure that is not transient, or a transient one while the budget is
/// zero, is returned. Otherwise the loop disconnects, reports
/// [`ReconnectStatus::Reconnecting`] and reopens with the jittered
/// [`BackoffPolicy::reconnect`] backoff until the budget is spent, bounding
/// each reopen by `reopen_timeout`. While paused it acknowledges the Pause
/// and waits for Resume before reopening. On success it reports
/// [`ReconnectStatus::Ready`] and returns `Ok`; a permanent reopen failure or
/// an exhausted budget is returned.
///
/// The loop owns no task: dropping its future (Stop) cancels the wait or the
/// reopen in flight.
pub async fn reconnect_loop<W: Reconnect + ?Sized>(
    worker: &mut W,
    failure: anyhow::Error,
    reconnection: Reconnection,
) -> anyhow::Result<()> {
    let Reconnection {
        database,
        budget,
        reopen_timeout,
        deliberate,
    } = reconnection;
    if !deliberate {
        if !worker.is_transient(&failure) {
            return Err(failure);
        }
        if budget.is_zero() {
            return Err(failure.context(format!(
                "{database} connection failed and reconnectBudgetMs is 0"
            )));
        }
    }
    worker.disconnect().await;
    if !deliberate {
        worker.report(ReconnectStatus::Reconnecting(format!("{failure:#}")));
    }
    let mut backoff = BackoffPolicy::reconnect(budget).start();
    let mut failure = failure;
    let mut immediate = deliberate;
    loop {
        let delay = if std::mem::take(&mut immediate) {
            Duration::ZERO
        } else {
            match backoff.next_delay() {
                Some(delay) => delay,
                None => {
                    return Err(failure.context(format!("{database} reconnect budget exhausted")))
                }
            }
        };
        if !delay.is_zero() {
            log::warn!(
                "{database} connection interrupted; reconnect attempt {} in {delay:?}: {failure:#}",
                backoff.attempt()
            );
        }
        idle(worker.pause_gate(), delay).await;
        match tokio::time::timeout(reopen_timeout, worker.reopen()).await {
            Ok(Ok(())) => {
                log::info!(
                    "{database} reconnected after {} attempt(s)",
                    backoff.attempt().max(1)
                );
                worker.report(ReconnectStatus::Ready);
                return Ok(());
            }
            Ok(Err(error)) if worker.is_transient(&error) => failure = error,
            Ok(Err(error)) => return Err(error),
            Err(elapsed) => {
                failure =
                    anyhow::Error::new(elapsed).context(format!("{database} reconnect timed out"))
            }
        }
    }
}

/// Sleeps for `delay` without a connection, acknowledging any Pause
/// meanwhile, and waits for Resume before returning: nothing is read while
/// paused.
async fn idle(pause: &mut PauseGate, delay: Duration) {
    let until = Instant::now() + delay;
    loop {
        let paused = pause.sync() == PauseState::Paused;
        if !paused && Instant::now() >= until {
            return;
        }
        tokio::select! {
            _ = tokio::time::sleep_until(until), if !paused => return,
            _ = pause.changed() => {}
        }
    }
}

/// Parses an HTTP `Retry-After` value: delay-seconds or an HTTP date (a
/// date in the past is no delay). Callers bound the result before passing it
/// as a requested delay.
pub fn parse_retry_after(value: &str) -> Option<Duration> {
    let value = value.trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let date = chrono::DateTime::parse_from_rfc2822(value).ok()?;
    let delay = date.signed_duration_since(chrono::Utc::now());
    Some(delay.to_std().unwrap_or(Duration::ZERO))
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
    fn retry_after_accepts_seconds_and_dates() {
        assert_eq!(parse_retry_after(" 7 "), Some(Duration::from_secs(7)));
        assert_eq!(
            parse_retry_after("Wed, 21 Oct 2015 07:28:00 GMT"),
            Some(Duration::ZERO)
        );
        assert_eq!(parse_retry_after("soon"), None);
    }

    #[test]
    fn jitter_stays_in_the_upper_half_of_the_ceiling() {
        // The three former copies disagreed: full jitter ([0, ceiling]) in
        // the sources and network reactions, equal jitter in the graph, none in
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

    /// A worker whose reopens return queued results; `None` hangs.
    struct Fake {
        gate: PauseGate,
        reopens: std::collections::VecDeque<Option<anyhow::Result<()>>>,
        reopened: std::sync::Arc<std::sync::atomic::AtomicU32>,
        disconnected: u32,
        statuses: Vec<ReconnectStatus>,
    }

    impl Fake {
        fn new(
            control: &crate::runtime::pause::PauseControl,
            reopens: impl IntoIterator<Item = Option<anyhow::Result<()>>>,
        ) -> Self {
            Self {
                gate: control.gate(),
                reopens: reopens.into_iter().collect(),
                reopened: Default::default(),
                disconnected: 0,
                statuses: Vec::new(),
            }
        }
    }

    impl Reconnect for Fake {
        fn pause_gate(&mut self) -> &mut PauseGate {
            &mut self.gate
        }

        fn is_transient(&self, error: &anyhow::Error) -> bool {
            crate::is_transport_failure(error)
        }

        async fn disconnect(&mut self) {
            self.disconnected += 1;
        }

        async fn reopen(&mut self) -> anyhow::Result<()> {
            self.reopened
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            match self.reopens.pop_front().expect("an expected reopen") {
                Some(result) => result,
                None => std::future::pending().await,
            }
        }

        fn report(&mut self, status: ReconnectStatus) {
            self.statuses.push(status);
        }
    }

    fn reset() -> anyhow::Error {
        std::io::Error::from(std::io::ErrorKind::ConnectionReset).into()
    }

    fn settings(budget: Duration) -> Reconnection {
        Reconnection {
            database: "Test",
            budget,
            reopen_timeout: Duration::from_secs(5),
            deliberate: false,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn transport_failures_reconnect_report_readiness_and_time_out_a_reopen() {
        let control = crate::runtime::pause::PauseControl::new();
        // A hung reopen times out (SQL Server used to wait forever) and a
        // transient reopen failure is retried.
        let mut worker = Fake::new(&control, [None, Some(Err(reset())), Some(Ok(()))]);
        reconnect_loop(&mut worker, reset(), settings(Duration::from_secs(600)))
            .await
            .expect("reconnected");
        assert_eq!(worker.disconnected, 1);
        assert!(worker.reopens.is_empty());
        // Only MySQL used to report readiness changes.
        assert!(matches!(
            worker.statuses.as_slice(),
            [ReconnectStatus::Reconnecting(_), ReconnectStatus::Ready]
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn permanent_failures_a_zero_budget_and_an_exhausted_budget_end_the_loop() {
        let control = crate::runtime::pause::PauseControl::new();
        let mut worker = Fake::new(&control, []);
        let error = reconnect_loop(
            &mut worker,
            anyhow::anyhow!("denied"),
            settings(Duration::from_secs(1)),
        )
        .await
        .expect_err("not transient");
        assert_eq!(error.to_string(), "denied");
        let error = reconnect_loop(&mut worker, reset(), settings(Duration::ZERO))
            .await
            .expect_err("no budget");
        assert!(
            format!("{error:#}").contains("reconnectBudgetMs is 0"),
            "{error:#}"
        );
        assert_eq!(worker.disconnected, 0);
        assert!(worker.statuses.is_empty());

        let mut worker = Fake::new(&control, [Some(Err(anyhow::anyhow!("schema")))]);
        let error = reconnect_loop(&mut worker, reset(), settings(Duration::from_secs(60)))
            .await
            .expect_err("permanent reopen failure");
        assert_eq!(error.to_string(), "schema");

        let mut worker = Fake::new(
            &control,
            std::iter::repeat_with(|| Some(Err(reset()))).take(64),
        );
        let error = reconnect_loop(&mut worker, reset(), settings(Duration::from_secs(2)))
            .await
            .expect_err("budget spent");
        assert!(
            format!("{error:#}").contains("Test reconnect budget exhausted"),
            "{error:#}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_paused_worker_reopens_nothing_until_resume() {
        // PostgreSQL and SQL Server used to reconnect while paused.
        let control = crate::runtime::pause::PauseControl::new();
        let mut worker = Fake::new(&control, [Some(Ok(()))]);
        let reopened = worker.reopened.clone();
        control.request_pause();
        let task = tokio::spawn(async move {
            reconnect_loop(&mut worker, reset(), settings(Duration::from_secs(600))).await
        });
        tokio::time::sleep(Duration::from_secs(120)).await;
        assert!(
            control.is_paused(),
            "the waiting loop acknowledges the pause"
        );
        assert_eq!(reopened.load(std::sync::atomic::Ordering::SeqCst), 0);
        control.resume();
        task.await.expect("joined").expect("reconnected");
        assert_eq!(reopened.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_deliberate_close_reopens_at_once_without_reporting() {
        let control = crate::runtime::pause::PauseControl::new();
        let mut worker = Fake::new(&control, [Some(Ok(()))]);
        let started = Instant::now();
        reconnect_loop(
            &mut worker,
            anyhow::anyhow!("closed while paused"),
            Reconnection {
                deliberate: true,
                ..settings(Duration::from_secs(5))
            },
        )
        .await
        .expect("reopened");
        assert_eq!(started.elapsed(), Duration::ZERO);
        assert_eq!(worker.statuses, [ReconnectStatus::Ready]);
    }

    #[test]
    fn pacing_grows_with_consecutive_failures_and_restarts_after_a_success() {
        let mut pacing = Pacing::new(Duration::from_millis(10), Duration::from_millis(40));
        assert!(pacing.failed() <= Duration::from_millis(10));
        assert!(pacing.failed() >= Duration::from_millis(10));
        assert!(pacing.failed() >= Duration::from_millis(20));
        assert!(pacing.failed() <= Duration::from_millis(40));
        pacing.succeeded();
        assert!(pacing.failed() <= Duration::from_millis(10));
    }
}
