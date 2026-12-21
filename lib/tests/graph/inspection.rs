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

use crate::support as fixture_support;
use drasi_lib::definition::GraphDefinition;
use drasi_lib::management::Request;
use fixture_support::FixtureGraphBuilderExt as _;

use crate::support::graph_fixtures as graph_support;
use crate::support::query as query_support;
use drasi_lib::{graph::*, DrasiLib};
use graph_support::*;
use std::{
    collections::{BTreeSet, HashMap},
    num::NonZeroUsize,
    sync::{Arc, Mutex},
    time::Duration,
};

fn graph() -> Graph {
    Graph::builder("inspected")
        .fixture_source(Box::new(FiniteSource::new(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                .expect("fixture UUID"),
            vec![],
        )))
        .fixture_reaction(Box::new(CollectReaction::new(
            drasi_lib::ComponentId::try_new("00000000-0000-0000-0000-000000000065")
                .expect("fixture UUID"),
            "reaction",
            &["in"],
            Arc::new(Mutex::new(Vec::new())),
        )))
        .bind_stream(
            endpoint(
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                    .expect("fixture UUID"),
                "out",
            ),
            stream("source"),
        )
        .connect(
            edge(
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                    .expect("fixture UUID"),
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000065")
                    .expect("fixture UUID"),
            ),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        )
        .relationship_policy(
            edge(
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                    .expect("fixture UUID"),
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000065")
                    .expect("fixture UUID"),
            ),
            RelationshipPolicy {
                required_for_binding: false,
                orphan_permitted: true,
                ..Default::default()
            },
        )
        .build()
        .expect("graph")
}

fn components() -> ComponentBatch {
    ComponentBatch::builder()
        .fixture_source(Box::new(FiniteSource::new(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                .expect("fixture UUID"),
            vec![],
        )))
        .fixture_reaction(Box::new(CollectReaction::new(
            drasi_lib::ComponentId::try_new("00000000-0000-0000-0000-000000000065")
                .expect("fixture UUID"),
            "reaction",
            &["in"],
            Arc::new(Mutex::new(Vec::new())),
        )))
        .bind_stream(
            endpoint(
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                    .expect("fixture UUID"),
                "out",
            ),
            stream("source"),
        )
        .connect(
            edge(
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                    .expect("fixture UUID"),
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000065")
                    .expect("fixture UUID"),
            ),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        )
        .relationship_policy(
            edge(
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                    .expect("fixture UUID"),
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000065")
                    .expect("fixture UUID"),
            ),
            RelationshipPolicy {
                required_for_binding: false,
                orphan_permitted: true,
                ..Default::default()
            },
        )
        .build()
        .unwrap()
}

#[tokio::test]
async fn inspection_history_is_coherent_for_instance_components() {
    let drasi = DrasiLib::builder()
        .with_allow_external_component_ids(true)
        .with_component_factories(query_support::registry())
        .build()
        .await
        .expect("instance");
    drasi
        .apply(Request::merge(GraphDefinition::new()))
        .provide(components())
        .await
        .expect("register");
    let inspector = drasi.inspect_graph().expect("inspection");
    let before = inspector.snapshot().sequence;
    let control = drasi.graph_control().unwrap();
    let revision = control.desired_snapshot().revision;
    apply_topology(&drasi, |topology| {
        topology
            .components
            .iter_mut()
            .find(|node| node.descriptor.id() == &component(101))
            .expect("reaction definition")
            .lifecycle
            .auto_start = false;
    })
    .await;
    let snapshots = inspector.history(before).expect("history");
    assert!(!snapshots.is_empty());
    for snapshot in snapshots {
        assert_eq!(snapshot.desired.revision, snapshot.observed.revision);
    }
    assert!(inspector.snapshot().desired.revision.0 > revision.0);
    assert!(!control.desired_snapshot().lifecycle_policies[&component(101)].auto_start);
    assert!(control
        .desired_snapshot()
        .nodes
        .iter()
        .any(|node| node.descriptor.id() == &component(101)));
    drasi.shutdown().await.result.expect("shutdown");
}

#[tokio::test]
async fn graph_topology_is_queryable_as_typed_graph_changes() {
    let target = graph();
    let expected = BTreeSet::from([component(77).to_string(), component(101).to_string()]);
    let rows = query_topology(
        target.inspector(),
        "inspection-query",
        "MATCH (g:Graph)-[:HAS_COMPONENT]->(c:Component) RETURN c.id AS id",
        |rows| column(rows, "id") == expected,
    )
    .await;
    assert_eq!(column(&rows, "id"), expected);
}

#[tokio::test]
async fn orphan_relationships_remain_queryable_and_history_eviction_is_explicit() {
    let drasi = DrasiLib::builder()
        .with_allow_external_component_ids(true)
        .with_component_factories(query_support::registry())
        .build()
        .await
        .expect("instance");
    drasi
        .apply(Request::merge(GraphDefinition::new()))
        .provide(components().auto_start(false))
        .await
        .expect("register");
    let control = drasi.graph_control().unwrap();
    apply_topology(&drasi, |topology| {
        let wanted = edge(&component(77), &component(101));
        let index = topology
            .relationships
            .iter()
            .position(|relationship| relationship.definition == wanted)
            .expect("bound relationship");
        let relationship = topology.relationships.remove(index);
        topology.boundary_relationships.push(relationship);
    })
    .await;
    let inspector = control.inspector();
    let rows = query_topology(
        inspector.clone(),
        "orphan-inspection",
        "MATCH (r:Relationship) RETURN r.binding AS binding",
        |rows| !rows.is_empty(),
    )
    .await;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        column(&rows, "binding"),
        BTreeSet::from(["Declared".to_string()])
    );
    for index in 0..270 {
        apply_topology(&drasi, |topology| {
            topology
                .components
                .iter_mut()
                .find(|node| node.descriptor.id() == &component(101))
                .expect("reaction definition")
                .lifecycle
                .auto_start = index % 2 == 0;
        })
        .await;
    }
    assert!(
        inspector.history(0).is_err(),
        "evicted history must not look complete"
    );
    drasi.shutdown().await.result.expect("shutdown");
}

type Rows = HashMap<RecordId, Record>;

/// The query's current result rows, maintained from its output changes.
struct RowReaction {
    descriptor: ComponentDescriptor,
    rows: tokio::sync::watch::Sender<Rows>,
}

#[async_trait::async_trait]
impl Component for RowReaction {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait::async_trait]
impl Reaction for RowReaction {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        self.rows.send_modify(|rows| {
            for operation in input.envelope.changes().operations() {
                match operation {
                    ChangeOperation::Added { after, .. }
                    | ChangeOperation::Updated { after, .. } => {
                        rows.insert(after.identity().clone(), after.clone());
                    }
                    ChangeOperation::Deleted { identity, .. } => {
                        rows.remove(identity.identity());
                    }
                }
            }
        });
        Ok(())
    }
}

fn column(rows: &[Record], name: &str) -> BTreeSet<String> {
    rows.iter()
        .map(|row| QueryChangeCodec::decode_row(row).expect("row").values[name].to_string())
        .collect()
}

/// Run `query` over the topology `inspector` describes, through the query
/// plugin in a graph, until its result rows satisfy `done`.
async fn query_topology(
    inspector: GraphInspector,
    graph_id: &str,
    query: &str,
    done: impl Fn(&[Record]) -> bool,
) -> Vec<Record> {
    let (rows, mut observed) = tokio::sync::watch::channel(Rows::new());
    let definition = ContinuousQueryDefinition {
        graph_id: graph_id.into(),
        id: component(46),
        query: query.into(),
        language: GraphQueryLanguage::Cypher,
        output_stream: stream("query"),
        outbox_capacity: NonZeroUsize::new(16).expect("capacity"),
    };
    let builder = Graph::builder(graph_id)
        .source(
            ComponentName::try_new("topology").expect("component name"),
            Box::new(TopologySource::new(
                component(733),
                stream("topology"),
                inspector,
            )),
        )
        .reaction(
            ComponentName::try_new("rows").expect("component name"),
            Box::new(RowReaction {
                descriptor: ComponentDescriptor::try_new(
                    component(734),
                    vec![PortDescriptor::new(
                        port("in"),
                        PortDirection::Input,
                        QueryChangeCodec::schema().descriptor().clone(),
                        PipeRequirements::default(),
                    )],
                )
                .expect("reaction descriptor"),
                rows,
            }),
        )
        .bind_stream(endpoint(&component(733), "out"), stream("topology"))
        .connect(
            edge(&component(733), &component(46)),
            Box::new(BoundedPipeConfig { capacity: 16 }),
        )
        .connect(
            edge(&component(46), &component(734)),
            Box::new(BoundedPipeConfig { capacity: 16 }),
        );
    let mut graph = query_support::add_query(
        builder,
        ComponentName::try_new("query").expect("component name"),
        &definition,
        Arc::new(drasi_core::graph::InMemoryStateStore),
        QueryPublicationMode::Atomic,
    )
    .expect("query declaration")
    .build()
    .expect("topology query graph");
    let run = graph.start().expect("start topology query");
    let control = run.control();
    let (result, rows) = tokio::join!(run, async {
        let rows = tokio::time::timeout(
            Duration::from_secs(10),
            observed.wait_for(|rows| done(&rows.values().cloned().collect::<Vec<_>>())),
        )
        .await
        .expect("topology query results")
        .expect("row reaction")
        .values()
        .cloned()
        .collect::<Vec<_>>();
        control.cancel();
        rows
    });
    assert!(
        matches!(result, Ok(()) | Err(GraphError::Cancelled)),
        "{result:?}"
    );
    graph.shutdown().await.expect("topology query shutdown");
    rows
}

async fn apply_topology(drasi: &DrasiLib, edit: impl FnOnce(&mut DesiredTopology)) {
    let mut current = drasi.configuration().expect("owned configuration");
    edit(&mut current.desired.topology);
    crate::support::apply_desired(
        drasi,
        current.revision,
        format!("inspection-{}", current.revision),
        current.desired,
    )
    .await
    .expect("configuration acceptance");
    let status = drasi
        .reconcile_desired_state()
        .await
        .expect("reconciliation");
    assert!(status.applied && status.error.is_none(), "{status:?}");
}
