// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use drasi_core::{
    graph::{BundleCleanup, IndexBundle, IndexProvider},
    interface::{IndexError, StorageDurability},
};
use std::sync::atomic::{AtomicBool, Ordering};

struct CleanupGate {
    held: AtomicBool,
    entered: Notify,
    resume: Notify,
}

struct GatedProvider {
    inner: Arc<RocksDbGraphIndexProvider>,
    gate: Arc<CleanupGate>,
}

struct GatedCleanup {
    inner: Arc<dyn BundleCleanup>,
    gate: Arc<CleanupGate>,
}

#[async_trait]
impl BundleCleanup for GatedCleanup {
    fn cancel(&self) {
        self.inner.cancel();
    }
    async fn shutdown(&self) -> Result<(), IndexError> {
        self.inner.shutdown().await?;
        if self.gate.held.load(Ordering::Acquire) {
            self.gate.entered.notify_one();
            self.gate.resume.notified().await;
        }
        Ok(())
    }
    async fn quiesce(&self) -> Result<(), IndexError> {
        self.inner.quiesce().await
    }
}

#[async_trait]
impl IndexProvider for GatedProvider {
    async fn create_indexes(
        &self,
        graph: &str,
        component: &drasi_core_types::ComponentId,
    ) -> Result<IndexBundle, IndexError> {
        let indexes = self.inner.create_indexes(graph, component).await?;
        let inner = indexes.cleanup().expect("actual RocksDB cleanup").clone();
        Ok(indexes.with_cleanup(Arc::new(GatedCleanup {
            inner,
            gate: self.gate.clone(),
        })))
    }
    fn is_volatile(&self) -> bool {
        false
    }
    fn durability(&self) -> StorageDurability {
        self.inner.durability()
    }
}

#[tokio::test(flavor = "current_thread")]
async fn failed_query_does_not_expose_uncertain_retained_state() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let mut query = create(
        directory.path(),
        "MATCH (n:Item) RETURN abs(n.value) AS value",
        1,
    )?;
    query.initialize(&crate::hooks::initialize()).await?;
    let reader = query
        .query_api()
        .context("query API")?
        .recovery_reader()
        .context("recovery reader")?;
    query.start(&crate::hooks::start()).await?;
    let output = query
        .transform(input(
            SourceChange::Insert {
                element: item(5, 1),
            },
            1,
        )?)
        .await?;
    query.delivery_completed(&output).await?;
    let committed = reader.recovery_head().await?;
    let mut invalid = item(5, 2);
    if let Element::Node { properties, .. } = &mut invalid {
        *properties = ElementPropertyMap::from(json!({"value":"not a number"}));
    }
    assert!(query
        .transform(input(SourceChange::Replace { element: invalid }, 2)?)
        .await
        .is_err());
    query.stop(&crate::hooks::stop()).await?;
    assert!(matches!(
        reader.recovery_head().await,
        Err(OutputReadError::NotReady(_))
    ));
    query.start(&crate::hooks::start()).await?;
    assert_eq!(reader.recovery_head().await?, committed);
    query.stop(&crate::hooks::stop()).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn retained_query_reads_require_completed_host_cleanup_after_plugin_stop() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let gate = Arc::new(CleanupGate {
        held: AtomicBool::new(false),
        entered: Notify::new(),
        resume: Notify::new(),
    });
    let mut query = factory()?.create_component_with_processing(
        component_id()?,
        json!({"query": QUERY}),
        scope(1),
        Arc::new(GatedProvider {
            inner: provider(directory.path())?,
            gate: gate.clone(),
        }),
    )?;
    query.initialize(&crate::hooks::initialize()).await?;
    let recovery = query
        .query_api()
        .context("query API")?
        .recovery_reader()
        .context("recovery reader")?;
    query.start(&crate::hooks::start()).await?;
    let output = query
        .transform(input(
            SourceChange::Insert {
                element: item(5, 1),
            },
            1,
        )?)
        .await?;
    query.delivery_completed(&output).await?;
    let head = recovery.recovery_head().await?;
    gate.held.store(true, Ordering::Release);
    {
        let stop_context = crate::hooks::stop();
        let mut stop = Box::pin(query.stop(&stop_context));
        tokio::select! {
            result = &mut stop => anyhow::bail!("cleanup finished before release: {result:?}"),
            reached = tokio::time::timeout(Duration::from_secs(10), gate.entered.notified()) =>
                reached.context("host cleanup did not start")?,
        }
        assert!(matches!(
            recovery.recovery_head().await,
            Err(OutputReadError::NotReady(_))
        ));
        assert!(matches!(
            recovery.recovery_view(None).await,
            Err(OutputReadError::NotReady(_))
        ));
    }
    assert!(
        query.start(&crate::hooks::start()).await.is_err(),
        "cancelled cleanup cannot permit restart"
    );
    gate.held.store(false, Ordering::Release);
    gate.resume.notify_one();
    tokio::time::timeout(Duration::from_secs(10), query.stop(&crate::hooks::stop())).await??;
    assert_eq!(recovery.recovery_head().await?, head);
    assert_eq!(recovery.recovery_view(None).await?.snapshot.rows.len(), 1);
    Ok(())
}
