// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Test-only producers with a position policy, and input-progress sinks, shared
//! by static and cdylib tests.

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_contracts::*;
use drasi_core::models::{Element, ElementReference, ElementValue, SourceChange};
use drasi_plugin_sdk as sdk;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};

pub fn factories() -> Vec<Arc<dyn sdk::Factory>> {
    vec![
        Arc::new(Factory(ComponentRole::Source)),
        Arc::new(Factory(ComponentRole::Transformer)),
        Arc::new(SinkFactory(SinkCompletion::Handled)),
        Arc::new(SinkFactory(SinkCompletion::Accepted)),
    ]
}

pub struct Factory(pub ComponentRole);

impl sdk::Factory for Factory {
    fn configuration_details(&self) -> sdk::ConfigDetails {
        mode_details()
    }
    fn describe(
        &self,
        _request: &drasi_plugin_sdk::wire::DescribeRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::ComponentDescription> {
        Ok(drasi_plugin_sdk::ComponentDescription::undeclared())
    }
    fn metadata(&self) -> sdk::FactoryMetadata {
        let directions = match self.0 {
            ComponentRole::Source => vec![PortDirection::Output],
            ComponentRole::Transformer => vec![PortDirection::Input, PortDirection::Output],
            ComponentRole::Sink => vec![PortDirection::Input],
            _ => vec![],
        };
        sdk::FactoryMetadata {
            implementation: ImplementationIdentity::try_new(
                format!("fixture/position-policy-{:?}", self.0).to_lowercase(),
                "1",
            )
            .expect("fixed position-policy fixture identity"),
            role: self.0,
            configuration_version: 1,
            configuration: sdk::ConfigSchema {
                fields: [(
                    "mode".into(),
                    sdk::ConfigField {
                        constraint: None,
                        properties: None,
                        items: None,
                        value_type: sdk::ConfigType::String,
                        required: true,
                        secret: false,
                    },
                )]
                .into(),
                allow_additional: false,
                conditions: Vec::new(),
            },
            ports: directions
                .into_iter()
                .map(|direction| {
                    PortDescriptor::new(
                        PortId::try_new(if direction == PortDirection::Input {
                            "in"
                        } else {
                            "out"
                        })
                        .expect("fixed fixture port"),
                        direction,
                        GraphChangeCodec::schema().descriptor().clone(),
                        PipeRequirements::default(),
                    )
                })
                .collect(),
            completion: (self.0 == ComponentRole::Sink).then_some(SinkCompletion::Handled),
            capabilities: sdk::Capabilities {
                control: true,
                ..Default::default()
            },
        }
    }

    fn create(
        &self,
        request: &sdk::CreateRequest,
        _: sdk::ControlSender,
        _services: sdk::ServiceBindings,
    ) -> Result<sdk::CreatedComponent> {
        let mode = request.configuration["mode"]
            .as_str()
            .context("missing fixture mode")?
            .to_owned();
        anyhow::ensure!(
            matches!(
                mode.as_str(),
                "valid" | "positions" | "mutate-policy" | "unstable-policy" | "fanout"
            ),
            "unknown fixture mode"
        );
        let commands = Arc::new(Commands {
            starts: AtomicU64::new(0),
            stops: AtomicU64::new(0),
            transforms: AtomicU64::new(0),
            completions: AtomicU64::new(0),
        });
        let policy = matches!(
            mode.as_str(),
            "positions" | "mutate-policy" | "unstable-policy"
        )
        .then(position_policy)
        .transpose()?;
        let producer = Producer {
            descriptor: self.metadata().descriptor(request.id.clone())?,
            mode,
            commands: commands.clone(),
            started: false,
            policy,
        };
        let component = match self.0 {
            ComponentRole::Source => sdk::Component::Source(Box::new(producer)),
            ComponentRole::Transformer => sdk::Component::Transformer(Box::new(producer)),
            _ => anyhow::bail!("fixture requires a producer role"),
        };
        Ok(sdk::CreatedComponent {
            component,
            control_handler: Some(commands),
        })
    }
}

struct Producer {
    descriptor: ComponentDescriptor,
    mode: String,
    commands: Arc<Commands>,
    started: bool,
    policy: Option<Arc<InputPositionPolicy>>,
}
#[async_trait]
impl sdk::PluginComponent for Producer {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> Result<serde_json::Value> {
        Ok(serde_json::json!({"mode": self.mode}))
    }
    fn input_position_policy(&self) -> Option<Arc<InputPositionPolicy>> {
        self.policy.as_ref().map(|policy| {
            if self.mode == "unstable-policy" || (self.mode == "mutate-policy" && self.started) {
                Arc::new(policy.as_ref().clone())
            } else {
                policy.clone()
            }
        })
    }
    async fn start(
        &mut self,
        _ctx: &mut drasi_plugin_sdk::lifecycle::StartContext,
    ) -> drasi_plugin_sdk::lifecycle::LifecycleResult {
        self.commands.starts.fetch_add(1, Ordering::SeqCst);
        self.started = true;
        Ok(())
    }
    async fn stop(
        &mut self,
        _ctx: &drasi_plugin_sdk::lifecycle::StopContext,
    ) -> drasi_plugin_sdk::lifecycle::LifecycleResult {
        self.commands.stops.fetch_add(1, Ordering::SeqCst);
        self.started = false;
        Ok(())
    }
    async fn initialize(
        &mut self,
        _: &drasi_plugin_sdk::lifecycle::InitializeContext,
    ) -> drasi_plugin_sdk::lifecycle::LifecycleResult {
        Ok(())
    }
    async fn pause(
        &mut self,
        _: &drasi_plugin_sdk::lifecycle::PauseContext,
    ) -> drasi_plugin_sdk::lifecycle::LifecycleResult {
        Ok(())
    }
    async fn resume(
        &mut self,
        _: &drasi_plugin_sdk::lifecycle::ResumeContext,
    ) -> drasi_plugin_sdk::lifecycle::LifecycleResult {
        Ok(())
    }
    async fn dispose(
        &mut self,
        _: &drasi_plugin_sdk::lifecycle::DisposeContext,
    ) -> drasi_plugin_sdk::lifecycle::LifecycleResult {
        Ok(())
    }
}
#[async_trait]
impl sdk::PluginSource for Producer {
    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        if self.mode == "positions" {
            return std::future::pending().await;
        }
        Ok(None)
    }
}
#[async_trait]
impl sdk::PluginTransformer for Producer {
    async fn transform(&mut self, input: InputEnvelope) -> Result<Vec<OutputEnvelope>> {
        let sequence = self.commands.transforms.fetch_add(1, Ordering::SeqCst) + 1;
        if self.mode == "positions" {
            return std::future::pending().await;
        }
        let envelope = if self.mode == "fanout" {
            GraphChangeCodec::derive_changes(
                &input.envelope,
                &GraphChangeCodec::decode_changes(&input.envelope)?,
                StreamId::try_new(format!("{}/out", self.descriptor.id()))?,
                sequence,
            )?
        } else {
            input.envelope
        };
        Ok(vec![OutputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("out")?,
            envelope,
        }])
    }

    async fn delivery_completed(&mut self, _: &[OutputEnvelope]) -> Result<()> {
        self.commands.completions.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

fn position_policy() -> Result<Arc<InputPositionPolicy>> {
    Ok(Arc::new(InputPositionPolicy::new(
        SourceProgressKey::Source(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                .expect("fixture UUID"),
        ),
        Arc::new(Partitioned),
    )?))
}
struct Partitioned;
impl InputPositionComparator for Partitioned {
    fn is_after(&self, event: &[u8], handled: &[u8]) -> Result<bool> {
        assert_ne!(
            event.first(),
            Some(&255),
            "fixture position comparator panic"
        );
        let [partition, offset] = event else {
            anyhow::bail!("invalid event position")
        };
        let prior = handled
            .get(usize::from(*partition))
            .context("unknown partition")?;
        Ok(offset > prior)
    }
}

struct Commands {
    starts: AtomicU64,
    stops: AtomicU64,
    transforms: AtomicU64,
    completions: AtomicU64,
}
#[async_trait]
impl sdk::PluginControlHandler for Commands {
    async fn on_message(&self, message: sdk::ControlMessage, _: sdk::ControlSender) -> Result<()> {
        let sdk::ControlNotification::Custom { kind, payload } = message.notification else {
            return Ok(());
        };
        match kind.as_str() {
            "expect-calls" => {
                let actual = serde_json::json!({
                    "starts": self.starts.load(Ordering::SeqCst),
                    "stops": self.stops.load(Ordering::SeqCst),
                    "transforms": self.transforms.load(Ordering::SeqCst),
                    "completions": self.completions.load(Ordering::SeqCst),
                });
                anyhow::ensure!(
                    actual == payload,
                    "fixture calls differ: {actual} != {payload}"
                );
            }
            _ => anyhow::bail!("unknown fixture command"),
        }
        Ok(())
    }
}

pub struct SinkFactory(pub SinkCompletion);

impl sdk::Factory for SinkFactory {
    /// Every field described (fixture).
    fn configuration_details(&self) -> sdk::ConfigDetails {
        sdk::ConfigDetails {
            fields: sdk::Factory::metadata(self)
                .configuration
                .fields
                .into_keys()
                .map(|name| {
                    let details = sdk::configuration::ConfigFieldDetails {
                        description: format!("Fixture field {name}."),
                        ..Default::default()
                    };
                    (name, details)
                })
                .collect(),
        }
    }
    fn describe(
        &self,
        _request: &drasi_plugin_sdk::wire::DescribeRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::ComponentDescription> {
        Ok(drasi_plugin_sdk::ComponentDescription::undeclared())
    }
    fn metadata(&self) -> sdk::FactoryMetadata {
        let mut metadata = sdk::Factory::metadata(&Factory(ComponentRole::Sink));
        metadata.implementation = ImplementationIdentity::try_new(
            match self.0 {
                SinkCompletion::Handled => "fixture/input-progress-handled",
                SinkCompletion::Accepted => "fixture/input-progress-accepted",
            },
            "1",
        )
        .expect("fixture sink identity");
        metadata.completion = Some(self.0);
        metadata
    }

    fn create(
        &self,
        request: &sdk::CreateRequest,
        _: sdk::ControlSender,
        _services: sdk::ServiceBindings,
    ) -> Result<sdk::CreatedComponent> {
        anyhow::ensure!(
            request.configuration["mode"] == "fanout",
            "unexpected sink fixture mode"
        );
        let state = Arc::new(SinkState::default());
        Ok(sdk::CreatedComponent {
            component: sdk::Component::Sink(Box::new(HandledSink {
                descriptor: sdk::Factory::metadata(self).descriptor(request.id.clone())?,
                completion: self.0,
                state: state.clone(),
            })),
            control_handler: Some(state),
        })
    }
}

#[derive(Default)]
struct SinkCalls {
    starts: u64,
    stops: u64,
    effects: Vec<serde_json::Value>,
}
#[derive(Default)]
struct SinkState(Mutex<SinkCalls>);
impl SinkState {
    fn calls(&self) -> Result<std::sync::MutexGuard<'_, SinkCalls>> {
        self.0
            .lock()
            .map_err(|_| anyhow::anyhow!("fixture sink state poisoned"))
    }
}
#[async_trait]
impl sdk::PluginControlHandler for SinkState {
    async fn on_message(&self, message: sdk::ControlMessage, _: sdk::ControlSender) -> Result<()> {
        let sdk::ControlNotification::Custom { kind, payload } = message.notification else {
            return Ok(());
        };
        anyhow::ensure!(kind == "expect-handled", "unknown sink fixture command");
        let calls = self.calls()?;
        let actual = serde_json::json!({
            "starts": calls.starts, "stops": calls.stops, "effects": calls.effects,
        });
        anyhow::ensure!(
            actual == payload,
            "sink effects differ: {actual} != {payload}"
        );
        Ok(())
    }
}

struct HandledSink {
    descriptor: ComponentDescriptor,
    completion: SinkCompletion,
    state: Arc<SinkState>,
}
#[async_trait]
impl sdk::PluginComponent for HandledSink {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> Result<serde_json::Value> {
        Ok(serde_json::json!({"mode":"fanout"}))
    }
    async fn start(
        &mut self,
        _ctx: &mut drasi_plugin_sdk::lifecycle::StartContext,
    ) -> drasi_plugin_sdk::lifecycle::LifecycleResult {
        let result: anyhow::Result<()> = async {
            self.state.calls()?.starts += 1;
            Ok(())
        }
        .await;
        Ok(result?)
    }
    async fn stop(
        &mut self,
        _ctx: &drasi_plugin_sdk::lifecycle::StopContext,
    ) -> drasi_plugin_sdk::lifecycle::LifecycleResult {
        let result: anyhow::Result<()> = async {
            self.state.calls()?.stops += 1;
            Ok(())
        }
        .await;
        Ok(result?)
    }
    async fn initialize(
        &mut self,
        _: &drasi_plugin_sdk::lifecycle::InitializeContext,
    ) -> drasi_plugin_sdk::lifecycle::LifecycleResult {
        Ok(())
    }
    async fn pause(
        &mut self,
        _: &drasi_plugin_sdk::lifecycle::PauseContext,
    ) -> drasi_plugin_sdk::lifecycle::LifecycleResult {
        Ok(())
    }
    async fn resume(
        &mut self,
        _: &drasi_plugin_sdk::lifecycle::ResumeContext,
    ) -> drasi_plugin_sdk::lifecycle::LifecycleResult {
        Ok(())
    }
    async fn dispose(
        &mut self,
        _: &drasi_plugin_sdk::lifecycle::DisposeContext,
    ) -> drasi_plugin_sdk::lifecycle::LifecycleResult {
        Ok(())
    }
}
#[async_trait]
impl sdk::PluginSink for HandledSink {
    fn completion(&self) -> SinkCompletion {
        self.completion
    }
    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
        let changes = GraphChangeCodec::decode_changes(&input.envelope)?;
        let (operation, metadata, value) = match changes.as_slice() {
            [SourceChange::Insert {
                element:
                    Element::Node {
                        metadata,
                        properties,
                    },
            }]
            | [SourceChange::Update {
                removed_properties: _,
                element:
                    Element::Node {
                        metadata,
                        properties,
                    },
            }] => {
                let Some(ElementValue::Integer(value)) = properties.get("value") else {
                    anyhow::bail!("missing integer sink value")
                };
                (
                    if matches!(changes[0], SourceChange::Insert { .. }) {
                        "insert"
                    } else {
                        "update"
                    },
                    metadata,
                    Some(*value),
                )
            }
            [SourceChange::Delete { metadata }] => ("delete", metadata, None),
            _ => anyhow::bail!("unexpected sink graph input"),
        };
        anyhow::ensure!(metadata.reference == ElementReference::new("input", "one"));
        let mut calls = self.state.calls()?;
        anyhow::ensure!(calls.effects.len() < 3, "fixture effect bound exceeded");
        let sequence = calls.effects.len() as u64 + 1;
        anyhow::ensure!(
            input.envelope.system().sequence() == sequence && metadata.effective_from == sequence
        );
        calls.effects.push(serde_json::json!({
            "operation": operation, "value": value, "sequence": sequence,
        }));
        Ok(())
    }
}

/// The fixture's one configuration field, described.
pub fn mode_details() -> sdk::ConfigDetails {
    sdk::ConfigDetails {
        fields: [(
            "mode".to_string(),
            sdk::configuration::ConfigFieldDetails {
                description: "Fixture behavior.".into(),
                ..Default::default()
            },
        )]
        .into(),
    }
}
