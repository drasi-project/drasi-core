// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The counter component: a pull source with no workers of its own.

use crate::config::CounterSourceConfig;
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{
    ComponentDescriptor, ContextEntry, ContextValue, GraphChangeCodec, OutputEnvelope, PortId,
};
use drasi_plugin_sdk::lifecycle::{
    ApplyContext, ApplyError, Assessment, LifecycleError, LifecycleResult, PauseContext,
    ResumeContext, StartContext, StopContext, UpdateBoundary,
};
use drasi_plugin_sdk::types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use drasi_plugin_sdk::update_planning::{self, BoundaryPlanner};
use drasi_plugin_sdk::{
    wire::ApplyUpdateRequest, wire::UpdateRequest, ControlMessage, ControlNotification,
    ControlSender, PluginComponent, PluginControlHandler, PluginManagement, PluginSource,
};
use std::{sync::Arc, time::Duration};
use tokio::sync::watch;

#[cfg(test)]
mod tests;

/// Assesses an update without side effects: `intervalMs` applies in place,
/// and the live counter takes no other change.
pub(super) fn assess(request: &UpdateRequest) -> anyhow::Result<Assessment> {
    let (current, proposed) = update_planning::configurations(request, |value| {
        CounterSourceConfig::parse(value.clone())
    })?;
    Ok(plan(&current, &proposed))
}

fn plan(current: &CounterSourceConfig, proposed: &CounterSourceConfig) -> Assessment {
    let mut retimed = current.clone();
    retimed.interval_ms = proposed.interval_ms;
    if &retimed != proposed {
        return Assessment::unsupported(
            "a live counter applies intervalMs only; other changes build a new counter",
        );
    }
    let mut planner = BoundaryPlanner::default();
    planner.field(
        "intervalMs",
        current.interval_ms != proposed.interval_ms,
        UpdateBoundary::Pause,
    );
    planner.assessment()
}

pub(super) struct CounterSource {
    descriptor: ComponentDescriptor,
    configuration: CounterSourceConfig,
    /// Held by the `drasi.counter.pause` control, released by
    /// `drasi.counter.resume`.
    held: watch::Receiver<bool>,
    /// Counter values emitted by this object: the next value's index.
    emitted: u64,
    /// The last transport sequence on `out`.
    sequence: u64,
    running: bool,
    /// The Host paused the running counter.
    paused: bool,
}

/// The handler of the counter's custom controls.
pub(super) struct CounterControl(watch::Sender<bool>);

impl CounterSource {
    pub(super) fn new(
        descriptor: ComponentDescriptor,
        configuration: serde_json::Value,
    ) -> anyhow::Result<(Self, CounterControl)> {
        let configuration = CounterSourceConfig::parse(configuration)?;
        let (sender, held) = watch::channel(configuration.paused);
        Ok((
            Self {
                descriptor,
                configuration,
                held,
                emitted: 0,
                sequence: 0,
                running: false,
                paused: false,
            },
            CounterControl(sender),
        ))
    }
}

#[async_trait]
impl PluginComponent for CounterSource {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::to_value(&self.configuration)?)
    }
    fn management(&mut self) -> Option<&mut dyn PluginManagement> {
        Some(self)
    }
    // Construction validated the configuration; there is nothing to prepare.
    drasi_plugin_sdk::passive_lifecycle!(initialize);
    /// Continues the numbering `out` carried in this process, so a recreated
    /// counter emits above the Host's floor.
    async fn start(&mut self, ctx: &mut StartContext) -> LifecycleResult {
        if ctx.cancellation().is_cancelled() {
            return Err(LifecycleError::cancelled());
        }
        if self.running {
            return Err(LifecycleError::terminal(anyhow::anyhow!(
                "counter already started"
            )));
        }
        if let Some(floor) = ctx.output_sequence_floors().get(&PortId::output()) {
            self.sequence = self.sequence.max(*floor);
        }
        self.running = true;
        self.paused = false;
        Ok(())
    }
    /// The Host pulls `next` and does not call it while paused; the counter
    /// has no worker to gate, so Pause only records the boundary that an
    /// in-place update needs.
    async fn pause(&mut self, _ctx: &PauseContext) -> LifecycleResult {
        self.paused = self.running;
        Ok(())
    }
    async fn resume(&mut self, _ctx: &ResumeContext) -> LifecycleResult {
        self.paused = false;
        Ok(())
    }
    async fn stop(&mut self, _ctx: &StopContext) -> LifecycleResult {
        self.running = false;
        self.paused = false;
        Ok(())
    }
    // The counter owns no state: a preserving and an erasing dispose are the
    // same no-op and repeat safely.
    drasi_plugin_sdk::passive_lifecycle!(dispose);
}

#[async_trait]
impl PluginManagement for CounterSource {
    fn assess(&self, request: &UpdateRequest) -> anyhow::Result<Assessment> {
        assess(request)
    }
    /// Applies an `intervalMs` change inside a completed Pause or to a
    /// stopped counter, keeping the emitted count, the next value and the
    /// sequence.
    async fn apply(
        &mut self,
        ctx: &ApplyContext,
        update: &ApplyUpdateRequest,
    ) -> Result<(), ApplyError> {
        if &update.request.current.id != self.descriptor.id() {
            return Err(ApplyError::refused("the update names another component"));
        }
        let (current, proposed) = update_planning::configurations(&update.request, |value| {
            CounterSourceConfig::parse(value.clone())
        })
        .map_err(ApplyError::refused)?;
        update_planning::confirm_update(update, "counter", current == self.configuration, || {
            Ok(plan(&current, &proposed))
        })?;
        update_planning::instance_boundary(ctx.boundary(), "counter", self.running, self.paused)?;
        self.configuration = proposed;
        Ok(())
    }
}

#[async_trait]
impl PluginSource for CounterSource {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        anyhow::ensure!(self.running, "counter is not running");
        if self.emitted == self.configuration.count {
            return Ok(None);
        }
        while *self.held.borrow_and_update() {
            self.held.changed().await?;
        }
        if self.configuration.interval_ms > 0 {
            tokio::time::sleep(Duration::from_millis(self.configuration.interval_ms)).await;
        }
        let value = i64::try_from(
            i128::from(self.configuration.start)
                + i128::from(self.configuration.step) * i128::from(self.emitted),
        )?;
        let index = self
            .emitted
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("counter index exhausted"))?;
        let sequence = self
            .sequence
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("counter sequence exhausted"))?;
        let mut properties = ElementPropertyMap::new();
        properties.insert("value", ElementValue::Integer(value));
        let mut envelope = GraphChangeCodec::encode_change(
            SourceChange::Insert {
                element: Element::Node {
                    metadata: ElementMetadata {
                        reference: ElementReference::new(
                            self.descriptor.id().as_str(),
                            &index.to_string(),
                        ),
                        labels: Arc::from([Arc::from("Counter")]),
                        effective_from: index,
                    },
                    properties,
                },
            },
            self.configuration.stream.clone(),
            sequence,
            None,
        )?;
        envelope.append_annotation(ContextEntry::try_new(
            self.descriptor.id().clone(),
            "drasi.standard.counter.volatile",
            ContextValue::Bool(true),
        )?)?;
        self.emitted = index;
        self.sequence = sequence;
        Ok(Some(OutputEnvelope {
            execution_context: Default::default(),
            port: PortId::output(),
            envelope,
        }))
    }
}

#[async_trait]
impl PluginControlHandler for CounterControl {
    async fn on_message(
        &self,
        message: ControlMessage,
        _control: ControlSender,
    ) -> anyhow::Result<()> {
        match message.notification {
            ControlNotification::Custom { kind, payload } => {
                anyhow::ensure!(payload.is_null(), "counter control payload must be null");
                match kind.as_str() {
                    "drasi.counter.pause" => self.0.send_replace(true),
                    "drasi.counter.resume" => self.0.send_replace(false),
                    _ => anyhow::bail!("unsupported counter control notification {kind}"),
                };
            }
            // Peer status is advisory; it does not change explicit counter pause.
            ControlNotification::Ready
            | ControlNotification::NotReady
            | ControlNotification::Available
            | ControlNotification::Unavailable { .. } => {}
            ControlNotification::BootstrapRequest(_) => {
                anyhow::bail!("counter does not serve bootstrap requests")
            }
        }
        Ok(())
    }
}
