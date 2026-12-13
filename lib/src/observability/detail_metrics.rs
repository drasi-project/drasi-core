// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::{ComponentObservations, GraphTelemetry, TelemetryError};
use drasi_contracts::sync::MutexExt;
use metrics::{Counter, Gauge, Histogram};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, Weak},
};

#[derive(Clone, Copy, Debug)]
pub(crate) enum QueryPhase {
    Steady = 0,
    Bootstrap = 1,
}

impl From<super::QueryObservationPhase> for QueryPhase {
    fn from(phase: super::QueryObservationPhase) -> Self {
        match phase {
            super::QueryObservationPhase::Steady => Self::Steady,
            super::QueryObservationPhase::Bootstrap => Self::Bootstrap,
        }
    }
}

impl QueryPhase {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Steady => "steady",
            Self::Bootstrap => "bootstrap",
        }
    }
}

#[derive(Debug)]
pub(crate) struct QueryMetrics {
    pub inputs: [Counter; 2],
    pub results: [Counter; 3],
    pub engine: [Histogram; 2],
    pub commit: [[Histogram; 3]; 2],
    gauges: Mutex<Option<[Gauge; 2]>>,
}

impl QueryMetrics {
    pub(crate) fn new(config: &GraphTelemetry) -> Result<Self, TelemetryError> {
        // INVARIANT: query component
        #[allow(clippy::expect_used)]
        config
            .scope()
            .and_then(super::TelemetryScope::component_id)
            .expect("query component");
        let labels = Vec::new;
        let phase_labels = |phase: QueryPhase| {
            let mut labels = labels();
            labels.push(("phase".into(), phase.label().into()));
            labels
        };
        let phases = [QueryPhase::Steady, QueryPhase::Bootstrap];
        let mut inputs = [Counter::noop(), Counter::noop()];
        let mut engine = [Histogram::noop(), Histogram::noop()];
        let mut commit = std::array::from_fn(|_| std::array::from_fn(|_| Histogram::noop()));
        for phase in phases {
            let index = phase as usize;
            inputs[index] = config
                .register(
                    drasi_contracts::telemetry::metric_names::QUERY_EVENTS_PROCESSED,
                    phase_labels(phase),
                )?
                .counter()?;
            engine[index] = config
                .register(
                    drasi_contracts::telemetry::metric_names::QUERY_ENGINE_DURATION,
                    phase_labels(phase),
                )?
                .histogram()?;
            for (handle, outcome) in commit[index]
                .iter_mut()
                .zip(["success", "error", "cancelled"])
            {
                let mut labels = phase_labels(phase);
                labels.push(("outcome".into(), outcome.into()));
                *handle = config
                    .register(
                        drasi_contracts::telemetry::metric_names::QUERY_COMMIT_DURATION,
                        labels,
                    )?
                    .histogram()?;
            }
        }
        let mut results = [Counter::noop(), Counter::noop(), Counter::noop()];
        for (handle, kind) in results.iter_mut().zip(["add", "update", "delete"]) {
            let mut labels = labels();
            labels.push(("change_kind".into(), kind.into()));
            *handle = config
                .register(
                    drasi_contracts::telemetry::metric_names::QUERY_RESULTS_EMITTED,
                    labels,
                )?
                .counter()?;
        }
        Ok(Self {
            inputs,
            results,
            engine,
            commit,
            gauges: Mutex::new(None),
        })
    }

    // INVARIANT: registered query gauges
    #[allow(clippy::expect_used)]
    pub(crate) fn state(
        &self,
        config: &GraphTelemetry,
        outbox: usize,
        live: usize,
    ) -> Result<(), TelemetryError> {
        if ![
            drasi_contracts::telemetry::metric_names::QUERY_OUTBOX_ENTRIES,
            drasi_contracts::telemetry::metric_names::QUERY_LIVE_RESULTS,
        ]
        .iter()
        .any(|name| config.policy().allows_metric(name))
        {
            return Ok(());
        }
        let mut gauges = self.gauges.lock_checked("telemetry gauges")?;
        if gauges.is_none() {
            let labels = Vec::new;
            *gauges = Some([
                config
                    .register(
                        drasi_contracts::telemetry::metric_names::QUERY_OUTBOX_ENTRIES,
                        labels(),
                    )?
                    .gauge()?,
                config
                    .register(
                        drasi_contracts::telemetry::metric_names::QUERY_LIVE_RESULTS,
                        labels(),
                    )?
                    .gauge()?,
            ]);
        }
        let gauges = gauges.as_ref().expect("registered query gauges");
        gauges[0].set(outbox as f64);
        gauges[1].set(live as f64);
        Ok(())
    }

    pub(crate) fn retire(&self) {
        let gauges = self.gauges.lock_recover();
        if let Some(gauges) = &*gauges {
            for gauge in gauges {
                gauge.set(0.0);
            }
        }
    }
}

#[derive(Debug)]
pub(crate) struct ReactionSubscriptionMetrics {
    owner: Weak<ComponentObservations>,
    rows: Counter,
}

impl ReactionSubscriptionMetrics {
    #[cfg(test)]
    pub(crate) fn new(
        owner: &Arc<ComponentObservations>,
        config: &GraphTelemetry,
        query: &str,
    ) -> Result<Arc<Self>, TelemetryError> {
        config
            .scope()
            .and_then(super::TelemetryScope::component_id)
            .ok_or_else(|| {
                TelemetryError::Invalid("reaction metrics require a component".into())
            })?;
        let labels = vec![("query_id".into(), query.into())];
        Ok(Arc::new(Self {
            owner: Arc::downgrade(owner),
            rows: config
                .register(
                    drasi_contracts::telemetry::metric_names::REACTION_RESULTS_PROCESSED,
                    labels,
                )?
                .counter()?,
        }))
    }

    pub(crate) fn handled(&self, rows: usize, inputs: usize) {
        if let Some(owner) = self.owner.upgrade() {
            owner.update(|| {
                self.rows.increment(rows as u64);
                owner.handled_inputs(inputs);
            });
        }
    }
}

pub(crate) type ReactionSubscriptions = BTreeMap<String, Arc<ReactionSubscriptionMetrics>>;
