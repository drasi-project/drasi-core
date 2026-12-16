// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The sender's lifecycle without a receiver. `ReactionConformance` cannot
//! build the sender, which needs its graph scope; the link itself is tested
//! with a receiver in `drasi-bridge-common`'s integration tests.

use super::Directory;
use crate::BridgeReactionFactory;
use anyhow::{Context, Result};
use drasi_plugin_sdk::contracts::{
    ComponentId, GraphChangeCodec, InputBinding, InputEnvelope, OutputEndpoint, PortId, StreamId,
};
use drasi_plugin_sdk::lifecycle::{DisposeReason, FailureKind, StateIntent, StopMode};
use drasi_plugin_sdk::testing::contexts;
use drasi_plugin_sdk::wire::{CreateRequest, Scope};
use drasi_plugin_sdk::{Component, ControlSender, Factory, PluginReaction, ServiceBindings};
use serde_json::{json, Value};

const SENDER: &str = "1f6b2d3e-4c5a-4b7e-8f90-a1b2c3d4e5f6";

fn configuration(mapping_directory: Option<&std::path::Path>) -> Value {
    let mut configuration = json!({"linkId": "link", "senderInstance": "left",
        "receiverInstance": "right", "senderEndpoint": SENDER,
        "receiverEndpoint": "4ea31e22-2f20-57c8-8999-97cd2abc9ed0",
        "peerStream": "receiver/in", "delivery": "events", "profile": "volatile",
        "namespace": {"version": 1, "sourcePrefixes": ["source/"]},
        // Never connected: the sender connects at its first delivery.
        "transport": {"kind": "unix", "dataPath": "unused/data.sock",
            "controlPath": "unused/control.sock"}});
    if let Some(directory) = mapping_directory {
        configuration["profile"] = json!("durable");
        configuration["mappingDirectory"] = json!(directory);
    }
    configuration
}

fn sender(configuration: Value) -> Result<Box<dyn PluginReaction>> {
    let metadata = BridgeReactionFactory.metadata();
    let request = CreateRequest {
        id: ComponentId::try_new(SENDER)?,
        implementation: metadata.implementation,
        configuration_version: metadata.configuration_version,
        configuration,
        scope: Some(Scope {
            instance_id: "left".into(),
            graph_id: "graph".into(),
            generation: 0,
        }),
        inputs: vec![InputBinding {
            input_port: PortId::input(),
            output: OutputEndpoint::new(
                ComponentId::try_new("7d0e6d2c-5c4c-4f43-9a0e-0d1e2b3c4d5e")?,
                PortId::output(),
            ),
            stream: StreamId::try_new("sender/out")?,
        }],
        activation_credentials_bound: false,
        update_directive: None,
    };
    match BridgeReactionFactory
        .create(&request, ControlSender::default(), ServiceBindings::none())?
        .component
    {
        Component::Reaction(reaction) => Ok(reaction),
        _ => anyhow::bail!("the factory builds a plain reaction"),
    }
}

fn input() -> Result<InputEnvelope> {
    Ok(InputEnvelope {
        execution_context: Default::default(),
        port: PortId::input(),
        envelope: GraphChangeCodec::encode_changes(&[], StreamId::try_new("sender/out")?, 1, None)?,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pre_cancelled_start_loads_nothing_and_the_sender_starts_afterwards() -> Result<()> {
    let mut sender = sender(configuration(None))?;
    sender.initialize(&contexts::initialize()).await?;
    sender
        .stop(&contexts::stop(StopMode::Drain))
        .await
        .context("stop before start")?;
    let error = sender
        .start(&mut contexts::cancelled_start())
        .await
        .err()
        .context("a cancelled start must fail")?;
    assert_eq!(error.kind(), FailureKind::Cancelled);
    assert!(sender.handle(input()?).await.is_err(), "not started");
    sender.start(&mut contexts::start()).await?;
    assert!(
        sender.start(&mut contexts::start()).await.is_err(),
        "a second start is refused"
    );
    sender.pause(&contexts::pause()).await?;
    sender.resume(&contexts::resume()).await?;
    sender.stop(&contexts::stop(StopMode::Abort)).await?;
    assert!(sender.handle(input()?).await.is_err(), "stopped");
    sender
        .dispose(&contexts::dispose(
            DisposeReason::Removal,
            StateIntent::Erase,
            1,
        )?)
        .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn erasing_disposal_removes_the_durable_mapping_and_repeats_safely() -> Result<()> {
    let directory = Directory::new("erase")?;
    let mut sender = sender(configuration(Some(directory.path())))?;
    sender.initialize(&contexts::initialize()).await?;
    sender.start(&mut contexts::start()).await?;
    sender.stop(&contexts::stop(StopMode::Drain)).await?;
    let files = || -> Result<Vec<String>> {
        std::fs::read_dir(directory.path())?
            .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
            .collect()
    };
    assert!(
        files()?.iter().any(|name| name.ends_with(".component")),
        "Start records the mapping's owner: {:?}",
        files()?
    );
    for attempt in [1, 2] {
        sender
            .dispose(&contexts::dispose(
                DisposeReason::Removal,
                StateIntent::Erase,
                attempt,
            )?)
            .await
            .with_context(|| format!("erase attempt {attempt}"))?;
    }
    let mapping = |name: &String| name.ends_with(".mapping") || name.ends_with(".component");
    assert!(
        !files()?.iter().any(mapping),
        "the mapping and its owner record are erased: {:?}",
        files()?
    );
    Ok(())
}
