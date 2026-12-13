// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Test-only direct bindings of the plugin's whole-commit source and its
//! coordinated snapshot to the drasi-lib component traits. They let the suite
//! drive the implementation on the actual local query progress owner
//! without a factory; graph tests that prove factory wiring use the shipped
//! plugin factory instead. The description is the plugin's own declaration
//! for `drasi.postgres/transactions`.

use anyhow::Result;
use async_trait::async_trait;
use drasi_core::interface::StorageDurability;
use drasi_lib::graph::{
    BootstrapPreparation, BootstrapSnapshot, BootstrapState, BootstrapWatermark, Component,
    ComponentDescription, ComponentDescriptor, ComponentId, ComponentRecovery, DisposeContext,
    EnvelopeSource, InitializeContext, OutputEnvelope, PauseContext, QuerySourceProgress,
    ResumeContext, SourceProgressReader, StartContext, StopContext, StreamId,
    SubscriberBootstrapProvider,
};
use drasi_plugin_sdk::{
    lifecycle as plugin_lifecycle, DurableBootstrapProvider, PluginComponent, PluginSource,
};
use drasi_source_postgres::config::{Mode, PostgresSourceConfig};
use drasi_source_postgres::{PostgresTransactionConfig, PostgresTransactionsSource};
use std::sync::Arc;

pub struct DirectSource {
    inner: PostgresTransactionsSource,
    stream: StreamId,
    config: PostgresTransactionConfig,
    /// The query's progress, which the snapshot reads; outside a graph the
    /// source reads it too.
    progress: SourceProgressReader,
    /// In a graph, the source's own port view, which it reads instead.
    view: Option<Arc<QuerySourceProgress>>,
    snapshot: Option<Arc<PostgresSnapshot>>,
}

impl DirectSource {
    /// The plugin's declaration of the same whole-commit source, on
    /// persistent progress.
    fn declaration(&self) -> drasi_lib::graph::InstanceDeclaration {
        drasi_source_postgres::declaration(
            self.inner.descriptor(),
            &PostgresSourceConfig {
                mode: Mode::Transactions,
                stream: self.stream.as_str().to_owned(),
                coordinated_snapshot: self.snapshot.is_some(),
                persistent: false,
                settings: self.config.clone(),
            },
            Some(true),
        )
    }

    pub fn new(
        id: ComponentId,
        stream: StreamId,
        config: PostgresTransactionConfig,
        progress: impl Into<SourceProgressReader>,
    ) -> Result<Self> {
        let progress = progress.into();
        Ok(Self {
            inner: PostgresTransactionsSource::new(
                id,
                stream.clone(),
                config.clone(),
                progress.read_only(),
                false,
            )?,
            stream,
            config,
            progress,
            view: None,
            snapshot: None,
        })
    }

    /// Read the source's own port view, which the graph keeps from its
    /// subscribers, as a source in a graph must.
    pub fn with_port_view(mut self) -> Result<Self> {
        let id = self.inner.descriptor().id().clone();
        let view = Arc::new(QuerySourceProgress::port_view(
            self.progress.graph_id(),
            id.clone(),
            None,
        )?);
        self.inner = PostgresTransactionsSource::new(
            id,
            self.stream.clone(),
            self.config.clone(),
            SourceProgressReader::from(view.clone()).read_only(),
            self.snapshot.is_some(),
        )?;
        self.view = Some(view);
        Ok(self)
    }

    /// A source and the snapshot it hands its managed slot over to.
    pub fn coordinated(
        id: ComponentId,
        stream: StreamId,
        config: PostgresTransactionConfig,
        progress: impl Into<SourceProgressReader>,
    ) -> Result<(Self, Arc<PostgresSnapshot>)> {
        let progress = progress.into();
        let snapshot = Arc::new(PostgresSnapshot {
            inner: drasi_source_postgres::bootstrap::PostgresCoordinatedBootstrap::new(
                id.clone(),
                stream.clone(),
                config.clone(),
                progress.read_only(),
            )?,
            source: id.clone(),
            stream: stream.clone(),
            config: config.clone(),
            progress: progress.clone(),
        });
        let mut source = Self::new(id, stream, config, progress)?;
        snapshot.validate_source(&source)?;
        source.inner = PostgresTransactionsSource::new(
            source.inner.descriptor().id().clone(),
            source.stream.clone(),
            source.config.clone(),
            source.progress.read_only(),
            true,
        )?;
        source.snapshot = Some(snapshot.clone());
        Ok((source, snapshot))
    }
}

#[async_trait]
impl Component for DirectSource {
    /// The loaded plugin's declaration for the same mode: whole commits
    /// whose cursors require durable query progress.
    fn description(&self) -> ComponentDescription {
        self.declaration().relations
    }
    fn claims(&self) -> drasi_lib::graph::InstanceClaims {
        self.declaration().claims()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        self.inner.descriptor()
    }
    fn recovery_contract(&self) -> ComponentRecovery {
        ComponentRecovery::admitted(StorageDurability::LOCAL_PROCESS_RESTART)
    }
    /// The plugin factory's flat configuration for the same source.
    fn configuration(&self) -> Result<serde_json::Value> {
        let mut value = serde_json::to_value(&self.config)?;
        let object = value
            .as_object_mut()
            .ok_or_else(|| anyhow::anyhow!("PostgreSQL settings are not an object"))?;
        object.insert("stream".into(), self.stream.as_str().into());
        object.insert("coordinatedSnapshot".into(), self.snapshot.is_some().into());
        Ok(value)
    }
    async fn start(&mut self, context: &StartContext) -> Result<()> {
        let mut plugin = plugin_lifecycle::StartContext::new(context.scope().clone(), None);
        Ok(self.inner.start(&mut plugin).await?)
    }
    async fn stop(&mut self, context: &StopContext) -> Result<()> {
        let plugin = plugin_lifecycle::StopContext::new(context.scope().clone(), context.mode());
        Ok(self.inner.stop(&plugin).await?)
    }
    async fn initialize(&mut self, context: &InitializeContext) -> Result<()> {
        let plugin = plugin_lifecycle::InitializeContext::new(context.scope().clone());
        Ok(self.inner.initialize(&plugin).await?)
    }
    /// The source pauses at a transaction boundary while feedback
    /// keeps the replication connection alive.
    async fn pause(&mut self, context: &PauseContext) -> Result<()> {
        let plugin = plugin_lifecycle::PauseContext::new(context.scope().clone());
        Ok(self.inner.pause(&plugin).await?)
    }
    async fn resume(&mut self, context: &ResumeContext) -> Result<()> {
        let plugin = plugin_lifecycle::ResumeContext::new(context.scope().clone());
        Ok(self.inner.resume(&plugin).await?)
    }
    /// Erasing disposal drops the managed slots this source owns.
    async fn dispose(&mut self, context: &DisposeContext) -> Result<()> {
        let plugin = plugin_lifecycle::DisposeContext::new(
            context.scope().clone(),
            context.reason(),
            context.intent(),
            context.attempt(),
        )?;
        Ok(self.inner.dispose(&plugin).await?)
    }
}

#[async_trait]
impl EnvelopeSource for DirectSource {
    fn recovery_reader(&self) -> Option<SourceProgressReader> {
        Some(
            self.view
                .clone()
                .map_or_else(|| self.progress.clone(), SourceProgressReader::from),
        )
    }
    fn recovery_progress(&self) -> Option<Arc<QuerySourceProgress>> {
        self.view.clone().or_else(|| self.progress.local_owner())
    }
    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        self.inner.next().await
    }
}

/// The plugin's coordinated snapshot as a query bootstrap provider.
pub struct PostgresSnapshot {
    inner: drasi_source_postgres::bootstrap::PostgresCoordinatedBootstrap,
    source: ComponentId,
    stream: StreamId,
    config: PostgresTransactionConfig,
    progress: SourceProgressReader,
}

impl PostgresSnapshot {
    fn validate_source(&self, source: &DirectSource) -> Result<()> {
        anyhow::ensure!(
            self.source == *source.descriptor().id()
                && self.stream == source.stream
                && self.progress.same_owner(&source.progress)
                && serde_json::to_value(&self.config)? == serde_json::to_value(&source.config)?,
            "PostgreSQL snapshot resource does not match the source and its actual progress owner"
        );
        Ok(())
    }
}

#[async_trait]
impl SubscriberBootstrapProvider for PostgresSnapshot {
    fn recovery_reader(&self) -> Option<SourceProgressReader> {
        Some(self.progress.clone())
    }
    fn validate_subscriber_scope(
        &self,
        instance_id: &str,
        graph_id: &str,
        component_id: &ComponentId,
    ) -> Result<()> {
        self.inner
            .validate_subscriber_scope(instance_id, graph_id, component_id)
    }
    async fn prepare_with_state(&self, state: &dyn BootstrapState) -> Result<BootstrapPreparation> {
        self.inner.prepare(Some(state)).await
    }
    async fn snapshot(&self) -> Result<BootstrapSnapshot> {
        self.inner.snapshot(None).await
    }
    async fn snapshot_with_state(&self, state: &dyn BootstrapState) -> Result<BootstrapSnapshot> {
        self.inner.snapshot(Some(state)).await
    }
    async fn complete_snapshot(&self) -> Result<Vec<BootstrapWatermark>> {
        self.inner.complete_snapshot().await
    }
    fn completion_state(&self) -> Result<Option<bytes::Bytes>> {
        self.inner.completion_state()
    }
    async fn stop(&self) -> Result<()> {
        self.inner.stop().await
    }
}
