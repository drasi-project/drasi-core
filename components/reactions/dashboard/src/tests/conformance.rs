// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use async_trait::async_trait;
use drasi_plugin_sdk::{
    config::Schema,
    contracts::{ComponentDescriptor, InstanceDeclaration, ReactionCompletion, SnapshotReader},
    lifecycle::{
        DisposeContext, InitializeContext, LifecycleResult, PauseContext, ResumeContext,
        StartContext, StopContext,
    },
    testing::{ReactionConformance, ReactionProbe},
    wire::{CreateRequest, DeclareRequest},
    Component, ControlSender, CreatedComponent, FactoryMetadata, PluginComponent, PluginManagement,
    ServiceBindings,
};
use std::{collections::BTreeSet, sync::Mutex};

struct Probe(Mutex<BTreeSet<String>>);
#[async_trait]
impl ReactionProbe for Probe {
    fn input(&self, sequence: u64) -> Result<InputEnvelope> {
        Ok(input(
            &[insert(&format!("e{sequence}"), sequence as i64)],
            sequence,
        ))
    }
    async fn expect_delivered(&self, configuration: &Value, count: usize) -> Result<()> {
        let response: Value = listener::client()
            .get(listener::url(
                configuration["port"].as_u64().unwrap() as u16,
                "/api/queries/q/snapshot",
            ))
            .send()
            .await?
            .json()
            .await?;
        let mut seen = self.0.lock().unwrap();
        for row in response["rows"].as_array().unwrap() {
            seen.insert(row["k"].as_str().unwrap().to_owned());
        }
        anyhow::ensure!(
            seen.len() >= count,
            "expected {count} deliveries, saw {seen:?}"
        );
        Ok(())
    }
}

// The linked kit currently calls Start without completing snapshot starting
// state. This adapter does exactly that missing Host step; all plugin hooks
// and factory declarations are the real ones. Production readiness is not
// weakened for a test harness.
struct HostBoundary;
impl Factory for HostBoundary {
    fn configuration(&self) -> Schema {
        DashboardReactionFactory.configuration()
    }
    fn metadata(&self) -> FactoryMetadata {
        DashboardReactionFactory.metadata()
    }
    fn declare(&self, request: &DeclareRequest) -> Result<InstanceDeclaration> {
        DashboardReactionFactory.declare(request)
    }
    fn create(
        &self,
        request: &CreateRequest,
        control: ControlSender,
        services: ServiceBindings,
    ) -> Result<CreatedComponent> {
        let created = DashboardReactionFactory.create(request, control, services)?;
        match created.component {
            Component::Reaction(inner) => {
                Ok(Component::Reaction(Box::new(Completed(inner))).into())
            }
            _ => anyhow::bail!("dashboard factory must create a reaction"),
        }
    }
}
struct Completed(Box<dyn PluginReaction>);
#[async_trait]
impl PluginComponent for Completed {
    fn descriptor(&self) -> &ComponentDescriptor {
        self.0.descriptor()
    }
    fn configuration(&self) -> Result<Value> {
        self.0.configuration()
    }
    fn management(&mut self) -> Option<&mut dyn PluginManagement> {
        self.0.management()
    }
    async fn initialize(&mut self, ctx: &InitializeContext) -> LifecycleResult {
        self.0.initialize(ctx).await
    }
    async fn start(&mut self, ctx: &mut StartContext) -> LifecycleResult {
        self.0.start(ctx).await?;
        self.0
            .snapshot_reader(&PortId::input())
            .unwrap()
            .complete_starting_state(&PortId::input())
            .await?;
        Ok(())
    }
    async fn pause(&mut self, ctx: &PauseContext) -> LifecycleResult {
        self.0.pause(ctx).await
    }
    async fn resume(&mut self, ctx: &ResumeContext) -> LifecycleResult {
        self.0.resume(ctx).await
    }
    async fn stop(&mut self, ctx: &StopContext) -> LifecycleResult {
        self.0.stop(ctx).await
    }
    async fn dispose(&mut self, ctx: &DisposeContext) -> LifecycleResult {
        self.0.dispose(ctx).await
    }
}
#[async_trait]
impl PluginReaction for Completed {
    fn completion(&self) -> ReactionCompletion {
        self.0.completion()
    }
    fn snapshot_reader(&mut self, port: &PortId) -> Option<&mut dyn SnapshotReader> {
        self.0.snapshot_reader(port)
    }
    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
        self.0.handle(input).await
    }
}

async fn conformance() -> Result<()> {
    let suite = ReactionConformance::new(&HostBoundary, ID, inputs())?;
    let configuration = base(free_port());
    suite
        .lifecycle(configuration.clone(), &Probe(Mutex::default()))
        .await?;
    suite
        .cancelled_start(configuration.clone(), &Probe(Mutex::default()))
        .await?;
    suite.dispose_matrix(configuration.clone()).await?;
    suite.erase(configuration.clone()).await?;
    suite.configuration_round_trip(&[
        configuration.clone(),
        with(configuration.clone(), json!({"authToken":TOKEN})),
    ])?;
    suite
        .apply(
            configuration.clone(),
            with(configuration, json!({"heartbeatIntervalMs":500})),
            &Probe(Mutex::default()),
        )
        .await?;
    // No batching: each input updates its local view atomically. No remote
    // destination exists for retry_after_failure or failed initialize.
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn reaction_conformance_current_thread() -> Result<()> {
    conformance().await
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reaction_conformance_multi_thread() -> Result<()> {
    conformance().await
}
