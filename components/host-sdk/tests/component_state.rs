// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A reaction plugin's durable component state, kept by the Host in an index
//! provider: it survives reconstruction over the same storage (a process
//! restart), refuses commits beyond its bounds without applying them, and an
//! erasing disposal removes it.

#[path = "common/hooks.rs"]
mod hooks;

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_core::models::{Element, ElementMetadata, ElementReference, SourceChange};
use drasi_host_sdk::plugins::{PluginComponentProxy, PluginLibrary, PluginServices};
use drasi_index_rocksdb::{provider::RocksDbGraphIndexProvider, RocksIndexOptions};
use drasi_lib::graph::*;
use drasi_plugin_sdk::{self as sdk};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

const REACTION_ID: &str = "4f1b2c3d-5e6f-5a7b-8c9d-0e1f2a3b4c5d";
const GRAPH: &str = "component-state";

/// The counter value each handled input read before it committed the next.
fn observed() -> &'static Mutex<Vec<u64>> {
    static OBSERVED: Mutex<Vec<u64>> = Mutex::new(Vec::new());
    &OBSERVED
}

struct Factory;
impl sdk::Factory for Factory {
    fn configuration(&self) -> sdk::config::Schema {
        sdk::config::Schema::from_published(
            <Self as drasi_plugin_sdk::Factory>::metadata(self).configuration,
            sdk::config::PublishedDetails::default(),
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
            implementation: ImplementationIdentity::try_new("probe.reaction/stateful", "1")
                .expect("test implementation"),
            role: ComponentRole::Reaction,
            configuration_version: 1,
            configuration: sdk::config::PublishedSchema::default(),
            ports: vec![PortDescriptor::new(
                PortId::try_new("in").expect("test port"),
                PortDirection::Input,
                GraphChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
            completion: Some(ReactionCompletion::Handled),
            capabilities: sdk::Capabilities {
                erases_owned_state: true,
                services: sdk::HostServices {
                    component_state: true,
                    ..Default::default()
                },
                ..sdk::Capabilities::default()
            },
            kind_capabilities: Default::default(),
            fingerprint_version: 1,
        }
    }
    fn create(
        &self,
        request: &sdk::wire::CreateRequest,
        _: sdk::ControlSender,
        services: sdk::ServiceBindings,
    ) -> Result<sdk::CreatedComponent> {
        Ok(sdk::Component::Reaction(Box::new(TestReaction {
            descriptor: self.metadata().descriptor(request.id.clone())?,
            state: services.state.context("component state is bound")?,
        }))
        .into())
    }
}

struct TestReaction {
    descriptor: ComponentDescriptor,
    state: sdk::ComponentStateService,
}
#[async_trait]
impl sdk::PluginComponent for TestReaction {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> Result<serde_json::Value> {
        Ok(serde_json::json!({}))
    }
    sdk::passive_lifecycle!();
}
#[async_trait]
impl sdk::PluginReaction for TestReaction {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, _input: InputEnvelope) -> Result<()> {
        let count = match self.state.get("handled").await? {
            Some(bytes) => u64::from_be_bytes(bytes.as_slice().try_into()?),
            None => 0,
        };
        observed().lock().expect("observed lock").push(count);
        // A commit beyond the bounds is refused whole: the counter stays.
        let refused = self
            .state
            .commit(vec![
                sdk::StateMutation::put("handled", (count + 1).to_be_bytes().to_vec()),
                sdk::StateMutation::put("", Vec::new()),
            ])
            .await;
        anyhow::ensure!(refused.is_err(), "an invalid key must refuse the commit");
        self.state
            .commit(vec![sdk::StateMutation::put(
                "handled",
                (count + 1).to_be_bytes().to_vec(),
            )])
            .await?;
        Ok(())
    }
}

fn provider(directory: &Path) -> RocksDbGraphIndexProvider {
    RocksDbGraphIndexProvider::new(
        directory,
        RocksIndexOptions::new(false, false, Default::default()),
    )
}

fn input(sequence: u64) -> Result<InputEnvelope> {
    Ok(InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in")?,
        envelope: GraphChangeCodec::encode_change(
            SourceChange::Insert {
                element: Element::Node {
                    metadata: ElementMetadata {
                        reference: ElementReference::new(REACTION_ID, &format!("e{sequence}")),
                        labels: Arc::from([Arc::from("Item")]),
                        effective_from: sequence,
                    },
                    properties: Default::default(),
                },
            },
            StreamId::try_new("source/out")?,
            sequence,
            None,
        )?,
    })
}

async fn reaction(plugin: &PluginLibrary, directory: &Path) -> Result<PluginComponentProxy> {
    let id = ComponentId::try_new(REACTION_ID)?;
    let state = ComponentState::open(&provider(directory), GRAPH, &id).await?;
    let mut reaction = plugin.factories()[0].create_component_with_services(
        id,
        serde_json::json!({}),
        Some(sdk::wire::Scope {
            instance_id: GRAPH.into(),
            graph_id: GRAPH.into(),
            generation: 1,
        }),
        PluginServices {
            state: Some(state),
            ..Default::default()
        },
        Vec::new(),
    )?;
    reaction.initialize(&hooks::initialize()).await?;
    reaction.start(&hooks::start()).await?;
    Ok(reaction)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reaction_state_survives_reconstruction_and_an_erasing_disposal_removes_it() -> Result<()> {
    let plugin = PluginLibrary::from_definition(sdk::PluginDefinition::new(
        "probe/component-state",
        "1",
        vec![Arc::new(Factory)],
        vec![GraphChangeCodec::schema()],
    )?)?;
    let directory = tempfile::tempdir()?;
    for (sequence, erase) in [(1, false), (2, false), (3, true)] {
        let mut reaction = reaction(&plugin, directory.path()).await?;
        reaction.handle(input(sequence)?).await?;
        reaction.stop(&hooks::stop()).await?;
        let context = if erase {
            hooks::erase()
        } else {
            hooks::dispose()
        };
        reaction.dispose(&context).await?;
    }
    assert_eq!(
        *observed().lock().expect("observed lock"),
        [0, 1, 2],
        "the counter persisted"
    );
    let id = ComponentId::try_new(REACTION_ID)?;
    let reopened = ComponentState::open(&provider(directory.path()), GRAPH, &id).await?;
    assert!(
        reopened.keys().await?.is_empty(),
        "erasure removed the state"
    );
    reopened.shutdown().await?;
    Ok(())
}
