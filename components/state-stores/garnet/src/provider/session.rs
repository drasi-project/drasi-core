// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::sync::Arc;

use async_trait::async_trait;
use drasi_core::{
    graph::{BlockingFailures, BlockingScope, BundleCleanup},
    interface::IndexError,
};

use crate::GarnetSessionState;

/// The cleanup owner of one bundle: its operations run in `work`, and
/// shutdown discards a session the bundle left open once they have ended.
pub(super) struct SessionCleanup {
    state: Arc<GarnetSessionState>,
    work: Arc<BlockingScope>,
}

impl SessionCleanup {
    pub(super) fn new(state: Arc<GarnetSessionState>, work: Arc<BlockingScope>) -> Self {
        Self { state, work }
    }
}

#[async_trait]
impl BundleCleanup for SessionCleanup {
    fn cancel(&self) {
        self.work.cancel();
    }

    async fn quiesce(&self) -> Result<(), IndexError> {
        self.work.quiesce().await
    }

    async fn shutdown(&self) -> Result<(), IndexError> {
        let mut failures = Vec::new();
        if let Err(error) = self.work.shutdown().await {
            failures.push(error);
        }
        if let Err(error) = self.state.rollback() {
            failures.push(error);
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(crate::failure::permanent(BlockingFailures(failures)))
        }
    }
}
