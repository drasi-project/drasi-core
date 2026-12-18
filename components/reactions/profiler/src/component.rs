// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The profiler reaction component: the sample window, the report worker and
//! the lifecycle.

use anyhow::{ensure, Result};
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{
    ComponentDescriptor, DeliveryFailure, InputEnvelope, QueryChangeCodec, ReactionCompletion,
};
use drasi_plugin_sdk::lifecycle::{
    nothing_to_do, ActivationScope, LifecycleError, LifecycleResult, PauseContext, ResumeContext,
    StartContext, StopContext,
};
use drasi_plugin_sdk::log;
use drasi_plugin_sdk::types::profiling::{timestamp_ns, ProfilingMetadata};
use drasi_plugin_sdk::{PluginComponent, PluginReaction};
use std::{collections::VecDeque, sync::Arc, time::Duration};
use tokio::sync::Mutex;

use crate::config::ProfilerReactionConfig;

/// The `log` target of every profiling report. Loaded as a library, the
/// SDK forwards these records to the host's logger.
pub const REPORT_TARGET: &str = "drasi.profiler";

#[derive(Default)]
struct Samples {
    values: VecDeque<ProfilingMetadata>,
    capacity: usize,
}

impl Samples {
    fn new(capacity: usize) -> Self {
        Self {
            values: VecDeque::with_capacity(capacity),
            capacity,
        }
    }

    fn push(&mut self, value: ProfilingMetadata) {
        self.values.push_back(value);
        if self.values.len() > self.capacity {
            self.values.pop_front();
        }
    }

    fn metric(
        &self,
        name: &str,
        value: impl Fn(&ProfilingMetadata) -> Option<u64>,
    ) -> Option<String> {
        let mut values: Vec<_> = self.values.iter().filter_map(value).collect();
        if values.is_empty() {
            return None;
        }
        values.sort_unstable();
        let percentile = |fraction: f64| {
            let index = (fraction * (values.len() - 1) as f64).round() as usize;
            values[index]
        };
        let mean = values.iter().map(|value| *value as f64).sum::<f64>() / values.len() as f64;
        Some(format!(
            "{name}: count={} mean_ns={mean:.0} min_ns={} max_ns={} p50_ns={} p95_ns={} p99_ns={}",
            values.len(),
            values[0],
            values[values.len() - 1],
            percentile(0.50),
            percentile(0.95),
            percentile(0.99),
        ))
    }

    /// Logs one report. The report worker runs outside the component's
    /// telemetry scope, so each record names the component.
    fn report(&self, component: &str) {
        if self.values.is_empty() {
            log::info!(target: REPORT_TARGET, "[{component}] no profiling data collected");
            return;
        }
        for line in [
            self.metric(
                "source_to_query",
                ProfilingMetadata::elapsed_source_to_query,
            ),
            self.metric(
                "query_processing",
                ProfilingMetadata::elapsed_query_processing,
            ),
            self.metric(
                "query_to_reaction",
                ProfilingMetadata::elapsed_query_to_reaction,
            ),
            self.metric(
                "reaction_processing",
                ProfilingMetadata::elapsed_reaction_processing,
            ),
            self.metric("total", ProfilingMetadata::elapsed_total),
        ]
        .into_iter()
        .flatten()
        {
            log::info!(target: REPORT_TARGET, "[{component}] {line}");
        }
    }
}

/// Keeps a bounded window of profiling samples and reports their latencies
/// from a worker it owns while started.
pub(super) struct ProfilerReaction {
    descriptor: ComponentDescriptor,
    config: ProfilerReactionConfig,
    samples: Arc<Mutex<Samples>>,
    activation: Option<ActivationScope>,
}

impl ProfilerReaction {
    pub(super) fn new(descriptor: ComponentDescriptor, config: ProfilerReactionConfig) -> Self {
        Self {
            descriptor,
            samples: Arc::new(Mutex::new(Samples::new(config.window_size))),
            config,
            activation: None,
        }
    }
}

#[async_trait]
impl PluginComponent for ProfilerReaction {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    fn configuration(&self) -> Result<serde_json::Value> {
        Ok(serde_json::to_value(&self.config)?)
    }
    // Construction checked the configuration; nothing runs before Start.
    drasi_plugin_sdk::passive_lifecycle!(initialize);
    /// Starts the report worker. A pre-cancelled Start starts nothing and
    /// leaves the reaction startable.
    async fn start(&mut self, ctx: &mut StartContext) -> LifecycleResult {
        if ctx.cancellation().is_cancelled() {
            return Err(LifecycleError::cancelled());
        }
        Ok(self.start_activation(ctx)?)
    }
    /// Pauses the report worker; the host stops calling `handle` while
    /// paused.
    async fn pause(&mut self, ctx: &PauseContext) -> LifecycleResult {
        match &self.activation {
            Some(activation) => activation.pause(ctx).await,
            None => nothing_to_do(),
        }
    }
    async fn resume(&mut self, _ctx: &ResumeContext) -> LifecycleResult {
        if let Some(activation) = &self.activation {
            activation.resume();
        }
        nothing_to_do()
    }
    /// Stops and joins the report worker; on expiry the worker is kept for
    /// the next Stop. The worker reports nothing at Stop.
    async fn stop(&mut self, ctx: &StopContext) -> LifecycleResult {
        if let Some(activation) = &mut self.activation {
            activation.stop(ctx).await?;
        }
        self.activation = None;
        nothing_to_do()
    }
    // The samples live in memory only: Erase removes nothing.
    drasi_plugin_sdk::passive_lifecycle!(dispose);
}

impl ProfilerReaction {
    fn start_activation(&mut self, ctx: &StartContext) -> Result<()> {
        ensure!(
            self.activation.is_none(),
            "profiler reaction already started"
        );
        let mut activation = ctx.activation_scope();
        // The worker never fails: `ActivationScope::stop` would report a
        // worker error as a Stop failure.
        let mut gate = activation.gate();
        let samples = self.samples.clone();
        let component = self.descriptor.id().to_string();
        let interval = Duration::from_millis(self.config.report_interval_ms);
        activation.spawn(async move {
            let mut reports = tokio::time::interval(interval);
            reports.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            reports.tick().await;
            while gate.wait_running().await {
                tokio::select! {
                    _ = gate.pause_requested() => {}
                    _ = reports.tick() => samples.lock().await.report(&component),
                }
            }
            Ok(())
        });
        self.activation = Some(activation);
        Ok(())
    }
}

#[async_trait]
impl PluginReaction for ProfilerReaction {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }

    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
        ensure!(
            self.activation.is_some(),
            "profiler reaction is not running"
        );
        ensure!(input.port.as_str() == "in", "unknown profiler input port");
        // An envelope without query output metadata never gains it.
        let metadata =
            QueryChangeCodec::metadata(&input.envelope).map_err(DeliveryFailure::permanent)?;
        if let Some(mut profiling) = metadata.profiling {
            let received = timestamp_ns();
            profiling.reaction_receive_ns = Some(received);
            profiling.reaction_complete_ns = Some(timestamp_ns());
            self.samples.lock().await.push(profiling);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiling_samples_are_bounded_and_report_latencies() {
        let mut samples = Samples::new(1);
        for offset in [0, 10] {
            samples.push(ProfilingMetadata {
                source_receive_ns: Some(offset),
                source_send_ns: Some(1 + offset),
                query_receive_ns: Some(2 + offset),
                query_core_call_ns: Some(3 + offset),
                query_core_return_ns: Some(4 + offset),
                query_send_ns: Some(5 + offset),
                reaction_receive_ns: Some(6 + offset),
                reaction_complete_ns: Some(7 + offset),
                ..Default::default()
            });
        }
        assert_eq!(samples.values.len(), 1);
        assert!(samples
            .metric("total", ProfilingMetadata::elapsed_total)
            .is_some());
    }
}
