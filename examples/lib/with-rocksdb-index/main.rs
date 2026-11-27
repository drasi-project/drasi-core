// Copyright 2025 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! # DrasiLib with RocksDB Index Example
//!
//! This example demonstrates how to use an index provider plugin (RocksDB)
//! with drasi-lib. By default, queries use in-memory indexes which are
//! volatile. For use cases requiring persistence, a query can keep its
//! indexes and results in an index provider such as RocksDB or Garnet.
//!
//! ## Key Concepts
//!
//! - **Default behavior**: Without an index provider, queries use in-memory indexes
//! - **With the RocksDB plugin**: The query keeps its indexes and results on
//!   disk and recovers them when the instance restarts
//! - **Durable input**: A persistent query must be able to recover its input,
//!   so the HTTP source admits events into a journal stored in the same
//!   RocksDB provider before acknowledging them
//!
//! ## Running
//!
//! ```bash
//! cargo run                 # data in a temporary directory
//! cargo run -- ./data       # data kept in ./data across restarts
//! ```
//!
//! ## Testing
//!
//! Send events to the source's component ID:
//!
//! ```bash
//! curl -X POST http://localhost:9000/sources/5704c000-0000-4000-8000-000000000001/events \
//!   -H "Content-Type: application/json" \
//!   -d '{"operation":"update","element":{"type":"node","id":"price_AAPL","labels":["stock_prices"],"properties":{"symbol":"AAPL","price":180.00,"previous_close":173.00,"volume":7500000}}}'
//! ```

use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::{
    extract::{Path as UrlPath, State},
    routing::get,
    Json, Router,
};
use drasi_computation_sink_log::LOG_SINK;
use drasi_computation_source_http::HTTP_SOURCE;
use drasi_core::computation::ComputationIndexProvider;
use drasi_core::interface::FailureMode;
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};
use drasi_host_sdk::computation::{
    IndexProviderRequest, NativePlugin, ProviderCreateRequest, ProviderScope,
};
use drasi_lib::application::ApplicationBootstrapProvider;
use drasi_lib::{computation::v1::*, DrasiLib};
use serde_json::json;
use tokio::sync::RwLock;

/// The HTTP source's component ID. Its event routes include it.
const SOURCE_ID: &str = "5704c000-0000-4000-8000-000000000001";
const QUERY_ID: &str = "5704c000-0000-4000-8000-000000000002";
const LOGGER_ID: &str = "5704c000-0000-4000-8000-000000000010";
/// The scope of the source's input journal inside the RocksDB provider.
const JOURNAL_ID: &str = "5704c000-0000-4000-8000-000000000020";
const SOURCE_STREAM: &str = "stock-prices/out";
const QUERY_STREAM: &str = "all-prices/out";
const INSTANCE: &str = "rocksdb-example";
const GRAPH: &str = "__drasi_lib_runtime__";

fn size(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).expect("example capacities are nonzero")
}

#[tokio::main]
async fn main() -> Result<()> {
    // Initialize logging - set RUST_LOG=debug for more detail
    let _logging = drasi_lib::init_default_subscriber()?;

    println!("========================================");
    println!("  DrasiLib with RocksDB Index Example");
    println!("========================================\n");

    let temporary = tempfile::tempdir()?;
    let data_dir = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| temporary.path().to_path_buf());
    std::fs::create_dir_all(&data_dir)?;
    println!("Using RocksDB data directory: {}", data_dir.display());

    // =========================================================================
    // Step 1: Create the RocksDB index provider
    // =========================================================================
    // The RocksDB plugin publishes an index provider factory. The provider it
    // creates stores indexes under the given storage directory;
    // `enableArchive` supports the past() function.

    let indexes = rocksdb_provider(&data_dir).await?;

    // =========================================================================
    // Step 2: Create the durable input journal
    // =========================================================================
    // A persistent query can only recover input that is itself durable. The
    // journal is a persistent QoS channel in the RocksDB provider; the HTTP
    // source admits each event into it before acknowledging the request.

    let mut codec = EnvelopeCodec::new(size(1024 * 1024));
    codec.register_schema(GraphChangeCodec::schema())?;
    let journal = QosChannel::persistent_with_recovery(
        QosChannelDefinition {
            stream: StreamId::try_new(SOURCE_STREAM)?,
            capacity: size(1000),
            durable: true,
            retention: RetentionPolicy::Backpressure,
            subscribers: BTreeMap::from([("all-prices".into(), SubscriptionStart::Earliest)]),
        },
        indexes
            .create_indexes(GRAPH, &ComponentId::try_new(JOURNAL_ID)?)
            .await?,
        codec,
        "stock-prices",
        QosRecoveryOptions::Admission(AdmissionOptions {
            construction_scope: INSTANCE.into(),
            graph_id: GRAPH.into(),
            component_id: ComponentId::try_new(SOURCE_ID)?,
            failure_scope: FailureMode::ProcessRestart,
            max_producers: size(4),
            receipts_per_producer: size(64),
        }),
    )
    .await?;

    // =========================================================================
    // Step 3: Register the plugins and declare the components
    // =========================================================================

    let mut factories = FactoryRegistry::standard();
    for plugin in [
        drasi_computation_source_http::plugin()?,
        drasi_computation_sink_log::plugin()?,
    ] {
        NativePlugin::from_definition(plugin)?.register_factories(&mut factories)?;
    }
    let query_factory =
        NativePlugin::from_definition(drasi_computation_transformer_query::plugin()?)?
            .query_factory()?;
    let batch = components(&factories, query_factory.clone(), &indexes, &journal)?;

    // =========================================================================
    // Step 4: Build DrasiLib
    // =========================================================================

    let core = Arc::new(
        DrasiLib::builder()
            .with_id(INSTANCE)
            .with_allow_external_component_ids(true)
            .with_component_factories(factories)
            .with_query_factory(query_factory)
            .with_components(batch)
            .build()
            .await?,
    );

    let result = run(&core, &data_dir).await;
    println!(">>> Shutting down gracefully...");
    let shutdown = core.shutdown().await;
    result?;
    shutdown?;
    journal.shutdown().await?;
    println!(">>> Shutdown complete.");
    Ok(())
}

async fn rocksdb_provider(root: &Path) -> Result<Arc<dyn ComputationIndexProvider>> {
    let rocksdb = NativePlugin::from_definition(drasi_index_rocksdb::computation::plugin()?)?;
    let entry = rocksdb
        .index_providers()
        .first()
        .context("the RocksDB plugin publishes an index provider")?
        .clone();
    entry
        .create(&IndexProviderRequest {
            request: ProviderCreateRequest {
                implementation: entry.metadata().implementation.clone(),
                configuration_version: entry.metadata().configuration_version,
                configuration: json!({"path": "indexes", "enableArchive": true}),
                scope: ProviderScope {
                    instance: INSTANCE.into(),
                    graph: None,
                    resource: "rocksdb".into(),
                },
            },
            storage_root: Some(root.into()),
        })
        .await
}

/// The source, query and log sink, with the resources they depend on.
fn components(
    factories: &FactoryRegistry,
    query_factory: Arc<dyn ComponentFactory>,
    indexes: &Arc<dyn ComputationIndexProvider>,
    journal: &Arc<QosChannel>,
) -> Result<ComponentBatch> {
    let source_id = ComponentId::try_new(SOURCE_ID)?;
    let query_id = ComponentId::try_new(QUERY_ID)?;
    let logger_id = ComponentId::try_new(LOGGER_ID)?;
    let journal_resource = ResourceId::try_new("stock-prices-journal")?;

    // The HTTP source receives stock price updates at
    // POST /sources/<SOURCE_ID>/events and admits them into the journal.
    let http_factory = factories.get_by_name(HTTP_SOURCE, Some("1"))?.clone();
    let mut http_source = http_factory.specification_from_config(
        source_id.clone(),
        json!({"stream": SOURCE_STREAM, "host": "127.0.0.1", "port": 9000}),
    )?;
    http_source
        .dependencies
        .insert("admission".into(), vec![journal_resource.clone()]);

    // The query keeps its indexes and results in RocksDB. The application
    // bootstrap provider supplies its initial data from bootstrap_data.jsonl
    // the first time it starts.
    let bootstrap_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("bootstrap_data.jsonl");
    println!("Loading bootstrap data from: {}", bootstrap_path.display());
    let bootstrap = ApplicationBootstrapProvider::with_shared_data(Arc::new(RwLock::new(
        initial_data(&bootstrap_path, &source_id)?,
    )));
    let mut query = query_factory.specification_from_config(
        query_id.clone(),
        json!({
            "query": "MATCH (sp:stock_prices) \
                      RETURN sp.symbol AS symbol, sp.price AS price, \
                             sp.previous_close AS previous_close, sp.volume AS volume",
            "stream": QUERY_STREAM,
            "outbox_capacity": 1000,
        }),
    )?;

    // Without templates the log sink prints each change in compact form.
    let log_factory = factories.get_by_name(LOG_SINK, Some("1"))?.clone();
    let logger = log_factory.specification_from_config(
        logger_id.clone(),
        json!({
            "outputs": {"all-prices": {"component": QUERY_ID, "port": "out"}},
            "output": "stdout",
            "format": "compact"
        }),
    )?;

    let mut batch = ComponentBatch::builder();
    for (dependency, role, handle) in [
        (
            "indexes",
            ResourceRole::IndexBackend,
            QueryIndexProviderResource::handle(ResourceRole::IndexBackend, indexes.clone()),
        ),
        (
            "bootstrap",
            ResourceRole::Bootstrap,
            ResourceHandle::new(
                ResourceRole::Bootstrap,
                Arc::new(QueryBootstrapResource(Arc::new(bootstrap))),
            ),
        ),
    ] {
        let id = ResourceId::try_new(format!("all-prices-{dependency}"))?;
        query
            .dependencies
            .insert(Arc::from(dependency), vec![id.clone()]);
        batch = batch
            .declare_resource(ResourceSpecification {
                id: id.clone(),
                role,
                ownership: ResourceOwnership::Borrowed,
                binding: Arc::from(id.as_str()),
            })?
            .provide_resource(id, handle)?;
    }
    let source_output = Endpoint::new(source_id, PortId::try_new("out")?);
    let query_output = Endpoint::new(query_id.clone(), PortId::try_new("out")?);
    Ok(batch
        .declare_resource(ResourceSpecification {
            id: journal_resource.clone(),
            role: ResourceRole::StateStore,
            ownership: ResourceOwnership::Borrowed,
            binding: "stock-prices-journal".into(),
        })?
        .provide_resource(journal_resource.clone(), journal.resource())?
        .component(
            ComponentName::try_new("stock-prices")?,
            http_source,
            http_factory,
        )
        .component(ComponentName::try_new("all-prices")?, query, query_factory)
        .component(
            ComponentName::try_new("console-logger")?,
            logger,
            log_factory,
        )
        .bind_stream(source_output.clone(), StreamId::try_new(SOURCE_STREAM)?)
        .bind_stream(query_output.clone(), StreamId::try_new(QUERY_STREAM)?)
        .connect(
            EdgeDefinition::new(
                source_output,
                Endpoint::new(query_id, PortId::try_new("in")?),
            ),
            Box::new(journal.definition().pipe(journal_resource, "all-prices")),
        )
        .connect(
            EdgeDefinition::new(
                query_output,
                Endpoint::new(logger_id, PortId::try_new("in")?),
            ),
            Box::new(BoundedPipeConfig { capacity: 64 }),
        )
        .build()?)
}

async fn run(core: &Arc<DrasiLib>, data_dir: &Path) -> Result<()> {
    // =========================================================================
    // Step 5: Start Processing
    // =========================================================================
    // On the first start the query bootstraps from the application provider;
    // on later starts with the same directory it recovers its results.

    core.start().await?;

    // =========================================================================
    // Step 6: Start Results API Server
    // =========================================================================
    // A simple HTTP server on port 8080 to view query results via REST API.

    let results_api = Router::new()
        .route("/queries/:name/results", get(get_query_results))
        .with_state(core.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8080").await?;
    let api_handle = tokio::spawn(async move { axum::serve(listener, results_api).await });

    println!("\n----------------------------------------");
    println!(" RocksDB Index Example Started!");
    println!("----------------------------------------");
    println!(" Index Backend: RocksDB (persistent)");
    println!(" Data Dir: {}", data_dir.display());
    println!("----------------------------------------");
    println!(" HTTP Source: http://localhost:9000"); // DevSkim: ignore DS162092
    println!("   POST /sources/{SOURCE_ID}/events");
    println!("   GET  /health");
    println!("----------------------------------------");
    println!(" Query: all-prices");
    println!("----------------------------------------");
    println!(" Results API: http://localhost:8080"); // DevSkim: ignore DS162092
    println!("   GET /queries/all-prices/results");
    println!("----------------------------------------");
    println!(" Press Ctrl+C to stop");
    println!("----------------------------------------\n");

    // Wait for shutdown signal
    tokio::signal::ctrl_c().await?;
    api_handle.abort();
    Ok(())
}

/// Read the initial nodes of `path`, one JSON record per line. Records of
/// other kinds (such as headers) are skipped.
fn initial_data(path: &Path, source: &ComponentId) -> Result<Vec<SourceChange>> {
    let effective_from = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
    let mut changes = Vec::new();
    for line in std::fs::read_to_string(path)?.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let record: serde_json::Value = serde_json::from_str(line)?;
        if record["kind"] != "Node" {
            continue;
        }
        let id = record["id"].as_str().context("node id must be a string")?;
        let labels: Vec<Arc<str>> = serde_json::from_value(record["labels"].clone())?;
        changes.push(SourceChange::Insert {
            element: Element::Node {
                metadata: ElementMetadata {
                    reference: ElementReference::new(source.as_str(), id),
                    labels: labels.into(),
                    effective_from,
                },
                properties: ElementPropertyMap::from(record["properties"].clone()),
            },
        });
    }
    Ok(changes)
}

/// Handler for GET /queries/:name/results
async fn get_query_results(
    State(core): State<Arc<DrasiLib>>,
    UrlPath(name): UrlPath<String>,
) -> Result<Json<Vec<serde_json::Value>>, (axum::http::StatusCode, String)> {
    let name = ComponentName::try_new(name)
        .map_err(|e| (axum::http::StatusCode::BAD_REQUEST, e.to_string()))?;
    core.get_query_results_by_name(&name)
        .await
        .map(Json)
        .map_err(|e| (axum::http::StatusCode::NOT_FOUND, e.to_string()))
}
