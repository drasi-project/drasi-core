// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use sha2::{Digest, Sha256};

fn digest(kind: &[u8], value: &impl serde::Serialize) -> Result<[u8; 32]> {
    let mut digest = Sha256::new();
    digest.update(b"drasi/configuration-authoring/1\0");
    digest.update(kind);
    digest.update(serde_json::to_vec(value)?);
    Ok(digest.finalize().into())
}

/// Refuses a new component of a compiled definition whose ID the graph
/// already has, or whose name a component holds that the request does not
/// remove or rename: a name the request frees may be taken by a new
/// component in the same request.
fn check_compiled_component(
    control: &GraphControl,
    current: &DesiredInstance,
    proposed: &DesiredInstance,
    id: &ComponentId,
    name: &ComponentName,
) -> Result<()> {
    let publication = control.registry_snapshot();
    anyhow::ensure!(
        publication.desired.component_by_id(id).is_none(),
        "the graph already has a component {id}"
    );
    if let Some(node) = publication.desired.component_by_name(name) {
        let holder = node.descriptor.id();
        let managed = current
            .topology
            .components
            .iter()
            .any(|component| component.descriptor.id() == holder);
        let kept = proposed
            .topology
            .components
            .iter()
            .any(|component| component.descriptor.id() == holder && &component.name == name);
        anyhow::ensure!(
            managed && !kept,
            "component name `{name}` is already held by component {holder}"
        );
    }
    Ok(())
}

fn prior_creation(receipt: &AcceptanceReceipt) -> Result<&AcceptedComponentCreation> {
    receipt
        .creation
        .as_ref()
        .ok_or_else(|| ManagementError::RequestConflict.into())
}

impl Driver {
    pub(super) async fn accept(
        &mut self,
        expected: u64,
        request: String,
        operation: AuthoringOperation,
    ) -> Result<AcceptanceReceipt> {
        anyhow::ensure!(
            !self.shutdown.load(Ordering::Acquire),
            ManagementError::Closed
        );
        let prior = self.store.receipt(&request).await?;
        let control = self.graph.get().await?.control();
        let mut ids = ComponentIds::for_request(
            control.allows_external_component_ids(),
            prior
                .as_ref()
                .map(prior_creation)
                .transpose()?
                .map(|record| record.allocations.clone()),
        );
        let mut local_binding_owners = Vec::new();
        let mut updated_helpers = BTreeSet::new();
        let mut directives = Vec::new();
        let mut given = BTreeMap::new();
        let mut compiled = false;
        // Whether the request writes the stored state as a whole or by
        // entry, and so is matched at check point 1 here (5.5).
        let mut matched = false;
        let mut owner = None;
        let (input, graph_topology, request_digest) = match operation {
            AuthoringOperation::Definitions(input) => {
                matched = true;
                let request_digest = digest(b"definitions\0", &input)?;
                if let Some(receipt) = &prior {
                    anyhow::ensure!(
                        prior_creation(receipt)?.request_digest == request_digest,
                        ManagementError::RequestConflict
                    );
                    return Ok(receipt.clone());
                }
                (input, None, request_digest)
            }
            AuthoringOperation::Directed {
                input,
                directives: requested,
                plans,
            } => {
                matched = true;
                let request_digest = digest(b"directed\0", &(&input, &requested, &plans))?;
                if let Some(receipt) = &prior {
                    anyhow::ensure!(
                        prior_creation(receipt)?.request_digest == request_digest,
                        ManagementError::RequestConflict
                    );
                    return Ok(receipt.clone());
                }
                directives = requested;
                given = plans;
                (input, None, request_digest)
            }
            AuthoringOperation::Definition(request) => {
                let request_digest = digest(b"definition\0", &request)?;
                if let Some(receipt) = &prior {
                    anyhow::ensure!(
                        prior_creation(receipt)?.request_digest == request_digest,
                        ManagementError::RequestConflict
                    );
                    return Ok(receipt.clone());
                }
                if !self.confirmed.load(Ordering::Acquire) {
                    self.refresh_committed().await?;
                }
                let prepared = self.prepare_definition(&request, &mut ids, &control)?;
                compiled = true;
                owner = request.owner().map(str::to_owned);
                directives = prepared.directives;
                (
                    ConfigurationRequest {
                        desired: Some(prepared.desired),
                        additions: Vec::new(),
                    },
                    None,
                    request_digest,
                )
            }
            AuthoringOperation::Topology(construct) => {
                let mut graph_topology = construct(&mut ids).map_err(|error| {
                    if prior.is_some() {
                        anyhow::Error::new(ManagementError::RequestConflict).context(error)
                    } else {
                        error.into()
                    }
                })?;
                anyhow::ensure!(
                    graph_topology.graph_id
                        == crate::graph::instance::components::INSTANCE_GRAPH_ID,
                    "component definition does not belong to this instance graph"
                );
                graph_topology.validate_structure()?;
                canonical_graph(&mut graph_topology);
                graph_topology.revision = GraphRevision(0);
                let allocations = ids.finish().map_err(|error| {
                    if prior.is_some() {
                        anyhow::Error::new(ManagementError::RequestConflict).context(error)
                    } else {
                        error.into()
                    }
                })?;
                let request_digest = digest(b"topology\0", &(&graph_topology, &allocations))?;
                if let Some(receipt) = &prior {
                    anyhow::ensure!(
                        prior_creation(receipt)?.request_digest == request_digest,
                        ManagementError::RequestConflict
                    );
                    return Ok(receipt.clone());
                }
                (
                    ConfigurationRequest::default(),
                    Some(graph_topology),
                    request_digest,
                )
            }
            AuthoringOperation::Scoped(construct) => {
                anyhow::ensure!(
                    prior.is_none(),
                    "process-local factory bindings cannot replay a consumed request"
                );
                let batch = construct(&mut ids)?;
                let (graph_topology, owner) = self
                    .prepare_bound_batch(batch, &mut ids, &control, true)
                    .await?;
                let request_digest = digest(b"scoped\0", &(&graph_topology, ids.finish()?))?;
                local_binding_owners.push(owner);
                (
                    ConfigurationRequest::default(),
                    Some(graph_topology),
                    request_digest,
                )
            }
            AuthoringOperation::Provided(batch) => {
                anyhow::ensure!(
                    prior.is_none(),
                    "preconstructed bindings cannot replay a consumed request"
                );
                let (graph_topology, owner) = self
                    .prepare_bound_batch(batch, &mut ids, &control, false)
                    .await?;
                let request_digest = digest(b"provided\0", &(&graph_topology, ids.finish()?))?;
                local_binding_owners.push(owner);
                (
                    ConfigurationRequest::default(),
                    Some(graph_topology),
                    request_digest,
                )
            }
            AuthoringOperation::QueryUpdate {
                id,
                generation,
                configuration,
            } => {
                anyhow::ensure!(
                    prior.is_none(),
                    "query replacement cannot replay a consumed request"
                );
                anyhow::ensure!(
                    control.component_handle_by_id(&id)?.generation() == generation,
                    GraphError::StaleGeneration
                );
                let existing = self
                    .current
                    .desired
                    .topology
                    .components
                    .iter()
                    .find(|node| node.descriptor.id() == &id)
                    .ok_or_else(|| {
                        anyhow::anyhow!("query {id} is not owned by this configuration")
                    })?;
                anyhow::ensure!(
                    existing.name == configuration.name,
                    "use rename_component to change a component name"
                );
                let request_digest = digest(b"query-update\0", &configuration)?;
                let mut retries = 2;
                let (preview, bindings) = loop {
                    let plan = self
                        .runtime
                        .graph_query_update_plan(&id, configuration.clone())
                        .await?;
                    for (member, expected) in &plan.members {
                        anyhow::ensure!(
                            control.component_handle_by_id(member)?.generation() == *expected,
                            GraphError::StaleGeneration
                        );
                    }
                    match control
                        .preview(control.desired_snapshot().revision, plan.changes)
                        .await
                    {
                        Ok(preview) => break (preview, plan.bindings),
                        Err(GraphError::StaleRevision { .. }) if retries > 0 => {
                            // Construction can publish subscription bindings before acceptance.
                            retries -= 1;
                        }
                        Err(error) => return Err(error.into()),
                    }
                };
                let mut desired = self.current.desired.clone();
                desired.topology = self.graph_projection(preview.desired().clone())?;
                desired.configuration.retain_known(&desired.topology);
                updated_helpers.extend(
                    desired
                        .topology
                        .components
                        .iter()
                        .filter(|node| {
                            !self
                                .current
                                .desired
                                .topology
                                .components
                                .iter()
                                .any(|existing| existing.descriptor.id() == node.descriptor.id())
                        })
                        .map(|node| node.descriptor.id().clone()),
                );
                let owner = self.graph.retain(
                    ComponentBatch {
                        definition: desired.topology.clone(),
                        bindings,
                    },
                    Some(control.clone()),
                );
                local_binding_owners.push(owner);
                (
                    ConfigurationRequest {
                        desired: Some(desired),
                        additions: Vec::new(),
                    },
                    None,
                    request_digest,
                )
            }
            AuthoringOperation::Initial {
                graph_batches,
                graph_factories,
            } => {
                anyhow::ensure!(
                    prior.is_none(),
                    "initial declarations cannot replay a consumed request"
                );
                anyhow::ensure!(
                    self.pending_bindings.is_empty(),
                    "previous accepted bindings are still pending"
                );
                let input = ConfigurationRequest::default();
                let mut graph_definition = ComponentBatch {
                    definition: DesiredInstance::default().topology,
                    bindings: TopologyBindings::default(),
                };
                for owner in graph_batches {
                    let definition = self
                        .prepare_existing_batch(owner.clone(), &mut ids, &control, false)
                        .await?;
                    crate::graph::runtime::managed::merge(
                        &mut graph_definition,
                        ComponentBatch {
                            definition,
                            bindings: TopologyBindings::default(),
                        },
                    )?;
                    local_binding_owners.push(owner);
                }
                for declare in graph_factories {
                    let batch = declare(&mut ids)?;
                    let (definition, owner) = self
                        .prepare_bound_batch(batch, &mut ids, &control, true)
                        .await?;
                    crate::graph::runtime::managed::merge(
                        &mut graph_definition,
                        ComponentBatch {
                            definition,
                            bindings: TopologyBindings::default(),
                        },
                    )?;
                    local_binding_owners.push(owner);
                }
                let request_digest = digest(
                    b"initial\0",
                    &(&input, &graph_definition.definition, ids.finish()?),
                )?;
                (input, Some(graph_definition.definition), request_digest)
            }
            AuthoringOperation::Queries(queries) => {
                anyhow::ensure!(
                    prior.is_none(),
                    "process-local query declarations cannot replay a consumed request"
                );
                let mut graph_definition = ComponentBatch {
                    definition: DesiredInstance::default().topology,
                    bindings: TopologyBindings::default(),
                };
                self.prepare_queries(
                    queries,
                    &mut ids,
                    &control,
                    &mut graph_definition,
                    &mut local_binding_owners,
                )
                .await?;
                let request_digest =
                    digest(b"queries\0", &(&graph_definition.definition, ids.finish()?))?;
                (
                    ConfigurationRequest::default(),
                    Some(graph_definition.definition),
                    request_digest,
                )
            }
            AuthoringOperation::Edit {
                generations,
                edit,
                replay,
            } => {
                let replay = replay
                    .map(|key| digest(b"edit-replay\0", &key))
                    .transpose()?;
                if let Some(receipt) = &prior {
                    let Some(replay) = replay else {
                        anyhow::bail!("process-local mutations cannot replay a consumed request");
                    };
                    anyhow::ensure!(
                        prior_creation(receipt)?.request_digest == replay,
                        ManagementError::RequestConflict
                    );
                    return Ok(receipt.clone());
                }
                for (id, generation) in generations {
                    anyhow::ensure!(
                        control.component_handle_by_id(&id)?.generation() == generation,
                        GraphError::StaleGeneration
                    );
                }
                matched = true;
                let mut desired = self.current.desired.clone();
                edit(&mut desired)?;
                desired.configuration.retain_known(&desired.topology);
                // A host's own components follow the author's edit: an
                // input from a component it removes is dropped (4.7).
                if !crate::management::hosted::owned(&self.current.desired).is_empty() {
                    let authored = crate::management::hosted::authored(&desired);
                    desired = self.rehost(&self.current.desired, authored, &control, &mut ids)?;
                    let recreated = self.host_recreations(&desired, &control);
                    if !recreated.is_empty() {
                        directives.push(ChangeDirective::Replace(recreated));
                    }
                }
                let input = ConfigurationRequest {
                    desired: Some(desired),
                    additions: Vec::new(),
                };
                let request_digest = match replay {
                    Some(replay) => replay,
                    None => digest(b"edit\0", &input)?,
                };
                (input, None, request_digest)
            }
        };
        if !self.confirmed.load(Ordering::Acquire) {
            self.refresh_committed().await?;
        }
        anyhow::ensure!(
            expected == self.current.revision,
            ManagementError::RevisionConflict {
                expected,
                actual: self.current.revision,
            }
        );
        let existing: BTreeSet<_> = super::super::declarations::identities(&self.current.desired)
            .into_iter()
            .map(|component| component.id)
            .collect();
        let mut desired = input
            .desired
            .unwrap_or_else(|| self.current.desired.clone());
        let mut components = Vec::new();
        for component in super::super::declarations::identities(&desired) {
            if !existing.contains(&component.id) {
                // A compiled definition's new components have the IDs its
                // compile allocated in this request.
                let assigned = updated_helpers.contains(&component.id)
                    || compiled && ids.require_owned(&component.id).is_ok();
                if compiled {
                    check_compiled_component(
                        &control,
                        &self.current.desired,
                        &desired,
                        &component.id,
                        &component.name,
                    )?;
                } else {
                    control.check_new_component(&component.id, &component.name, assigned)?;
                }
                if !assigned {
                    ids.allocate_requested(Some(component.id.clone()))?;
                }
                components.push(AcceptedComponentIdentity {
                    id: component.id,
                    name: component.name,
                });
            }
        }

        if !input.additions.is_empty() {
            let merged = self.compile_additions(&input.additions, &desired, &control, &mut ids)?;
            let before: BTreeSet<_> = super::super::declarations::identities(&desired)
                .into_iter()
                .map(|identity| identity.id)
                .collect();
            for component in super::super::declarations::identities(&merged) {
                if !before.contains(&component.id) {
                    control.check_new_component(&component.id, &component.name, true)?;
                    components.push(AcceptedComponentIdentity {
                        id: component.id,
                        name: component.name,
                    });
                }
            }
            desired = merged;
        }
        if let Some(graph_topology) = graph_topology {
            for component in &graph_topology.components {
                let id = component.descriptor.id();
                ids.require_owned(id)?;
                control.check_new_component(id, &component.name, true)?;
                components.push(AcceptedComponentIdentity {
                    id: id.clone(),
                    name: component.name.clone(),
                });
            }
            let mut merged = ComponentBatch {
                definition: desired.topology,
                bindings: TopologyBindings::default(),
            };
            crate::graph::runtime::managed::merge(
                &mut merged,
                ComponentBatch {
                    definition: graph_topology,
                    bindings: TopologyBindings::default(),
                },
            )?;
            desired.topology = merged.definition;
        }
        let owners: Vec<_> = self
            .pending_bindings
            .iter()
            .chain(&local_binding_owners)
            .cloned()
            .collect();
        let resources = self.resource_claims();
        let checked: Result<_> = async move {
            let mut resources = resources?;
            for (index, left) in owners.iter().enumerate() {
                let left = left.lock().await?;
                let left = left
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("component batch was already submitted"))?;
                resources.extend(
                    left.bindings
                        .resources
                        .iter()
                        .map(|(id, handle)| (id.clone(), handle.claims().to_vec())),
                );
                for right in &owners[..index] {
                    let right = right.lock().await?;
                    let right = right
                        .as_ref()
                        .ok_or_else(|| anyhow::anyhow!("component batch was already submitted"))?;
                    left.bindings.validate_merge(&right.bindings)?;
                }
            }
            Ok(resources)
        }
        .await;
        // Check point 1 (5.5) for the requests that write the stored state
        // as a whole or by entry; a compiled definition was matched when it
        // was prepared, and process-local batches bind their objects at
        // creation.
        let checked = checked.and_then(|resources| {
            if matched {
                self.check_configuration_with_resources(&desired, &resources)
            } else {
                Ok(())
            }
        });
        let prepared = checked.and_then(|()| self.normalize_desired(desired));
        let desired = match prepared {
            Ok(desired) => desired,
            Err(error) => {
                let mut cleanup = Vec::new();
                for owner in &local_binding_owners {
                    if let Err(failure) = owner.cleanup().await {
                        cleanup.push(failure.into());
                    }
                }
                if !cleanup.is_empty() {
                    return Err(error.context(OperationFailures::new(
                        "rejected batch cleanup failed",
                        cleanup,
                    )));
                }
                return Err(error);
            }
        };
        let creation = AcceptedComponentCreation {
            components,
            allocations: ids.finish()?,
            request_digest,
        };
        self.pending_bindings.extend(local_binding_owners);
        let proposed = desired.clone();
        // Deleting a component erases everything it holds; a child
        // instance erases the isolated components it ran.
        let deleted: BTreeSet<ComponentId> = self
            .current
            .desired
            .topology
            .components
            .iter()
            .map(|node| node.descriptor.id())
            .filter(|id| {
                crate::management::isolation::group_of(&self.current.desired, id).is_none()
                    && !proposed
                        .topology
                        .components
                        .iter()
                        .any(|node| node.descriptor.id() == *id)
            })
            .cloned()
            .collect();
        let result = self
            .commit_prepared(
                expected,
                request,
                desired,
                Some(creation),
                directives,
                owner,
                &given,
            )
            .await;
        if result.is_ok()
            || !self.confirmed.load(Ordering::Acquire)
            || self.current.desired == proposed
        {
            self.erased.retain(|id| !deleted.contains(id));
            self.pending_deprovision.extend(deleted);
            if !self.confirmed.load(Ordering::Acquire) {
                self.pending_cleanup_target = Some(proposed.clone());
            }
        }
        if result.is_err()
            && self.confirmed.load(Ordering::Acquire)
            && self.current.desired != proposed
        {
            for owner in std::mem::take(&mut self.pending_bindings) {
                owner.cleanup().await?;
            }
        }
        result
    }

    /// The whole state `desired` becomes with the components a request adds:
    /// a merge of their entries (7.1), so that they may name what the
    /// instance has, with IDs from `ids`. An added component is new: a name
    /// `desired` already has is refused.
    fn compile_additions(
        &self,
        additions: &[NewComponentDefinition],
        desired: &DesiredInstance,
        control: &GraphControl,
        ids: &mut ComponentIds,
    ) -> Result<DesiredInstance> {
        let taken: BTreeSet<_> = super::super::declarations::identities(desired)
            .into_iter()
            .map(|identity| identity.name)
            .collect();
        let mut definition = crate::definition::GraphDefinition::new();
        let mut issues = Vec::new();
        for NewComponentDefinition::Component(component) in additions {
            if let Some(id) = &component.entry.id {
                if !control.allows_external_component_ids() {
                    return Err(GraphError::ExternalComponentId {
                        component: id.clone(),
                    }
                    .into());
                }
            }
            let location = format!("{}.{}", component.section.key(), component.name);
            let name = component.name.to_string();
            if taken.contains(&component.name) {
                issues.push(crate::definition::DefinitionIssue::new(
                    location,
                    format!("the instance already has a component named `{name}`; an addition is a new component"),
                ));
            } else if definition.components().any(|(_, each, _)| each == &name) {
                issues.push(crate::definition::DefinitionIssue::new(
                    location,
                    format!("the request adds two components named `{name}`"),
                ));
            } else {
                definition
                    .section_mut(component.section)
                    .insert(name, component.entry.clone());
            }
        }
        if !issues.is_empty() {
            return Err(crate::definition::DefinitionError { issues }.into());
        }
        // A partial edit is a merge of its entries (7.1); the whole state it
        // gives is matched when the request is accepted (5.5).
        self.compile_definition(&definition, desired, true, control, ids, None)
    }

    /// Check point 1 (5.5): the whole proposed state against what this
    /// process provides, with the plugin's own rules for what it adds or
    /// updates.
    pub(super) fn check_configuration(&self, desired: &DesiredInstance) -> Result<()> {
        let resources = self.resource_claims()?;
        self.check_configuration_with_resources(desired, &resources)
    }

    fn check_configuration_with_resources(
        &self,
        desired: &DesiredInstance,
        resources: &BTreeMap<crate::graph::ResourceId, Vec<drasi_contracts::Claim>>,
    ) -> Result<()> {
        let host = self.host_facts();
        let context =
            crate::definition::CheckContext::new(&self.factories, &self.temporary.providers, &host)
                .with_current(&self.current.desired)
                .with_declarations(&self.declarations)
                .with_resources(resources);
        crate::definition::check_configuration(desired, &context)?;
        Ok(())
    }

    pub(super) fn resource_claims(
        &self,
    ) -> Result<BTreeMap<crate::graph::ResourceId, Vec<drasi_contracts::Claim>>> {
        let current = self.runtime.control()?.registry_snapshot();
        Ok(current
            .desired
            .resources
            .keys()
            .filter_map(|id| {
                current
                    .resource(id)
                    .ok()
                    .map(|handle| (id.clone(), handle.claims().to_vec()))
            })
            .collect())
    }

    pub(super) fn normalize_desired(&self, desired: DesiredInstance) -> Result<DesiredInstance> {
        let mut desired = normalize_for_store(desired, self.guarantees)?;
        let publication = self.runtime.control()?.registry_snapshot();
        let identities: BTreeSet<_> = super::super::declarations::identities(&desired)
            .into_iter()
            .map(|node| node.id)
            .collect();
        for node in &desired.topology.components {
            let ComponentConstruction::Factory(spec) = &node.construction else {
                continue;
            };
            if !publication.has_query_authoring(spec) {
                continue;
            }
            if !spec
                .configuration
                .contains_key(crate::graph::QUERY_DECLARATION_FIELD)
            {
                continue;
            }
            let Some(Ok(config)) = publication.authored_query_configuration(spec) else {
                continue;
            };
            for input in &config.inputs {
                let id = &input.component;
                if !identities.contains(id) {
                    continue;
                }
                let Some(producer) = publication.desired.component_by_id(id) else {
                    continue;
                };
                if !producer
                    .descriptor
                    .ports()
                    .iter()
                    .any(|port| port.direction() == PortDirection::Output)
                {
                    continue;
                }
                if desired
                    .topology
                    .components
                    .iter()
                    .find(|node| node.descriptor.id() == id)
                    .is_some_and(|node| node.descriptor != producer.descriptor)
                {
                    continue;
                }
                let pending = PipelineBuilder::pending_graph_endpoint(&config.id, id)?;
                let explicit = input.port.clone();
                for edge in desired
                    .topology
                    .relationships
                    .iter_mut()
                    .chain(&mut desired.topology.boundary_relationships)
                {
                    if edge.definition.from == pending
                        && edge.definition.to.component == *node.descriptor.id()
                    {
                        edge.definition.from =
                            publication.output_endpoint(id, explicit.as_ref())?;
                    }
                }
            }
        }
        normalize_for_store(desired, self.guarantees)
    }

    fn graph_projection(&self, mut target: DesiredTopology) -> Result<DesiredTopology> {
        // What a component waits for is kept in its configuration record,
        // never in the stored topology.
        target.awaiting.clear();
        let previous = &self.current.desired.topology;
        let generated: BTreeSet<_> =
            self.applied
                .components
                .iter()
                .filter(|node| {
                    !previous.components.iter().any(|graph_topology| {
                        graph_topology.descriptor.id() == node.descriptor.id()
                    })
                })
                .map(|node| node.descriptor.id().clone())
                .collect();
        target
            .components
            .retain(|node| !generated.contains(node.descriptor.id()));
        let graph_topology: BTreeSet<_> = target
            .components
            .iter()
            .map(|node| node.descriptor.id().clone())
            .collect();
        for relationships in [&mut target.relationships, &mut target.boundary_relationships] {
            relationships.retain(|edge| {
                graph_topology.contains(&edge.definition.to.component)
                    || previous
                        .relationships
                        .iter()
                        .chain(&previous.boundary_relationships)
                        .any(|prior| prior.definition == edge.definition)
            });
        }
        target
            .subscriptions
            .retain(|(_, subscriber)| graph_topology.contains(subscriber));
        target
            .control_connections
            .retain(|(_, subscriber)| graph_topology.contains(subscriber));
        target
            .component_resources
            .retain(|id, _| graph_topology.contains(id));
        target
            .component_plugins
            .retain(|id, _| graph_topology.contains(id));
        target
            .readiness_required
            .retain(|id| graph_topology.contains(id));
        target
            .recovery_requirements
            .retain(|requirement| graph_topology.contains(&requirement.subscriber));
        let mut resources: BTreeSet<_> = previous
            .resources
            .iter()
            .map(|resource| resource.id.clone())
            .collect();
        for node in &target.components {
            if let ComponentConstruction::Factory(spec) = &node.construction {
                resources.extend(spec.dependencies.values().flatten().cloned());
                resources.extend(
                    spec.configuration
                        .values()
                        .flat_map(ConfigurationValue::resources)
                        .cloned(),
                );
            }
        }
        for edge in target
            .relationships
            .iter()
            .chain(&target.boundary_relationships)
        {
            resources.extend(edge.pipe.resource_dependencies().into_keys());
        }
        resources.extend(target.component_resources.values().flatten().cloned());
        target.include_resource_dependencies(&mut resources);
        let control = self.runtime.control()?;
        let infrastructure = self
            .runtime
            .infrastructure_resources(&control.registry_snapshot(), &BTreeSet::new())?;
        resources.retain(|id| !infrastructure.contains(id));
        target
            .resources
            .retain(|resource| resources.contains(&resource.id));
        target
            .resource_configurations
            .retain(|id, _| resources.contains(id));
        target
            .resource_dependencies
            .retain(|id, _| resources.contains(id));
        Ok(target)
    }

    /// Assembles each query declaration into a process-local component batch
    /// of this request. Names resolve to the instance's components, the
    /// request's other components and the queries themselves; a name that
    /// resolves to none of them waits for a later declaration.
    async fn prepare_queries(
        &mut self,
        queries: Vec<crate::config::QueryConfig>,
        ids: &mut ComponentIds,
        control: &GraphControl,
        graph_definition: &mut ComponentBatch,
        owners: &mut Vec<Arc<crate::graph::instance::PendingComponents>>,
    ) -> Result<()> {
        use crate::graph::runtime::managed::QueryInputDeclaration;
        if queries.is_empty() {
            return Ok(());
        }
        let factory = self
            .runtime
            .query_factory()
            .ok_or(QueryFactoryNotRegistered)?;
        let mut assigned = Vec::new();
        for query in queries {
            query.validate_declarations()?;
            let id = ids.allocate_requested(query.id.clone())?;
            assigned.push(query.with_assigned_id(id));
        }
        let factories = self.effective_factories().await?;
        let mut names: BTreeMap<_, _> =
            super::super::declarations::identities(&self.current.desired)
                .into_iter()
                .map(|identity| (identity.name, identity.id))
                .collect();
        let mut declared = BTreeMap::new();
        for component in &graph_definition.definition.components {
            names.insert(component.name.clone(), component.descriptor.id().clone());
            declared.insert(
                component.descriptor.id().clone(),
                QueryInputDeclaration::from_component(component, &factories),
            );
        }
        for query in &assigned {
            names.insert(query.name.clone(), query.id.clone());
            declared.insert(
                query.id.clone(),
                QueryInputDeclaration::query(&factory, &query.id)?,
            );
        }
        let bind = |reference: &mut crate::config::ComponentReference| {
            if let Some(id) = reference.as_name().and_then(|name| names.get(name)) {
                *reference = crate::config::ComponentReference::by_id(id.clone());
            }
        };
        for mut query in assigned {
            for input in &mut query.inputs {
                bind(&mut input.component);
            }
            if let Some(provider) = &mut query.bootstrap_provider {
                bind(provider);
            }
            let batch = self
                .runtime
                .query_batch_with_context(&query, Some(&declared), Some(&mut *ids))
                .await?;
            let (definition, owner) = self.prepare_bound_batch(batch, ids, control, true).await?;
            crate::graph::runtime::managed::merge(
                graph_definition,
                ComponentBatch {
                    definition,
                    bindings: TopologyBindings::default(),
                },
            )?;
            owners.push(owner);
        }
        Ok(())
    }

    async fn prepare_bound_batch(
        &mut self,
        batch: ComponentBatch,
        ids: &mut ComponentIds,
        control: &GraphControl,
        scoped: bool,
    ) -> Result<(
        DesiredTopology,
        Arc<crate::graph::instance::PendingComponents>,
    )> {
        let owner = self.graph.retain(batch, Some(control.clone()));
        let definition = self
            .prepare_existing_batch(owner.clone(), ids, control, scoped)
            .await?;
        Ok((definition, owner))
    }

    async fn prepare_existing_batch(
        &mut self,
        owner: Arc<crate::graph::instance::PendingComponents>,
        ids: &mut ComponentIds,
        control: &GraphControl,
        scoped: bool,
    ) -> Result<DesiredTopology> {
        owner.attach_control(control.clone());
        let mut value = owner.lock().await?;
        let batch = value
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("component batch was already submitted"))?;
        let validation: Result<()> = async {
            anyhow::ensure!(batch.definition.graph_id == crate::graph::instance::components::INSTANCE_GRAPH_ID,
                "component definition does not belong to this instance graph");
            batch.definition.validate_structure()?;
            if scoped {
                anyhow::ensure!(batch.bindings.components.is_empty()
                    && batch.definition.components.iter().all(|node| matches!(node.construction, ComponentConstruction::Factory(_))),
                    "owned scoped creation requires upfront factory declarations; eager component objects must use the opted-in add API");
            } else {
                for node in &mut batch.definition.components {
                    if let ComponentConstruction::External { binding } = &mut node.construction {
                        let object = batch.bindings.components.remove(binding)
                            .ok_or_else(|| anyhow::anyhow!("opaque component {} has no supplied object", node.descriptor.id()))?;
                        anyhow::ensure!(object.descriptor() == &node.descriptor, "opaque object descriptor differs from its declaration");
                        let assigned = crate::graph::BindingToken::generate();
                        batch.bindings.components.insert(assigned.clone(), object);
                        *binding = assigned;
                    }
                }
            }
            anyhow::ensure!(!self.guarantees.requires_reconstructible
                || batch.bindings.components.is_empty() && batch.bindings.resources.is_empty()
                    && batch.bindings.resource_constructors.is_empty() && batch.bindings.pipes.is_empty(),
                "process-local bindings are not persistently reconstructible");
            for node in &batch.definition.components {
                let id = node.descriptor.id();
                control.check_new_component(id, &node.name, scoped)?;
                if scoped { ids.require_owned(id)?; }
                else { ids.allocate_requested(Some(id.clone()))?; }
            }
            self.runtime.bind_query_input_subscriptions(batch)?;
            let current = control.registry_snapshot();
            let existing = current.desired.resources.keys().filter_map(|id| {
                current.resource(id).ok().map(|handle| (id.clone(), handle))
            }).collect();
            crate::graph::runtime::managed::check_merge(
                current.desired.select(GraphSelection::All)?,
                existing, &batch.definition, &batch.bindings.resources,
            )?;
            let mut shared = BTreeSet::new();
            let infrastructure = self.runtime.infrastructure_resources(&current, &BTreeSet::new())?;
            for resource in &batch.definition.resources {
                if self.current.desired.topology.resources.iter().any(|existing| existing.id == resource.id) {
                    continue;
                }
                if let Some(existing) = current.desired.resources.get(&resource.id) {
                    let same = batch.bindings.resources.get(&resource.id)
                        .is_some_and(|supplied| current.resource(&resource.id).is_ok_and(|actual| actual.same_shared_instance(supplied)));
                    anyhow::ensure!(existing == resource && same, "resource {} conflicts with the instance's binding", resource.id);
                    if infrastructure.contains(&resource.id) {
                        shared.insert(resource.id.clone());
                    }
                }
            }
            batch.definition.resources.retain(|resource| !shared.contains(&resource.id));
            batch.definition.resource_dependencies.retain(|id, _| !shared.contains(id));
            batch.definition.resource_configurations.retain(|id, _| !shared.contains(id));
            batch.bindings.resources.retain(|id, _| !shared.contains(id));
            batch.bindings.resource_constructors.retain(|id, _| !shared.contains(id));
            batch.definition.subscriptions.extend(std::mem::take(&mut batch.bindings.subscriptions));
            batch.definition.readiness_required.extend(std::mem::take(&mut batch.bindings.readiness_required));
            canonical_graph(&mut batch.definition);
            Ok(())
        }.await;
        let definition = batch.definition.clone();
        drop(value);
        if let Err(error) = validation {
            return Err(
                crate::graph::instance::reject_components(owner, error.into())
                    .await
                    .into(),
            );
        }
        Ok(definition)
    }
}
