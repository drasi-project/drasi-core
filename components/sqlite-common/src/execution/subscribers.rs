// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a coordinated journal source's subscribers read: a late
//! subscriber's snapshot and a returning subscriber's catch-up.
//!
//! A journal source holds its database file under an exclusive lock while it
//! runs, so these reads go through its worker on a lane of their own, which
//! the worker serves even while its live output waits. They never move the
//! live replay, so the other subscribers are not delayed. While the source is
//! not running, the reader holds the coordinator's gate and reads the file
//! directly; the source starts once the gate is free.

use super::journal::{self, JournalRecord};
use anyhow::{Context, Result};
use drasi_contracts::{
    BootstrapLabels, ChangeEnvelope, ComponentId, SourceTransactionLimits, StreamId,
};
use std::{collections::VecDeque, path::PathBuf, time::Duration};
use tokio::sync::{mpsc, oneshot, watch, OwnedMutexGuard};
use uuid::Uuid;

/// One read a subscriber asks of the running worker.
pub enum JournalRead {
    /// A snapshot of the captured tables on the worker's own connection, at
    /// the journal head. Answers the journal's `(epoch, head)`.
    Snapshot {
        labels: Option<BootstrapLabels>,
        outputs: mpsc::Sender<ChangeEnvelope>,
        shutdown: watch::Receiver<bool>,
        response: oneshot::Sender<Result<(Uuid, u64)>>,
    },
    /// Keep the records after `after` until released. Answers `None` when
    /// they are no longer retained in that journal.
    Hold {
        epoch: Uuid,
        after: u64,
        response: oneshot::Sender<Result<Option<Held>>>,
    },
    /// The retained records after `after`, through `through`.
    Page {
        after: u64,
        through: u64,
        response: oneshot::Sender<Result<Vec<JournalRecord>>>,
    },
    Release {
        hold: u64,
    },
}

/// A granted hold: its identifier and the journal head when it was taken.
#[derive(Clone, Copy, Debug)]
pub struct Held {
    pub id: u64,
    pub head: u64,
}

/// The running worker's read lane, shared by a coordinated source and the
/// providers of its subscribers. Empty while no worker runs.
pub struct LiveJournal {
    lane: watch::Sender<Option<mpsc::UnboundedSender<JournalRead>>>,
}

impl Default for LiveJournal {
    fn default() -> Self {
        Self {
            lane: watch::channel(None).0,
        }
    }
}

impl LiveJournal {
    pub(crate) fn publish(&self, lane: mpsc::UnboundedSender<JournalRead>) {
        self.lane.send_replace(Some(lane));
    }

    pub(crate) fn withdraw(&self) {
        self.lane.send_replace(None);
    }

    /// The running worker's lane, if a worker runs.
    pub fn current(&self) -> Option<mpsc::UnboundedSender<JournalRead>> {
        self.lane
            .borrow()
            .as_ref()
            .filter(|lane| !lane.is_closed())
            .cloned()
    }
}

/// Releases a hold when dropped.
struct HoldGuard {
    lane: mpsc::UnboundedSender<JournalRead>,
    id: u64,
}

impl Drop for HoldGuard {
    fn drop(&mut self) {
        let _ = self.lane.send(JournalRead::Release { hold: self.id });
    }
}

enum Reader {
    Live {
        lane: mpsc::UnboundedSender<JournalRead>,
        _hold: HoldGuard,
    },
    Direct {
        connection: Option<rusqlite::Connection>,
        _lease: OwnedMutexGuard<()>,
    },
}

/// Where a catch-up reads from.
pub enum Route {
    Live(mpsc::UnboundedSender<JournalRead>),
    Direct {
        path: PathBuf,
        busy: Duration,
        lease: OwnedMutexGuard<()>,
    },
}

/// One returning subscriber's catch-up: the journal records after its saved
/// position, up to the head when the catch-up began, read separately from
/// the live replay.
pub struct CatchUp {
    reader: Reader,
    source: ComponentId,
    stream: StreamId,
    epoch: Uuid,
    after: u64,
    head: u64,
    limits: SourceTransactionLimits,
    buffered: VecDeque<JournalRecord>,
}

async fn ask<T>(
    lane: &mpsc::UnboundedSender<JournalRead>,
    read: impl FnOnce(oneshot::Sender<Result<T>>) -> JournalRead,
) -> Result<T> {
    let (response, answer) = oneshot::channel();
    lane.send(read(response))
        .map_err(|_| anyhow::anyhow!("SQLite source stopped"))?;
    answer.await.context("SQLite source stopped")?
}

impl CatchUp {
    /// Begin a catch-up after `(epoch, after)`. `None` when the journal no
    /// longer retains every record after it.
    pub async fn open(
        route: Route,
        source: ComponentId,
        stream: StreamId,
        limits: SourceTransactionLimits,
        epoch: Uuid,
        after: u64,
    ) -> Result<Option<Self>> {
        let (reader, head) = match route {
            Route::Live(lane) => {
                let Some(held) = ask(&lane, |response| JournalRead::Hold {
                    epoch,
                    after,
                    response,
                })
                .await?
                else {
                    return Ok(None);
                };
                let hold = HoldGuard {
                    lane: lane.clone(),
                    id: held.id,
                };
                (Reader::Live { lane, _hold: hold }, held.head)
            }
            Route::Direct { path, busy, lease } => {
                let (connection, retained) = tokio::task::spawn_blocking(move || {
                    let connection = rusqlite::Connection::open_with_flags(
                        &path,
                        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                            | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
                    )
                    .context("SQLite catch-up could not open the database file")?;
                    connection.busy_timeout(busy)?;
                    let retained = journal::retained(&connection)?;
                    Ok::<_, anyhow::Error>((connection, retained))
                })
                .await
                .context("SQLite catch-up reader failed")??;
                let Some((current, retired, head)) = retained else {
                    return Ok(None);
                };
                if current != epoch || after < retired || after > head {
                    return Ok(None);
                }
                (
                    Reader::Direct {
                        connection: Some(connection),
                        _lease: lease,
                    },
                    head,
                )
            }
        };
        Ok(Some(Self {
            reader,
            source,
            stream,
            epoch,
            after,
            head,
            limits,
            buffered: VecDeque::new(),
        }))
    }

    /// The journal position the catch-up reads through.
    pub fn head(&self) -> u64 {
        self.head
    }

    pub fn epoch(&self) -> Uuid {
        self.epoch
    }

    /// The next record as the envelope the live replay sends for it.
    pub async fn next(&mut self) -> Result<Option<ChangeEnvelope>> {
        if self.buffered.is_empty() && self.after < self.head {
            let (after, through) = (self.after, self.head);
            let page = match &mut self.reader {
                Reader::Live { lane, .. } => {
                    ask(lane, |response| JournalRead::Page {
                        after,
                        through,
                        response,
                    })
                    .await?
                }
                Reader::Direct { connection, .. } => {
                    let held = connection.take().context("SQLite catch-up reader failed")?;
                    let (source, epoch, limits) = (self.source.clone(), self.epoch, self.limits);
                    let (held, page) = tokio::task::spawn_blocking(move || {
                        let page = journal::page(&held, &source, epoch, after, through, limits);
                        (held, page)
                    })
                    .await
                    .context("SQLite catch-up reader failed")?;
                    *connection = Some(held);
                    page?
                }
            };
            anyhow::ensure!(
                !page.is_empty(),
                drasi_contracts::SourceFailure::PositionUnavailable(format!(
                    "SQLite journal no longer retains record {}",
                    after + 1
                ))
            );
            self.buffered.extend(page);
        }
        let Some(record) = self.buffered.pop_front() else {
            return Ok(None);
        };
        anyhow::ensure!(
            record.sequence == self.after + 1,
            "SQLite catch-up sequence has a gap"
        );
        self.after = record.sequence;
        Ok(Some(record.transaction.into_replay_envelope(
            self.stream.clone(),
            record.sequence,
            record.sequence,
            record.timestamp,
        )?))
    }
}
