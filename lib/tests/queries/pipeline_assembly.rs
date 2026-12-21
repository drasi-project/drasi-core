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

use drasi_lib::builder::QueryConfigBuilder;
use drasi_lib::definition::GraphDefinition;
use drasi_lib::management::Request;
use drasi_lib::{
    application::PropertyMapBuilder, config::ComponentReference, graph::*, DrasiLib, Query,
};
use std::{sync::Arc, time::Duration};

use crate::support as fixture_support;
use crate::support::query as query_support;
use crate::support::results;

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
        // The pipelines' queries are in the query form: the subject is a
        // graph built directly, beside a query added as an entry.
        let query = |id| {
            QueryConfigBuilder::cypher(name(id))
                .query("MATCH (n:Item) RETURN n.value AS value")
                .with_input_by_name(name("input"))
                .enable_bootstrap(false)
                .build()
        };
        let core = query_support::builder()
            .with_allow_external_component_ids(true)
            .with_id("shared-root-pipelines")
            .build()
            .await
            .unwrap();
        let (source, input) = fixture_support::add_application_source(&core, "input", true)
            .await
            .unwrap();
        source.wait_created().await.unwrap();
        let added = core
            .add_continuous_model(
                "plain",
                Query::cypher("MATCH (n:Item) RETURN n.value AS value")
                    .input("input")
                    .bootstrap(false),
            )
            .await
            .unwrap();
        fixture_support::settled_handle(&core, added.revision(), "plain")
            .await
            .unwrap()
            .wait_created()
            .await
            .unwrap();
        let query_graph = core.inspect_graph().unwrap();
        let before = query_graph.snapshot();
        for id in ["first", "second"] {
            let output = source_output(source.id());
            let mut config = query(id);
            config.inputs[0].component = ComponentReference::by_id(source.id().clone());
            let query_id = ComponentId::generate();
            let batch = core
                .pipeline()
                .unwrap()
                .query_factory(query_factory())
                .graph_source(output)
                .unwrap()
                .query(config.with_assigned_id(query_id.clone()))
                .build()
                .unwrap();
            core.apply(Request::merge(GraphDefinition::new()))
                .provide(batch)
                .await
                .unwrap();
            settle(&core).await;
            core.graph_control()
                .unwrap()
                .component_handle_by_id(&query_id)
                .unwrap()
                .wait_created()
                .await
                .unwrap();
        }
        let inventory = core.inspect_inventory().await.unwrap();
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
        for id in ["plain", "first", "second"] {
            assert!(after.observed.components.contains_key(
                core.graph_control()
                    .unwrap()
                    .component_handle_by_name(&name(id))
                    .unwrap()
                    .id()
            ));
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
        for id in ["first", "second"] {
            loop {
                let snapshot = results::snapshot(&core, id).await.unwrap();
                if snapshot.as_of_sequence == 1 {
                    assert_eq!(snapshot.to_vec(), vec![serde_json::json!({"value":42})]);
                    break;
                }
                tokio::task::yield_now().await;
            }
        }
        loop {
            let rows = results::snapshot(&core, "plain").await.unwrap().to_vec();
            if !rows.is_empty() {
                assert_eq!(rows, vec![serde_json::json!({"value":42})]);
                break;
            }
            tokio::task::yield_now().await;
        }
        core.shutdown().await.result.unwrap();
    })
    .await
    .expect("independent pipeline additions must complete");
}
