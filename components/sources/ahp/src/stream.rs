// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Streaming task: keeps an [`AhpSession`] open, diffs every mirror change
//! into `SourceChange`s, and resynchronises after connection loss.

use std::sync::Arc;
use std::time::Duration;

use drasi_ahp_common::client::ServerEvent;
use drasi_ahp_common::model::now_ms;
use drasi_ahp_common::{is_fatal, AhpClientConfig, AhpSession, ElementChange, GraphProjection};
use drasi_lib::channels::ComponentStatus;
use drasi_lib::sources::base::SourceBase;
use log::{debug, error, info, warn};
use tokio::sync::{oneshot, Mutex};

/// Timing settings for the streaming loop.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StreamTiming {
    pub keepalive: Option<Duration>,
    pub reconnect_initial: Duration,
    pub reconnect_max: Duration,
}

enum Wake {
    Shutdown,
    Event(ServerEvent),
    Keepalive,
    /// A channel the host refused earlier is due for another subscribe.
    Retry,
}

async fn dispatch(base: &SourceBase, source_id: &str, changes: Vec<ElementChange>) {
    if changes.is_empty() {
        return;
    }
    let effective_from = now_ms();
    debug!(
        "AHP source '{source_id}' dispatching {} changes",
        changes.len()
    );
    for change in changes {
        if let Err(e) = base
            .dispatch_source_change(change.to_source_change(source_id, effective_from))
            .await
        {
            warn!("AHP source '{source_id}' failed to dispatch change: {e}");
        }
    }
}

/// Sleep for `delay` unless shutdown is requested first. Returns `true` on shutdown.
async fn sleep_or_shutdown(delay: Duration, shutdown: &mut oneshot::Receiver<()>) -> bool {
    tokio::select! {
        biased;
        _ = shutdown => true,
        _ = tokio::time::sleep(delay) => false,
    }
}

/// Run `work` to completion unless shutdown is requested first. Returns
/// `None` on shutdown.
async fn or_shutdown<T>(
    work: impl std::future::Future<Output = T>,
    shutdown: &mut oneshot::Receiver<()>,
) -> Option<T> {
    tokio::select! {
        biased;
        _ = shutdown => None,
        result = work => Some(result),
    }
}

/// Run until shutdown or a fatal error.
///
/// `projection` is the last graph emitted to subscribers. It is shared with
/// `AhpSource::subscribe()`, which serves each query's bootstrap from it.
/// Every refresh-and-dispatch below holds its lock, so a subscription is
/// registered either entirely before or entirely after a batch of changes:
/// each change reaches a query exactly once, through its bootstrap snapshot
/// or through the stream, regardless of when the query subscribes.
///
/// After every (re)connect the fresh snapshot is diffed against the
/// projection, so the first sync emits inserts and later syncs emit what
/// changed while disconnected (or after an event-queue overflow).
pub(crate) async fn run(
    base: SourceBase,
    source_id: String,
    config: AhpClientConfig,
    timing: StreamTiming,
    mut shutdown: oneshot::Receiver<()>,
    ready: oneshot::Sender<Result<(), String>>,
    projection: Arc<Mutex<GraphProjection>>,
) {
    let mut ready = Some(ready);
    let mut backoff = timing.reconnect_initial;

    loop {
        let Some(opened) = or_shutdown(AhpSession::open(config.clone()), &mut shutdown).await
        else {
            return;
        };
        let mut session = match opened {
            Ok(session) => session,
            Err(e) if is_fatal(&e) => {
                error!("AHP source '{source_id}' cannot connect: {e:#}");
                base.set_status(ComponentStatus::Error, Some(format!("{e:#}")))
                    .await;
                if let Some(ready) = ready.take() {
                    let _ = ready.send(Err(format!("{e:#}")));
                }
                return;
            }
            Err(e) => {
                warn!(
                    "AHP source '{source_id}' connection failed (retrying in {backoff:?}): {e:#}"
                );
                if sleep_or_shutdown(backoff, &mut shutdown).await {
                    return;
                }
                backoff = (backoff * 2).min(timing.reconnect_max);
                continue;
            }
        };
        backoff = timing.reconnect_initial;

        {
            let mut projection = projection.lock().await;
            let changes = projection.refresh_all(session.mirror());
            info!(
                "AHP source '{source_id}' synchronised {} graph elements ({} changes)",
                projection.len(),
                changes.len()
            );
            dispatch(&base, &source_id, changes).await;
        }
        if let Some(ready) = ready.take() {
            let _ = ready.send(Ok(()));
        }

        let mut keepalive = timing.keepalive.map(|period| {
            let mut interval =
                tokio::time::interval_at(tokio::time::Instant::now() + period, period);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            interval
        });

        let failure = loop {
            // Only cancellation-safe futures race here: receiving an event
            // never loses it. Applying it runs to completion below.
            let retry_at = session.next_retry_at();
            let wake = tokio::select! {
                biased;
                _ = &mut shutdown => Wake::Shutdown,
                event = session.next_event() => Wake::Event(event),
                _ = async {
                    match keepalive.as_mut() {
                        Some(interval) => { interval.tick().await; }
                        None => std::future::pending::<()>().await,
                    }
                } => Wake::Keepalive,
                _ = async {
                    match retry_at {
                        Some(at) => tokio::time::sleep_until(at).await,
                        None => std::future::pending::<()>().await,
                    }
                } => Wake::Retry,
            };
            match wake {
                Wake::Shutdown => {
                    session.close();
                    return;
                }
                Wake::Event(event) => {
                    let Some(applied) = or_shutdown(session.apply(event), &mut shutdown).await
                    else {
                        session.close();
                        return;
                    };
                    match applied {
                        Ok(scopes) => {
                            let mut projection = projection.lock().await;
                            let changes = projection.refresh_scopes(session.mirror(), &scopes);
                            dispatch(&base, &source_id, changes).await;
                        }
                        Err(e) => {
                            session.close();
                            break e;
                        }
                    }
                }
                Wake::Keepalive => {
                    let Some(pinged) = or_shutdown(session.ping(), &mut shutdown).await else {
                        session.close();
                        return;
                    };
                    if let Err(e) = pinged {
                        session.close();
                        break e;
                    }
                }
                Wake::Retry => {
                    let Some(retried) =
                        or_shutdown(session.retry_unavailable(), &mut shutdown).await
                    else {
                        session.close();
                        return;
                    };
                    match retried {
                        Ok(scopes) => {
                            let mut projection = projection.lock().await;
                            let changes = projection.refresh_scopes(session.mirror(), &scopes);
                            dispatch(&base, &source_id, changes).await;
                        }
                        Err(e) => {
                            session.close();
                            break e;
                        }
                    }
                }
            }
        };

        warn!("AHP source '{source_id}' disconnected (reconnecting in {backoff:?}): {failure:#}");
        if sleep_or_shutdown(backoff, &mut shutdown).await {
            return;
        }
        backoff = (backoff * 2).min(timing.reconnect_max);
    }
}
