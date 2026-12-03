// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The read-only SQL Server snapshot provider.

use anyhow::Result;
use async_trait::async_trait;
use drasi_mssql_common::capture::provider::SnapshotProvider;
use drasi_plugin_sdk::contracts::{BootstrapSnapshot, ComponentId};
use drasi_plugin_sdk::{QuiescentBootstrapProvider, SubscriberScope};

/// A query's read-only SQL Server snapshot.
pub struct MsSqlReadOnlySnapshot {
    inner: SnapshotProvider,
    scope: SubscriberScope,
}

impl MsSqlReadOnlySnapshot {
    pub(crate) fn new(inner: SnapshotProvider, scope: SubscriberScope) -> Self {
        Self { inner, scope }
    }
}

#[async_trait]
impl QuiescentBootstrapProvider for MsSqlReadOnlySnapshot {
    fn validate_subscriber_scope(
        &self,
        instance: &str,
        graph: &str,
        query: &ComponentId,
    ) -> Result<()> {
        self.scope
            .validate(instance, graph, query, "SQL Server snapshot")
    }
    async fn snapshot(&self) -> Result<BootstrapSnapshot> {
        self.inner.snapshot().await
    }
    async fn stop(&self) -> Result<()> {
        self.inner.stop().await
    }
}
