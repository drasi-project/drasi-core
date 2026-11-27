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

//! Native application components in the DrasiLib-owned ComputationGraph.
//! Run: cargo run -p drasi-lib --example computation_runtime

use drasi_core::computation::InMemoryComputationProvider;
use drasi_lib::application::{ApplicationReaction, ApplicationSource, PropertyMapBuilder};
use drasi_lib::{computation::v1::*, DrasiLib};
use std::{num::NonZeroUsize, sync::Arc, time::Duration};

fn component_id(value: u128) -> ComponentId {
    ComponentId::try_new(format!("{value:032x}")).expect("numeric fixture UUID")
}

#[tokio::main]
#[allow(clippy::print_stdout)]
async fn main() -> anyhow::Result<()> {
    const INSTANCE: &str = "native-runtime-example";
    // The continuous query plugin, loaded statically.
    let query_factory = drasi_host_sdk::computation::NativePlugin::from_definition(
        drasi_computation_transformer_query::plugin()?,
    )?
    .query_factory()?;
    let drasi = DrasiLib::builder()
        .with_query_factory(query_factory.clone())
        .with_allow_external_component_ids(true)
        .with_id(INSTANCE)
        .build()
        .await?;
    let result = async {
        drasi.start().await?;
        let graph_id = drasi
            .computation_control()?
            .desired_snapshot()
            .id
            .to_string();
        let capacity = NonZeroUsize::new(16).expect("nonzero capacity");
        let source_stream = StreamId::try_new("orders/out")?;
        let query_stream = StreamId::try_new("orders-query/out")?;
        let (source, input) = ApplicationSource::channel(
            INSTANCE,
            graph_id,
            component_id(227).clone(),
            source_stream.clone(),
            capacity,
        )?;
        let source_output = source.output();
        let query_id = component_id(764);
        let mut query = query_factory.specification_from_config(
            query_id.clone(),
            serde_json::json!({
                "query": "MATCH (o:Order) RETURN o.name AS name",
                "stream": query_stream.as_str(),
                "outbox_capacity": capacity.get(),
            }),
        )?;
        let indexes = ResourceId::try_new("orders-query-indexes")?;
        query
            .dependencies
            .insert("indexes".into(), vec![indexes.clone()]);
        let (reaction, mut receiver) = ApplicationReaction::channel(
            component_id(311).clone(),
            QueryChangeCodec::schema().descriptor().clone(),
            capacity,
        )?;
        let reaction_input = reaction.input();
        let query_input = Endpoint::new(query_id.clone(), PortId::try_new("in")?);
        let query_output = Endpoint::new(query_id, PortId::try_new("out")?);
        // Factory-built components are managed configuration, so the batch
        // goes through DrasiLib rather than the raw graph control.
        let batch = ComponentBatch::builder()
            .source(ComponentName::try_new("orders")?, Box::new(source))
            .declare_resource(ResourceSpecification {
                id: indexes.clone(),
                role: ResourceRole::IndexBackend,
                ownership: ResourceOwnership::Borrowed,
                binding: "orders-query-indexes".into(),
            })?
            .provide_resource(
                indexes,
                QueryIndexProviderResource::handle(
                    ResourceRole::IndexBackend,
                    Arc::new(InMemoryComputationProvider),
                ),
            )?
            .component(
                ComponentName::try_new("orders-query")?,
                query,
                query_factory,
            )
            .sink(ComponentName::try_new("output")?, Box::new(reaction))
            .bind_stream(source_output.clone(), source_stream)
            .bind_stream(query_output.clone(), query_stream)
            .connect(
                EdgeDefinition::new(source_output, query_input),
                Box::new(BoundedPipeConfig { capacity: 16 }),
            )
            .connect(
                EdgeDefinition::new(query_output, reaction_input),
                Box::new(BoundedPipeConfig { capacity: 16 }),
            )
            .build()?;
        drasi.add_components(batch).await?;
        drasi.reconcile_desired_state().await?;
        tokio::time::timeout(
            Duration::from_secs(5),
            drasi
                .component_by_name(&drasi_core_types::ComponentName::try_new("orders-query")?)?
                .wait_started(),
        )
        .await??;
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
            "ComputationGraph emitted {} result changes",
            result.envelope.changes().operations().len()
        );
        println!(
            "Current rows: {:?}",
            drasi
                .get_query_results_by_name(
                    &drasi_core_types::ComponentName::try_new("orders-query")
                        .expect("fixture component name")
                )
                .await?
        );
        println!(
            "Query metrics: {:?}",
            drasi
                .get_query_output_metrics_by_name(
                    &drasi_core_types::ComponentName::try_new("orders-query")
                        .expect("fixture component name")
                )
                .await?
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = drasi.shutdown().await;
    result?;
    shutdown?;
    Ok(())
}
