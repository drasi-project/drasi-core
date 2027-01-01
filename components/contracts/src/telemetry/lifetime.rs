// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::{Result, TelemetryError};
use crate::sync::{MutexExt, RwLockExt};
use std::{
    cell::Cell,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, OnceLock, RwLock, Weak,
    },
    time::Instant,
};

/// The lifetime of a telemetry binding, which retires once.
///
/// A component can have two objects for a time: the active one, and one beside it that is
/// prepared or kept. Each has a lifetime, and both count. But a gauge shows what the active
/// object says, so the gauges of the one beside it remember what they are given and write
/// nothing.
///
/// Updates, a change of the place and retirement are linearized; callers never hold this
/// across an await.
#[derive(Debug, Clone)]
pub struct TelemetryLifetime(Arc<Lifetime>);

/// Where the object of a lifetime stands in its component.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Place {
    /// It is the active object.
    InFront,
    /// It is beside the active object.
    Beside,
    /// It is gone, and counts no more.
    Retired,
}

#[derive(Debug)]
struct Lifetime {
    place: RwLock<Place>,
    retirements: Mutex<Vec<Weak<dyn TelemetryRetirement>>>,
}

pub(super) trait TelemetryRetirement: std::fmt::Debug + Send + Sync {
    /// The object goes from one place to another, and no update comes meanwhile.
    fn moves(&self, from: Place, to: Place);
}

impl Lifetime {
    fn new(place: Place) -> Arc<Self> {
        Arc::new(Self {
            place: RwLock::new(place),
            retirements: Mutex::new(Vec::new()),
        })
    }

    /// Returns whether the object went there: it was elsewhere, and it is not gone. `then` gets
    /// the place where it was.
    fn goes(&self, to: Place, then: impl FnOnce(Place)) -> Result<bool> {
        let mut place = self.place.write_checked("telemetry place")?;
        let from = *place;
        if from == to || from == Place::Retired {
            return Ok(false);
        }
        *place = to;
        let mut listeners = self.retirements.lock_checked("telemetry retirements")?;
        listeners.retain(|listener| {
            let listener = listener.upgrade();
            if let Some(listener) = &listener {
                listener.moves(from, to);
            }
            listener.is_some() && to != Place::Retired
        });
        drop(listeners);
        then(from);
        Ok(true)
    }
}

impl TelemetryRetirement for Lifetime {
    fn moves(&self, _: Place, to: Place) {
        if let Err(error) = self.goes(to, |_| {}) {
            log::error!("Moving a child telemetry binding: {error}");
        }
    }
}

impl Default for TelemetryLifetime {
    fn default() -> Self {
        Self(Lifetime::new(Place::InFront))
    }
}

impl TelemetryLifetime {
    /// Returns the lifetime of an object that is built beside the active one of its
    /// component: its gauges write nothing until [`Self::comes_forward`].
    pub fn beside() -> Self {
        Self(Lifetime::new(Place::Beside))
    }

    /// Another object becomes the active one of the component: the gauges of this one write
    /// 0, and only remember what they are given from here on.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Poisoned`] if a lock was poisoned.
    pub fn steps_back(&self) -> Result<()> {
        self.0.goes(Place::Beside, |_| {}).map(drop)
    }

    /// The object becomes the active one of its component: its gauges write what they were
    /// given last, or 0. Call it after [`Self::steps_back`] of the one before it.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Poisoned`] if a lock was poisoned.
    pub fn comes_forward(&self) -> Result<()> {
        self.0.goes(Place::InFront, |_| {}).map(drop)
    }

    /// Runs `work` while the lifetime is active, excluding retirement.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Retired`] after retirement, or the error of
    /// `work`.
    pub fn with_active<T>(&self, work: impl FnOnce() -> Result<T>) -> Result<T> {
        self.with_place(|_| work())
    }

    /// As [`Self::with_active`], and `work` gets the place of the object, which stays so long.
    pub(super) fn with_place<T>(&self, work: impl FnOnce(Place) -> Result<T>) -> Result<T> {
        let place = self.0.place.read_checked("telemetry place")?;
        match *place {
            Place::Retired => Err(TelemetryError::Retired),
            place => work(place),
        }
    }

    /// Returns whether the lifetime is still active.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Poisoned`] if its lock was poisoned.
    pub fn is_active(&self) -> Result<bool> {
        Ok(*self.0.place.read_checked("telemetry place")? != Place::Retired)
    }

    /// Returns a child lifetime that has the place of this one and retires with it.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Retired`] after retirement or
    /// [`TelemetryError::Capacity`] when too many children are registered.
    pub fn child(&self) -> Result<Self> {
        self.with_place(|place| {
            let child = Lifetime::new(place);
            let listener: Arc<dyn TelemetryRetirement> = child.clone();
            self.on_retire(Arc::downgrade(&listener))?;
            Ok(Self(child))
        })
    }

    /// Retires the lifetime and its children while late writers are excluded; returns
    /// whether this call retired it. `retire` (final gauge resets) runs for an active object
    /// only: one beside it has written nothing.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Poisoned`] if a lock was poisoned.
    pub fn revoke(&self, retire: impl FnOnce()) -> Result<bool> {
        self.0.goes(Place::Retired, |from| {
            if from == Place::InFront {
                retire();
            }
        })
    }

    pub(super) fn on_retire(&self, listener: Weak<dyn TelemetryRetirement>) -> Result<()> {
        let mut listeners = self.0.retirements.lock_checked("telemetry retirements")?;
        listeners.retain(|listener| listener.strong_count() != 0);
        if listeners.len() >= 16_384 {
            return Err(TelemetryError::Capacity("telemetry retirement listeners"));
        }
        listeners.push(listener);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parent_revocation_retires_children_without_retaining_replaced_generations() {
        let parent = TelemetryLifetime::default();
        let child = parent.child().unwrap();
        assert!(child.is_active().unwrap());
        assert!(parent.revoke(|| {}).unwrap());
        assert!(!child.is_active().unwrap());
        assert!(matches!(parent.child(), Err(TelemetryError::Retired)));
        assert!(matches!(
            child.with_active(|| Ok(())),
            Err(TelemetryError::Retired)
        ));
        let parent = TelemetryLifetime::default();
        for _ in 0..20_000 {
            drop(parent.child().unwrap());
        }
        assert!(parent.child().unwrap().is_active().unwrap());
        assert!(parent.0.retirements.lock().unwrap().len() <= 1);
    }
}

/// Why telemetry records were lost.
#[derive(Debug, Clone, Copy)]
#[repr(usize)]
pub enum TelemetryLoss {
    /// A buffer was full.
    Full,
    /// A record was invalid.
    Invalid,
    /// The binding was closed.
    Closed,
    /// Shutdown timed out before records were exported.
    ShutdownTimeout,
    /// A record could not be captured.
    Capture,
    /// A metric update could not be recorded.
    Metric,
    /// A record had no component attribution.
    Unattributed,
    /// The exporter failed.
    Exporter,
}

impl TelemetryLoss {
    /// Returns the reason as a label value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Invalid => "invalid",
            Self::Closed => "closed",
            Self::ShutdownTimeout => "shutdown_timeout",
            Self::Capture => "capture",
            Self::Metric => "metric",
            Self::Unattributed => "unattributed",
            Self::Exporter => "exporter",
        }
    }
}

/// Counts of lost telemetry records, by reason.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TelemetryLossSnapshot {
    /// Records lost to full buffers.
    pub full: u64,
    /// Invalid records.
    pub invalid: u64,
    /// Records sent to a closed binding.
    pub closed: u64,
    /// Records lost to a shutdown timeout.
    pub shutdown_timeout: u64,
    /// Records that could not be captured.
    pub capture: u64,
    /// Metric updates that could not be recorded.
    pub metric: u64,
    /// Records without component attribution.
    pub unattributed: u64,
    /// Records the exporter failed to export.
    pub exporter: u64,
}

struct Diagnostics {
    counts: [AtomicU64; 8],
    reported: [AtomicU64; 8],
}

/// Shared counters of lost telemetry records.
#[derive(Clone)]
pub struct TelemetryDiagnostics(Arc<Diagnostics>);

impl Default for TelemetryDiagnostics {
    fn default() -> Self {
        Self(Arc::new(Diagnostics {
            counts: std::array::from_fn(|_| AtomicU64::new(0)),
            reported: std::array::from_fn(|_| AtomicU64::new(u64::MAX)),
        }))
    }
}

impl std::fmt::Debug for TelemetryDiagnostics {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.snapshot().fmt(formatter)
    }
}

thread_local! {
    static REPORTING: Cell<bool> = const { Cell::new(false) };
}

impl TelemetryDiagnostics {
    /// Counts one lost record.
    pub fn record(&self, reason: TelemetryLoss) {
        self.record_many(reason, 1);
    }

    /// Counts lost records, logging a warning at most once a second per reason.
    pub fn record_many(&self, reason: TelemetryLoss, count: u64) {
        if count == 0 {
            return;
        }
        let slot = reason as usize;
        let total = self.0.counts[slot]
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                Some(value.saturating_add(count))
            })
            .unwrap_or_else(|value| value)
            .saturating_add(count);
        if REPORTING.with(Cell::get) {
            return;
        }
        static START: OnceLock<Instant> = OnceLock::new();
        let now = START.get_or_init(Instant::now).elapsed().as_secs();
        let last = self.0.reported[slot].load(Ordering::Relaxed);
        if (last != u64::MAX && now.saturating_sub(last) < 1)
            || self.0.reported[slot]
                .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
                .is_err()
        {
            return;
        }
        struct Reporting;
        impl Drop for Reporting {
            fn drop(&mut self) {
                REPORTING.with(|reporting| reporting.set(false));
            }
        }
        REPORTING.with(|reporting| reporting.set(true));
        let _reporting = Reporting;
        log::warn!(
            target: "drasi::telemetry_loss",
            "Telemetry records rejected: reason={}, total={total}",
            reason.as_str()
        );
    }

    /// Returns the current counts.
    pub fn snapshot(&self) -> TelemetryLossSnapshot {
        let values: [u64; 8] =
            std::array::from_fn(|index| self.0.counts[index].load(Ordering::Relaxed));
        TelemetryLossSnapshot {
            full: values[0],
            invalid: values[1],
            closed: values[2],
            shutdown_timeout: values[3],
            capture: values[4],
            metric: values[5],
            unattributed: values[6],
            exporter: values[7],
        }
    }
}
