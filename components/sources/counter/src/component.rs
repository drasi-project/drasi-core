// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use drasi_plugin_sdk::{
    lifecycle::{ApplyContext, ApplyError, Assessment, LifecycleResult, StartContext, StopContext},
    PluginComponent, PluginManagement, PluginSource,
};

use crate::config::Configuration;
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{
    ComponentDescriptor, ComponentUpdateData, ComponentUpdateMode, ComponentUpdatePlan,
    ContextEntry, ContextValue, GraphChangeCodec, OutputEnvelope, PortId,
};
use drasi_plugin_sdk::types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use drasi_plugin_sdk::{
    wire::ApplyUpdateRequest, wire::UpdateRequest, ControlMessage, ControlNotification,
    ControlSender, PluginControlHandler,
};
use std::{sync::Arc, time::Duration};
use tokio::sync::watch;

#[cfg(test)]
mod tests;

pub(super) fn plan_update(request: &UpdateRequest) -> anyhow::Result<ComponentUpdatePlan> {
    anyhow::ensure!(
        request.current.id == request.proposed.id
            && request.current.implementation == request.proposed.implementation
            && request.current.configuration_version == request.proposed.configuration_version,
        "counter updates cannot change identity, implementation or configuration version"
    );
    let mut current = Configuration::parse(request.current.configuration.clone())?;
    let proposed = Configuration::parse(request.proposed.configuration.clone())?;
    current.interval_ms = proposed.interval_ms;
    anyhow::ensure!(
        current == proposed,
        "counter live updates support intervalMs only; other changes require a new component"
    );
    Ok(ComponentUpdatePlan {
        mode: ComponentUpdateMode::InPlace,
        data: ComponentUpdateData::Preserve,
    })
}

pub(super) struct CounterSource {
    descriptor: ComponentDescriptor,
    configuration: Configuration,
    paused: watch::Receiver<bool>,
    emitted: u64,
    running: bool,
}
pub(super) struct CounterControl(watch::Sender<bool>);
impl CounterSource {
    pub(super) fn new(
        descriptor: ComponentDescriptor,
        configuration: serde_json::Value,
    ) -> anyhow::Result<(Self, CounterControl)> {
        let configuration = Configuration::parse(configuration)?;
        let (sender, paused) = watch::channel(configuration.paused);
        Ok((
            Self {
                descriptor,
                configuration,
                paused,
                emitted: 0,
                running: false,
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
    drasi_plugin_sdk::passive_lifecycle!(initialize);
    async fn start(&mut self, _ctx: &mut StartContext) -> LifecycleResult {
        if self.running {
            return Err(anyhow::anyhow!("counter already started").into());
        }
        self.running = true;
        Ok(())
    }
    // The host pulls `next`; the counter owns no independent workers.
    drasi_plugin_sdk::passive_lifecycle!(pause, resume);
    async fn stop(&mut self, _ctx: &StopContext) -> LifecycleResult {
        self.running = false;
        Ok(())
    }
    drasi_plugin_sdk::passive_lifecycle!(dispose);
}
#[async_trait]
impl PluginManagement for CounterSource {
    fn assess(&self, request: &UpdateRequest) -> anyhow::Result<Assessment> {
        plan_update(request).map(Assessment::from)
    }
    async fn apply(
        &mut self,
        _ctx: &ApplyContext,
        update: &ApplyUpdateRequest,
    ) -> Result<(), ApplyError> {
        Ok(self.apply_update(update)?)
    }
}
impl CounterSource {
    fn apply_update(&mut self, update: &ApplyUpdateRequest) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.running,
            "counter update requires an activated instance"
        );
        anyhow::ensure!(
            self.descriptor.id() == &update.request.current.id
                && update.plan == plan_update(&update.request)?,
            "counter update does not match the approved intent"
        );
        anyhow::ensure!(
            self.configuration
                == Configuration::parse(update.request.current.configuration.clone())?,
            "counter configuration changed before the update"
        );
        let proposed = Configuration::parse(update.request.proposed.configuration.clone())?;
        self.configuration.interval_ms = proposed.interval_ms;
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
        while *self.paused.borrow_and_update() {
            self.paused.changed().await?;
        }
        if self.configuration.interval_ms > 0 {
            tokio::time::sleep(Duration::from_millis(self.configuration.interval_ms)).await;
        }
        let value = i64::try_from(
            i128::from(self.configuration.start)
                + i128::from(self.configuration.step) * i128::from(self.emitted),
        )?;
        let sequence = self
            .emitted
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
                            &sequence.to_string(),
                        ),
                        labels: Arc::from([Arc::from("Counter")]),
                        effective_from: sequence,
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
            "drasi.standard.volatile-counter",
            ContextValue::Bool(true),
        )?)?;
        self.emitted = sequence;
        Ok(Some(OutputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("out")?,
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
