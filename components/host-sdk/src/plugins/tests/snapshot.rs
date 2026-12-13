// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Port-scoped snapshot consumption through the exported tables.

use super::*;
use crate::plugins::config::PublishedSchema;
use async_trait::async_trait;
use drasi_plugin_abi as abi;
use drasi_plugin_sdk as sdk;
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone, Copy)]
enum Claim {
    /// `a` has a handler; `b` has none.
    Exact,
    /// Metadata omits the handler `a` actually registered.
    Missing,
    /// Metadata claims `b`, which has no handler.
    Extra,
    Duplicate,
    Unknown,
    /// A reaction cannot have an output port to claim.
    OutputPort,
    NonReaction,
}

struct Factory(Claim);

fn ids(names: &[&str]) -> Vec<PortId> {
    names
        .iter()
        .map(|name| PortId::try_new(*name).unwrap())
        .collect()
}

fn port(name: &str, direction: PortDirection) -> PortDescriptor {
    PortDescriptor::new(
        PortId::try_new(name).unwrap(),
        direction,
        GraphChangeCodec::schema().descriptor().clone(),
        PipeRequirements::default(),
    )
}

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
        _request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        Ok(drasi_plugin_sdk::contracts::InstanceDeclaration::undeclared())
    }
    fn metadata(&self) -> FactoryMetadata {
        let (role, ports, snapshot_inputs) = match self.0 {
            Claim::Exact => (
                ComponentRole::Reaction,
                vec![
                    port("a", PortDirection::Input),
                    port("b", PortDirection::Input),
                ],
                ids(&["a"]),
            ),
            Claim::Missing => (
                ComponentRole::Reaction,
                vec![
                    port("a", PortDirection::Input),
                    port("b", PortDirection::Input),
                ],
                Vec::new(),
            ),
            Claim::Extra => (
                ComponentRole::Reaction,
                vec![
                    port("a", PortDirection::Input),
                    port("b", PortDirection::Input),
                ],
                ids(&["a", "b"]),
            ),
            Claim::Duplicate => (
                ComponentRole::Reaction,
                vec![port("a", PortDirection::Input)],
                ids(&["a", "a"]),
            ),
            Claim::Unknown => (
                ComponentRole::Reaction,
                vec![port("a", PortDirection::Input)],
                ids(&["a", "missing"]),
            ),
            Claim::OutputPort => (
                ComponentRole::Reaction,
                vec![
                    port("a", PortDirection::Input),
                    port("out", PortDirection::Output),
                ],
                ids(&["out"]),
            ),
            Claim::NonReaction => (
                ComponentRole::ContinuousModel,
                vec![
                    port("a", PortDirection::Input),
                    port("out", PortDirection::Output),
                ],
                ids(&["a"]),
            ),
        };
        FactoryMetadata {
            implementation: ImplementationIdentity::try_new("test/snapshot-reaction", "1").unwrap(),
            role,
            configuration_version: 1,
            configuration: PublishedSchema {
                fields: BTreeMap::new(),
                allow_additional: true,
                conditions: Vec::new(),
            },
            ports,
            completion: (role == ComponentRole::Reaction).then_some(ReactionCompletion::Handled),
            capabilities: Capabilities {
                snapshot_inputs,
                ..Capabilities::default()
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
    ) -> anyhow::Result<sdk::CreatedComponent> {
        anyhow::ensure!(
            matches!(
                self.0,
                Claim::Exact | Claim::Missing | Claim::Extra | Claim::Duplicate | Claim::Unknown
            ),
            "fixture claim is rejected before construction"
        );
        Ok(sdk::CreatedComponent {
            component: sdk::Component::Reaction(Box::new(Reaction {
                descriptor: ComponentDescriptor::try_new(
                    request.id.clone(),
                    sdk::Factory::metadata(self).ports,
                )?,
                snapshots: 0,
                handled: 0,
            })),
            control_handler: None,
        })
    }
}

/// Snapshot replacement is registered on input `a` only.
struct Reaction {
    descriptor: ComponentDescriptor,
    snapshots: u64,
    handled: u64,
}
#[async_trait]
impl sdk::PluginComponent for Reaction {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> anyhow::Result<Value> {
        Ok(json!({"snapshots": self.snapshots, "handled": self.handled}))
    }
    drasi_plugin_sdk::passive_lifecycle!();
}
#[async_trait]
impl sdk::PluginReaction for Reaction {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    fn snapshot_consumer(&mut self, port: &PortId) -> Option<&mut dyn SnapshotConsumer> {
        // A misbehaving plugin cannot add an undeclared capability after creation.
        (port.as_str() == "a" || (port.as_str() == "b" && self.snapshots > 0))
            .then_some(self as &mut dyn SnapshotConsumer)
    }
    async fn handle(&mut self, _input: InputEnvelope) -> anyhow::Result<()> {
        self.handled += 1;
        Ok(())
    }
}
#[async_trait]
impl SnapshotConsumer for Reaction {
    async fn replace_snapshot(&mut self, _input: InputEnvelope) -> anyhow::Result<()> {
        self.snapshots += 1;
        Ok(())
    }
}

fn plugin(claim: Claim) -> anyhow::Result<Arc<PluginLibrary>> {
    Ok(PluginLibrary::from_definition(sdk::PluginDefinition::new(
        "plugin-snapshot-test",
        "1",
        vec![Arc::new(Factory(claim))],
        vec![GraphChangeCodec::schema()],
    )?)?)
}

fn input(port: &str) -> anyhow::Result<InputEnvelope> {
    Ok(InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new(port)?,
        envelope: super::envelope(
            &ComponentId::try_new("5a04dd10-2262-5e78-902e-c05712e0e336")?,
            1,
        ),
    })
}

#[tokio::test(flavor = "current_thread")]
async fn snapshot_replacement_is_registered_per_input_and_reaches_the_handler() -> anyhow::Result<()>
{
    let plugin = plugin(Claim::Exact)?;
    let factory = plugin.factories()[0].clone();
    assert_eq!(factory.metadata().capabilities.snapshot_inputs, ids(&["a"]));
    let mut reaction = factory.create_component(
        ComponentId::try_new("1fc4ace9-ce11-5939-badc-9f2589586b5c")?,
        json!({}),
    )?;
    reaction
        .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
        .await?;
    reaction
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await?;
    let (a, b) = (PortId::try_new("a")?, PortId::try_new("b")?);
    assert!(reaction.snapshot_consumer(&b).is_none());
    reaction
        .snapshot_consumer(&a)
        .expect("input a registered a handler")
        .replace_snapshot(input("a")?)
        .await?;
    assert_eq!(reaction.configuration()?["snapshots"], 1);

    assert!(
        SnapshotConsumer::replace_snapshot(&mut reaction, input("b")?)
            .await
            .is_err()
    );
    let bytes = sdk::wire::encode(&sdk::wire::Envelope::input(&input("b")?, &reaction.codec)?)?;
    assert!(
        reaction
            .inner
            .unit(abi::operation::SNAPSHOT, &bytes)
            .await
            .is_err(),
        "unsupported input snapshot must fail explicitly"
    );

    reaction.handle(input("b")?).await?;
    let state = reaction.configuration()?;
    assert_eq!(state["snapshots"], 1);
    assert_eq!(state["handled"], 1);
    reaction
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn reaction_without_snapshot_handlers_has_no_snapshot_capability() -> anyhow::Result<()> {
    let plugin = super::plugin();
    let factory = plugin.factories()[2].clone();
    assert!(factory.metadata().capabilities.snapshot_inputs.is_empty());
    let mut reaction = factory.create_component(
        ComponentId::try_new("1382bb01-9c2a-53a8-8e00-5dae3c7f3e3f")?,
        json!({}),
    )?;
    assert!(reaction
        .snapshot_consumer(&PortId::try_new("in")?)
        .is_none());
    let bytes = sdk::wire::encode(&sdk::wire::Envelope::input(&input("in")?, &reaction.codec)?)?;
    assert!(reaction
        .inner
        .unit(abi::operation::SNAPSHOT, &bytes)
        .await
        .is_err());
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn snapshot_claims_must_match_registered_input_handlers() -> anyhow::Result<()> {
    for claim in [Claim::Missing, Claim::Extra] {
        let plugin = plugin(claim)?;
        assert!(
            plugin.factories()[0]
                .create_component(
                    ComponentId::try_new("85f5655b-8ea8-56ea-869d-c61515692402")?,
                    json!({})
                )
                .is_err(),
            "mismatched snapshot metadata created a component"
        );
    }
    for claim in [
        Claim::Duplicate,
        Claim::Unknown,
        Claim::OutputPort,
        Claim::NonReaction,
    ] {
        assert!(
            plugin(claim).is_err(),
            "invalid snapshot input claim was accepted"
        );
    }
    Ok(())
}
