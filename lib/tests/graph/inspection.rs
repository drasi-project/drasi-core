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
use fixture_support::FixtureGraphBuilderExt as _;

use crate::support::computation as computation_support;
use crate::support::query as query_support;
use computation_support::*;
use drasi_lib::{computation::v1::*, DrasiLib};
use std::{
    collections::{BTreeSet, HashMap},
    num::NonZeroUsize,
    sync::{Arc, Mutex},
    time::Duration,
};

fn graph() -> ComputationGraph {
    ComputationGraph::builder("inspected")
        .fixture_source(Box::new(FiniteSource::new(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                .expect("fixture UUID"),
            vec![],
        )))
        .fixture_sink(Box::new(CollectSink::new(
            drasi_lib::ComponentId::try_new("00000000-0000-0000-0000-000000000065")
                .expect("fixture UUID"),
            "sink",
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
        .fixture_sink(Box::new(CollectSink::new(
            drasi_lib::ComponentId::try_new("00000000-0000-0000-0000-000000000065")
                .expect("fixture UUID"),
            "sink",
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
        .with_query_factory(query_support::query_factory())
        .build()
        .await
        .expect("instance");
    drasi.add_components(components()).await.expect("register");
    let inspector = drasi.inspect_computation_graph().expect("inspection");
    let before = inspector.snapshot().sequence;
    let control = drasi.computation_control().unwrap();
    let revision = control.desired_snapshot().revision;
    apply_topology(&drasi, |topology| {
        topology
            .components
            .iter_mut()
            .find(|node| node.descriptor.id() == &component(101))
            .expect("sink definition")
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
    drasi.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn computation_topology_is_queryable_as_typed_graph_changes() {
    let target = graph();
    let expected = BTreeSet::from([component(77).to_string(), component(101).to_string()]);
    let rows = query_topology(
        target.inspector(),
        "inspection-query",
        "MATCH (g:ComputationGraph)-[:HAS_COMPONENT]->(c:ComputationComponent) RETURN c.id AS id",
        |rows| column(rows, "id") == expected,
    )
    .await;
    assert_eq!(column(&rows, "id"), expected);
}

#[tokio::test]
async fn orphan_relationships_remain_queryable_and_history_eviction_is_explicit() {
    let drasi = DrasiLib::builder()
        .with_allow_external_component_ids(true)
        .with_query_factory(query_support::query_factory())
        .build()
        .await
        .expect("instance");
    drasi
        .add_components(components().auto_start(false))
        .await
        .expect("register");
    let control = drasi.computation_control().unwrap();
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
        "MATCH (r:ComputationRelationship) RETURN r.binding AS binding",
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
                .expect("sink definition")
                .lifecycle
                .auto_start = index % 2 == 0;
        })
        .await;
    }
    assert!(
        inspector.history(0).is_err(),
        "evicted history must not look complete"
    );
    drasi.shutdown().await.expect("shutdown");
}

type Rows = HashMap<RecordId, Record>;

/// The query's current result rows, maintained from its output changes.
struct RowSink {
    descriptor: ComponentDescriptor,
    rows: tokio::sync::watch::Sender<Rows>,
}

#[async_trait::async_trait]
impl ComputationComponent for RowSink {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait::async_trait]
impl EnvelopeSink for RowSink {
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Handled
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
    inspector: ComputationInspector,
    graph_id: &str,
    query: &str,
    done: impl Fn(&[Record]) -> bool,
) -> Vec<Record> {
    let (rows, mut observed) = tokio::sync::watch::channel(Rows::new());
    let definition = ContinuousQueryDefinition {
        graph_id: graph_id.into(),
        id: component(46),
        query: query.into(),
        language: ComputationQueryLanguage::Cypher,
        output_stream: stream("query"),
        outbox_capacity: NonZeroUsize::new(16).expect("capacity"),
    };
    let builder = ComputationGraph::builder(graph_id)
        .source(
            ComponentName::try_new("topology").expect("component name"),
            Box::new(ComputationTopologySource::new(
                component(733),
                stream("topology"),
                inspector,
            )),
        )
        .sink(
            ComponentName::try_new("rows").expect("component name"),
            Box::new(RowSink {
                descriptor: ComponentDescriptor::try_new(
                    component(734),
                    vec![PortDescriptor::new(
                        port("in"),
                        PortDirection::Input,
                        QueryChangeCodec::schema().descriptor().clone(),
                        PipeRequirements::default(),
                    )],
                )
                .expect("sink descriptor"),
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
        Arc::new(drasi_core::computation::InMemoryComputationProvider),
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
        .expect("row sink")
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
    let mut current = drasi.desired_configuration().expect("owned configuration");
    edit(&mut current.desired.topology);
    drasi
        .apply_desired_state(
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
