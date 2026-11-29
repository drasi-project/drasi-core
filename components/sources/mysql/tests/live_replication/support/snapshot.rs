// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use anyhow::Result;
use async_trait::async_trait;
use bytes::Bytes;
use drasi_lib::computation::v1::*;
use drasi_mysql_common::replication::{MySqlConfig, MySqlSnapshot as Snapshot};
use std::sync::Arc;

/// The Rust boundary retains the actual query owner; the shared engine only
/// receives its read capability.
pub struct MySqlSnapshot {
    pub(super) inner: Arc<Snapshot>,
    source: ComponentId,
    stream: StreamId,
    config: MySqlConfig,
    progress: SourceProgressReader,
}

impl MySqlSnapshot {
    pub fn new(
        source: ComponentId,
        stream: StreamId,
        config: MySqlConfig,
        progress: impl Into<SourceProgressReader>,
    ) -> Result<Self> {
        let progress = progress.into();
        let inner = Arc::new(Snapshot::new(
            source.clone(),
            stream.clone(),
            config.clone(),
            progress.read_only(),
        )?);
        Ok(Self {
            inner,
            source,
            stream,
            config,
            progress,
        })
    }

    pub(super) fn validate_source(
        &self,
        source: &ComponentId,
        stream: &StreamId,
        config: &MySqlConfig,
        progress: &SourceProgressReader,
    ) -> Result<()> {
        anyhow::ensure!(
            &self.source == source
                && &self.stream == stream
                && self.progress.same_owner(progress)
                && serde_json::to_value(&self.config)? == serde_json::to_value(config)?,
            "MySQL snapshot does not match its source and actual consumer"
        );
        Ok(())
    }
}

#[async_trait]
impl ComputationBootstrapProvider for MySqlSnapshot {
    fn validate_query_scope(&self, instance: &str, graph: &str, query: &ComponentId) -> Result<()> {
        self.inner.validate_query_scope(instance, graph, query)
    }
    fn recovery_reader(&self) -> Option<SourceProgressReader> {
        Some(self.progress.clone())
    }
    async fn prepare_with_state(&self, state: &dyn BootstrapState) -> Result<BootstrapPreparation> {
        self.inner.prepare_with_state(state).await
    }
    async fn snapshot(&self) -> Result<ComputationBootstrapSnapshot> {
        self.inner.snapshot().await
    }
    async fn snapshot_with_state(
        &self,
        state: &dyn BootstrapState,
    ) -> Result<ComputationBootstrapSnapshot> {
        self.inner.snapshot_with_state(state).await
    }
    async fn complete_snapshot(&self) -> Result<Vec<BootstrapWatermark>> {
        self.inner.complete_snapshot().await
    }
    fn completion_state(&self) -> Result<Option<Bytes>> {
        self.inner.completion_state()
    }
    async fn stop(&self) -> Result<()> {
        self.inner.stop().await
    }
}
