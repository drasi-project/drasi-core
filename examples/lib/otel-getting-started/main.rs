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
//! reads service latencies from it, and the log sink prints each change.

use anyhow::Result;
use drasi_computation_sink_log::LOG_SINK;
use drasi_computation_source_otel::OTEL_SOURCE;
use drasi_host_sdk::computation::NativePlugin;
use drasi_lib::{computation::v1::*, DrasiLib, Query};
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

    let mut factories = FactoryRegistry::standard();
    for plugin in [
        drasi_computation_source_otel::plugin()?,
        drasi_computation_sink_log::plugin()?,
    ] {
        NativePlugin::from_definition(plugin)?.register_factories(&mut factories)?;
    }

    // The Collector container reaches the source through the host's address,
    // so the listener is not loopback-only. This local demo accepts exports
    // without a token; set `authToken` in any shared environment.
    let source_id = ComponentId::try_new(SOURCE_ID)?;
    let otel_factory = factories.get_by_name(OTEL_SOURCE, Some("1"))?.clone();
    let source = otel_factory.specification_from_config(
        source_id.clone(),
        json!({
            "stream": SOURCE_STREAM,
            "host": host,
            "grpcPort": port,
            "allowUnauthenticated": true,
            "metricAllowlist": ["latency_p99_ms"],
            "heartbeatMetric": "health.heartbeat",
            "dependencyTtlSecs": 60
        }),
    )?;
    let source_output = Endpoint::new(source_id.clone(), PortId::try_new("out")?);

    let drasi = DrasiLib::builder()
        .with_id("otel-getting-started")
        .with_allow_external_component_ids(true)
        .with_component_factories(factories.clone())
        .with_query_factory(
            NativePlugin::from_definition(drasi_computation_transformer_query::plugin()?)?
                .query_factory()?,
        )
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
            .from_input_by_id(source_id)
            .auto_start(true)
            // The OTel source projects live telemetry; it has no snapshot.
            .enable_bootstrap(false)
            .build()?
            .with_assigned_id(query_id.clone());
        drasi
            .add_components(
                drasi
                    .computation_pipeline()?
                    .native_source(source_output)?
                    .query(query)
                    .build()?,
            )
            .await?;

        let logger_id = ComponentId::try_new(LOGGER_ID)?;
        let log_factory = factories.get_by_name(LOG_SINK, Some("1"))?.clone();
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
            }),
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
