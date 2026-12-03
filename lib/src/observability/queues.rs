// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::{GraphTelemetry, TelemetryError};
use drasi_contracts::sync::MutexExt;
use metrics::{Counter, Gauge};
use std::sync::{Arc, Mutex, Weak};

/// Optional physical-owner observations, independent of per-edge inspection.
/// Providers update this at their existing serialized mutation boundaries.
#[derive(Debug, Default)]
pub struct QueueObservations {
    state: Mutex<State>,
}

#[derive(Debug)]
struct State {
    known: bool,
    depth: usize,
    peak: usize,
    binding: Weak<QueueBinding>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            known: true,
            depth: 0,
            peak: 0,
            binding: Weak::new(),
        }
    }
}

#[derive(Debug)]
pub(crate) struct QueueBinding {
    owner: Weak<QueueObservations>,
    identity: (String, String, String),
    depth: Gauge,
    peak: Gauge,
    blocked: Counter,
    drops: Counter,
}

impl QueueObservations {
    pub(crate) fn unknown() -> Self {
        Self {
            state: Mutex::new(State {
                known: false,
                ..Default::default()
            }),
        }
    }
    pub(crate) fn bind(
        self: &Arc<Self>,
        telemetry: &GraphTelemetry,
        queue_id: &str,
    ) -> Result<Option<Arc<QueueBinding>>, TelemetryError> {
        let Some(scope) = telemetry.scope() else {
            return Ok(None);
        };
        if !telemetry.policy().metrics_enabled() {
            return Ok(None);
        }
        let identity = (
            scope.instance_id().to_owned(),
            scope.graph_id().to_owned(),
            queue_id.to_owned(),
        );
        let mut state = self.state.lock_checked("telemetry queues")?;
        if let Some(binding) = state.binding.upgrade() {
            if binding.identity != identity {
                return Err(TelemetryError::Invalid(
                    "one physical queue cannot have conflicting telemetry identities".into(),
                ));
            }
            return Ok(Some(binding));
        }
        let metric = |name| telemetry.register(name, vec![("queue_id".into(), queue_id.into())]);
        let binding = Arc::new(QueueBinding {
            owner: Arc::downgrade(self),
            identity,
            depth: metric("drasi.queue.depth")?.gauge()?,
            peak: metric("drasi.queue.depth_max")?.gauge()?,
            blocked: metric("drasi.queue.blocked_enqueues")?.counter()?,
            drops: metric("drasi.queue.drops")?.counter()?,
        });
        state.peak = state.depth;
        if state.known {
            binding.depth.set(state.depth as f64);
            binding.peak.set(state.peak as f64);
        }
        state.binding = Arc::downgrade(&binding);
        Ok(Some(binding))
    }

    fn update(&self, work: impl FnOnce(&mut State)) {
        let mut state = self.state.lock().unwrap_or_else(|error| {
            log::error!("Physical queue telemetry state poisoned: {error}");
            error.into_inner()
        });
        work(&mut state);
    }

    /// Known pending obligations, not retained history or page-cache occupancy.
    pub fn set_depth(&self, depth: usize) {
        self.update(|state| {
            state.known = true;
            state.depth = depth;
            state.peak = state.peak.max(depth);
            if let Some(binding) = state.binding.upgrade() {
                binding.depth.set(depth as f64);
                binding.peak.set(state.peak as f64);
            }
        });
    }

    pub(crate) fn enqueued(&self) {
        self.update(|state| {
            state.depth += 1;
            state.peak = state.peak.max(state.depth);
            if let Some(binding) = state.binding.upgrade() {
                binding.depth.set(state.depth as f64);
                binding.peak.set(state.peak as f64);
            }
        });
    }

    pub(crate) fn dequeued(&self, discarded: usize) {
        self.update(|state| {
            let count = discarded.max(1);
            state.depth = state.depth.saturating_sub(count);
            if let Some(binding) = state.binding.upgrade() {
                binding.depth.set(state.depth as f64);
                binding.drops.increment(discarded as u64);
            }
        });
    }

    pub fn blocked(&self) {
        self.update(|state| {
            if let Some(binding) = state.binding.upgrade() {
                binding.blocked.increment(1);
            }
        });
    }

    pub fn discarded(&self, count: usize) {
        if count == 0 {
            return;
        }
        self.update(|state| {
            if let Some(binding) = state.binding.upgrade() {
                binding.drops.increment(count as u64);
            }
        });
    }
}

impl Drop for QueueBinding {
    fn drop(&mut self) {
        if let Some(owner) = self.owner.upgrade() {
            let state = owner.state.lock().unwrap_or_else(|error| {
                log::error!("Revoking poisoned queue telemetry: {error}");
                error.into_inner()
            });
            if !std::ptr::eq(state.binding.as_ptr(), self) {
                return;
            }
            self.depth.set(0.0);
            self.peak.set(0.0);
            return;
        }
        self.depth.set(0.0);
        self.peak.set(0.0);
    }
}

pub(crate) fn pending_depth(head: u64, oldest: Option<u64>, progress: u64) -> usize {
    oldest.map_or(0, |oldest| {
        head.saturating_sub(oldest.saturating_sub(1).max(progress)) as usize
    })
}

pub(crate) fn discarded_pending(oldest: Option<u64>, retain_from: u64, progress: u64) -> usize {
    oldest.map_or(0, |oldest| {
        retain_from.saturating_sub(oldest.max(progress.saturating_add(1))) as usize
    })
}

#[cfg(test)]
mod tests;
