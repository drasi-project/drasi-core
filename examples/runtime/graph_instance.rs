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

//! Independent query pipelines sharing one source in a DrasiLib instance.
//! Each query's results reach the program through its own application
//! reaction.
//! Run: cargo run -p drasi-examples --example graph_instance

use anyhow::{Context, Result};
use drasi_host_sdk::{plugins::PluginLibrary, PluginRegistry};
use drasi_lib::application::{self, ApplicationEntry, PropertyMapBuilder};
use drasi_lib::{channels::QueryResult, error::OperationFailures, graph::*, DrasiLib, Query};
use std::time::Duration;
use tokio::sync::mpsc;

/// An application reaction that hands each input it receives to `sender`.
fn reader(sender: mpsc::Sender<InputEnvelope>) -> ApplicationEntry {
    application::on_input(move |input| {
        let sender = sender.clone();
        async move {
            sender
                .send(input)
                .await
                .context("the program stopped reading")?;
            Ok(())
        }
    })
}

#[tokio::main]
async fn main() -> Result<()> {
    // The query plugin provides the kind of the Continuous Queries.
    let mut plugins = PluginRegistry::new();
    plugins.register_plugin(PluginLibrary::from_definition(
        drasi_continuous_model_query::plugin()?,
    )?)?;
    // The program feeds the source `orders` and reads each query's results
    // through its own application reaction.
    let (orders, input) = application::input(16);
    let (primary_sender, primary) = mpsc::channel(16);
    let (observer_sender, observer) = mpsc::channel(16);
    let query = || {
        Query::cypher("MATCH (o:Order) RETURN o.name AS name")
            .input("orders")
            .bootstrap(false)
    };
    let drasi = DrasiLib::builder()
        .with_id("parallel-example")
        .with_plugins(&plugins)
        .with_source("orders", orders)
        .with_continuous_model("primary", query())
        .with_continuous_model("observer", query())
        .with_reaction("primary-results", reader(primary_sender).input("primary"))
        .with_reaction(
            "observer-results",
            reader(observer_sender).input("observer"),
        )
        .build()
        .await?;
    let result = run(&drasi, input, primary, observer).await;
    let cleanup = drasi.shutdown().await.result;
    let failures: Vec<_> = result
        .err()
        .into_iter()
        .chain(cleanup.err().map(Into::into))
        .collect();
    if failures.is_empty() {
        Ok(())
    } else {
        Err(OperationFailures::new("pipeline example failed", failures).into())
    }
}

#[allow(clippy::print_stdout)]
async fn run(
    drasi: &DrasiLib,
    input: application::ApplicationInput,
    mut primary: mpsc::Receiver<InputEnvelope>,
    mut observer: mpsc::Receiver<InputEnvelope>,
) -> Result<()> {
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
    let (first, second) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(next(&mut primary), next(&mut observer))
    })
    .await
    .context("the queries' first results")?;
    let (first, second) = (first?, second?);
    anyhow::ensure!(first.results == second.results, "query results differ");
    println!("Both queries produced: {:?}", second.results);
    println!(
        "Applied configuration revision: {:?}",
        drasi.status().await?.applied_revision
    );

    drasi.stop_component("observer").await?;
    input
        .send_node_insert(
            "two",
            vec!["Order"],
            PropertyMapBuilder::new()
                .with_string("name", "Primary pipeline still running")
                .build(),
        )
        .await?;
    let result = tokio::time::timeout(Duration::from_secs(5), next(&mut primary))
        .await
        .context("the primary query's result")??;
    println!("With the observer query stopped: {:?}", result.results);
    // A stopped query's input is switched off: the change made while it was
    // stopped is not held for it. After its restart it reads new changes.
    drasi.start_component("observer").await?;
    input
        .send_node_insert(
            "three",
            vec!["Order"],
            PropertyMapBuilder::new()
                .with_string("name", "Observer running again")
                .build(),
        )
        .await?;
    let resumed = tokio::time::timeout(Duration::from_secs(5), next(&mut observer))
        .await
        .context("the restarted observer query's result")??;
    println!("After restarting the observer query: {:?}", resumed.results);
    Ok(())
}

/// The next result change a query's reaction received.
async fn next(reader: &mut mpsc::Receiver<InputEnvelope>) -> Result<QueryResult> {
    let input = reader.recv().await.context("the reaction stopped")?;
    Ok(QueryChangeCodec::to_query_result(&input.envelope)?)
}
