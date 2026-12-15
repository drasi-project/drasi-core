// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use drasi_mysql_common::capture::standalone_snapshot::StandaloneSnapshot;
use drasi_plugin_sdk::types::interface::FailureSurvival;
use drasi_plugin_sdk::SubscriberScope;
use std::sync::atomic::{AtomicBool, Ordering};

/// The standalone snapshot is not quiescent: a volatile query that completed
/// its snapshot refreshes it on restart (the live source does not replay what
/// it missed), so it declares a durable completion. It never returns a
/// watermark or completion state.
pub(crate) struct Provider {
    pub(crate) scope: SubscriberScope,
    pub(crate) inner: StandaloneSnapshot,
    pub(crate) refresh_pending: AtomicBool,
}

#[async_trait]
impl DurableBootstrapProvider for Provider {
    fn validate_subscriber_scope(
        &self,
        instance: &str,
        graph: &str,
        query: &ComponentId,
    ) -> Result<()> {
        self.scope
            .validate(instance, graph, query, "MySQL standalone snapshot")
    }
    fn recovery_reader(&self) -> Option<SourceProgressView> {
        None
    }
    async fn prepare(&self, state: Option<&dyn BootstrapState>) -> Result<BootstrapPreparation> {
        self.inner.prepare().await?;
        let Some(state) = state else {
            return Ok(BootstrapPreparation::Ready);
        };
        match state.durability().process_restart {
            FailureSurvival::Guaranteed => Ok(BootstrapPreparation::Ready),
            FailureSurvival::NotGuaranteed => {
                if self.inner.completed() && !self.refresh_pending.swap(true, Ordering::AcqRel) {
                    return Ok(BootstrapPreparation::RefreshVolatile);
                }
                self.refresh_pending.store(false, Ordering::Release);
                Ok(BootstrapPreparation::Ready)
            }
            FailureSurvival::Unknown => {
                anyhow::bail!("MySQL snapshot requires known query storage durability")
            }
        }
    }
    fn has_pending_snapshot(&self) -> Result<bool> {
        Ok(false)
    }
    async fn snapshot(&self, _: Option<&dyn BootstrapState>) -> Result<BootstrapSnapshot> {
        self.inner.snapshot().await
    }
    async fn complete_snapshot(&self) -> Result<Vec<BootstrapWatermark>> {
        self.inner.complete().await?;
        Ok(Vec::new())
    }
    fn completion_state(&self) -> Result<Option<bytes::Bytes>> {
        Ok(None)
    }
    async fn stop(&self) -> Result<()> {
        self.inner.stop().await
    }
}
