// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Test-only producers with a position policy, and input-progress reactions, shared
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
        Arc::new(Factory(ComponentRole::ContinuousModel)),
        Arc::new(ReactionFactory(ReactionCompletion::Handled)),
        Arc::new(ReactionFactory(ReactionCompletion::Accepted)),
    ]
}

pub struct Factory(pub ComponentRole);

impl sdk::Factory for Factory {
    fn configuration(&self) -> sdk::config::Schema {
        sdk::config::Schema::from_published(
            <Self as drasi_plugin_sdk::Factory>::metadata(self).configuration,
            mode_details(),
        )
    }
    fn declare(
        &self,
        _request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        Ok(drasi_plugin_sdk::contracts::InstanceDeclaration::undeclared())
    }
    fn metadata(&self) -> sdk::FactoryMetadata {
        let directions = match self.0 {
            ComponentRole::Source => vec![PortDirection::Output],
            ComponentRole::ContinuousModel => vec![PortDirection::Input, PortDirection::Output],
            ComponentRole::Reaction => vec![PortDirection::Input],
            _ => vec![],
        };
        sdk::FactoryMetadata {
            implementation: ImplementationIdentity::try_new(
                format!("fixture.{}/position-policy", Role::from(self.0).kebab()),
                "1",
            )
            .expect("fixed position-policy fixture identity"),
            role: self.0,
            configuration_version: 1,
            configuration: sdk::config::PublishedSchema {
                fields: [(
                    "mode".into(),
                    sdk::config::PublishedField {
                        constraint: None,
                        properties: None,
                        items: None,
                        derived: None,
                        location: false,
                        change: None,
                        value_type: sdk::config::ValueType::String,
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
            completion: (self.0 == ComponentRole::Reaction).then_some(ReactionCompletion::Handled),
            capabilities: sdk::Capabilities {
                control: true,
                ..Default::default()
            },
            kind_capabilities: Default::default(),
            fingerprint_version: 1,
        }
    }

    fn create(
        &self,
        request: &sdk::wire::CreateRequest,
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
            ComponentRole::ContinuousModel => sdk::Component::ContinuousModel(Box::new(producer)),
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
    drasi_plugin_sdk::passive_lifecycle!(initialize, pause, resume, dispose);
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
impl sdk::PluginContinuousModel for Producer {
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
    )))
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

pub struct ReactionFactory(pub ReactionCompletion);

impl sdk::Factory for ReactionFactory {
    /// Every field described (fixture).
    fn configuration(&self) -> sdk::config::Schema {
        sdk::config::Schema::from_published(
            <Self as drasi_plugin_sdk::Factory>::metadata(self).configuration,
            {
                sdk::config::PublishedDetails {
                    fields: sdk::Factory::metadata(self)
                        .configuration
                        .fields
                        .into_keys()
                        .map(|name| {
                            let details = sdk::config::PublishedFieldDetails {
                                description: format!("Fixture field {name}."),
                                ..Default::default()
                            };
                            (name, details)
                        })
                        .collect(),
                }
            },
        )
    }
    fn declare(
        &self,
        _request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        Ok(drasi_plugin_sdk::contracts::InstanceDeclaration::undeclared())
    }
    fn metadata(&self) -> sdk::FactoryMetadata {
        let mut metadata = sdk::Factory::metadata(&Factory(ComponentRole::Reaction));
        metadata.implementation = ImplementationIdentity::try_new(
            match self.0 {
                ReactionCompletion::Handled => "fixture.reaction/input-progress-handled",
                ReactionCompletion::Accepted => "fixture.reaction/input-progress-accepted",
            },
            "1",
        )
        .expect("fixture reaction identity");
        metadata.completion = Some(self.0);
        metadata
    }

    fn create(
        &self,
        request: &sdk::wire::CreateRequest,
        _: sdk::ControlSender,
        _services: sdk::ServiceBindings,
    ) -> Result<sdk::CreatedComponent> {
        anyhow::ensure!(
            request.configuration["mode"] == "fanout",
            "unexpected reaction fixture mode"
        );
        let state = Arc::new(ReactionState::default());
        Ok(sdk::CreatedComponent {
            component: sdk::Component::Reaction(Box::new(HandledReaction {
                descriptor: sdk::Factory::metadata(self).descriptor(request.id.clone())?,
                completion: self.0,
                state: state.clone(),
            })),
            control_handler: Some(state),
        })
    }
}

#[derive(Default)]
struct ReactionCalls {
    starts: u64,
    stops: u64,
    effects: Vec<serde_json::Value>,
}
#[derive(Default)]
struct ReactionState(Mutex<ReactionCalls>);
impl ReactionState {
    fn calls(&self) -> Result<std::sync::MutexGuard<'_, ReactionCalls>> {
        self.0
            .lock()
            .map_err(|_| anyhow::anyhow!("fixture reaction state poisoned"))
    }
}
#[async_trait]
impl sdk::PluginControlHandler for ReactionState {
    async fn on_message(&self, message: sdk::ControlMessage, _: sdk::ControlSender) -> Result<()> {
        let sdk::ControlNotification::Custom { kind, payload } = message.notification else {
            return Ok(());
        };
        anyhow::ensure!(kind == "expect-handled", "unknown reaction fixture command");
        let calls = self.calls()?;
        let actual = serde_json::json!({
            "starts": calls.starts, "stops": calls.stops, "effects": calls.effects,
        });
        anyhow::ensure!(
            actual == payload,
            "reaction effects differ: {actual} != {payload}"
        );
        Ok(())
    }
}

struct HandledReaction {
    descriptor: ComponentDescriptor,
    completion: ReactionCompletion,
    state: Arc<ReactionState>,
}
#[async_trait]
impl sdk::PluginComponent for HandledReaction {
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
    drasi_plugin_sdk::passive_lifecycle!(initialize, pause, resume, dispose);
}
#[async_trait]
impl sdk::PluginReaction for HandledReaction {
    fn completion(&self) -> ReactionCompletion {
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
                    anyhow::bail!("missing integer reaction value")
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
            _ => anyhow::bail!("unexpected reaction graph input"),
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
pub fn mode_details() -> sdk::config::PublishedDetails {
    sdk::config::PublishedDetails {
        fields: [(
            "mode".to_string(),
            sdk::config::PublishedFieldDetails {
                description: "Fixture behavior.".into(),
                ..Default::default()
            },
        )]
        .into(),
    }
}
