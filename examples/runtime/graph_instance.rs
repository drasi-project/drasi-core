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
use drasi_lib::application::{ApplicationReaction, ApplicationSource, PropertyMapBuilder};
use drasi_lib::{channels::QueryResult, error::OperationFailures, graph::*, DrasiLib, Query};
use std::{num::NonZeroUsize, time::Duration};
use tokio::sync::mpsc;

const INSTANCE: &str = "parallel-example";

fn component_id(value: u128) -> ComponentId {
    ComponentId::try_new(format!("{value:032x}")).expect("numeric fixture UUID")
}

/// The query plugin's query factory.
fn query_factory() -> Result<std::sync::Arc<dyn ComponentFactory>> {
    drasi_host_sdk::plugins::PluginLibrary::from_definition(drasi_continuous_model_query::plugin()?)?
        .query_factory()
}

#[tokio::main]
async fn main() -> Result<()> {
    let drasi = DrasiLib::builder()
        .with_query_factory(query_factory()?)
        .with_allow_external_component_ids(true)
        .with_id(INSTANCE)
        .build()
        .await?;
    let result = run(&drasi).await;
    let cleanup = drasi.shutdown().await;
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
async fn run(drasi: &DrasiLib) -> Result<()> {
    let stream = StreamId::try_new("orders/out")?;
    let (source, input) = ApplicationSource::channel(
        INSTANCE,
        drasi.graph_control()?.desired_snapshot().id.to_string(),
        component_id(227).clone(),
        stream.clone(),
        NonZeroUsize::new(16).context("source capacity")?,
    )?;
    let output = source.output();
    drasi
        .add_components(
            ComponentBatch::builder()
                .source(ComponentName::try_new("orders")?, Box::new(source))
                .bind_stream(output.clone(), stream)
                .build()?,
        )
        .await?;
    let query = |name, id| {
        Ok::<_, anyhow::Error>(
            Query::cypher(name)
                .query("MATCH (o:Order) RETURN o.name AS name")
                .with_input_by_id(component_id(227))
                .enable_bootstrap(false)
                .build()
                .with_assigned_id(component_id(id)),
        )
    };
    let pipeline = drasi
        .pipeline()?
        .graph_source(output)?
        .query(query(
            drasi_core_types::ComponentName::try_new("primary").expect("fixture component name"),
            1,
        )?)
        .query(query(
            drasi_core_types::ComponentName::try_new("observer").expect("fixture component name"),
            2,
        )?)
        .build()?;
    drasi.add_components(pipeline).await?;
    // Results leave the graph only through a reaction: each query feeds an
    // application reaction whose channel the program reads.
    let mut readers = ComponentBatch::builder();
    let mut receivers = Vec::new();
    for (name, query, id) in [("primary-results", 1, 3), ("observer-results", 2, 4)] {
        let (reaction, receiver) = ApplicationReaction::channel(
            component_id(id),
            QueryChangeCodec::schema().descriptor().clone(),
            NonZeroUsize::new(16).context("reaction capacity")?,
        )?;
        let input = reaction.input();
        readers = readers
            .reaction(ComponentName::try_new(name)?, Box::new(reaction))
            .connect(
                EdgeDefinition::new(
                    Endpoint::new(component_id(query), PortId::try_new("out")?),
                    input,
                ),
                Box::new(BoundedPipeConfig { capacity: 16 }),
            );
        receivers.push(receiver);
    }
    drasi.add_components(readers.build()?).await?;
    let mut observer = receivers.pop().context("observer reader")?;
    let mut primary = receivers.pop().context("primary reader")?;
    drasi.start().await?;
    for name in ["primary", "observer"] {
        tokio::time::timeout(
            Duration::from_secs(5),
            drasi
                .component_by_name(&drasi_core_types::ComponentName::try_new(name)?)?
                .wait_started(),
        )
        .await??;
    }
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
    .await?;
    let (first, second) = (first?, second?);
    anyhow::ensure!(first.results == second.results, "query results differ");
    println!("Both queries produced: {:?}", second.results);
    println!(
        "Instance computation revision: {:?}",
        drasi.graph_info().await?.revision
    );

    drasi
        .stop_continuous_model_by_name(
            &drasi_core_types::ComponentName::try_new("observer").expect("fixture component name"),
        )
        .await?;
    input
        .send_node_insert(
            "two",
            vec!["Order"],
            PropertyMapBuilder::new()
                .with_string("name", "Primary pipeline still running")
                .build(),
        )
        .await?;
    let result = tokio::time::timeout(Duration::from_secs(5), next(&mut primary)).await??;
    println!("With the observer query stopped: {:?}", result.results);
    drasi
        .start_continuous_model_by_name(
            &drasi_core_types::ComponentName::try_new("observer").expect("fixture component name"),
        )
        .await?;
    let resumed = tokio::time::timeout(Duration::from_secs(5), next(&mut observer)).await??;
    anyhow::ensure!(
        result.results == resumed.results,
        "buffered update was not preserved"
    );
    println!("After restarting the observer query: {:?}", resumed.results);
    Ok(())
}

/// The next result change a query's reaction received.
async fn next(reader: &mut mpsc::Receiver<InputEnvelope>) -> Result<QueryResult> {
    let input = reader.recv().await.context("the reaction stopped")?;
    Ok(QueryChangeCodec::to_query_result(&input.envelope)?)
}
