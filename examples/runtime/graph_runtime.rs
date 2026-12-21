// Copyright 2026 The Drasi Authors.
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

//! Application components in the DrasiLib-owned ComputationGraph.
//! Run: cargo run -p drasi-examples --example graph_runtime

use anyhow::Context;
use drasi_host_sdk::{plugins::PluginLibrary, PluginRegistry};
use drasi_lib::application::{self, PropertyMapBuilder};
use drasi_lib::{graph::QueryChangeCodec, DrasiLib, Query};
use std::time::Duration;
use tokio::sync::mpsc;

#[tokio::main]
#[allow(clippy::print_stdout)]
async fn main() -> anyhow::Result<()> {
    // The continuous query plugin, loaded statically.
    let mut plugins = PluginRegistry::new();
    plugins.register_plugin(PluginLibrary::from_definition(
        drasi_continuous_model_query::plugin()?,
    )?)?;
    // The program feeds the source `orders` and receives the query's result
    // changes through the application reaction `output`.
    let (orders, input) = application::input(16);
    let (sender, mut receiver) = mpsc::channel(16);
    let output = application::on_input(move |envelope| {
        let sender = sender.clone();
        async move {
            sender
                .send(envelope)
                .await
                .context("the program stopped reading")?;
            Ok(())
        }
    });
    let drasi = DrasiLib::builder()
        .with_id("plugin-runtime-example")
        .with_plugins(&plugins)
        .with_source("orders", orders)
        .with_continuous_model(
            "orders-query",
            Query::cypher("MATCH (o:Order) RETURN o.name AS name")
                .input("orders")
                .outbox_capacity(16),
        )
        .with_reaction("output", output.input("orders-query"))
        .build()
        .await?;
    let result = async {
        drasi.start().await?;
        input
            .send_node_insert(
                "one",
                vec!["Order"],
                PropertyMapBuilder::new()
                    .with_string("name", "First order")
                    .build(),
            )
            .await?;
        let result = tokio::time::timeout(Duration::from_secs(5), receiver.recv())
            .await?
            .ok_or_else(|| anyhow::anyhow!("output closed"))?;
        println!(
            "ComputationGraph emitted {} result changes: {:?}",
            result.envelope.changes().operations().len(),
            QueryChangeCodec::to_query_result(&result.envelope)?.results
        );
        println!(
            "Query metrics: {:?}",
            drasi.component_metrics("orders-query").await?
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = drasi.shutdown().await.result;
    result?;
    shutdown?;
    Ok(())
}
