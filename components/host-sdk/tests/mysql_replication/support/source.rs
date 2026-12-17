// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::MySqlSnapshot;
use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_lib::graph::*;
use drasi_mysql_common::capture::{
    declaration,
    source::{Activation, MySqlBinlogCapture},
    MySqlConfig, MySqlProgress,
};
use std::sync::Arc;

pub struct MySqlSource {
    inner: MySqlBinlogCapture,
    progress: Option<SourceProgressReader>,
    stream: StreamId,
    snapshot: Option<Arc<MySqlSnapshot>>,
    /// Where replay progress is kept, which decides the declared description.
    declared: MySqlProgress,
}

impl MySqlSource {
    pub fn new(
        id: ComponentId,
        stream: StreamId,
        config: MySqlConfig,
        progress: Option<Arc<QuerySourceProgress>>,
    ) -> Result<Self> {
        Self::new_with_progress_reader(id, stream, config, progress.map(Into::into))
    }
    pub fn new_with_progress_reader(
        id: ComponentId,
        stream: StreamId,
        config: MySqlConfig,
        progress: Option<SourceProgressReader>,
    ) -> Result<Self> {
        let inner = MySqlBinlogCapture::new(
            id,
            stream.clone(),
            config,
            progress.as_ref().map(SourceProgressReader::read_only),
        )?;
        let declared = if progress.is_some() {
            MySqlProgress::Single
        } else {
            MySqlProgress::None
        };
        Ok(Self {
            inner,
            progress,
            stream,
            snapshot: None,
            declared,
        })
    }
    pub fn coordinated(
        id: ComponentId,
        stream: StreamId,
        config: MySqlConfig,
        progress: impl Into<SourceProgressReader>,
    ) -> Result<(Self, Arc<MySqlSnapshot>)> {
        let progress = progress.into();
        let snapshot = Arc::new(MySqlSnapshot::new(
            id.clone(),
            stream.clone(),
            config.clone(),
            progress.clone(),
        )?);
        let source = Self::with_snapshot(id, stream, config, progress, snapshot.clone())?;
        Ok((source, snapshot))
    }
    pub fn with_snapshot(
        id: ComponentId,
        stream: StreamId,
        config: MySqlConfig,
        progress: impl Into<SourceProgressReader>,
        snapshot: Arc<MySqlSnapshot>,
    ) -> Result<Self> {
        let progress = progress.into();
        snapshot.validate_source(&id, &stream, &config, &progress)?;
        let inner = MySqlBinlogCapture::with_snapshot(
            id,
            stream.clone(),
            config,
            snapshot
                .inner
                .recovery_reader()
                .context("snapshot reader")?,
            snapshot.inner.clone(),
        )?;
        Ok(Self {
            inner,
            progress: Some(progress),
            stream,
            snapshot: Some(snapshot),
            declared: MySqlProgress::Single,
        })
    }
    /// Read the source's own port view, which the graph keeps from its
    /// subscribers, as a source in a graph must.
    pub fn with_port_view(mut self) -> Result<Self> {
        let Some(progress) = &self.progress else {
            return Ok(self);
        };
        let id = self.inner.descriptor().id().clone();
        let view = SourceProgressReader::from(Arc::new(QuerySourceProgress::port_view(
            progress.graph_id(),
            id.clone(),
            None,
        )?));
        let config = self.inner.config().clone();
        self.inner = match &self.snapshot {
            Some(snapshot) => MySqlBinlogCapture::with_snapshot(
                id,
                self.stream.clone(),
                config,
                view.read_only(),
                snapshot.inner.clone(),
            )?,
            None => {
                MySqlBinlogCapture::new(id, self.stream.clone(), config, Some(view.read_only()))?
            }
        };
        self.progress = Some(view);
        Ok(self)
    }
}

#[async_trait]
impl Component for MySqlSource {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        declaration(self.declared, self.inner.descriptor()).relations
    }
    fn claims(&self) -> drasi_lib::graph::InstanceClaims {
        declaration(self.declared, self.inner.descriptor()).claims()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        self.inner.descriptor()
    }
    fn source_schema_reader(&self) -> Option<Arc<dyn SourceSchemaReader>> {
        Some(self.inner.schema_reader())
    }
    fn configuration(&self) -> Result<serde_json::Value> {
        self.inner.configuration()
    }
    fn recovery_contract(&self) -> ComponentRecovery {
        let contract = self
            .inner
            .replay_retention()
            .map(ComponentRecovery::admitted)
            .unwrap_or_default();
        if let (Some(_), Some(progress)) = (self.inner.replay_retention(), &self.progress) {
            contract.replay_until(progress.component_id().clone())
        } else {
            contract
        }
    }
    /// Waits for progress readiness within the host deadline and
    /// cancellation, then opens replication.
    async fn start(&mut self, context: &drasi_lib::graph::StartContext) -> Result<()> {
        let scope = context.scope();
        self.inner
            .start_with(Activation {
                cancellation: Some(scope.cancellation()),
                deadline: scope.deadline(),
                credentials: None,
            })
            .await
    }
    /// `Drain` closes replication gracefully; `Abort` cancels the worker.
    async fn stop(&mut self, context: &drasi_lib::graph::StopContext) -> Result<()> {
        self.inner
            .stop_with(context.mode(), context.scope().deadline())
            .await
    }
    /// The engine validates its configuration at construction and opens no
    /// connection before start.
    async fn initialize(&mut self, _context: &drasi_lib::graph::InitializeContext) -> Result<()> {
        Ok(())
    }
    /// The source pauses at a transaction boundary while the
    /// replication connection stays open.
    async fn pause(&mut self, context: &drasi_lib::graph::PauseContext) -> Result<()> {
        let scope = context.scope();
        self.inner
            .pause(scope.deadline(), Some(scope.cancellation()))
            .await
    }
    async fn resume(&mut self, _context: &drasi_lib::graph::ResumeContext) -> Result<()> {
        self.inner.resume();
        Ok(())
    }
    /// The source owns no server-side state, so erasing disposal has
    /// nothing to remove; dispose retires the schema reader.
    async fn dispose(&mut self, _context: &drasi_lib::graph::DisposeContext) -> anyhow::Result<()> {
        self.inner.dispose();
        Ok(())
    }
}
#[async_trait]
impl Source for MySqlSource {
    fn recovery_reader(&self) -> Option<SourceProgressReader> {
        self.progress.clone()
    }
    fn recovery_progress(&self) -> Option<Arc<QuerySourceProgress>> {
        self.progress
            .as_ref()
            .and_then(SourceProgressReader::local_owner)
    }
    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        self.inner.next().await
    }
}
