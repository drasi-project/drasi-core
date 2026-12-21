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

//! `GraphBuilder`: validating and building a graph from components, pipes and resources.

use super::*;

/// Entire topology is validated by `build` before any provider creation or start.
///
/// Policy: DAG; unique component IDs and names within this graph, port IDs within each
/// component, edges and output stream IDs within the graph. Unused ports do
/// not prevent startup. Required connections to undeclared components wait for
/// their bindings. Outputs require a stream before connection. Sources have
/// only outputs, reactions only inputs, continuous models both. Graph IDs
/// are local descriptive IDs (there is no process-wide graph registry).
/// One producer output cannot route to multiple input ports of the same component:
/// independent queues would not preserve component-wide FIFO for that stream.
pub struct GraphBuilder {
    pub(super) feedback_shutdown: bool,
    pub(super) id: Arc<str>,
    pub(super) telemetry: crate::observability::TelemetryOptions,
    pub(super) resolved_telemetry: Option<crate::observability::GraphTelemetry>,
    pub(super) logging: Option<crate::observability::ComponentLogRuntime>,
    pub(super) components: Vec<(ComponentName, NodeObject)>,
    pub(super) edges: Vec<(EdgeDefinition, Box<dyn PipeProvider>)>,
    pub(super) streams: Vec<(Endpoint, StreamId)>,
    pub(super) requirements: PipeRequirements,
    pub(super) recovery_requirements: Vec<super::super::RecoveryRequirement>,
    pub(super) cleanup_timeout: Duration,
    pub(super) activation_timeout: Duration,
    pub(super) construction_timeout: Duration,
    pub(super) resource_construction_timeout: Duration,
    pub(super) startup_timeout: Duration,
    pub(super) shutdown_timeout: Duration,
    pub(super) retry_limit: u32,
    pub(super) retry_reset_after: Duration,
    pub(super) lifecycle_policies: BTreeMap<ComponentId, LifecyclePolicy>,
    pub(super) relationship_policies: BTreeMap<EdgeDefinition, RelationshipPolicy>,
    pub(super) resources: BTreeMap<ResourceId, ResourceSpecification>,
    pub(super) resource_configurations: BTreeMap<ResourceId, crate::graph::ResourceEntry>,
    pub(super) resource_dependencies: BTreeMap<ResourceId, BTreeMap<ResourceId, ResourcePurpose>>,
    pub(super) resource_handles: BTreeMap<ResourceId, ResourceHandle>,
    pub(super) resource_constructors: BTreeMap<ResourceId, Arc<dyn ResourceConstructor>>,
    pub(super) input_merge: BTreeMap<ComponentId, InputMergePolicy>,
    pub(super) unbound_relationships: Vec<DesiredRelationship>,
    pub(super) readiness_required: BTreeSet<ComponentId>,
}

impl GraphBuilder {
    /// Coordinate finite same-graph feedback before whole-graph stop.
    /// External admission is fenced first; future wakeups are not admitted.
    /// Unknown pipe-idle observations and feedback cycles that cannot progress
    /// fail rather than claiming completed handling.
    pub fn feedback_shutdown(mut self, enabled: bool) -> Self {
        self.feedback_shutdown = enabled;
        self
    }

    pub fn with_telemetry(
        mut self,
        settings: impl Into<crate::observability::TelemetryOptions>,
    ) -> Self {
        self.telemetry = settings.into();
        self.resolved_telemetry = None;
        self
    }

    /// Binds capture for factory contexts; never installs a subscriber or logger.
    pub fn with_component_logging(
        mut self,
        logging: crate::observability::ComponentLogRuntime,
    ) -> Self {
        self.logging = Some(logging);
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

    pub fn require_recovery(mut self, requirement: super::super::RecoveryRequirement) -> Self {
        self.recovery_requirements.push(requirement);
        self
    }

    /// Build component declarations and bindings without starting their execution.
    pub fn build_components(self) -> GraphResult<super::super::ComponentBatch> {
        self.build()?.into_component_batch()
    }

    pub fn require_downstream_ready(mut self, component: ComponentId) -> Self {
        self.readiness_required.insert(component);
        self
    }
    pub fn input_merge(mut self, component: ComponentId, policy: InputMergePolicy) -> Self {
        self.input_merge.insert(component, policy);
        self
    }

    pub fn component(
        mut self,
        name: ComponentName,
        specification: ComponentSpecification,
        factory: Arc<dyn ComponentFactory>,
    ) -> Self {
        self.components.push((
            name,
            NodeObject::Deferred {
                specification: Arc::new(specification),
                factory,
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

    pub fn resource_configuration(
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

    /// Retain the dependency until the dependent resource has finished cleanup.
    pub fn resource_dependency(
        mut self,
        resource: ResourceId,
        dependency: ResourceId,
        purpose: ResourcePurpose,
    ) -> GraphResult<Self> {
        if self
            .resource_dependencies
            .entry(resource)
            .or_default()
            .insert(dependency, purpose)
            .is_some()
        {
            return Err(topology("duplicate resource dependency"));
        }
        Ok(self)
    }

    pub fn source(mut self, name: ComponentName, source: Box<dyn Source>) -> Self {
        self.components.push((name, NodeObject::Source(source)));
        self
    }

    pub fn continuous_model(
        mut self,
        name: ComponentName,
        model: Box<dyn ContinuousModel>,
    ) -> Self {
        self.components
            .push((name, NodeObject::ContinuousModel(model)));
        self
    }

    pub fn reaction(mut self, name: ComponentName, reaction: Box<dyn Reaction>) -> Self {
        self.components.push((name, NodeObject::Reaction(reaction)));
        self
    }

    pub fn service(mut self, name: ComponentName, service: Box<dyn super::super::Service>) -> Self {
        self.components.push((name, NodeObject::Service(service)));
        self
    }

    pub fn bootstrap_provider(
        mut self,
        name: ComponentName,
        provider: Box<dyn super::super::BootstrapProvider>,
    ) -> Self {
        self.components
            .push((name, NodeObject::BootstrapProvider(provider)));
        self
    }
    pub fn connect(mut self, edge: EdgeDefinition, provider: Box<dyn PipeProvider>) -> Self {
        self.edges.push((edge, provider));
        self
    }

    pub fn bind_stream(mut self, output: Endpoint, stream: StreamId) -> Self {
        self.streams.push((output, stream));
        self
    }

    pub fn lifecycle_policy(mut self, component: ComponentId, policy: LifecyclePolicy) -> Self {
        self.lifecycle_policies.insert(component, policy);
        self
    }

    pub fn relationship_policy(mut self, edge: EdgeDefinition, policy: RelationshipPolicy) -> Self {
        self.relationship_policies.insert(edge, policy);
        self
    }

    pub fn requirements(mut self, requirements: PipeRequirements) -> Self {
        self.requirements = requirements;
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

    /// How many times the graph tries a failed component again by itself
    /// before it leaves the component failed until a start, stop or retry
    /// request. Defaults to 5; zero means the graph never tries again by
    /// itself.
    pub fn retry_limit(mut self, limit: u32) -> Self {
        self.retry_limit = limit;
        self
    }

    /// A failure this long after the graph last tried a component again
    /// starts the count of its retries again. Defaults to ten minutes.
    pub fn retry_reset_after(mut self, interval: Duration) -> Self {
        self.retry_reset_after = interval;
        self
    }

    /// Bounds each component's input binding, start hook and output binding.
    /// Defaults to 300 seconds. A timeout quarantines interrupted work until cleanup.
    pub fn activation_timeout(mut self, timeout: Duration) -> Self {
        self.activation_timeout = timeout;
        self
    }

    /// Bound component construction and configuration callbacks. Defaults to five seconds.
    pub fn construction_timeout(mut self, timeout: Duration) -> Self {
        self.construction_timeout = timeout;
        self
    }

    /// Bound each resource constructor. Defaults to thirty seconds.
    pub fn resource_construction_timeout(mut self, timeout: Duration) -> Self {
        self.resource_construction_timeout = timeout;
        self
    }

    /// Bound waiting for deployment and startup outcomes. Accepted work remains owned.
    pub fn startup_timeout(mut self, timeout: Duration) -> Self {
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
            validate_source_progress(component, &self.id)?;
            if let NodeObject::Deferred {
                specification,
                factory,
            } = component
            {
                specification::validate_specification(
                    &self.id,
                    specification,
                    factory.as_ref(),
                    &self.resources,
                    &self.resource_handles,
                )?;
            }
            validate_role(descriptor, component.role(), component.completion())?;
            component
                .output_readers()
                .validate(descriptor)
                .map_err(|error| GraphError::topology_cause("invalid output readers", error))?;
            nodes.push(NodeSnapshot {
                name: name.clone(),
                descriptor: descriptor.clone(),
                role: component.role(),
                completion: component.completion(),
                output_streams: BTreeMap::new(),
                input_merge: self
                    .input_merge
                    .get(descriptor.id())
                    .copied()
                    .unwrap_or_default(),
            });
        }
        let mut bound = Vec::new();
        for (edge, provider) in std::mem::take(&mut self.edges) {
            if ids.contains_key(&edge.from.component) && ids.contains_key(&edge.to.component) {
                bound.push((edge, provider));
                continue;
            }
            let policy = self.relationship_policies.remove(&edge).unwrap_or_default();
            if !policy.required_for_binding || policy.orphan_permitted {
                return Err(topology(
                    "a connection to an undeclared endpoint must require binding",
                ));
            }
            let pipe = provider
                .specification()
                .ok_or_else(|| topology("declare endpoints before binding an external pipe"))?;
            if pipe.resource_dependencies() != provider.resource_dependencies() {
                return Err(topology(
                    "pipe recipe omits its declared resource dependencies",
                ));
            }
            self.unbound_relationships.push(DesiredRelationship {
                definition: edge,
                policy,
                pipe,
            });
        }
        self.edges = bound;
        let mut unbound = Vec::new();
        for relationship in std::mem::take(&mut self.unbound_relationships) {
            if relationship.policy.required_for_binding
                && !relationship.policy.orphan_permitted
                && ids.contains_key(&relationship.definition.from.component)
                && ids.contains_key(&relationship.definition.to.component)
            {
                let provider = relationship
                    .pipe
                    .resolve(&mut TopologyBindings::default())?;
                self.relationship_policies
                    .insert(relationship.definition.clone(), relationship.policy);
                self.edges.push((relationship.definition, provider));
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
            if relationship.policy.required_for_binding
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
            for (id, role) in relationship.pipe.resource_dependencies() {
                if self.resources.get(&id).map(|resource| resource.purpose) != Some(role) {
                    return Err(topology(
                        "unbound relationship requires an undeclared or incompatible resource",
                    ));
                }
            }
        }
        let mut unique_edges = BTreeSet::new();
        let mut edges = Vec::new();
        let mut used_resources = BTreeMap::new();
        let mut multicast_outputs = BTreeMap::new();
        let mut multicast_subscribers = BTreeSet::new();
        for (edge_index, (edge, provider)) in self.edges.iter().enumerate() {
            if let Some((resource, subscriber)) = provider.multicast_subscription() {
                if multicast_outputs
                    .get(&resource)
                    .is_some_and(|from| from != &edge.from)
                    || !multicast_subscribers.insert((resource.clone(), subscriber))
                {
                    return Err(topology(
                        "multicast requires one producer output and distinct subscriber identities",
                    ));
                }
                multicast_outputs.insert(resource, edge.from.clone());
            }
            let resources = provider.resource_dependencies();
            let exclusive = provider.exclusive_resources();
            for (id, role) in &resources {
                let declaration = self
                    .resources
                    .get(id)
                    .ok_or_else(|| topology(format!("pipe requires undeclared resource {id}")))?;
                if declaration.purpose != *role {
                    return Err(topology(format!(
                        "pipe resource {id} has an incompatible role"
                    )));
                }
                let exclusive = exclusive.contains(id);
                if used_resources
                    .get(id)
                    .is_some_and(|prior| *prior || exclusive)
                {
                    return Err(topology(format!(
                        "pipe resource {id} requires exclusive binding ownership"
                    )));
                }
                used_resources.insert(id.clone(), exclusive);
            }
            provider
                .validate_resources(&self.resource_handles)
                .map_err(|source| GraphError::Pipe {
                    edge: edge_index,
                    source,
                })?;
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
            if let Some(DesiredPipe::Qos(config)) = provider.specification() {
                if nodes[from].output_streams.get(&edge.from.port)
                    != Some(&config.definition.stream)
                {
                    return Err(topology(
                        "QoS channel stream differs from its producer output",
                    ));
                }
            }
            let (to, input) = resolve(&ids, &nodes, &edge.to)?;
            if !stream_destinations.insert((edge.from.clone(), edge.to.component.clone())) {
                return Err(topology(
                    "one producer output cannot feed multiple input ports on the same component",
                ));
            }
            let capabilities = provider.capabilities().map_err(|source| GraphError::Pipe {
                edge: edge_index,
                source,
            })?;
            validate_edge_contract(
                output,
                input,
                nodes[to].completion,
                &capabilities,
                &self.requirements,
            )?;
            let pipe = provider
                .specification()
                .unwrap_or_else(|| DesiredPipe::External {
                    binding: BindingToken::generate(),
                    capabilities: capabilities.supported().iter().copied().collect(),
                    capacity: capabilities.capacity().map(std::num::NonZeroUsize::get),
                    resources: resources.clone(),
                    exclusive_resources: provider.exclusive_resources(),
                });
            if pipe.resource_dependencies() != resources {
                return Err(topology(
                    "pipe recipe omits its declared resource dependencies",
                ));
            }
            edges.push(EdgeSnapshot {
                definition: edge.clone(),
                pipe,
                capabilities,
                policy: self
                    .relationship_policies
                    .get(edge)
                    .cloned()
                    .unwrap_or_default(),
                resources,
            });
        }
        controller::reconcile::validate_bootstrap_relationships(&ids, &nodes, &edges)?;
        let order = dependency_order(&ids, &edges, &[])?;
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
        if let Some(id) = self.input_merge.keys().find(|id| !ids.contains_key(*id)) {
            return Err(topology(format!(
                "input merge names an undeclared component `{id}`"
            )));
        }
        if let Some(id) = self
            .readiness_required
            .iter()
            .find(|id| !ids.contains_key(*id))
        {
            return Err(topology(format!(
                "require_downstream_ready names an undeclared component `{id}`"
            )));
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
            requirements: self.requirements,
            recovery_requirements: self.recovery_requirements,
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
            control_connections: Arc::from([]),
            subscriptions: Arc::from([]),
            readiness_required: self.readiness_required,
            component_resources: BTreeMap::new(),
            component_plugins: BTreeMap::new(),
            awaiting: BTreeMap::new(),
        };
        for ((_, component), node) in self.components.iter().zip(&nodes) {
            if let Some(admission) = component.recovery_contract().source_admission {
                validate_admission(&admission, node, &snapshot, &self.resource_handles, None)?;
            }
        }
        let observed = controller::initial_observations(&snapshot);
        let factories = self
            .components
            .iter()
            .filter_map(|(_, component)| {
                if let NodeObject::Deferred {
                    specification,
                    factory,
                } = component
                {
                    Some((specification.implementation.clone(), factory.clone()))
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
        let configurations = ids
            .iter()
            .map(|(id, index)| (id.clone(), components[*index].configuration()))
            .collect();
        let desired = Arc::new(snapshot.clone());
        let registry = watch::channel(Arc::new(GraphRegistrySnapshot::new(
            desired.clone(),
            Arc::new(observed.clone()),
            &self.resource_handles,
            configurations,
            ids.iter()
                .filter_map(|(id, index)| {
                    components[*index].query_api().map(|api| (id.clone(), api))
                })
                .collect(),
            ids.iter()
                .filter_map(|(id, index)| {
                    components[*index]
                        .source_schema_reader()
                        .map(|reader| (id.clone(), reader))
                })
                .collect(),
            ids.iter()
                .filter_map(|(id, index)| {
                    components[*index]
                        .output_readers()
                        .map(|readers| (id.clone(), readers))
                })
                .collect(),
            &factories,
            im::OrdSet::new(),
        )))
        .0;
        metadata_changes.lock_recover().clear();
        let graph = Graph {
            feedback: self
                .feedback_shutdown
                .then(|| Arc::new(crate::graph::pipe::feedback::Activity::default())),
            execution_scope: snapshot.id.clone(),
            observability,
            inspector: super::super::GraphInspector::new(
                desired.clone(),
                Arc::new(observed.clone()),
            ),
            next_edge: snapshot.edges.len(),
            next_binding_generation: 1,
            next_resource_generation: 2,
            edges: snapshot.edges.iter().cloned().enumerate().collect(),
            next_generation: nodes.len() as u64 + 1,
            nodes,
            factories,
            desired: watch::channel(desired).0,
            snapshot,
            observed: watch::channel(Arc::new(observed)).0,
            components,
            metadata_changes,
            providers: self
                .edges
                .into_iter()
                .map(|(_, provider)| Arc::from(provider))
                .enumerate()
                .collect(),
            order,
            ids,
            state: watch::channel(GraphState::Ready).0,
            cleanup_timeout: self.cleanup_timeout,
            activation_timeout: self.activation_timeout,
            construction_timeout: self.construction_timeout,
            resource_construction_timeout: self.resource_construction_timeout,
            startup_timeout: self.startup_timeout,
            shutdown_timeout: self.shutdown_timeout,
            retry_limit: self.retry_limit,
            retry_reset_after: self.retry_reset_after,
            retry_times: BTreeMap::new(),
            retry_requests: Arc::default(),
            resource_handles: self.resource_handles,
            resource_constructors: self.resource_constructors,
            pending_resource_cleanup: BTreeMap::new(),
            registry,
            peers: super::super::ControlPlane::new(64)?,
            rejected_additions: Arc::new(std::sync::Mutex::new(Vec::new())),
            rejected_resources: Vec::new(),
            pending_metadata: BTreeMap::new(),
            pending_exclusive_commands: std::collections::VecDeque::new(),
            protected_components: BTreeSet::new(),
            protected_resources: BTreeSet::new(),
            deferred_activation: im::OrdSet::new(),
            reported_resources: BTreeMap::new(),
            observation_resources: BTreeSet::new(),
            management_protected: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            allow_external_component_ids: true,
            #[cfg(feature = "test-support")]
            test_controls: BTreeMap::new(),
            creation_check: Arc::default(),
            retirement: None,
            tasks: Arc::default(),
            edge_switches: Default::default(),
            port_views: Default::default(),
        };
        graph.validate_recovery(true)?;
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
    relationship.pipe.capabilities()?;
    if relationship.policy.required_for_binding
        && matches!(
            relationship.pipe,
            super::super::DesiredPipe::External { .. }
        )
    {
        return Err(topology(
            "deferred connections require a reconstructible pipe; declare endpoints before binding an external pipe",
        ));
    }
    let waiting = relationship.policy.required_for_binding && !relationship.policy.orphan_permitted;
    if !waiting
        && (!relationship.policy.orphan_permitted
            || relationship.policy.required_for_binding
            || relationship.policy.required_for_creation
            || relationship.policy.activation != super::super::ActivationCoupling::Independent
            || relationship.policy.propagate_failure
            || relationship.policy.fence_producer_on_failure)
    {
        return Err(topology(
            "unbound relationship must explicitly wait for binding or permit orphaning",
        ));
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn missing() -> ComponentId {
        ComponentId::from_uuid(uuid::Uuid::from_u128(0xB1D))
    }

    #[test]
    fn a_setting_for_an_undeclared_component_is_refused_naming_the_setting() {
        let error = Graph::builder("graph")
            .input_merge(missing(), InputMergePolicy::EventTimeAcrossStreams)
            .build()
            .err()
            .expect("an undeclared input merge is refused");
        let message = error.to_string();
        assert!(
            message.contains(&format!(
                "input merge names an undeclared component `{}`",
                missing()
            )),
            "{message}"
        );
        let error = Graph::builder("graph")
            .require_downstream_ready(missing())
            .build()
            .err()
            .expect("an undeclared readiness requirement is refused");
        let message = error.to_string();
        assert!(
            message.contains(&format!(
                "require_downstream_ready names an undeclared component `{}`",
                missing()
            )),
            "{message}"
        );
    }
}
