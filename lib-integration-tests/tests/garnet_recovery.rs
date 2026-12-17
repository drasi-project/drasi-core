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

#![cfg(test)]

use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use drasi_core::{
    graph::StateStore,
    interface::OutputPartition,
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
};
use drasi_lib::graph::*;
use drasi_lib::test_support::lifecycle_contexts;
use drasi_state_store_garnet::provider::GarnetGraphStateStore;
use std::sync::Arc;

fn input(sequence: u64) -> InputEnvelope {
    let element = Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new("source", "one"),
            labels: vec!["Item".into()].into(),
            effective_from: sequence,
        },
        properties: ElementPropertyMap::from(
            serde_json::json!({"name": format!("name-{sequence}"), "active": true}),
        ),
    };
    InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in").expect("port"),
        envelope: GraphChangeCodec::encode_change(
            if sequence == 1 {
                SourceChange::Insert { element }
            } else {
                SourceChange::update(element)
            },
            StreamId::try_new("source/out").expect("stream"),
            sequence,
            None,
        )
        .expect("input"),
    }
}

struct Bootstrap;

#[async_trait]
impl SubscriberBootstrapProvider for Bootstrap {
    async fn snapshot(&self) -> Result<BootstrapSnapshot> {
        Ok(BootstrapSnapshot {
            changes: Box::pin(futures::stream::iter([Ok(input(1).envelope)])),
            watermarks: vec![BootstrapWatermark {
                producer: None,
                stream: StreamId::try_new("source/out")?,
                source_id: None,
                sequence: 1,
                position: None,
            }],
        })
    }
}

type Query = drasi_host_sdk::plugins::PluginComponentProxy;

/// A started persistent query from the continuous query plugin, bootstrapped
/// from [`Bootstrap`], with its activation continuation completed.
async fn query(
    provider: Arc<dyn StateStore>,
    graph: &str,
    changed: bool,
    recovery: QueryRecoveryPolicy,
) -> Result<Query> {
    let plugin = drasi_host_sdk::plugins::PluginLibrary::from_definition(
        drasi_continuous_model_query::plugin()?,
    )?;
    let factory = plugin
        .factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref()
                == drasi_continuous_model_query::QUERY_KIND
        })
        .context("indexed query")?;
    let mut query = factory.create_component_with_processing(
        ComponentId::try_new("70a753ff-f396-5582-91b3-1c2f5948550c")?,
        serde_json::json!({
            "query": if changed {
                "MATCH (n:Item) RETURN n.name AS name, n.active AS active"
            } else {
                "MATCH (n:Item) RETURN n.name AS name"
            },
            "stream": "query/out",
            "outboxCapacity": 2,
            "bootstrap": true,
            "recovery": match recovery {
                QueryRecoveryPolicy::Strict => "strict",
                QueryRecoveryPolicy::AutoReset => "autoReset",
            },
        }),
        drasi_plugin_sdk::wire::Scope {
            instance_id: graph.into(),
            graph_id: graph.into(),
            generation: 1,
        },
        provider,
    )?;
    query.bind_bootstrap_provider(Arc::new(drasi_host_sdk::plugins::PluginBootstrapResource(
        Arc::new(Bootstrap),
    )))?;
    query.initialize(&lifecycle_contexts::initialize()).await?;
    query.start(&lifecycle_contexts::start()).await?;
    while query.has_pending_emissions() {
        let output = query.continue_transform().await?;
        query.delivery_completed(&output).await?;
    }
    Ok(query)
}

async fn transform(query: &mut Query, sequence: u64) -> Result<Vec<OutputEnvelope>> {
    let output = query.transform(input(sequence)).await?;
    query.delivery_completed(&output).await?;
    Ok(output)
}

async fn results(query: &Query, after: Option<u64>) -> Result<QueryRecoveryView> {
    Ok(query
        .query_api()
        .context("query API")?
        .recovery_reader()
        .context("query recovery reader")?
        .recovery_view(after)
        .await?)
}

async fn exercise(provider: Arc<dyn StateStore>, graph: &str) -> Result<()> {
    {
        let mut query = query(provider.clone(), graph, false, QueryRecoveryPolicy::Strict).await?;
        ensure!(transform(&mut query, 2).await?.len() == 1);
        ensure!(transform(&mut query, 3).await?.len() == 1);
        query.stop(&lifecycle_contexts::stop()).await?;
    }
    {
        let mut query = query(provider.clone(), graph, false, QueryRecoveryPolicy::Strict).await?;
        ensure!(results(&query, None).await?.snapshot.as_of_sequence == 2);
        ensure!(
            results(&query, Some(0))
                .await?
                .retained
                .context("retained output")?
                .len()
                == 2
        );
        ensure!(transform(&mut query, 3).await?.is_empty());
        query.stop(&lifecycle_contexts::stop()).await?;
    }
    let generation;
    {
        let mut query = query(
            provider.clone(),
            graph,
            true,
            QueryRecoveryPolicy::AutoReset,
        )
        .await?;
        let snapshot = results(&query, None).await?.snapshot;
        generation = snapshot.generation;
        ensure!(generation > 0);
        ensure!(snapshot.rows.len() == 1);
        ensure!(snapshot.as_of_sequence == 2);
        query.stop(&lifecycle_contexts::stop()).await?;
    }
    let mut query = query(provider, graph, true, QueryRecoveryPolicy::Strict).await?;
    let snapshot = results(&query, None).await?.snapshot;
    ensure!(snapshot.generation == generation);
    ensure!(snapshot.as_of_sequence == 2);
    ensure!(snapshot.rows.len() == 1);
    ensure!(transform(&mut query, 1).await?.is_empty());
    let output = transform(&mut query, 2).await?;
    ensure!(output.len() == 1);
    ensure!(output[0].envelope.system().sequence() == 3);
    query.stop(&lifecycle_contexts::stop()).await?;
    Ok(())
}

/// A Garnet provider that declares the durability its server guarantees
/// recovers the query's rows, output and reset markers like any persistent
/// provider.
#[tokio::test]
#[ignore = "requires a Docker-compatible Redis container runtime"]
async fn declared_garnet_recovers_primary_output_and_separate_reset_markers() -> Result<()> {
    let redis = shared_tests::redis_helpers::setup_redis().await;
    let provider = Arc::new(
        GarnetGraphStateStore::new(redis.url(), false)
            .with_durability(drasi_core::interface::StorageDurability::LOCAL_PROCESS_RESTART),
    );
    let result = exercise(provider, "declared-garnet").await;
    redis.cleanup().await;
    result
}

/// A query on a store that declares no durability, but whose checkpoints
/// persist: the store provides no `persistence`, so the query keeps
/// volatile progress, which refuses to adopt the persistent checkpoints
/// before the query writes anything. A stop after that failed start
/// succeeds, and the store stays empty.
async fn rejects_unqualified_store(provider: Arc<dyn StateStore>, graph: &str) -> Result<()> {
    let plugin = drasi_host_sdk::plugins::PluginLibrary::from_definition(
        drasi_continuous_model_query::plugin()?,
    )?;
    let factory = plugin
        .factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref()
                == drasi_continuous_model_query::QUERY_KIND
        })
        .context("indexed query")?;
    let query_id = ComponentId::try_new("70a753ff-f396-5582-91b3-1c2f5948550c")?;
    let output = OutputPartition::Component(query_id.clone());
    let mut query = factory.create_component_with_processing(
        query_id.clone(),
        serde_json::json!({"query":"MATCH (n:Item) RETURN n.name AS name"}),
        drasi_plugin_sdk::wire::Scope {
            instance_id: graph.into(),
            graph_id: graph.into(),
            generation: 1,
        },
        provider.clone(),
    )?;
    query.initialize(&lifecycle_contexts::initialize()).await?;
    let error = query
        .start(&lifecycle_contexts::start())
        .await
        .expect_err("unknown storage durability cannot be upgraded");
    ensure!(
        format!("{error:#}").contains("volatile progress cannot adopt persistent checkpoints"),
        "{error:#}"
    );
    query.stop(&lifecycle_contexts::stop()).await?;
    drop(query);
    let indexes = provider.create_indexes(graph, &query_id).await?;
    let checkpoint = indexes.checkpoint_store().context("checkpoints")?;
    ensure!(checkpoint.read_all_checkpoints().await?.is_empty());
    ensure!(checkpoint.read_output_generation(&output).await?.is_none());
    ensure!(checkpoint.read_result_sequence(&output).await?.is_none());
    ensure!(indexes
        .live_results_writer()
        .context("live rows")?
        .read_snapshot(&query_id)
        .await?
        .is_empty());
    ensure!(indexes
        .outbox_writer()
        .context("outbox")?
        .read_from(&output, 0)
        .await?
        .is_empty());
    Ok(())
}

#[tokio::test]
#[ignore = "requires a Docker-compatible Redis container runtime"]
async fn query_rejects_unqualified_garnet_without_touching_storage() -> Result<()> {
    let redis = shared_tests::redis_helpers::setup_redis().await;
    let provider = Arc::new(GarnetGraphStateStore::new(redis.url(), false));
    let result = rejects_unqualified_store(provider, "plugin-garnet-capabilities").await;
    redis.cleanup().await;
    result
}

/// A RocksDB store whose durability is unknown, like a Garnet server that
/// declares none.
struct Undeclared(drasi_state_store_rocksdb::provider::RocksDbGraphStateStore);

#[async_trait]
impl StateStore for Undeclared {
    async fn create_indexes(
        &self,
        graph: &str,
        component: &ComponentId,
    ) -> std::result::Result<drasi_core::graph::IndexBundle, drasi_core::interface::IndexError>
    {
        self.0.create_indexes(graph, component).await
    }
    fn durability(&self) -> drasi_core::interface::StorageDurability {
        drasi_core::interface::StorageDurability::UNKNOWN
    }
}

#[tokio::test]
async fn query_rejects_an_unqualified_store_and_stops_without_touching_it() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let provider = Arc::new(Undeclared(drasi_state_store_rocksdb::testing::provider(
        directory.path(),
    )));
    rejects_unqualified_store(provider, "plugin-unqualified-capabilities").await
}
