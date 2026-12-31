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

//! The picture that `graph()` gives of a whole graph, at each step of its life.

use crate::support::{declared_id, definition, remove, scripted_instance::settle};

use drasi_lib::{
    graph::LifecycleState,
    status::{Graph, GraphComponent},
    ComponentRole,
};
use std::time::Duration;
use tokio::time::timeout;

fn component<'a>(graph: &'a Graph, name: &str) -> Option<&'a GraphComponent> {
    graph.components.iter().find(|it| it.name == name)
}

/// The names of the producers of `name`, and of its readers.
fn beside<'a>(graph: &'a Graph, name: &str) -> (Vec<&'a str>, Vec<&'a str>) {
    let all = graph.connections.iter();
    let into = all.clone().filter(|it| it.to == name);
    let out_of = all.filter(|it| it.from == name);
    (
        into.map(|it| it.from.as_str()).collect(),
        out_of.map(|it| it.to.as_str()).collect(),
    )
}

#[tokio::test]
async fn graph_snapshots_follow_the_controller_without_a_mutable_shadow() {
    timeout(Duration::from_secs(10), async {
        let core = definition::builder(
            r#"
version: 1
sources:
  source: {kind: test.source/scripted}
continuousModels:
  query:
    kind: drasi.continuous-model/query
    bootstrap: none
    inputs: [source]
    config: {query: "MATCH (n:Item) RETURN n.name AS name"}
"#,
        )
        .with_id("inspection-contract")
        .build()
        .await
        .unwrap();
        let before = core.graph().await.unwrap();
        assert!(component(&before, "absent").is_none());
        settle(&core).await.unwrap();
        let query = declared_id(&core, "query").unwrap();
        core.start().await.unwrap();
        settle(&core).await.unwrap();
        let running = core.graph().await.unwrap();
        let of_query = component(&running, "query").unwrap();
        assert_eq!(of_query.id, query);
        assert_eq!(of_query.state, LifecycleState::Running);
        assert_ne!(
            component(&before, "query").unwrap().state,
            LifecycleState::Running
        );
        assert_eq!(beside(&running, "query"), (vec!["source"], vec![]));
        assert_eq!(beside(&running, "source"), (vec![], vec!["query"]));
        // A removal is never refused for what a reader requires
        // (`graph_topology.qnt`, T3); its preview leaves the query waiting
        // and changes nothing.
        let preview = core
            .preview(drasi_lib::management::Request::removal("source"))
            .await
            .unwrap();
        assert!(preview
            .findings
            .will_wait
            .iter()
            .any(|cause| cause.component == "source"
                && cause.holds_back.contains(&"query".to_owned())));
        assert_eq!(core.graph().await.unwrap(), running);
        remove(&core, "query").await.unwrap();
        let without_query = core.graph().await.unwrap();
        assert!(component(&without_query, "query").is_none());
        assert!(core.component("query").await.is_err());
        assert_eq!(beside(&without_query, "source"), (vec![], vec![]));
        remove(&core, "source").await.unwrap();
        assert!(component(&core.graph().await.unwrap(), "source").is_none());
        assert!(core.remove_component("source").await.is_err());
        core.shutdown().await.result.unwrap();
    })
    .await
    .expect("inspection contract timed out");
}

#[tokio::test]
async fn full_pipeline_preserves_main_ownership_subscription_and_removal_results() {
    timeout(Duration::from_secs(10), async {
        let core = definition::builder(
            r#"
version: 1
sources:
  source-1: {kind: test.source/scripted}
  source-2: {kind: test.source/scripted}
continuousModels:
  query-1:
    kind: drasi.continuous-model/query
    bootstrap: none
    inputs: [{from: source-1, toPort: one}, {from: source-2, toPort: two}]
    config: {query: "MATCH (n:Item) RETURN n.name AS name"}
  query-2:
    kind: drasi.continuous-model/query
    bootstrap: none
    inputs: [source-1]
    config: {query: "MATCH (n:Item) RETURN n"}
reactions:
  reaction-1: {kind: test.reaction/scripted, config: {inputs: [one, two]}, inputs: [{from: query-1, toPort: one}, {from: query-2, toPort: two}]}
"#,
        )
        .with_id("test-instance")
        .build()
        .await
        .unwrap();
        settle(&core).await.unwrap();
        let graph = core.graph().await.unwrap();
        let components: Vec<_> = graph
            .components
            .iter()
            .map(|it| (it.name.as_str(), it.role, it.kind.as_deref().unwrap(), it.state))
            .collect();
        let stopped = LifecycleState::Stopped;
        let (source, model) = ("test.source/scripted", "drasi.continuous-model/query");
        assert_eq!(
            components,
            [
                ("query-1", ComponentRole::ContinuousModel, model, stopped),
                ("query-2", ComponentRole::ContinuousModel, model, stopped),
                ("reaction-1", ComponentRole::Reaction, "test.reaction/scripted", stopped),
                ("source-1", ComponentRole::Source, source, stopped),
                ("source-2", ComponentRole::Source, source, stopped),
            ]
        );
        let connections: Vec<_> = graph
            .connections
            .iter()
            .map(|it| (it.from.as_str(), it.to.as_str()))
            .collect();
        assert_eq!(
            connections,
            [
                ("source-1", "query-1"),
                ("source-2", "query-1"),
                ("source-1", "query-2"),
                ("query-1", "reaction-1"),
                ("query-2", "reaction-1"),
            ],
            "no connection is there twice"
        );

        assert!(core.remove_component("test-instance").await.is_err());
        // A removal of a producer is never refused for its readers
        // (`graph_topology.qnt`, T3): its preview leaves them waiting.
        for producer in ["source-1", "query-1"] {
            let preview = core
                .preview(drasi_lib::management::Request::removal(producer))
                .await
                .unwrap();
            assert!(
                preview
                    .findings
                    .will_wait
                    .iter()
                    .any(|cause| cause.component == producer),
                "{:?}",
                preview.findings
            );
        }
        assert_eq!(
            core.graph().await.unwrap(),
            graph,
            "a refused removal and a preview cannot change membership, state, or connections"
        );
        for id in ["reaction-1", "query-1", "query-2", "source-1", "source-2"] {
            remove(&core, id).await.unwrap();
        }
        let empty = core.graph().await.unwrap();
        assert!(empty.components.is_empty() && empty.connections.is_empty());
        assert!(empty.resources.is_empty());
        core.shutdown().await.result.unwrap();
    })
    .await
    .expect("full pipeline timed out");
}
