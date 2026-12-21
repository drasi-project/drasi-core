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

//! # DrasiLib Stock Monitor Example
//!
//! This example demonstrates programmatic use of drasi-lib to build a
//! real-time stock price monitoring system. It shows:
//!
//! - Using the HTTP source plugin to receive price updates
//! - Declaring the source, the queries and the reaction as entries
//! - Loading initial data with an application bootstrap provider
//! - Defining multiple Cypher queries for continuous monitoring
//! - Attaching one log reaction to all three queries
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

use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};
use drasi_host_sdk::{plugins::PluginLibrary, PluginRegistry};
use drasi_lib::application::{ApplicationBootstrapProvider, ApplicationContext};
use drasi_lib::definition::{ComponentEntry, GraphDefinition};
use drasi_lib::graph::{
    BootstrapProviderComponent, ComponentDescription, ComponentId, ConstructedComponent,
    SubscriberBootstrapProvider,
};
use drasi_lib::{DrasiLib, Entry, Query};
use drasi_reaction_log::LOG_KIND;
use drasi_source_http::HTTP_KIND;
use serde_json::json;
use tokio::sync::RwLock;

/// The HTTP source's component ID. Its event routes include it.
const SOURCE_ID: &str = "5704c000-0000-4000-8000-000000000001";

/// Each query's name and Cypher text.
const QUERIES: [(&str, &str); 3] = [
    // Query 1: All Prices - Returns all stock prices with their details
    (
        "all-prices",
        r#"
        MATCH (sp:stock_prices)
        RETURN sp.symbol AS symbol,
               sp.price AS price,
               sp.previous_close AS previous_close,
               sp.volume AS volume
        "#,
    ),
    // Query 2: Gainers - Stocks where current price exceeds previous close
    (
        "gainers",
        r#"
        MATCH (sp:stock_prices)
        WHERE sp.price > sp.previous_close
        RETURN sp.symbol AS symbol,
               sp.price AS price,
               sp.previous_close AS previous_close,
               ((sp.price - sp.previous_close) / sp.previous_close * 100) AS gain_percent
        "#,
    ),
    // Query 3: High Volume - Stocks with trading volume over 1 million
    (
        "high-volume",
        r#"
        MATCH (sp:stock_prices)
        WHERE sp.volume > 1000000
        RETURN sp.symbol AS symbol,
               sp.price AS price,
               sp.volume AS volume
        "#,
    ),
];

#[tokio::main]
async fn main() -> Result<()> {
    // Initialize logging - set RUST_LOG=debug for more detail
    let _logging = drasi_lib::init_default_subscriber()?;

    println!("╔════════════════════════════════════════════╗");
    println!("║     DrasiLib Stock Monitor Example         ║");
    println!("╚════════════════════════════════════════════╝\n");

    // =========================================================================
    // Step 1: Register the plugins
    // =========================================================================

    // The plugins provide the kinds of the source, the queries and the
    // reaction.

    let mut plugins = PluginRegistry::new();
    for plugin in [
        drasi_source_http::plugin()?,
        drasi_reaction_log::plugin()?,
        drasi_continuous_model_query::plugin()?,
    ] {
        plugins.register_plugin(PluginLibrary::from_definition(plugin)?)?;
    }

    // =========================================================================
    // Step 2: The initial data
    // =========================================================================
    // One application bootstrap provider, `stock-prices-bootstrap`, supplies
    // the initial data from bootstrap_data.jsonl to all three queries. It is
    // an entry of the definition's `bootstrapProviders`, and its code is the
    // program's.

    let source_id = ComponentId::try_new(SOURCE_ID)?;
    let bootstrap_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("bootstrap_data.jsonl");
    println!("Loading bootstrap data from: {}", bootstrap_path.display());
    let initial = Arc::new(RwLock::new(initial_data(&bootstrap_path, &source_id)?));
    let mut definition = GraphDefinition::new();
    definition.bootstrap_providers.insert(
        "stock-prices-bootstrap".into(),
        ComponentEntry {
            kind: "drasi.bootstrap-provider/application".into(),
            ..ComponentEntry::default()
        },
    );
    let bootstrap = move |context: ApplicationContext| {
        let initial = initial.clone();
        let provider = BootstrapProviderComponent::with_descriptor(
            context.descriptor().clone(),
            Arc::new(move |_| {
                Ok(Arc::new(ApplicationBootstrapProvider::with_shared_data(
                    initial.clone(),
                )) as Arc<dyn SubscriberBootstrapProvider>)
            }),
        )?
        .with_description(ComponentDescription::undeclared());
        Ok(ConstructedComponent::bootstrap_provider(Box::new(provider)))
    };

    // =========================================================================
    // Step 3: Declare the source, the queries and the reaction
    // =========================================================================
    // - The HTTP source receives stock price updates at
    //   POST /sources/<SOURCE_ID>/events. It keeps a fixed component ID, so
    //   that its event routes do not change. Adaptive prefetch optimizes
    //   throughput for high-volume scenarios.
    // - Each query continuously monitors the stock_prices nodes and emits
    //   results whenever the underlying data changes.
    // - The log reaction reads all three queries and prints their results.
    //   Templates use Handlebars syntax; `output.alias` names the query that
    //   produced each result.

    let mut builder = DrasiLib::builder()
        .with_id("stock-monitor")
        .with_allow_external_component_ids(true)
        .with_plugins(&plugins)
        .with_definition(definition)
        .with_application_component("stock-prices-bootstrap", bootstrap)
        .with_source(
            "stock-prices",
            Entry::kind(HTTP_KIND)
                .config(json!({
                    "host": "127.0.0.1",
                    "port": 9000,
                    "adaptive": {
                        "minBatchSize": 1,
                        "maxBatchSize": 100,
                        "minWaitMs": 10,
                        "maxWaitMs": 50
                    }
                }))
                .edit(|entry| entry.id = Some(source_id)),
        );
    let mut logger = Entry::kind(LOG_KIND).config(json!({
        "output": "stdout",
        "defaultTemplate": {
            "added": {"template": "[{{output.alias}}] + {{after.symbol}}: ${{after.price}}"},
            "updated": {"template": "[{{output.alias}}] ~ {{after.symbol}}: ${{before.price}} -> ${{after.price}}"},
            "deleted": {"template": "[{{output.alias}}] - {{before.symbol}} removed"}
        }
    }));
    for (name, text) in QUERIES {
        builder = builder.with_continuous_model(
            name,
            Query::cypher(text)
                .input("stock-prices")
                .bootstrap_provider("stock-prices-bootstrap"),
        );
        logger = logger.input(name);
    }
    let core = Arc::new(
        builder
            .with_reaction("console-logger", logger)
            .build()
            .await?,
    );

    let result = run(&core).await;
    println!("\n>>> Shutting down gracefully...");
    let shutdown = core.shutdown().await.result;
    result?;
    shutdown?;
    println!(">>> Shutdown complete.");
    Ok(())
}

async fn run(core: &Arc<DrasiLib>) -> Result<()> {
    // =========================================================================
    // Step 4: Start Processing
    // =========================================================================
    // Starting the core starts the source, bootstraps the queries from the
    // application provider and then delivers live changes to the log reaction.

    core.start().await?;

    println!("\n┌────────────────────────────────────────────┐");
    println!("│ Stock Monitor Started Successfully!        │");
    println!("├────────────────────────────────────────────┤");
    println!("│ HTTP Source: http://localhost:9000         │");
    println!("│   POST /sources/{{sourceId}}/events          │");
    println!("│   POST /sources/{{sourceId}}/events/batch    │");
    println!("│   GET  /health                             │");
    println!("├────────────────────────────────────────────┤");
    println!("│ Queries:                                   │");
    println!("│   • all-prices  - All stock prices         │");
    println!("│   • gainers     - Stocks with gains        │");
    println!("│   • high-volume - Volume > 1M              │");
    println!("├────────────────────────────────────────────┤");
    println!("│ Press Ctrl+C to stop                       │");
    println!("└────────────────────────────────────────────┘");
    println!(" sourceId = {SOURCE_ID}\n");

    // Wait for shutdown signal
    tokio::signal::ctrl_c().await?;
    Ok(())
}

/// Reads the initial nodes of `path`, one JSON record per line. Records of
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
