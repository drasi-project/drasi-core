// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The read-only SQL Server snapshot provider.

use anyhow::Result;
use async_trait::async_trait;
use drasi_mssql_common::capture::provider::SnapshotProvider;
use drasi_plugin_sdk::contracts::BootstrapSnapshot;
use drasi_plugin_sdk::QuiescentBootstrapProvider;

/// A query's read-only SQL Server snapshot.
pub struct MsSqlSnapshot {
    inner: SnapshotProvider,
}

impl MsSqlSnapshot {
    pub(crate) fn new(inner: SnapshotProvider) -> Self {
        Self { inner }
    }
}

#[async_trait]
impl QuiescentBootstrapProvider for MsSqlSnapshot {
    async fn snapshot(&self) -> Result<BootstrapSnapshot> {
        self.inner.snapshot().await
    }
    async fn stop(&self) -> Result<()> {
        self.inner.stop().await
    }
}
