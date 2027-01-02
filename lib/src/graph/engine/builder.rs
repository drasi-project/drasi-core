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

//! `GraphBuilder`: validating and building a graph from components, connections and resources.

use super::*;

/// Entire topology is validated by `build` before any start.
///
/// Policy: DAG; unique component IDs and names within this graph, port IDs within each
/// component, edges and output stream IDs within the graph. Unused ports do
/// not prevent startup. Required connections to undeclared components wait for
/// their bindings. Outputs require a stream before connection. Sources have
/// only outputs, reactions only inputs, continuous models both. Graph IDs
/// are local descriptive IDs (there is no process-wide graph registry).
/// One producer output cannot route to multiple input ports of the same component.
pub struct GraphBuilder {
    pub(super) id: Arc<str>,
    pub(super) telemetry: crate::observability::TelemetryOptions,
    pub(super) resolved_telemetry: Option<crate::observability::GraphTelemetry>,
    pub(super) logging: Option<crate::observability::ComponentLogRuntime>,
    pub(super) components: Vec<(ComponentName, NodeObject)>,
    pub(super) edges: Vec<EdgeDefinition>,
    pub(super) streams: Vec<(Endpoint, StreamId)>,
    pub(super) cleanup_timeout: Duration,
    pub(super) activation_timeout: Duration,
    pub(super) construction_timeout: Duration,
    pub(super) resource_construction_timeout: Duration,
    pub(super) startup_timeout: Duration,
    pub(super) shutdown_timeout: Duration,
    pub(super) retry_limit: u32,
    pub(super) graph_clock: Option<drasi_graph_runner::GraphClock>,
    pub(super) lifecycle_policies: BTreeMap<ComponentId, LifecyclePolicy>,
    pub(super) relationship_policies: BTreeMap<EdgeDefinition, RelationshipPolicy>,
    pub(super) resources: BTreeMap<ResourceId, ResourceSpecification>,
    pub(super) resource_configurations: BTreeMap<ResourceId, crate::graph::ResourceEntry>,
    pub(super) resource_dependencies: BTreeMap<ResourceId, BTreeMap<ResourceId, ResourcePurpose>>,
    pub(super) resource_handles: BTreeMap<ResourceId, ResourceHandle>,
    pub(super) resource_constructors: BTreeMap<ResourceId, Arc<dyn ResourceConstructor>>,
    pub(super) unbound_relationships: Vec<DesiredRelationship>,
}

impl GraphBuilder {
    #[cfg(feature = "internals")]
    pub fn with_telemetry(
        mut self,
        settings: impl Into<crate::observability::TelemetryOptions>,
    ) -> Self {
        self.telemetry = settings.into();
        self.resolved_telemetry = None;
        self
    }

    pub(crate) fn with_observability(
        mut self,
        observability: crate::observability::RuntimeObservability,
    ) -> Self {
        self.resolved_telemetry = Some(observability.telemetry);
        self.logging = observability.logging;
        self
    }

    #[cfg(test)]
    pub(crate) fn component(
        mut self,
        name: ComponentName,
        specification: ComponentSpecification,
        component_type: Arc<dyn TypeDescription>,
    ) -> Self {
        self.components.push((
            name,
            NodeObject::Deferred {
                specification: Arc::new(specification),
                component_type,
            },
        ));
        self
    }

    pub fn declare_resource(mut self, specification: ResourceSpecification) -> GraphResult<Self> {
        validate_identifier("resource binding", &specification.binding)?;
        if self
            .resources
            .insert(specification.id.clone(), specification)
            .is_some()
        {
            return Err(topology("duplicate resource specification"));
        }
        Ok(self)
    }

    #[cfg(test)]
    pub(crate) fn resource_configuration(
        mut self,
        resource: ResourceId,
        configuration: crate::graph::ResourceEntry,
    ) -> GraphResult<Self> {
        configuration
            .validate()
            .map_err(|error| topology(error.to_string()))?;
        if self
            .resource_configurations
            .insert(resource, configuration)
            .is_some()
        {
            return Err(topology("duplicate resource configuration"));
        }
        Ok(self)
    }

    pub fn provide_resource(
        mut self,
        id: ResourceId,
        resource: ResourceHandle,
    ) -> GraphResult<Self> {
        if self.resource_handles.insert(id, resource).is_some() {
            return Err(topology("duplicate constructed resource binding"));
        }
        Ok(self)
    }

    #[cfg(test)]
    pub(crate) fn connect(mut self, edge: EdgeDefinition) -> Self {
        self.edges.push(edge);
        self
    }

    #[cfg(test)]
    pub(crate) fn bind_stream(mut self, output: Endpoint, stream: StreamId) -> Self {
        self.streams.push((output, stream));
        self
    }

    #[cfg(test)]
    pub(crate) fn lifecycle_policy(
        mut self,
        component: ComponentId,
        policy: LifecyclePolicy,
    ) -> Self {
        self.lifecycle_policies.insert(component, policy);
        self
    }

    #[cfg(test)]
    pub(crate) fn relationship_policy(
        mut self,
        edge: EdgeDefinition,
        policy: RelationshipPolicy,
    ) -> Self {
        self.relationship_policies.insert(edge, policy);
        self
    }

    /// Timeout reused by cleanup passes, not one overall shutdown deadline.
    /// Every attempted component's stop
    /// is polled, even if an earlier hook exhausts the deadline. Timeouts/errors
    /// leave CleanupRequired; caller drop cannot await asynchronous cleanup.
    pub fn cleanup_timeout(mut self, timeout: Duration) -> Self {
        self.cleanup_timeout = timeout;
        self
    }

    /// The clock that the Graph Time follows; None for the one of the system.
    pub(crate) fn graph_clock(mut self, clock: Option<drasi_graph_runner::GraphClock>) -> Self {
        self.graph_clock = clock;
        self
    }

    /// How many times the graph tries a failed component again by itself
    /// before it leaves the component failed until a start, stop or retry
    /// request. Defaults to 5; zero means the graph never tries again by
    /// itself.
    pub fn retry_limit(mut self, limit: u32) -> Self {
        self.retry_limit = limit;
        self
    }

    /// Bounds each component's input binding, start hook and output binding.
    /// Defaults to 300 seconds. A timeout quarantines interrupted work until cleanup.
    pub(crate) fn activation_timeout(mut self, timeout: Duration) -> Self {
        self.activation_timeout = timeout;
        self
    }

    /// Bound component construction and configuration callbacks. Defaults to five seconds.
    pub(crate) fn construction_timeout(mut self, timeout: Duration) -> Self {
        self.construction_timeout = timeout;
        self
    }

    /// Bound each resource constructor. Defaults to thirty seconds.
    pub(crate) fn resource_construction_timeout(mut self, timeout: Duration) -> Self {
        self.resource_construction_timeout = timeout;
        self
    }

    /// Bound waiting for deployment and startup outcomes. Accepted work remains owned.
    pub(crate) fn startup_timeout(mut self, timeout: Duration) -> Self {
        self.startup_timeout = timeout;
        self
    }

    /// Bound waiting for stop/shutdown outcomes without abandoning unfinished cleanup.
    pub fn shutdown_timeout(mut self, timeout: Duration) -> Self {
        self.shutdown_timeout = timeout;
        self
    }

    pub fn build(mut self) -> GraphResult<Graph> {
        validate_identifier("graph", &self.id)?;
        let telemetry = match self.resolved_telemetry.take() {
            Some(telemetry) => telemetry,
            None => self.telemetry.resolve(&self.id, None).map_err(|error| {
                GraphError::internal_cause("cannot resolve graph telemetry", error)
            })?,
        };
        if self
            .logging
            .as_ref()
            .is_some_and(|logging| logging.is_closed())
        {
            return Err(GraphError::internal("component logging is closed"));
        }
        let observability = crate::observability::RuntimeObservability {
            logging: self.logging.take(),
            telemetry,
        };
        for (name, timeout) in [
            ("construction", self.construction_timeout),
            ("resource construction", self.resource_construction_timeout),
            ("startup", self.startup_timeout),
            ("shutdown", self.shutdown_timeout),
        ] {
            super::super::OperationDeadline::new(self.id.clone(), name, timeout)?;
        }
        if self
            .resource_constructors
            .keys()
            .any(|id| !self.resources.contains_key(id) || self.resource_handles.contains_key(id))
        {
            return Err(topology(
                "a resource constructor needs an unbound resource declaration",
            ));
        }
        resources::construction_order(self.resources.values(), &self.resource_dependencies)?;
        resources::validate_constructed_dependencies(
            &self.resource_dependencies,
            &self.resource_handles,
        )?;
        if self
            .resource_configurations
            .keys()
            .any(|id| !self.resources.contains_key(id))
        {
            return Err(topology(
                "resource configuration names an undeclared resource",
            ));
        }
        if self.cleanup_timeout.is_zero()
            || std::time::Instant::now()
                .checked_add(self.cleanup_timeout)
                .is_none()
        {
            return Err(topology(
                "cleanup timeout must be nonzero and representable",
            ));
        }
        if self.activation_timeout.is_zero()
            || std::time::Instant::now()
                .checked_add(self.activation_timeout)
                .is_none()
        {
            return Err(topology(
                "activation timeout must be nonzero and representable",
            ));
        }
        let mut ids = BTreeMap::new();
        let mut names = BTreeMap::new();
        let mut nodes = Vec::new();
        for (id, handle) in &self.resource_handles {
            let declaration = self
                .resources
                .get(id)
                .ok_or_else(|| topology(format!("resource {id} was not declared")))?;
            if declaration.purpose != handle.purpose() {
                return Err(topology(format!("resource {id} has an incompatible role")));
            }
        }
        for (index, (name, component)) in self.components.iter().enumerate() {
            let descriptor = component.descriptor();
            let conflict = |prior: usize| {
                let (name, component) = &self.components[prior];
                ComponentConflict::new(
                    component.descriptor(),
                    name,
                    component.role(),
                    match component {
                        NodeObject::Deferred { specification, .. } => Some(specification),
                        NodeObject::Unresolved(definition) => match &definition.construction {
                            ComponentConstruction::Factory(specification) => Some(specification),
                            ComponentConstruction::External { .. } => None,
                        },
                        _ => None,
                    },
                )
            };
            if let Some(prior) = ids.insert(descriptor.id().clone(), index) {
                return Err(GraphError::DuplicateComponentId {
                    existing: Box::new(conflict(prior)),
                });
            }
            if let Some(prior) = names.insert(name.clone(), index) {
                return Err(GraphError::DuplicateComponentName {
                    existing: Box::new(conflict(prior)),
                });
            }
            if let NodeObject::Deferred {
                specification,
                component_type,
            } = component
            {
                specification::validate_specification(
                    specification,
                    component_type.as_ref(),
                    &self.resources,
                    &self.resource_handles,
                )?;
            }
            validate_role(descriptor, component.role(), component.completion())?;
            nodes.push(NodeSnapshot {
                name: name.clone(),
                descriptor: descriptor.clone(),
                role: component.role(),
                completion: component.completion(),
                output_streams: BTreeMap::new(),
            });
        }
        let mut bound = Vec::new();
        for edge in std::mem::take(&mut self.edges) {
            if ids.contains_key(&edge.from.component) && ids.contains_key(&edge.to.component) {
                bound.push(edge);
                continue;
            }
            let policy = self.relationship_policies.remove(&edge).unwrap_or_default();
            if policy.orphan_permitted {
                return Err(topology(
                    "a connection to an undeclared endpoint must require binding",
                ));
            }
            self.unbound_relationships.push(DesiredRelationship {
                definition: edge,
                policy,
            });
        }
        self.edges = bound;
        let mut unbound = Vec::new();
        for relationship in std::mem::take(&mut self.unbound_relationships) {
            if !relationship.policy.orphan_permitted
                && ids.contains_key(&relationship.definition.from.component)
                && ids.contains_key(&relationship.definition.to.component)
            {
                self.relationship_policies
                    .insert(relationship.definition.clone(), relationship.policy);
                self.edges.push(relationship.definition);
            } else {
                unbound.push(relationship);
            }
        }
        self.unbound_relationships = unbound;
        let mut streams = BTreeSet::new();
        for (endpoint, stream) in self.streams {
            let (index, port) = resolve(&ids, &nodes, &endpoint)?;
            if port.direction() != PortDirection::Output {
                return Err(topology("stream binding must name an output port"));
            }
            if !streams.insert(stream.clone())
                || nodes[index]
                    .output_streams
                    .insert(endpoint.port, stream)
                    .is_some()
            {
                return Err(topology("duplicate stream identity or output binding"));
            }
        }
        let mut pending_edges = BTreeSet::new();
        let mut stream_destinations = BTreeSet::new();
        for relationship in &self.unbound_relationships {
            if !pending_edges.insert(relationship.definition.clone()) {
                return Err(topology("duplicate unbound relationship"));
            }
            if !relationship.policy.orphan_permitted
                && !stream_destinations.insert((
                    relationship.definition.from.clone(),
                    relationship.definition.to.component.clone(),
                ))
            {
                return Err(topology(
                    "one producer output cannot feed multiple input ports on the same component",
                ));
            }
            validate_unbound_relationship(relationship, &ids, &nodes)?;
        }
        let mut unique_edges = BTreeSet::new();
        let mut edges = Vec::new();
        for edge in &self.edges {
            if !unique_edges.insert(edge.clone()) || pending_edges.contains(edge) {
                return Err(topology("duplicate edge"));
            }
            let (from, output) = resolve(&ids, &nodes, &edge.from)?;
            if output.kind() == PortKind::Data
                && !nodes[from].output_streams.contains_key(&edge.from.port)
            {
                return Err(topology(
                    "connect an output only after binding its producer stream",
                ));
            }
            let (_, input) = resolve(&ids, &nodes, &edge.to)?;
            if !stream_destinations.insert((edge.from.clone(), edge.to.component.clone())) {
                return Err(topology(
                    "one producer output cannot feed multiple input ports on the same component",
                ));
            }
            validate_connection(output, input)?;
            edges.push(DesiredRelationship {
                definition: edge.clone(),
                policy: self
                    .relationship_policies
                    .get(edge)
                    .cloned()
                    .unwrap_or_default(),
            });
        }
        controller::reconcile::validate_bootstrap_relationships(&ids, &nodes, &edges)?;
        let order = dependency_order(&ids, &edges)?;
        if self
            .lifecycle_policies
            .keys()
            .any(|id| !ids.contains_key(id))
            || self
                .relationship_policies
                .keys()
                .any(|edge| !unique_edges.contains(edge))
        {
            return Err(topology(
                "lifecycle policy names an undeclared component or relationship",
            ));
        }
        let lifecycle_policies = nodes
            .iter()
            .map(|node| {
                let id = node.descriptor.id().clone();
                let policy = self
                    .lifecycle_policies
                    .get(&id)
                    .cloned()
                    .unwrap_or_default();
                (id, policy)
            })
            .collect();
        let snapshot = GraphSnapshot {
            id: self.id,
            revision: GraphRevision(1),
            nodes: nodes.clone().into(),
            edges: edges.into(),
            lifecycle_policies,
            specifications: self
                .components
                .iter()
                .filter_map(|(_, component)| match component {
                    NodeObject::Deferred { specification, .. } => Some((
                        specification.descriptor.id().clone(),
                        specification.as_ref().clone(),
                    )),
                    NodeObject::Unresolved(definition) => match &definition.construction {
                        ComponentConstruction::Factory(specification) => {
                            Some((specification.descriptor.id().clone(), specification.clone()))
                        }
                        _ => None,
                    },
                    _ => None,
                })
                .collect(),
            external_bindings: self
                .components
                .iter()
                .filter_map(|(_, component)| {
                    if matches!(component, NodeObject::Deferred { .. })
                        || matches!(component, NodeObject::Unresolved(definition)
                            if matches!(definition.construction, ComponentConstruction::Factory(_)))
                    {
                        None
                    } else {
                        Some((
                            component.descriptor().id().clone(),
                            BindingToken::generate(),
                        ))
                    }
                })
                .collect(),
            resources: self.resources,
            resource_configurations: self.resource_configurations,
            resource_dependencies: self.resource_dependencies,
            unbound_relationships: self.unbound_relationships.into(),
            component_resources: BTreeMap::new(),
            component_plugins: BTreeMap::new(),
            awaiting: BTreeMap::new(),
            beginnings: BTreeMap::new(),
            log: None,
        };
        let observed = controller::initial_observations(&snapshot, self.retry_limit);
        let component_types = self
            .components
            .iter()
            .filter_map(|(_, component)| {
                if let NodeObject::Deferred {
                    specification,
                    component_type,
                } = component
                {
                    Some((specification.implementation.clone(), component_type.clone()))
                } else {
                    None
                }
            })
            .collect();
        let metadata_changes = registry::MetadataChanges::default();
        let components: Vec<_> = self
            .components
            .into_iter()
            .enumerate()
            .map(|(index, (_, component))| {
                controller::InstanceSlot::new(
                    component,
                    ComponentGeneration(index as u64 + 1),
                    metadata_changes.clone(),
                )
            })
            .collect();
        let desired = Arc::new(snapshot.clone());
        let registry = watch::channel(Arc::new(GraphRegistrySnapshot::new(
            desired.clone(),
            Arc::new(observed.clone()),
            &self.resource_handles,
            &component_types,
        )))
        .0;
        metadata_changes.lock_recover().clear();
        let graph = Graph {
            execution_scope: snapshot.id.clone(),
            observability,
            inspector: super::super::GraphInspector::new(
                desired.clone(),
                Arc::new(observed.clone()),
            ),
            next_binding_generation: 1,
            next_resource_generation: 2,
            next_generation: nodes.len() as u64 + 1,
            nodes,
            component_types,
            desired: watch::channel(desired).0,
            snapshot,
            observed: watch::channel(Arc::new(observed)).0,
            components,
            metadata_changes,
            order,
            ids,
            state: watch::channel(GraphState::Ready).0,
            cleanup_timeout: self.cleanup_timeout,
            activation_timeout: self.activation_timeout,
            construction_timeout: self.construction_timeout,
            resource_construction_timeout: self.resource_construction_timeout,
            startup_timeout: self.startup_timeout,
            shutdown_timeout: self.shutdown_timeout,
            shutdown_deadline: ShutdownDeadline::default(),
            retry_times: BTreeMap::new(),
            told: Default::default(),
            retry_requests: Arc::default(),
            resource_handles: self.resource_handles,
            resource_constructors: self.resource_constructors,
            pending_resource_cleanup: BTreeMap::new(),
            registry,
            rejected_resources: Vec::new(),
            pending_metadata: BTreeMap::new(),
            pending_exclusive_commands: std::collections::VecDeque::new(),
            instance_runs: true,
            due_starts: im::OrdSet::new(),
            new_objects: im::OrdMap::new(),
            to_answer: im::OrdMap::new(),
            open_change: None,
            left_data: Arc::default(),
            to_erase: BTreeSet::new(),
            held_back: Arc::default(),
            management_protected: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            allow_external_component_ids: true,
            creation_check: Arc::default(),
            tasks: Arc::default(),
            data_flow: controller::DataFlow::with_clock(self.graph_clock),
        };
        Ok(graph)
    }
}

pub(super) fn topology(reason: impl Into<String>) -> GraphError {
    GraphError::topology(reason)
}

pub(super) fn validate_unbound_relationship(
    relationship: &DesiredRelationship,
    ids: &BTreeMap<ComponentId, usize>,
    nodes: &[NodeSnapshot],
) -> GraphResult<()> {
    let mut present = false;
    for (endpoint, direction) in [
        (&relationship.definition.from, PortDirection::Output),
        (&relationship.definition.to, PortDirection::Input),
    ] {
        if ids.contains_key(&endpoint.component) {
            if resolve(ids, nodes, endpoint)?.1.direction() != direction {
                return Err(topology(
                    "unbound relationship has an incompatible endpoint role",
                ));
            }
            present = true;
        }
    }
    if !present {
        return Err(topology("unbound relationship has no desired endpoint"));
    }
    Ok(())
}

pub(super) fn resolve<'a>(
    ids: &BTreeMap<ComponentId, usize>,
    nodes: &'a [NodeSnapshot],
    endpoint: &Endpoint,
) -> GraphResult<(usize, &'a PortDescriptor)> {
    let index = *ids
        .get(&endpoint.component)
        .ok_or_else(|| topology(format!("unknown component {}", endpoint.component)))?;
    let port = nodes[index]
        .descriptor
        .ports()
        .iter()
        .find(|port| port.id() == &endpoint.port)
        .ok_or_else(|| topology(format!("unknown port {endpoint:?}")))?;
    Ok((index, port))
}
