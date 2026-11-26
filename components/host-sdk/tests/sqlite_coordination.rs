// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Journal coordination of the SQLite source plugin
//! (`drasi-computation-source-sqlite`) and its paired bootstrap plugin
//! (`drasi-computation-bootstrap-sqlite`), loaded statically through the Host
//! SDK. Each test drives the plugin's source component and real continuous
//! queries directly, so it controls which query consumes which transaction,
//! and writes through the source's authenticated REST API.

use anyhow::{Context, Result};
use drasi_core::computation::ComputationIndexProvider;
use drasi_host_sdk::computation::{
    NativeBootstrapFactory, NativeComponentProxy, NativeFactory, NativePlugin, NativeServices,
};
use drasi_index_rocksdb::{
    computation::RocksDbComputationProvider, RocksDbMemoryBudget, RocksIndexOptions,
};
use drasi_lib::computation::v1::*;
use serde_json::{json, Value};
use std::{
    net::TcpListener,
    num::{NonZeroU64, NonZeroUsize},
    path::Path,
    sync::Arc,
    time::Duration,
};
use tokio::time::timeout;

#[path = "sqlite_coordination/consumers.rs"]
mod consumers;
#[path = "sqlite_coordination/snapshot.rs"]
mod snapshot;

/// The instance and graph of every source, provider and query. A standalone
/// query's recovery scope is its graph, so both are the same.
const GRAPH: &str = "sqlite-coordination";
const SOURCE_ID: &str = "00000000-0000-0000-0000-00000000004d";
const QUERY_ID: &str = "00000000-0000-0000-0000-00000000002e";
const TOKEN: &str = "sqlite-coordination-rest-token";
const DEADLINE: Duration = Duration::from_secs(10);

pub(crate) mod lifecycle_ctx {
    use drasi_lib::computation::v1::{
        CancellationToken, DisposeContext, DisposeReason, OperationScope, StartContext,
        StateIntent, StopContext, StopMode,
    };

    /// Keeps a context alive for futures that outlive the calling statement.
    pub(crate) fn held<T>(value: T) -> &'static T {
        Box::leak(Box::new(value))
    }
    /// Each call gets a fresh operation id, as the graph would issue.
    fn scope(operation: &str) -> OperationScope {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        OperationScope::new(
            format!("{operation}-{id}"),
            "component",
            1,
            None,
            CancellationToken::new(),
        )
    }
    pub(crate) fn initialize() -> drasi_lib::computation::v1::InitializeContext {
        drasi_lib::computation::v1::InitializeContext::new(scope("test-initialize"))
    }
    pub(crate) fn start() -> StartContext {
        StartContext::new(scope("test-start"))
    }
    pub(crate) fn stop() -> StopContext {
        StopContext::new(scope("test-stop"), StopMode::Drain)
    }
    pub(crate) fn erase() -> DisposeContext {
        DisposeContext::new(
            scope("test-erase"),
            DisposeReason::Removal,
            StateIntent::Erase,
            1,
        )
        .expect("valid dispose context")
    }
}

fn size(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).expect("positive test bound")
}
fn id(value: &str) -> ComponentId {
    ComponentId::try_new(value).expect("test component ID")
}
fn stream(value: &str) -> StreamId {
    StreamId::try_new(value).expect("test stream ID")
}
fn limits() -> SourceTransactionLimits {
    SourceTransactionLimits {
        max_changes: size(64),
        max_bytes: size(1 << 20),
        max_duration_ms: NonZeroU64::new(5000).expect("transaction deadline"),
    }
}
fn port() -> Result<u16> {
    Ok(TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port())
}

/// A journal source's flat configuration for `path/source.db`, capturing every
/// table, with its authenticated REST and SQL API on `port`.
fn config(path: &Path, port: u16) -> Value {
    json!({
        "stream": "changes",
        "path": path.join("source.db"),
        "maxTransactionChanges": 64,
        "maxTransactionBytes": 1 << 20,
        "maxTransactionDurationMs": 5000,
        "maxSqlBytes": 65536,
        "commandCapacity": 4,
        "outputCapacity": 2,
        "shutdownTimeoutMs": 5000,
        "pageSize": 64,
        "maxJournalTransactions": 8,
        "maxJournalBytes": 8 << 20,
        "restApi": true,
        "restPort": port,
        "authToken": TOKEN,
        "sqlApi": true,
    })
}

fn scope() -> drasi_computation_plugin_sdk::Scope {
    drasi_computation_plugin_sdk::Scope {
        instance_id: GRAPH.into(),
        graph_id: GRAPH.into(),
        generation: 1,
    }
}

/// The statically linked plugin, defined once so that every source and
/// provider of a test belongs to the same actual factories.
fn plugin(
    cell: &'static std::sync::OnceLock<Arc<NativePlugin>>,
    define: fn() -> Result<Arc<NativePlugin>>,
) -> Result<Arc<NativePlugin>> {
    if let Some(plugin) = cell.get() {
        return Ok(plugin.clone());
    }
    let plugin = define()?;
    Ok(cell.get_or_init(|| plugin).clone())
}

fn source_factory(kind: &str) -> Result<Arc<NativeFactory>> {
    static PLUGIN: std::sync::OnceLock<Arc<NativePlugin>> = std::sync::OnceLock::new();
    plugin(&PLUGIN, || {
        NativePlugin::from_definition(drasi_computation_source_sqlite::plugin()?)
    })?
    .factories()
    .iter()
    .find(|factory| factory.metadata().implementation.name.as_ref() == kind)
    .cloned()
    .with_context(|| format!("SQLite source factory {kind}"))
}

fn bootstrap_factory(kind: &str) -> Result<Arc<NativeBootstrapFactory>> {
    static PLUGIN: std::sync::OnceLock<Arc<NativePlugin>> = std::sync::OnceLock::new();
    plugin(&PLUGIN, || {
        NativePlugin::from_definition(drasi_computation_bootstrap_sqlite::plugin()?)
    })?
    .bootstrap_factories()
    .iter()
    .find(|factory| factory.metadata().implementation.name.as_ref() == kind)
    .cloned()
    .with_context(|| format!("SQLite bootstrap factory {kind}"))
}

fn progress() -> Arc<QuerySourceProgress> {
    Arc::new(QuerySourceProgress::new(GRAPH, id(QUERY_ID)).expect("query progress"))
}

/// The single-owner journal source (`replay-transactions`), initialized.
async fn replay_source(
    config: Value,
    progress: Arc<QuerySourceProgress>,
) -> Result<NativeComponentProxy> {
    let mut source = source_factory(drasi_computation_source_sqlite::SQLITE_REPLAY)?
        .create_component_with_services(
            id(SOURCE_ID),
            config,
            scope(),
            NativeServices {
                source_progress: Some(progress),
                ..Default::default()
            },
        )?;
    source.initialize(&lifecycle_ctx::initialize()).await?;
    Ok(source)
}

/// The shared journal source (`shared-transactions`) of `consumers`,
/// initialized.
async fn shared_source(
    config: Value,
    consumers: Arc<ConsumerProgressSet>,
) -> Result<NativeComponentProxy> {
    let mut source = source_factory(drasi_computation_source_sqlite::SQLITE_SHARED)?
        .create_component_with_consumer_progress(id(SOURCE_ID), config, scope(), consumers)?;
    source.initialize(&lifecycle_ctx::initialize()).await?;
    Ok(source)
}

async fn query(
    path: &Path,
    progress: Arc<QuerySourceProgress>,
) -> Result<ContinuousQueryTransformer> {
    query_with_recovery(path, progress, QueryRecoveryPolicy::Strict).await
}
async fn query_with_recovery(
    path: &Path,
    progress: Arc<QuerySourceProgress>,
    recovery: QueryRecoveryPolicy,
) -> Result<ContinuousQueryTransformer> {
    let provider: Arc<dyn ComputationIndexProvider> = Arc::new(RocksDbComputationProvider::new(
        path.join("query"),
        RocksIndexOptions::new(
            false,
            false,
            RocksDbMemoryBudget::from_total_budget_bytes(32 << 20)?,
        ),
    ));
    ContinuousQueryTransformer::new_configured(
        ContinuousQueryDefinition {
            graph_id: GRAPH.into(),
            id: id(QUERY_ID),
            query: "MATCH (n:items) RETURN n.id AS id, n.value AS value".into(),
            language: ComputationQueryLanguage::Cypher,
            output_stream: stream("results"),
            outbox_capacity: size(8),
        },
        provider,
        QueryOptions {
            recovery,
            ..Default::default()
        },
        QueryExecutionSettings {
            source_transactions: Some(limits()),
            ..Default::default()
        },
        None,
    )
    .await?
    .with_source_progress(progress)
}

async fn next(source: &mut NativeComponentProxy) -> Result<OutputEnvelope> {
    timeout(Duration::from_secs(3), source.next())
        .await??
        .context("source ended")
}

async fn apply(
    query: &mut ContinuousQueryTransformer,
    output: OutputEnvelope,
) -> Result<Vec<OutputEnvelope>> {
    let result = query
        .transform(InputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("in")?,
            envelope: output.envelope,
        })
        .await?;
    query.delivery_completed(&result).await?;
    Ok(result)
}

fn rows(query: &ContinuousQueryTransformer) -> Vec<Value> {
    let mut rows: Vec<_> = query
        .results()
        .snapshot()
        .expect("query result snapshot")
        .rows
        .values()
        .map(|row| {
            QueryChangeCodec::row_values_to_json(
                &QueryChangeCodec::decode_row(row)
                    .expect("query result row")
                    .values,
            )
        })
        .collect();
    rows.sort_by_key(|row| row.to_string());
    rows
}

fn journal_state(path: &Path) -> Result<(u64, u64, u64)> {
    Ok(
        rusqlite::Connection::open(path.join("source.db"))?.query_row(
            "SELECT head,retired,bytes FROM __drasi_native_state_v1 WHERE singleton=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?,
    )
}

/// The source's authenticated `/api/sql` route.
struct Sql {
    client: reqwest::Client,
    url: String,
}

impl Sql {
    fn new(port: u16) -> Result<Self> {
        Ok(Self {
            client: reqwest::Client::builder().timeout(DEADLINE).build()?,
            url: format!("http://127.0.0.1:{port}/api/sql"),
        })
    }

    async fn send(&self, body: Value) -> Result<Value> {
        let response = self
            .client
            .post(&self.url)
            .bearer_auth(TOKEN)
            .json(&body)
            .send()
            .await?;
        let status = response.status();
        let text = response.text().await?;
        anyhow::ensure!(status.is_success(), "/api/sql returned {status}: {text}");
        Ok(serde_json::from_str(&text)?)
    }

    /// Runs `statements` as one transaction.
    async fn execute(&self, statements: &[&str]) -> Result<()> {
        self.send(json!({
            "execute": statements
                .iter()
                .map(|sql| json!({"sql": sql}))
                .collect::<Vec<_>>(),
        }))
        .await
        .map(drop)
    }

    async fn query(&self, sql: &str) -> Result<Vec<Value>> {
        let rows = self.send(json!({"query": {"sql": sql}})).await?;
        Ok(rows["rows"].as_array().context("SQL rows")?.clone())
    }
}
