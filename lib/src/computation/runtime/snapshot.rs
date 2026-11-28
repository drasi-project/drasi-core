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

use super::*;
use crate::component_graph::{ComponentKind, ComponentNode, GraphEdge, RelationshipKind};

impl Runtime {
    pub(crate) async fn graph_snapshot(
        &self,
        instance_status: ComponentStatus,
    ) -> anyhow::Result<crate::component_graph::GraphSnapshot> {
        let mut snapshot = crate::component_graph::GraphSnapshot {
            instance_id: self.config.id.clone(),
            nodes: vec![ComponentNode {
                id: GraphEntityId::Instance(self.config.id.clone()),
                name: None,
                kind: ComponentKind::Instance,
                status: instance_status,
                metadata: HashMap::new(),
            }],
            edges: Vec::new(),
        };
        let Some(parent) = self.parent.get() else {
            return Ok(snapshot);
        };
        let publication = parent.control().registry_snapshot();
        for node in publication
            .desired
            .nodes
            .iter()
            .filter(|node| Self::public_component_kind(&publication.desired, node).is_some())
        {
            let id = node.descriptor.id();
            let kind = Self::public_component_kind(&publication.desired, node)
                .expect("filtered component kind");
            let state = self.component_observation_at(&publication, id, kind)?;
            let mut metadata = HashMap::from([(
                "autoStart".into(),
                publication.desired.lifecycle_policies[id]
                    .auto_start
                    .to_string(),
            )]);
            if kind == "query" {
                metadata.insert(
                    "query".into(),
                    self.native_query_configuration_at(&publication, id)?.query,
                );
            }
            if let Some(failure) = &state.failure {
                metadata.insert("error".into(), format!("{:#}", failure.cause));
            }
            snapshot.nodes.push(ComponentNode {
                id: GraphEntityId::Component(id.clone()),
                name: Some(node.name.clone()),
                kind: match kind {
                    "source" => ComponentKind::Source,
                    "query" => ComponentKind::Query,
                    _ => ComponentKind::Reaction,
                },
                status: events::observed_status(state, ComponentStatus::Added),
                metadata,
            });
            snapshot.edges.extend(ownership_edges(
                &self.config.id,
                &GraphEntityId::Component(id.clone()),
            ));
        }
        let connections: BTreeSet<_> = publication
            .desired
            .data_connections()
            .filter(|(from, to)| {
                snapshot
                    .nodes
                    .iter()
                    .any(|node| node.id.component_id() == Some(from))
                    && snapshot
                        .nodes
                        .iter()
                        .any(|node| node.id.component_id() == Some(to))
            })
            .collect();
        for (from, to) in connections {
            snapshot.edges.extend([
                GraphEdge {
                    from: GraphEntityId::Component(from.clone()),
                    to: GraphEntityId::Component(to.clone()),
                    relationship: RelationshipKind::Feeds,
                },
                GraphEdge {
                    from: GraphEntityId::Component(to.clone()),
                    to: GraphEntityId::Component(from.clone()),
                    relationship: RelationshipKind::SubscribesTo,
                },
            ]);
        }
        Ok(snapshot)
    }
}

pub(super) fn ownership_edges(instance: &str, id: &GraphEntityId) -> [GraphEdge; 2] {
    [
        GraphEdge {
            from: GraphEntityId::Instance(instance.to_owned()),
            to: id.clone(),
            relationship: RelationshipKind::Owns,
        },
        GraphEdge {
            from: id.clone(),
            to: GraphEntityId::Instance(instance.to_owned()),
            relationship: RelationshipKind::OwnedBy,
        },
    ]
}
