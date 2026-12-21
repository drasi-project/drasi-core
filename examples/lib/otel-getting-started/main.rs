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

//! OpenTelemetry getting-started example: the OTel source plugin projects
//! telemetry forwarded by a Collector into a live graph, a continuous query
//! reads service latencies from it, and the log reaction prints each change.

use anyhow::Result;
use drasi_host_sdk::{plugins::PluginLibrary, PluginRegistry};
use drasi_lib::{DrasiLib, Entry, Query};
use drasi_reaction_log::LOG_KIND;
use drasi_source_otel::OTEL_KIND;
use serde_json::json;

#[tokio::main]
async fn main() -> Result<()> {
    let _logging = drasi_lib::init_default_subscriber()?;

    let host = std::env::var("OTEL_HOST").unwrap_or_else(|_| "0.0.0.0".to_string());
    let port: u16 = match std::env::var("OTEL_GRPC_PORT") {
        Ok(port) => port.parse()?,
        Err(_) => 14317,
    };

    // The plugins provide the kinds of the source, the query and the reaction.
    let mut plugins = PluginRegistry::new();
    for plugin in [
        drasi_source_otel::plugin()?,
        drasi_reaction_log::plugin()?,
        drasi_continuous_model_query::plugin()?,
    ] {
        plugins.register_plugin(PluginLibrary::from_definition(plugin)?)?;
    }

    // The Collector container reaches the source through the host's address,
    // so the listener is not loopback-only. This local demo accepts exports
    // without a token; set `authToken` in any shared environment.
    let drasi = DrasiLib::builder()
        .with_id("otel-getting-started")
        .with_plugins(&plugins)
        .with_source(
            "otel",
            Entry::kind(OTEL_KIND).config(json!({
                "host": host,
                "grpcPort": port,
                "allowUnauthenticated": true,
                "metricAllowlist": ["latency_p99_ms"],
                "heartbeatMetric": "health.heartbeat",
                "dependencyTtlMs": 60000
            })),
        )
        .with_continuous_model(
            "checkout-latency",
            Query::cypher(
                "MATCH (s:Service)-[:REPORTS]->(m:Metric) \
                 RETURN s.name AS service, m.value AS latencyMs",
            )
            .input("otel")
            // The OTel source projects live telemetry; it has no snapshot.
            .bootstrap(false),
        )
        .with_reaction(
            "log",
            Entry::kind(LOG_KIND).input("checkout-latency").config(json!({
                "output": "stdout",
                "defaultTemplate": {
                    "added": {"template": "Added {{after.service}}: {{after.latencyMs}} ms"},
                    "updated": {"template": "Updated {{after.service}}: {{before.latencyMs}} -> {{after.latencyMs}} ms"},
                    "deleted": {"template": "Deleted {{before.service}}"}
                }
            })),
        )
        .build()
        .await?;

    let result = async {
        drasi.start().await?;
        log::info!(
            "Listening for OTLP on {host}:{port}. Send telemetry to the Collector at http://127.0.0.1:4317 (./test-updates.sh)"
        );
        tokio::signal::ctrl_c().await?;
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = drasi.shutdown().await.result;
    result?;
    shutdown?;
    Ok(())
}
