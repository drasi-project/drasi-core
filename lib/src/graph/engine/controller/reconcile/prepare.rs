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

//! Preparing a reconciliation: constructing new members before the commit.

use super::*;

pub(in crate::graph::engine::controller) struct Prepared {
    pub(super) nodes: Vec<NodeSnapshot>,
    pub(super) edges: Vec<EdgeSnapshot>,
    pub(super) order: Vec<usize>,
    pub(super) components: BTreeMap<ComponentId, NodeObject>,
    pub(super) pipes: BTreeMap<EdgeDefinition, Box<dyn PipeProvider>>,
    pub(super) resources: BTreeMap<ResourceId, ResourceHandle>,
    pub(super) resource_constructors: BTreeMap<ResourceId, Arc<dyn ResourceConstructor>>,
    pub(super) factories: BTreeMap<ImplementationIdentity, Arc<dyn ComponentFactory>>,
    pub(super) unbound: Unbound,
}

pub(super) struct PreparationSnapshot {
    pub(super) snapshot: GraphSnapshot,
    pub(super) observed: Arc<ObservedGraph>,
    pub(super) components: Vec<Arc<InstanceSlot>>,
    pub(super) ids: BTreeMap<ComponentId, usize>,
    pub(super) edges: BTreeMap<usize, EdgeSnapshot>,
    pub(super) providers: BTreeMap<usize, Arc<dyn PipeProvider>>,
    pub(super) factories: BTreeMap<ImplementationIdentity, Arc<dyn ComponentFactory>>,
    pub(super) resource_handles: BTreeMap<ResourceId, ResourceHandle>,
    pub(super) resource_constructors: BTreeMap<ResourceId, Arc<dyn ResourceConstructor>>,
    pub(super) execution_scope: Arc<str>,
    pub(super) next_generation: u64,
    pub(super) next_edge: usize,
    pub(super) next_binding_generation: u64,
    pub(super) next_resource_generation: u64,
}

impl PreparationSnapshot {
    pub(super) fn capture(graph: &Graph) -> Self {
        Self {
            snapshot: graph.snapshot.clone(),
            observed: graph.observed(),
            components: graph.components.clone(),
            ids: graph.ids.clone(),
            edges: graph.edges.clone(),
            providers: graph.providers.clone(),
            factories: graph.factories.clone(),
            resource_handles: graph.resource_handles.clone(),
            resource_constructors: graph.resource_constructors.clone(),
            execution_scope: graph.execution_scope.clone(),
            next_generation: graph.next_generation,
            next_edge: graph.next_edge,
            next_binding_generation: graph.next_binding_generation,
            next_resource_generation: graph.next_resource_generation,
        }
    }
    pub(super) fn observed(&self) -> &ObservedGraph {
        &self.observed
    }
}

pub(super) async fn prepare_owned(
    graph: &mut Graph,
    operations: &mut Operations,
    controls: &mut PipeGuard,
    cancel: &mut watch::Receiver<bool>,
    commands: &mut CommandReceiver,
    plan: &ReconciliationPreview,
    bindings: TopologyBindings,
) -> GraphResult<(
    Prepared,
    Option<Arc<crate::graph::engine::addition::RejectedResources>>,
)> {
    if !graph.tasks.preparations.is_empty() || !graph.tasks.pipes.is_empty() {
        return Err(GraphError::OperationInProgress);
    }
    let mut failures: Vec<_> = settle_retirements(graph, operations, controls, cancel, commands)
        .await
        .into_iter()
        .filter_map(Result::err)
        .collect();
    match failures.len() {
        0 => {}
        // INVARIANT: one retirement failure
        #[allow(clippy::expect_used)]
        1 => return Err(failures.pop().expect("one retirement failure")),
        _ => {
            return Err(GraphError::Cleanup {
                primary: None,
                errors: failures,
            })
        }
    }
    let resources = crate::graph::engine::addition::RejectedResources::new(
        plan.desired.resources.iter().cloned(),
        &bindings.resources,
    );
    if let Some(resources) = &resources {
        graph.rejected_resources.push(resources.clone());
    }
    let snapshot = PreparationSnapshot::capture(graph);
    let plan = plan.clone();
    let revision = graph.snapshot.revision;
    let identity = crate::graph::engine::execution::GraphIdentity {
        graph: graph.snapshot.id.clone(),
        run_epoch: graph.observed().run_epoch,
        phase: FailurePhase::Validation,
    };
    let (abort, registration) = AbortHandle::new_pair();
    let joined = graph
        .tasks
        .preparations
        .spawn(identity.clone(), abort, async move {
            identity
                .run(async move {
                    Abortable::new(
                        async move { prepare(&snapshot, &plan, bindings) },
                        registration,
                    )
                    .await
                    .unwrap_or(Err(GraphError::Cancelled))
                })
                .await
        })?;
    let prepared = drive_reconciliation(
        graph,
        operations,
        controls,
        cancel,
        commands,
        graph.cleanup_timeout,
        async { joined.await? },
    )
    .await?;
    if graph.snapshot.revision != revision {
        return Err(GraphError::StaleRevision {
            expected: revision,
            actual: graph.snapshot.revision,
        });
    }
    Ok((prepared, resources))
}

pub(super) fn validate_output_bindings(graph: &Graph, prepared: &Prepared) -> GraphResult<()> {
    for node in &prepared.nodes {
        if graph.component_retired(node.descriptor.id()) {
            continue;
        }
        if let Some(index) = graph.ids.get(node.descriptor.id()) {
            if let Some(bindings) = graph.components[*index]
                .recovery_contract()?
                .output_bindings
            {
                crate::graph::engine::validate_output_bindings(
                    &bindings,
                    node,
                    &prepared.edges,
                    &prepared.resources,
                )?;
            }
        }
    }
    Ok(())
}

pub(super) fn prepare(
    graph: &PreparationSnapshot,
    plan: &ReconciliationPreview,
    mut bindings: TopologyBindings,
) -> GraphResult<Prepared> {
    graph
        .next_generation
        .checked_add((plan.create.len() + plan.replace.len()) as u64)
        .ok_or_else(|| GraphError::internal("construction generation exhausted"))?;
    graph
        .next_edge
        .checked_add(plan.rebind.len())
        .ok_or_else(|| GraphError::internal("relationship index exhausted"))?;
    graph
        .next_binding_generation
        .checked_add(plan.rebind.len() as u64)
        .ok_or_else(|| GraphError::internal("binding generation exhausted"))?;
    graph
        .next_resource_generation
        .checked_add(plan.resources.len() as u64)
        .ok_or_else(|| GraphError::internal("resource generation exhausted"))?;
    for id in &plan.pause {
        graph.observed().components[id]
            .operation
            .0
            .checked_add(3)
            .ok_or_else(|| GraphError::internal("operation epoch exhausted"))?;
    }
    let (nodes, mut edges, order) = describe(&plan.desired)?;
    let mut factories = graph.factories.clone();
    for (identity, factory) in std::mem::take(&mut bindings.factories.factories) {
        if factories
            .get(&identity)
            .is_some_and(|prior| !Arc::ptr_eq(prior, &factory))
        {
            return Err(topology(
                "an implementation identity cannot be rebound to a different factory",
            ));
        }
        factories.insert(identity, factory);
    }
    let declarations: BTreeMap<_, _> = plan
        .desired
        .resources
        .iter()
        .map(|spec| (spec.id.clone(), spec.clone()))
        .collect();
    let mut resources = graph.resource_handles.clone();
    for id in &plan.remove_resources {
        resources.remove(id);
    }
    for id in &plan.resources {
        if !bindings.resource_constructors.contains_key(id)
            && !bindings.resources.contains_key(id)
            && graph.snapshot.resources.get(id) == declarations.get(id)
            && graph.snapshot.resource_configurations.get(id)
                == plan.desired.resource_configurations.get(id)
        {
            if let Some(constructor) = graph.resource_constructors.get(id) {
                bindings
                    .resource_constructors
                    .insert(id.clone(), constructor.clone());
            }
        }
    }
    for id in bindings.resource_constructors.keys() {
        if !plan.resources.contains(id) || !declarations.contains_key(id) {
            return Err(topology(
                "resource constructor was not included in the preview",
            ));
        }
        if bindings.resources.contains_key(id) {
            return Err(topology(
                "resource has both a constructor and a constructed binding",
            ));
        }
        resources.remove(id);
    }
    for (id, handle) in std::mem::take(&mut bindings.resources) {
        if !plan.resources.contains(&id) {
            return Err(topology("resource binding was not included in the preview"));
        }
        let declaration = declarations
            .get(&id)
            .ok_or_else(|| topology("resource binding is undeclared"))?;
        if declaration.purpose != handle.purpose() {
            return Err(topology("resource binding role mismatch"));
        }
        resources.insert(id, handle);
    }
    for id in &plan.resources {
        if graph.resource_handles.contains_key(id)
            && !plan.remove_resources.contains(id)
            && resources
                .get(id)
                .is_some_and(|new| graph.resource_handles[id].same_instance(new))
        {
            return Err(topology(
                "resource replacement requires a new explicit constructed binding",
            ));
        }
    }
    crate::graph::engine::resources::validate_constructed_dependencies(
        &plan.desired.resource_dependencies,
        &resources,
    )?;
    let mut components = BTreeMap::new();
    for node in &plan.desired.components {
        let id = node.descriptor.id();
        let construct = plan.create.contains(id) || plan.replace.contains(id);
        match &node.construction {
            ComponentConstruction::Factory(spec) => {
                if !construct
                    && !plan.update.contains(id)
                    && graph
                        .observed()
                        .components
                        .get(id)
                        .is_some_and(|node| node.failure.is_some())
                {
                    continue;
                }
                if spec.descriptor != node.descriptor
                    || spec.role != node.role
                    || spec.completion != node.completion
                {
                    return Err(topology(
                        "factory specification and desired interface disagree",
                    ));
                }
                let Some(factory) = factories.get(&spec.implementation) else {
                    if construct {
                        components
                            .insert(id.clone(), NodeObject::Unresolved(Arc::new(node.clone())));
                        continue;
                    }
                    continue;
                };
                if !bindings.deferred_management_validation {
                    crate::graph::engine::specification::validate_specification(
                        &plan.desired.graph_id,
                        spec,
                        factory.as_ref(),
                        &declarations,
                        &resources,
                    )?;
                }
                if plan.update.contains(id) && !plan.updates.contains_key(id) {
                    let current = graph.snapshot.specifications.get(id).ok_or_else(|| {
                        topology("managed updates require a registered current factory recipe")
                    })?;
                    // A retained update keeps the component's data: its
                    // fingerprints may not say the state changed (7.3).
                    let before =
                        crate::graph::specification_fingerprints(factory.as_ref(), current, &[]);
                    let after =
                        crate::graph::specification_fingerprints(factory.as_ref(), spec, &[]);
                    let change = crate::graph::change_class(
                        factory.as_ref(),
                        crate::graph::UpdateSide {
                            specification: current,
                            fingerprints: &before,
                            inputs: &[],
                        },
                        crate::graph::UpdateSide {
                            specification: spec,
                            fingerprints: &after,
                            inputs: &[],
                        },
                    );
                    if change == crate::graph::FingerprintChange::State {
                        return Err(topology(
                            "in-place mutation changes the component's state fingerprint",
                        ));
                    }
                }
                if construct {
                    let specification = plan
                        .updates
                        .get(id)
                        .filter(|update| update.plan.mode != ComponentUpdateMode::Recreate)
                        .map_or_else(|| spec.clone(), |update| (*update.current).clone());
                    components.insert(
                        id.clone(),
                        NodeObject::Deferred {
                            specification: Arc::new(specification),
                            factory: factory.clone(),
                        },
                    );
                }
            }
            ComponentConstruction::External { binding } if construct => {
                let component = bindings.components.remove(binding).ok_or_else(|| {
                    topology(format!("external component binding {binding} is required"))
                })?;
                if component.0.descriptor() != &node.descriptor
                    || component.0.role() != node.role
                    || component.0.completion() != node.completion
                {
                    return Err(topology("external component interface mismatch"));
                }
                component
                    .0
                    .output_readers()
                    .validate(&node.descriptor)
                    .map_err(|error| GraphError::topology_cause("invalid output readers", error))?;
                components.insert(id.clone(), component.0);
            }
            ComponentConstruction::External { .. } => {}
        }
    }
    let mut pipes = BTreeMap::new();
    let mut used_resources = BTreeMap::new();
    for edge in &mut edges {
        if plan.rebind.contains(&edge.definition) {
            pipes.insert(edge.definition.clone(), edge.pipe.resolve(&mut bindings)?);
        }
        let provider: &dyn PipeProvider = if let Some(provider) = pipes.get(&edge.definition) {
            provider.as_ref()
        } else {
            let index = graph
                .edges
                .iter()
                .find(|(_, old)| old.definition == edge.definition)
                .map(|(index, _)| index)
                .ok_or_else(|| GraphError::internal("missing retained provider"))?;
            graph.providers[index].as_ref()
        };
        let pipe = || format!("pipe for edge {}", edge.definition.label());
        provider
            .validate_resources(&resources)
            .map_err(|source| GraphError::pipe_definition(pipe(), "resource validation", source))?;
        if provider
            .capabilities()
            .map_err(|source| GraphError::pipe_definition(pipe(), "capability check", source))?
            != edge.capabilities
        {
            return Err(topology(
                "actual provider capabilities differ from the preview",
            ));
        }
        edge.resources = provider.resource_dependencies();
        let exclusive = provider.exclusive_resources();
        for (id, role) in &edge.resources {
            if declarations.get(id).map(|spec| spec.purpose) != Some(*role) {
                return Err(topology("pipe resource dependency mismatch"));
            }
            let exclusive = exclusive.contains(id);
            if used_resources
                .get(id)
                .is_some_and(|prior| *prior || exclusive)
            {
                return Err(topology(
                    "pipe resource requires exclusive binding ownership",
                ));
            }
            used_resources.insert(id.clone(), exclusive);
        }
    }
    if !bindings.components.is_empty() || !bindings.pipes.is_empty() {
        return Err(topology("unused external component or pipe binding"));
    }
    let mut admission_snapshot = graph.snapshot.clone();
    admission_snapshot.nodes = nodes.clone().into();
    admission_snapshot.edges = edges.clone().into();
    admission_snapshot.subscriptions = plan.desired.subscriptions.clone().into();
    admission_snapshot.unbound_relationships = plan.desired.boundary_relationships.clone().into();
    for node in nodes
        .iter()
        .filter(|node| node.role == ComponentRole::Source)
    {
        let id = node.descriptor.id();
        let contract = if let Some(component) = components.get(id) {
            component.recovery_contract()
        } else if let Some(index) = graph.ids.get(id) {
            graph.components[*index].recovery_contract()?
        } else {
            continue;
        };
        if let Some(admission) = contract.source_admission {
            let scope = graph
                .observed()
                .components
                .get(id)
                .filter(|node| node.started)
                .map(|_| graph.execution_scope.as_ref());
            crate::graph::engine::validate_admission(
                &admission,
                node,
                &admission_snapshot,
                &resources,
                scope,
            )?;
        }
    }
    if !plan.desired.recovery_requirements.is_empty() {
        let mut snapshot = graph.snapshot.clone();
        snapshot.nodes = nodes.clone().into();
        snapshot.edges = edges.clone().into();
        snapshot.subscriptions = plan.desired.subscriptions.clone().into();
        snapshot.unbound_relationships = plan.desired.boundary_relationships.clone().into();
        let selected: BTreeSet<_> = plan
            .desired
            .recovery_requirements
            .iter()
            .flat_map(|requirement| recovery_participants(&plan.desired, &requirement.subscriber))
            .collect();
        let mut contracts = BTreeMap::new();
        let mut pending = BTreeSet::new();
        for node in &nodes {
            let id = node.descriptor.id();
            if !selected.contains(id) {
                continue;
            }
            let contract = if let Some(component) = components.get(id) {
                if matches!(
                    component,
                    NodeObject::Deferred { .. } | NodeObject::Unresolved(_)
                ) {
                    pending.insert(id.clone());
                }
                component.recovery_contract()
            } else if let Some(index) = graph.ids.get(id) {
                graph.components[*index].recovery_contract()?
            } else {
                pending.insert(id.clone());
                crate::graph::ComponentRecovery::default()
            };
            contracts.insert(id.clone(), contract);
        }
        for requirement in &plan.desired.recovery_requirements {
            let report = crate::graph::engine::recovery::assess(
                &snapshot,
                &resources,
                &contracts,
                requirement,
            );
            if report.participants.is_disjoint(&pending)
                && bindings.resource_constructors.is_empty()
            {
                report.validate()?;
            }
        }
    }
    Ok(Prepared {
        nodes,
        edges,
        order,
        components,
        pipes,
        resources,
        resource_constructors: bindings.resource_constructors,
        factories,
        unbound: Unbound::default(),
    })
}
