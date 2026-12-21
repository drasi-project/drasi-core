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

//! # DrasiLib Constructor Example
//!
//! This example demonstrates programmatic use of drasi-lib using the
//! plugins' settings structs and the DrasiLib API instead of the builder's
//! role methods. It shows:
//!
//! - Configuring plugin components with their generated settings structs
//! - Adding the source, the query and the log reaction to a DrasiLib instance
//!   one at a time (`add_source`, `add_continuous_model`, `add_reaction`)
//! - Adding an application bootstrap provider with a partial definition and
//!   its code
//!
//! This approach is useful when you want to:
//! - Add components dynamically at runtime
//! - Manage component lifecycle programmatically
//! - Build configuration from external sources (databases, APIs, etc.)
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

use drasi_continuous_model_query::settings::ContinuousQuery;
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};
use drasi_host_sdk::{plugins::PluginLibrary, PluginRegistry};
use drasi_lib::application::{ApplicationBootstrapProvider, ApplicationContext};
use drasi_lib::definition::{BootstrapEntry, BootstrapProvider, ComponentEntry, GraphDefinition};
use drasi_lib::graph::{
    BootstrapProviderComponent, ComponentDescription, ComponentId, ConstructedComponent,
    SubscriberBootstrapProvider,
};
use drasi_lib::management::Request;
use drasi_lib::DrasiLib;
use drasi_reaction_log::settings::{LogReaction, LogReactionOutput};
use drasi_source_http::settings::HttpSource;
use serde_json::json;
use tokio::sync::RwLock;

/// The HTTP source's component ID. Its event routes include it.
const SOURCE_ID: &str = "5704c000-0000-4000-8000-000000000001";

#[tokio::main]
async fn main() -> Result<()> {
    // Initialize logging - set RUST_LOG=debug for more detail
    let _logging = drasi_lib::init_default_subscriber()?;

    println!("========================================");
    println!("  DrasiLib Constructor Example");
    println!("========================================\n");

    // =========================================================================
    // Step 1: Create DrasiLib Instance (Empty)
    // =========================================================================
    // Create a minimal DrasiLib instance that knows the registered plugins,
    // including the query plugin. Components will be added dynamically.

    let mut plugins = PluginRegistry::new();
    for plugin in [
        drasi_source_http::plugin()?,
        drasi_reaction_log::plugin()?,
        drasi_continuous_model_query::plugin()?,
    ] {
        plugins.register_plugin(PluginLibrary::from_definition(plugin)?)?;
    }
    let core = Arc::new(
        DrasiLib::builder()
            .with_id("http-source-api-example")
            .with_allow_external_component_ids(true)
            .with_plugins(&plugins)
            .build()
            .await?,
    );
    println!("Created DrasiLib instance: http-source-api-example\n");

    let result = run(&core).await;
    println!(">>> Shutting down gracefully...");
    let shutdown = core.shutdown().await.result;
    result?;
    shutdown?;
    println!(">>> Shutdown complete.");
    Ok(())
}

async fn run(core: &Arc<DrasiLib>) -> Result<()> {
    // =========================================================================
    // Step 2: Add the HTTP Source
    // =========================================================================
    // Start from the plugin's defaults and set the fields this example needs.
    // The source keeps a fixed component ID, so that its event route does not
    // change.

    let source_id = ComponentId::try_new(SOURCE_ID)?;
    let http_source = HttpSource {
        host: "127.0.0.1".to_string(),
        port: 9000,
        timeout_ms: 10_000,
        ..Default::default()
    };
    let source_entry = http_source
        .entry()
        .edit(|entry| entry.id = Some(source_id.clone()));
    core.add_source("stock-prices", source_entry).await?;
    println!("Added HTTP source: stock-prices");

    // =========================================================================
    // Step 3: Add the application bootstrap provider
    // =========================================================================
    // The provider supplies the query's initial data from
    // bootstrap_data.jsonl. A bootstrap provider has no shortcut: the program
    // supplies its code, then adds its entry with a partial definition.

    let bootstrap_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("bootstrap_data.jsonl");
    println!("Loading bootstrap data from: {}", bootstrap_path.display());
    let initial = Arc::new(RwLock::new(initial_data(&bootstrap_path, &source_id)?));
    core.supply_application_component(
        "stock-prices-bootstrap",
        move |context: ApplicationContext| {
            let initial = initial.clone();
            let provider = BootstrapProviderComponent::with_descriptor(
                context.descriptor().clone(),
                Arc::new(move |_| {
                    Ok(Arc::new(ApplicationBootstrapProvider::with_shared_data(
                        initial.clone(),
                    ))
                        as Arc<dyn SubscriberBootstrapProvider>)
                }),
            )?
            .with_description(ComponentDescription::undeclared());
            Ok(ConstructedComponent::bootstrap_provider(Box::new(provider)))
        },
    )?;
    let mut definition = GraphDefinition::new();
    definition.bootstrap_providers.insert(
        "stock-prices-bootstrap".into(),
        ComponentEntry {
            kind: "drasi.bootstrap-provider/application".into(),
            ..ComponentEntry::default()
        },
    );
    core.apply(Request::merge(definition)).await?;

    // =========================================================================
    // Step 4: Add the Query
    // =========================================================================
    // The query plugin's settings struct, with the source as its input and
    // the application bootstrap provider for its initial data.

    let query = ContinuousQuery::new(
        r#"
        MATCH (sp:stock_prices)
        RETURN sp.symbol AS symbol,
               sp.price AS price,
               sp.previous_close AS previous_close,
               sp.volume AS volume
        "#,
    )
    .input("stock-prices")
    .edit(|entry| {
        entry.bootstrap = Some(BootstrapEntry::Provider(BootstrapProvider {
            provider: "stock-prices-bootstrap".into(),
            pipe: None,
        }))
    });
    core.add_continuous_model("all-prices", query).await?;
    println!("Added query: all-prices");

    // =========================================================================
    // Step 5: Add the Log Reaction
    // =========================================================================
    // The log reaction's settings struct; templates use Handlebars.

    let logger = LogReaction {
        default_template: Some(json!({
            "added": {"template": "[+] {{after.symbol}}: ${{after.price}} (prev: ${{after.previous_close}}, vol: {{after.volume}})"},
            "updated": {"template": "[~] {{after.symbol}}: ${{before.price}} -> ${{after.price}} (vol: {{after.volume}})"},
            "deleted": {"template": "[-] {{before.symbol}} removed"}
        })),
        output: LogReactionOutput::Stdout,
        ..Default::default()
    }
    .input("all-prices");
    core.add_reaction("console-logger", logger).await?;
    println!("Added log reaction: console-logger\n");

    // =========================================================================
    // Step 6: Start Processing
    // =========================================================================
    // Starting the core starts the source, bootstraps the query from the
    // application provider and then delivers live changes to the log reaction.

    core.start().await?;

    println!("----------------------------------------");
    println!(" Constructor Example Started!");
    println!("----------------------------------------");
    println!(" HTTP Source: http://localhost:9000");
    println!("   POST /sources/{SOURCE_ID}/events");
    println!("   GET  /health");
    println!("----------------------------------------");
    println!(" Query: all-prices");
    println!("----------------------------------------");
    println!(" Press Ctrl+C to stop");
    println!("----------------------------------------\n");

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
