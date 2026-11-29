// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::bootstrap::provider as sqlite;
use drasi_host_sdk::computation::PluginBootstrapResource;

pub(super) const TEXT: &str = "MATCH (n:items) RETURN sum(n.amount) AS total";

#[path = "durable_composite.rs"]
mod composite;
#[path = "durable_sqlite.rs"]
mod coordinated;
#[path = "evaluator.rs"]
mod evaluator;
#[path = "durable_bootstrap_lifecycle.rs"]
mod lifecycle;

fn reader(query: &PluginComponentProxy) -> Result<Arc<dyn SnapshotProvider>> {
    query
        .output_readers()
        .ports()
        .get(&PortId::try_new("out")?)
        .and_then(|readers| readers.snapshot())
        .cloned()
        .context("missing query snapshot")
}

pub(super) fn total(snapshot: &OutputSnapshot) -> Result<f64> {
    let mut rows = snapshot.records().values();
    let record = rows.next().context("missing aggregate row")?;
    assert!(rows.next().is_none());
    let decoded = QueryChangeCodec::decode_row(record)?;
    QueryChangeCodec::row_values_to_json(&decoded.values)["total"]
        .as_f64()
        .context("missing total")
}

pub(super) fn file_provider(
    database: &Path,
    generation: u64,
) -> Result<Arc<drasi_host_sdk::computation::PluginBootstrapProxy>> {
    let bootstrap = computation::load(sqlite::bootstrap_library())?;
    let bootstrap = bootstrap
        .bootstrap_factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref() == "drasi.sqlite/file-bootstrap"
        })
        .context("missing SQLite file bootstrap")?;
    bootstrap.create_query_provider(
        component_id()?,
        sqlite::provider_configuration(database),
        scope(generation),
        None,
        sqlite::provider_session(sqlite::PROVIDER_SOURCE, "sqlite/out")?,
    )
}

fn file_query(database: &Path, indexes: &Path, generation: u64) -> Result<PluginComponentProxy> {
    let provider = file_provider(database, generation)?;
    let mut query = factory()?.create_component_with_processing(
        component_id()?,
        json!({"query": TEXT, "bootstrap": true}),
        scope(generation),
        super::provider(indexes)?,
    )?;
    query.bind_bootstrap_provider(Arc::new(PluginBootstrapResource(provider)))?;
    Ok(query)
}

async fn file_bootstrap() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let database = directory.path().join("source.sqlite");
    let indexes = directory.path().join("indexes");
    sqlite::create_database(&database)?;
    let mut query = file_query(&database, &indexes, 1)?;
    query.initialize(&crate::hooks::initialize_ctx()).await?;
    let progress = query
        .processing_progress_owner()
        .context("missing actual progress owner")?;
    assert!(!progress.snapshot().recovered);
    query.start(&crate::hooks::start_ctx()).await?;
    assert!(query.continue_transform().await?.is_empty());
    let snapshot = reader(&query)?.snapshot().await?;
    assert_eq!(total(&snapshot)?, 30.0);
    assert_eq!(snapshot.cursor().sequence(), 0);
    assert!(snapshot.cursor().producer().persistent());
    let observed = super::shared_output::observation(&query).await?;
    assert_eq!(observed.cursor, *snapshot.cursor());
    assert_eq!(observed.live_results, 1);
    assert_eq!(observed.outbox_size, 0);
    assert_eq!(observed.oldest_sequence, None);
    assert!(progress.snapshot().ready && progress.snapshot().bootstrap_complete);
    assert!(
        progress.snapshot().checkpoints.is_empty(),
        "row ordinals are not source checkpoints"
    );
    let producer = snapshot.cursor().producer().clone();
    query.stop(&crate::hooks::stop_ctx()).await?;
    drop(query);

    rusqlite::Connection::open(&database)?.execute("INSERT INTO items VALUES (3, 30)", [])?;
    let mut query = file_query(&database, &indexes, 2)?;
    query.initialize(&crate::hooks::initialize_ctx()).await?;
    query.start(&crate::hooks::start_ctx()).await?;
    let reopened = reader(&query)?.snapshot().await?;
    assert_eq!(
        total(&reopened)?,
        30.0,
        "completed initialization must not read the file again"
    );
    assert_eq!(reopened.cursor().producer(), &producer);
    assert_eq!(reopened.cursor().sequence(), 0);
    let observed = super::shared_output::observation(&query).await?;
    assert_eq!(observed.live_results, 1);
    assert_eq!(observed.outbox_size, 0);
    assert!(query.continue_transform().await?.is_empty());
    query.stop(&crate::hooks::stop_ctx()).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn indexed_file_bootstrap_commits_and_reopens_current_thread() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(30), file_bootstrap()).await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn indexed_file_bootstrap_commits_and_reopens_multi_thread() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(30), file_bootstrap()).await?
}

async fn volatile_file_bootstrap() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let database = directory.path().join("source.sqlite");
    sqlite::create_database(&database)?;
    let mut query = factory()?.create_component_with_processing(
        component_id()?,
        json!({"query": TEXT, "bootstrap": true, "volatile": true}),
        scope(1),
        Arc::new(drasi_core::computation::InMemoryComputationProvider),
    )?;
    query.initialize(&crate::hooks::initialize_ctx()).await?;
    query.bind_bootstrap_provider(Arc::new(PluginBootstrapResource(file_provider(
        &database, 1,
    )?)))?;
    query.start(&crate::hooks::start_ctx()).await?;
    let original = reader(&query)?.snapshot().await?;
    assert_eq!(total(&original)?, 30.0);
    assert!(!original.cursor().producer().persistent());
    assert!(
        !query
            .processing_progress_owner()
            .context("actual volatile owner")?
            .snapshot()
            .persistent
    );
    query.stop(&crate::hooks::stop_ctx()).await?;
    rusqlite::Connection::open(&database)?.execute("INSERT INTO items VALUES (3, 30)", [])?;
    query.start(&crate::hooks::start_ctx()).await?;
    let retained = reader(&query)?.snapshot().await?;
    assert_eq!(total(&retained)?, 30.0);
    assert_eq!(retained.cursor().producer(), original.cursor().producer());
    query.stop(&crate::hooks::stop_ctx()).await?;
    query.dispose(&crate::hooks::erase_ctx()).await?;
    assert_eq!(
        rusqlite::Connection::open(&database)?.query_row(
            "SELECT count(*) FROM items",
            [],
            |row| row.get::<_, i64>(0)
        )?,
        3
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn indexed_volatile_file_bootstrap_retains_state_current_thread() -> Result<()> {
    volatile_file_bootstrap().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn indexed_volatile_file_bootstrap_retains_state_multi_thread() -> Result<()> {
    volatile_file_bootstrap().await
}

struct InterruptedMemoryBootstrap(std::sync::atomic::AtomicBool);

#[async_trait]
impl ComputationBootstrapProvider for InterruptedMemoryBootstrap {
    async fn snapshot(&self) -> Result<ComputationBootstrapSnapshot> {
        let failing = self.0.load(std::sync::atomic::Ordering::Acquire);
        let row = if failing {
            item(10, 1)
        } else {
            item_with_id("replacement", 7, 2)
        };
        let mut changes = vec![Ok(input(SourceChange::Insert { element: row }, 1)?.envelope)];
        if failing {
            changes.push(Err(anyhow::anyhow!("interrupted memory bootstrap")));
        }
        Ok(ComputationBootstrapSnapshot {
            changes: Box::pin(futures_util::stream::iter(changes)),
            watermarks: Vec::new(),
        })
    }
}

async fn volatile_bootstrap_recovery() -> Result<()> {
    let provider = Arc::new(InterruptedMemoryBootstrap(
        std::sync::atomic::AtomicBool::new(true),
    ));
    let mut query = factory()?.create_component_with_processing(
        component_id()?,
        json!({"query": QUERY, "bootstrap": true, "volatile": true, "recovery": "auto_reset"}),
        scope(1),
        Arc::new(drasi_core::computation::InMemoryComputationProvider),
    )?;
    query.initialize(&crate::hooks::initialize_ctx()).await?;
    query.bind_bootstrap_provider(Arc::new(PluginBootstrapResource(provider.clone())))?;
    let owner = query
        .processing_progress_owner()
        .context("actual progress owner")?;
    assert!(query.start(&crate::hooks::start_ctx()).await.is_err());
    assert!(reader(&query)?.snapshot().await.is_err());
    // The failed start stays visible, so a reader waiting for this query to
    // become ready fails instead of waiting for an activation that ended.
    assert!(owner.snapshot().failure.is_some());
    assert!(owner.wait_ready().await.is_err());
    provider
        .0
        .store(false, std::sync::atomic::Ordering::Release);
    query.start(&crate::hooks::start_ctx()).await?;
    assert!(owner.wait_ready().await?.failure.is_none());
    assert_eq!(total(&reader(&query)?.snapshot().await?)?, 7.0);
    query.stop(&crate::hooks::stop_ctx()).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn indexed_volatile_bootstrap_resets_partial_state_current_thread() -> Result<()> {
    volatile_bootstrap_recovery().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn indexed_volatile_bootstrap_resets_partial_state_multi_thread() -> Result<()> {
    volatile_bootstrap_recovery().await
}

async fn memory_file_query(
    database: &Path,
    query: &str,
) -> Result<(
    PluginComponentProxy,
    Arc<drasi_host_sdk::computation::PluginBootstrapProxy>,
)> {
    let provider = file_provider(database, 1)?;
    let mut component = factory()?.create_component_with_processing(
        component_id()?,
        json!({"query": query, "bootstrap": true, "volatile": true, "recovery": "auto_reset"}),
        scope(1),
        Arc::new(drasi_core::computation::InMemoryComputationProvider),
    )?;
    component
        .initialize(&crate::hooks::initialize_ctx())
        .await?;
    component.bind_bootstrap_provider(Arc::new(PluginBootstrapResource(provider.clone())))?;
    Ok((component, provider))
}

#[tokio::test(flavor = "current_thread")]
async fn missing_sqlite_file_is_an_error_and_cleanup_allows_retry() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("missing.db");
    let (mut query, provider) = memory_file_query(&path, TEXT).await?;
    let exercise = async {
        assert!(query.start(&crate::hooks::start_ctx()).await.is_err());
        assert!(!path.exists());
        assert!(reader(&query)?.snapshot().await.is_err());
        provider.freeze_for_retirement()?.resume();
        query.stop(&crate::hooks::stop_ctx()).await?;
        sqlite::create_database(&path)?;
        query.start(&crate::hooks::start_ctx()).await?;
        assert_eq!(total(&reader(&query)?.snapshot().await?)?, 30.0);
        provider.freeze_for_retirement()?.resume();
        query.stop(&crate::hooks::stop_ctx()).await?;
        Ok::<(), anyhow::Error>(())
    };
    tokio::time::timeout(Duration::from_secs(15), exercise).await?
}

#[tokio::test(flavor = "current_thread")]
async fn failed_consumer_cancels_and_stops_the_real_sqlite_stream() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("invalid-value.db");
    sqlite::create_database(&path)?;
    {
        let mut connection = rusqlite::Connection::open(&path)?;
        let transaction = connection.transaction()?;
        transaction.execute("UPDATE items SET amount = 'not-a-number' WHERE id = 2", [])?;
        for id in 3..=128 {
            transaction.execute("INSERT INTO items VALUES (?1, 20)", [id])?;
        }
        transaction.commit()?;
    }
    let (mut query, provider) =
        memory_file_query(&path, "MATCH (n:items) RETURN abs(n.amount) AS value").await?;
    let exercise = async {
        assert!(query.start(&crate::hooks::start_ctx()).await.is_err());
        assert!(reader(&query)?.snapshot().await.is_err());
        provider.freeze_for_retirement()?.resume();
        query.stop(&crate::hooks::stop_ctx()).await?;
        rusqlite::Connection::open(&path)?
            .execute("UPDATE items SET amount = 20 WHERE id = 2", [])?;
        query.start(&crate::hooks::start_ctx()).await?;
        assert_eq!(reader(&query)?.snapshot().await?.records().len(), 128);
        provider.freeze_for_retirement()?.resume();
        query.stop(&crate::hooks::stop_ctx()).await?;
        Ok::<(), anyhow::Error>(())
    };
    tokio::time::timeout(Duration::from_secs(15), exercise).await?
}
