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

//! Separately assembled pipelines share the instance's graph root.

#![cfg(test)]

use drasi_lib::{
    application::PropertyMapBuilder, computation::v1::*, config::ComponentReference, DrasiLib,
};
use std::{sync::Arc, time::Duration};

#[path = "support/mod.rs"]
mod fixture_support;
#[path = "query_support/mod.rs"]
mod query_support;

fn name(value: &str) -> ComponentName {
    ComponentName::try_new(value).expect("fixture component name")
}

fn query_factory() -> Arc<dyn ComponentFactory> {
    query_support::query_factory()
}

/// The graph output of the source component `id`.
fn source_output(id: &ComponentId) -> Endpoint {
    Endpoint::new(id.clone(), PortId::try_new("out").expect("source port"))
}

async fn settle(core: &DrasiLib) {
    let status = core.reconcile_desired_state().await.expect("reconcile");
    assert!(
        status.error.is_none() && status.resource_errors.is_empty(),
        "{status:?}"
    );
}

#[tokio::test]
async fn separately_assembled_pipelines_share_one_root_without_helper_collisions() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let query = |id| {
            drasi_lib::Query::cypher(name(id))
                .query("MATCH (n:Item) RETURN n.value AS value")
                .from_input_by_name(name("input"))
                .enable_bootstrap(false)
                .build()
                .unwrap()
        };
        let core = DrasiLib::builder()
            .with_allow_external_component_ids(true)
            .with_query_factory(query_factory())
            .with_id("shared-root-pipelines")
            .build()
            .await
            .unwrap();
        let (source, input) = fixture_support::add_application_source(&core, "input", true)
            .await
            .unwrap();
        source.wait_created().await.unwrap();
        core.add_query_with_handle(query("ordinary"))
            .await
            .unwrap()
            .wait_created()
            .await
            .unwrap();
        let query_graph = core
            .inspect_query_computation_by_name(&name("ordinary"))
            .await
            .unwrap();
        let before = query_graph.snapshot();
        let mut readers = Vec::new();
        for id in ["first", "second"] {
            let pipeline = core.computation_pipeline().unwrap();
            let catalog = pipeline.catalog();
            let output = source_output(source.id());
            let mut config = query(id);
            config.inputs[0].component = ComponentReference::by_id(source.id().clone());
            let receipt = core
                .create_components(move |ids| {
                    let query_id = ids.allocate()?;
                    pipeline
                        .native_source(output)?
                        .query(config.with_assigned_id(query_id))
                        .build_owned(ids)
                })
                .await
                .unwrap();
            settle(&core).await;
            let assigned = receipt
                .creation
                .unwrap()
                .components
                .into_iter()
                .find(|component| component.name == name(id))
                .expect("admitted query");
            core.component_by_id(&assigned.id)
                .unwrap()
                .wait_created()
                .await
                .unwrap();
            readers.push((assigned.id, catalog));
        }
        let inventory = core.inspect_computation_inventory().await.unwrap();
        assert_eq!(
            inventory
                .scopes
                .values()
                .filter(|scope| scope.owner.is_none())
                .count(),
            1
        );
        assert_eq!(inventory.scopes.len(), 1);
        let after = query_graph.snapshot();
        assert_eq!(after.desired.id, before.desired.id);
        assert!(after.desired.revision > before.desired.revision);
        for id in ["ordinary", "first", "second"] {
            assert!(after
                .observed
                .components
                .contains_key(core.component_by_name(&name(id)).unwrap().id()));
        }
        for (id, state) in &before.observed.components {
            assert_eq!(after.observed.components[id].generation, state.generation);
        }
        core.start().await.unwrap();
        input
            .send_node_insert(
                "one",
                vec!["Item"],
                PropertyMapBuilder::new().with_integer("value", 42).build(),
            )
            .await
            .unwrap();
        for (id, catalog) in readers {
            loop {
                let snapshot = catalog.snapshot(&id, Duration::from_secs(5)).await.unwrap();
                if snapshot.as_of_sequence == 1 {
                    assert_eq!(snapshot.rows.len(), 1);
                    let row = QueryChangeCodec::decode_row(snapshot.rows.values().next().unwrap())
                        .unwrap();
                    assert_eq!(
                        QueryChangeCodec::row_values_to_json(&row.values),
                        serde_json::json!({"value":42})
                    );
                    break;
                }
                tokio::task::yield_now().await;
            }
        }
        loop {
            let rows = core
                .get_query_results_by_name(&name("ordinary"))
                .await
                .unwrap();
            if !rows.is_empty() {
                assert_eq!(rows, vec![serde_json::json!({"value":42})]);
                break;
            }
            tokio::task::yield_now().await;
        }
        core.shutdown().await.unwrap();
    })
    .await
    .expect("independent pipeline additions must complete");
}
