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
use crate::graph::component_type::TypeDescription;

pub(in crate::graph::engine::controller) struct Prepared {
    pub(super) nodes: Vec<NodeSnapshot>,
    pub(super) edges: Vec<DesiredRelationship>,
    pub(super) order: Vec<usize>,
    /// The declarations of the components that the change adds.
    pub(super) components: BTreeMap<ComponentId, NodeObject>,
    pub(super) resources: BTreeMap<ResourceId, ResourceHandle>,
    pub(super) resource_constructors: BTreeMap<ResourceId, Arc<dyn ResourceConstructor>>,
    pub(super) component_types: BTreeMap<ImplementationIdentity, Arc<dyn TypeDescription>>,
}

/// What the graph builds the first or the next object of a component from.
///
/// # Errors
///
/// Returns an error for a component whose object a program has to supply.
pub(super) fn declaration(
    node: &DesiredComponent,
    component_types: &BTreeMap<ImplementationIdentity, Arc<dyn TypeDescription>>,
) -> GraphResult<NodeObject> {
    match &node.construction {
        ComponentConstruction::Factory(specification) => {
            let component_type = component_types.get(&specification.implementation);
            Ok(match component_type {
                Some(component_type) => NodeObject::Deferred {
                    specification: Arc::new(specification.clone()),
                    component_type: component_type.clone(),
                },
                None => NodeObject::Unresolved(Arc::new(node.clone())),
            })
        }
        ComponentConstruction::External { binding } => Err(topology(format!(
            "external component binding {binding} is required"
        ))),
    }
}

pub(super) struct PreparationSnapshot {
    pub(super) snapshot: GraphSnapshot,
    pub(super) observed: Arc<ObservedGraph>,
    pub(super) component_types: BTreeMap<ImplementationIdentity, Arc<dyn TypeDescription>>,
    pub(super) resource_handles: BTreeMap<ResourceId, ResourceHandle>,
    pub(super) resource_constructors: BTreeMap<ResourceId, Arc<dyn ResourceConstructor>>,
    pub(super) next_generation: u64,
    pub(super) next_binding_generation: u64,
    pub(super) next_resource_generation: u64,
}

impl PreparationSnapshot {
    pub(super) fn capture(graph: &Graph) -> Self {
        Self {
            snapshot: graph.snapshot.clone(),
            observed: graph.observed(),
            component_types: graph.component_types.clone(),
            resource_handles: graph.resource_handles.clone(),
            resource_constructors: graph.resource_constructors.clone(),
            next_generation: graph.next_generation,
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
    cancel: &mut watch::Receiver<bool>,
    commands: &mut CommandReceiver,
    plan: &ReconciliationPreview,
    bindings: TopologyBindings,
) -> GraphResult<(
    Prepared,
    Option<Arc<crate::graph::engine::addition::RejectedResources>>,
)> {
    if !graph.tasks.preparations.is_empty() {
        return Err(GraphError::OperationInProgress);
    }
    let mut failures: Vec<_> = settle_retirements(graph, operations, cancel, commands)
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

pub(super) fn prepare(
    graph: &PreparationSnapshot,
    plan: &ReconciliationPreview,
    mut bindings: TopologyBindings,
) -> GraphResult<Prepared> {
    graph
        .next_generation
        .checked_add((plan.create.len() + plan.replace.len() + plan.beside.len()) as u64)
        .ok_or_else(|| GraphError::internal("construction generation exhausted"))?;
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
    let (nodes, edges, order) = describe(&plan.desired)?;
    let mut component_types = graph.component_types.clone();
    for (identity, component_type) in std::mem::take(&mut bindings.component_types.component_types)
    {
        if component_types
            .get(&identity)
            .is_some_and(|prior| !Arc::ptr_eq(prior, &component_type))
        {
            return Err(topology(
                "an implementation identity cannot be rebound to a different component type",
            ));
        }
        component_types.insert(identity, component_type);
    }
    // The type of an object of the program goes after its component.
    let used = |identity: &ImplementationIdentity| {
        let before = graph.snapshot.specifications.values();
        let after = plan.desired.components.iter();
        let after = after.filter_map(|node| match &node.construction {
            ComponentConstruction::Factory(specification) => Some(specification),
            ComponentConstruction::External { .. } => None,
        });
        let mut both = before.chain(after);
        both.any(|specification| specification.implementation == *identity)
    };
    component_types.retain(|identity, _| {
        !crate::application::supplied::is_supplied(identity) || used(identity)
    });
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
        let construct = [&plan.create, &plan.replace, &plan.beside]
            .iter()
            .any(|built| built.contains(id));
        if plan.create.contains(id) {
            components.insert(id.clone(), declaration(node, &component_types)?);
        }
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
                        "component specification and desired interface disagree",
                    ));
                }
                let Some(component_type) = component_types.get(&spec.implementation) else {
                    continue;
                };
                if !bindings.deferred_management_validation {
                    crate::graph::engine::specification::validate_specification(
                        spec,
                        component_type.as_ref(),
                        &declarations,
                        &resources,
                    )?;
                }
            }
            ComponentConstruction::External { binding } if construct => {
                return Err(topology(format!(
                    "external component binding {binding} is required"
                )));
            }
            ComponentConstruction::External { .. } => {}
        }
    }
    Ok(Prepared {
        nodes,
        edges,
        order,
        components,
        resources,
        resource_constructors: bindings.resource_constructors,
        component_types,
    })
}
