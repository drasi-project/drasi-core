// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Test-only reaction whose owned worker panics on request.
//!
//! `handle` records every input in the configured file before it returns, so
//! the reaction's `Handled` completion is honest. For the input whose sequence is
//! `panicAt`, `handle` also tells its owned worker to panic and returns
//! without waiting: the panic happens while no operation of the component is
//! in flight, exactly like a failing listener or replication task of an idle
//! production reaction. After recording an input the reaction notifies its upstream
//! peer (`fixture.handled`), so a test observes completion without polling.

use std::{io::Write, path::PathBuf, sync::Arc, time::Duration};

use anyhow::Context;
use async_trait::async_trait;
use drasi_contracts::{
    runtime::workers::{join_owned_worker, spawn_owned_component_worker, WorkerCleanupError},
    ComponentDescriptor, ComponentRole, GraphChangeCodec, ImplementationIdentity, InputEnvelope,
    PipeRequirements, PortDescriptor, PortDirection, PortId, ReactionCompletion,
};
use drasi_plugin_sdk::{self as sdk, lifecycle};
use tokio::{
    sync::{mpsc, RwLock},
    task::JoinHandle,
};

pub const WORKER_FAILURE_KIND: &str = "fixture.reaction/worker-failure";

pub fn plugin() -> anyhow::Result<sdk::PluginDefinition> {
    sdk::PluginDefinition::new(
        "fixture/plugin-worker-failure",
        "1",
        vec![Arc::new(Factory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(not(test))]
sdk::export_plugin!(plugin());

pub struct Factory;

impl sdk::Factory for Factory {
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
        _request: &sdk::wire::DeclareRequest,
    ) -> anyhow::Result<sdk::contracts::InstanceDeclaration> {
        Ok(sdk::contracts::InstanceDeclaration::undeclared())
    }
    fn metadata(&self) -> sdk::FactoryMetadata {
        sdk::FactoryMetadata {
            implementation: ImplementationIdentity::try_new(WORKER_FAILURE_KIND, "1")
                .expect("fixture identity"),
            role: ComponentRole::Reaction,
            configuration_version: 1,
            configuration: sdk::config::PublishedSchema::from_fields([
                ("path", sdk::config::ValueType::String, true),
                ("panicAt", sdk::config::ValueType::Integer, true),
            ]),
            ports: vec![PortDescriptor::new(
                PortId::try_new("in").expect("fixture port"),
                PortDirection::Input,
                GraphChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
            completion: Some(ReactionCompletion::Handled),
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
        control: sdk::ControlSender,
        _services: sdk::ServiceBindings,
    ) -> anyhow::Result<sdk::CreatedComponent> {
        let configuration = request.configuration.clone();
        let path = PathBuf::from(
            configuration["path"]
                .as_str()
                .context("worker fixture requires a path")?,
        );
        let panic_at = configuration["panicAt"]
            .as_u64()
            .context("worker fixture requires panicAt")?;
        Ok(sdk::CreatedComponent {
            component: sdk::Component::Reaction(Box::new(WorkerReaction {
                descriptor: sdk::Factory::metadata(self).descriptor(request.id.clone())?,
                configuration,
                path,
                panic_at,
                control,
                commands: None,
                worker: RwLock::new(None),
            })),
            control_handler: Some(Arc::new(IgnorePeers)),
        })
    }
}

/// Peer readiness messages need no reaction from this reaction.
struct IgnorePeers;
#[async_trait]
impl sdk::PluginControlHandler for IgnorePeers {
    async fn on_message(
        &self,
        _: sdk::ControlMessage,
        _: sdk::ControlSender,
    ) -> anyhow::Result<()> {
        Ok(())
    }
}

struct WorkerReaction {
    descriptor: ComponentDescriptor,
    configuration: serde_json::Value,
    path: PathBuf,
    panic_at: u64,
    control: sdk::ControlSender,
    commands: Option<mpsc::UnboundedSender<u64>>,
    worker: RwLock<Option<JoinHandle<()>>>,
}

#[async_trait]
impl sdk::PluginComponent for WorkerReaction {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(self.configuration.clone())
    }
    drasi_plugin_sdk::passive_lifecycle!(initialize);
    async fn start(&mut self, _: &mut lifecycle::StartContext) -> lifecycle::LifecycleResult {
        let (sender, mut commands) = mpsc::unbounded_channel::<u64>();
        let panic_at = self.panic_at;
        spawn_owned_component_worker(&self.worker, async move {
            while let Some(sequence) = commands.recv().await {
                if sequence == panic_at {
                    panic!("injected worker panic at sequence {sequence}");
                }
            }
        })
        .await
        .map_err(anyhow::Error::from)?;
        self.commands = Some(sender);
        Ok(())
    }
    drasi_plugin_sdk::passive_lifecycle!(pause, resume);
    async fn stop(&mut self, _: &lifecycle::StopContext) -> lifecycle::LifecycleResult {
        self.commands = None;
        match join_owned_worker(self.worker.get_mut(), Duration::from_secs(5)).await {
            // The panic was reported to the graph when it happened.
            Ok(_) | Err(WorkerCleanupError::Join(_)) => Ok(()),
            Err(error) => Err(lifecycle::LifecycleError::retryable(error)),
        }
    }
    drasi_plugin_sdk::passive_lifecycle!(dispose);
}

#[async_trait]
impl sdk::PluginReaction for WorkerReaction {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        let sequence = input.envelope.system().sequence();
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        writeln!(file, "{sequence}")?;
        file.sync_all()?;
        self.commands
            .as_ref()
            .context("worker fixture is not running")?
            .send(sequence)
            .map_err(|_| anyhow::anyhow!("worker fixture worker has exited"))?;
        self.control.send(
            sdk::ControlTarget::Upstream,
            sdk::ControlNotification::Custom {
                kind: "fixture.handled".into(),
                payload: serde_json::json!(sequence),
            },
        )?;
        Ok(())
    }
}
