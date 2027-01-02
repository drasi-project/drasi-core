// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::sync::Arc;

use drasi_scripted_components::Script;

use crate::management::{
    memory::MemoryConfigStore, ConfigurationSession, ConfigurationStore, StoredConfiguration,
};

/// A configuration store that a test hands to the next instance, so it says that what it has stays.
/// A logged graph asks that of it (LG5).
pub(crate) struct KeptStore {
    store: MemoryConfigStore,
    /// The store of the log, whose crash ends the process.
    log: Option<Script>,
}

impl Default for KeptStore {
    fn default() -> Self {
        Self {
            store: MemoryConfigStore::of(StoredConfiguration::new(None, true)),
            log: None,
        }
    }
}

impl KeptStore {
    /// One that takes nothing more from a process that has ended at a write of this log.
    pub(crate) fn beside(log: &Script) -> Self {
        Self {
            log: Some(log.clone()),
            ..Self::default()
        }
    }
}

#[async_trait::async_trait]
impl ConfigurationStore for KeptStore {
    fn is_persistent(&self) -> bool {
        true
    }

    async fn open(&self, instance_id: &str) -> anyhow::Result<Arc<dyn ConfigurationSession>> {
        let session = self.store.open(instance_id).await?;
        if let Some(log) = self.log.clone() {
            let of_the_process = session.clone();
            // A test has one thread, so this comes before the instance hears of the crash.
            tokio::spawn(async move {
                while log.wait_crash().await.is_err() {}
                let _ = of_the_process.close().await;
            });
        }
        Ok(session)
    }
}
