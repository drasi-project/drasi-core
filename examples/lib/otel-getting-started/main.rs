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
use drasi_lib::{graph::*, DrasiLib, Query};
use drasi_reaction_log::STANDARD_LOG;
use drasi_source_otel::NETWORK_OTEL_SOURCE;
use serde_json::json;

/// Fixed component identities of this example.
const SOURCE_ID: &str = "07e10000-0000-4000-8000-000000000001";
const QUERY_ID: &str = "07e10000-0000-4000-8000-000000000002";
const LOGGER_ID: &str = "07e10000-0000-4000-8000-000000000003";
const SOURCE_STREAM: &str = "otel/out";

#[tokio::main]
async fn main() -> Result<()> {
    let _logging = drasi_lib::init_default_subscriber()?;

    let host = std::env::var("OTEL_HOST").unwrap_or_else(|_| "0.0.0.0".to_string());
    let port: u16 = match std::env::var("OTEL_GRPC_PORT") {
        Ok(port) => port.parse()?,
        Err(_) => 14317,
    };

    // The query plugin also supplies the factory for continuous queries.
    let mut plugins = PluginRegistry::new();
    for plugin in [
        drasi_source_otel::plugin()?,
        drasi_reaction_log::plugin()?,
        drasi_continuous_model_query::plugin()?,
    ] {
        plugins.register_plugin(PluginLibrary::from_definition(plugin)?)?;
    }
    let factories = plugins.factory_registry()?;

    // The Collector container reaches the source through the host's address,
    // so the listener is not loopback-only. This local demo accepts exports
    // without a token; set `authToken` in any shared environment.
    let source_id = ComponentId::try_new(SOURCE_ID)?;
    let otel_factory = factories
        .get_by_name(NETWORK_OTEL_SOURCE, Some("1"))?
        .clone();
    let source = otel_factory.specification_from_config(
        source_id.clone(),
        json!({
            "stream": SOURCE_STREAM,
            "host": host,
            "grpcPort": port,
            "allowUnauthenticated": true,
            "metricAllowlist": ["latency_p99_ms"],
            "heartbeatMetric": "health.heartbeat",
            "dependencyTtlMs": 60000
        })
        .into(),
    )?;
    let source_output = Endpoint::new(source_id.clone(), PortId::try_new("out")?);

    let drasi = DrasiLib::builder()
        .with_id("otel-getting-started")
        .with_allow_external_component_ids(true)
        .with_plugins(&plugins)
        .with_components(
            ComponentBatch::builder()
                .component(ComponentName::try_new("otel")?, source, otel_factory)
                .bind_stream(source_output.clone(), StreamId::try_new(SOURCE_STREAM)?)
                .build()?,
        )
        .build()
        .await?;

    let result = async {
        let query_id = ComponentId::try_new(QUERY_ID)?;
        let query = Query::cypher(ComponentName::try_new("checkout-latency")?)
            .query(
                "MATCH (s:Service)-[:REPORTS]->(m:Metric) \
                 RETURN s.name AS service, m.value AS latencyMs",
            )
            .with_input_by_id(source_id)
            .auto_start(true)
            // The OTel source projects live telemetry; it has no snapshot.
            .enable_bootstrap(false)
            .build()
            .with_assigned_id(query_id.clone());
        drasi
            .add_components(
                drasi
                    .pipeline()?
                    .graph_source(source_output)?
                    .query(query)
                    .build()?,
            )
            .await?;

        let logger_id = ComponentId::try_new(LOGGER_ID)?;
        let log_factory = factories.get_by_name(STANDARD_LOG, Some("1"))?.clone();
        let logger = log_factory.specification_from_config(
            logger_id.clone(),
            json!({
                "outputs": {"checkout-latency": {"component": QUERY_ID, "port": "out"}},
                "output": "stdout",
                "defaultTemplate": {
                    "added": {"template": "Added {{after.service}}: {{after.latencyMs}} ms"},
                    "updated": {"template": "Updated {{after.service}}: {{before.latencyMs}} -> {{after.latencyMs}} ms"},
                    "deleted": {"template": "Deleted {{before.service}}"}
                }
            })
            .into(),
        )?;
        drasi
            .add_components(
                ComponentBatch::builder()
                    .component(ComponentName::try_new("log")?, logger, log_factory)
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

        drasi.start().await?;
        log::info!(
            "Listening for OTLP on {host}:{port}. Send telemetry to the Collector at http://127.0.0.1:4317 (./test-updates.sh)"
        );
        tokio::signal::ctrl_c().await?;
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = drasi.shutdown().await;
    result?;
    shutdown?;
    Ok(())
}
