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

//! # DrasiLib Builder Example
//!
//! This example demonstrates programmatic use of drasi-lib with plugins
//! loaded statically and a single query. It shows:
//!
//! - Registering the HTTP source and log sink plugins with the DrasiLib builder
//! - Declaring the HTTP source with the component batch builder
//! - Loading initial data with the built-in application bootstrap provider
//! - Defining a single Cypher query with the query builder
//! - Attaching the log sink to print results to the console
//!
//! ## Running
//!
//! ```bash
//! cargo run
//! ```
//!
//! ## Testing
//!
//! Use the change.http file with VS Code REST Client or curl. Events are
//! addressed to the source's component ID:
//!
//! ```bash
//! curl -X POST http://localhost:9000/sources/5704c000-0000-4000-8000-000000000001/events \
//!   -H "Content-Type: application/json" \
//!   -d '{"operation":"update","element":{"type":"node","id":"price_AAPL","labels":["stock_prices"],"properties":{"symbol":"AAPL","price":180.00,"previous_close":173.00,"volume":7500000}}}'
//! ```

use anyhow::{Context, Result};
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
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};
use drasi_host_sdk::computation::NativePlugin;
use drasi_lib::application::ApplicationBootstrapProvider;
use drasi_lib::{computation::v1::*, DrasiLib, Query};
use serde_json::json;
use tokio::sync::RwLock;

/// The HTTP source's component ID. Its event routes include it.
const SOURCE_ID: &str = "5704c000-0000-4000-8000-000000000001";
const QUERY_ID: &str = "5704c000-0000-4000-8000-000000000002";
const LOGGER_ID: &str = "5704c000-0000-4000-8000-000000000010";
const SOURCE_STREAM: &str = "stock-prices/out";

#[tokio::main]
async fn main() -> Result<()> {
    // Initialize logging - set RUST_LOG=debug for more detail
    let _logging = drasi_lib::init_default_subscriber()?;

    println!("========================================");
    println!("  DrasiLib Builder Example");
    println!("========================================\n");

    // =========================================================================
    // Step 1: Register the plugins
    // =========================================================================
    // Plugins are linked statically and registered as component factories.
    // The query plugin also supplies the factory for continuous queries.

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

    // =========================================================================
    // Step 2: Declare the HTTP source
    // =========================================================================
    // The HTTP source receives stock price updates at
    // POST /sources/<SOURCE_ID>/events and emits them on its "out" port.
    // Adaptive prefetch optimizes throughput for high-volume scenarios.

    let source_id = ComponentId::try_new(SOURCE_ID)?;
    let http_factory = factories.get_by_name(HTTP_SOURCE, Some("1"))?.clone();
    let http_source = http_factory.specification_from_config(
        source_id.clone(),
        json!({
            "stream": SOURCE_STREAM,
            "host": "127.0.0.1",
            "port": 9000,
            "adaptive": {
                "minBatchSize": 1,
                "maxBatchSize": 100,
                "minWaitMs": 10,
                "maxWaitMs": 50
            }
        }),
    )?;
    let source_output = Endpoint::new(source_id.clone(), PortId::try_new("out")?);
    let sources = ComponentBatch::builder()
        .component(
            ComponentName::try_new("stock-prices")?,
            http_source,
            http_factory,
        )
        .bind_stream(source_output.clone(), StreamId::try_new(SOURCE_STREAM)?)
        .build()?;

    // =========================================================================
    // Step 3: Build DrasiLib
    // =========================================================================
    // The builder takes the factories and the source declaration.

    let core = Arc::new(
        DrasiLib::builder()
            .with_id("http-source-example")
            .with_allow_external_component_ids(true)
            .with_component_factories(factories.clone())
            .with_query_factory(query_factory)
            .with_components(sources)
            .build()
            .await?,
    );

    let result = run(&core, &factories, source_id, source_output).await;
    println!(">>> Shutting down gracefully...");
    let shutdown = core.shutdown().await;
    result?;
    shutdown?;
    println!(">>> Shutdown complete.");
    Ok(())
}

async fn run(
    core: &Arc<DrasiLib>,
    factories: &FactoryRegistry,
    source_id: ComponentId,
    source_output: Endpoint,
) -> Result<()> {
    // =========================================================================
    // Step 4: Define the query and its initial data
    // =========================================================================
    // The query continuously monitors the stock_prices nodes and emits
    // results whenever the underlying data changes. The application bootstrap
    // provider supplies its initial data from bootstrap_data.jsonl.

    let bootstrap_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("bootstrap_data.jsonl");
    println!("Loading bootstrap data from: {}", bootstrap_path.display());
    let bootstrap = Arc::new(ApplicationBootstrapProvider::with_shared_data(Arc::new(
        RwLock::new(initial_data(&bootstrap_path, &source_id)?),
    )));

    let query_id = ComponentId::try_new(QUERY_ID)?;
    let all_prices_query = Query::cypher(ComponentName::try_new("all-prices")?)
        .query(
            r#"
            MATCH (sp:stock_prices)
            RETURN sp.symbol AS symbol,
                   sp.price AS price,
                   sp.previous_close AS previous_close,
                   sp.volume AS volume
        "#,
        )
        .from_input_by_id(source_id)
        .auto_start(true)
        .enable_bootstrap(true)
        .build()?
        .with_assigned_id(query_id.clone());
    let pipeline = core
        .computation_pipeline()?
        .native_source(source_output)?
        .query_bootstrap(&query_id, bootstrap)?
        .query(all_prices_query);
    core.add_components(pipeline.build()?).await?;

    // =========================================================================
    // Step 5: Attach the log sink
    // =========================================================================
    // The log sink prints query results directly to the console.
    // Templates use Handlebars syntax to format each operation.

    let logger_id = ComponentId::try_new(LOGGER_ID)?;
    let log_factory = factories.get_by_name(LOG_SINK, Some("1"))?.clone();
    let logger = log_factory.specification_from_config(
        logger_id.clone(),
        json!({
            "outputs": {"all-prices": {"component": QUERY_ID, "port": "out"}},
            "output": "stdout",
            "defaultTemplate": {
                "added": {"template": "[+] {{after.symbol}}: ${{after.price}} (prev: ${{after.previous_close}}, vol: {{after.volume}})"},
                "updated": {"template": "[~] {{after.symbol}}: ${{before.price}} -> ${{after.price}} (vol: {{after.volume}})"},
                "deleted": {"template": "[-] {{before.symbol}} removed"}
            }
        }),
    )?;
    core.add_components(
        ComponentBatch::builder()
            .component(
                ComponentName::try_new("console-logger")?,
                logger,
                log_factory,
            )
            .connect(
                EdgeDefinition::new(
                    Endpoint::new(query_id, PortId::try_new("out")?),
                    Endpoint::new(logger_id, PortId::try_new("in")?),
                ),
                Box::new(BoundedPipeConfig { capacity: 64 }),
            )
            .build()?,
    )
    .await?;

    // =========================================================================
    // Step 6: Start Processing
    // =========================================================================
    // Starting the core starts the source, bootstraps the query from the
    // application provider and then delivers live changes to the log sink.

    core.start().await?;

    // =========================================================================
    // Step 7: Start Results API Server
    // =========================================================================
    // A simple HTTP server on port 8080 to view query results via REST API.
    // This is for demonstration purposes only so the current query results
    // can be viewed.

    let results_api = Router::new()
        .route("/queries/:name/results", get(get_query_results))
        .with_state(core.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8080").await?;
    let api_handle = tokio::spawn(async move { axum::serve(listener, results_api).await });

    println!("\n----------------------------------------");
    println!(" Builder Example Started!");
    println!("----------------------------------------");
    println!(" HTTP Source: http://localhost:9000");
    println!("   POST /sources/{SOURCE_ID}/events");
    println!("   GET  /health");
    println!("----------------------------------------");
    println!(" Query: all-prices");
    println!("----------------------------------------");
    println!(" Results API: http://localhost:8080");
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
