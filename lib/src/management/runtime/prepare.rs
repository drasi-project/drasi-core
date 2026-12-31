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
/// already has, or whose name a component holds that stays: one that is not in the
/// configuration (`current`, or `applied` that the graph has), or that `proposed` has with
/// that name. The name of one that leaves may be taken in the same request, and in a later
/// one while its removal is kept because its clean-up failed (T3). The graph carries that
/// change out when the component has left.
fn check_compiled_component(
    control: &GraphControl,
    current: &DesiredInstance,
    applied: &DesiredTopology,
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
        let configured = current.topology.components.iter();
        let managed = configured
            .chain(&applied.components)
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

/// Refuses the ID of an accepted request for a request in the other mode: it is another one.
pub(super) fn has_the_mode(receipt: &AcceptanceReceipt, mode: RequestMode) -> Result<()> {
    let change = receipt.change.as_ref();
    anyhow::ensure!(
        change.is_none_or(|change| change.mode == mode.change_mode()),
        ManagementError::RequestConflict
    );
    Ok(())
}

impl Driver {
    /// Accepts `operation` against the revision `expected`, or refuses it. The object that a
    /// request brings has one way out: at the end, when no component of the configuration has
    /// it, it is released, whatever the answer is and before the answer is given.
    pub(super) async fn accept(
        &mut self,
        expected: u64,
        request: String,
        operation: AuthoringOperation,
        mode: RequestMode,
    ) -> Result<AcceptanceReceipt> {
        if let AuthoringOperation::Definition(definition) = &operation {
            if let Some(object) = definition.object() {
                self.basis.take_object(object)?;
            }
        }
        let accepted = self
            .accept_operation(expected, request, operation, mode)
            .await;
        self.release_objects();
        accepted
    }

    async fn accept_operation(
        &mut self,
        expected: u64,
        request: String,
        operation: AuthoringOperation,
        mode: RequestMode,
    ) -> Result<AcceptanceReceipt> {
        anyhow::ensure!(
            !self.shutdown.load(Ordering::Acquire),
            ManagementError::Closed
        );
        let prior = self.store.receipt(&request).await?;
        if let Some(receipt) = &prior {
            has_the_mode(receipt, mode)?;
        }
        anyhow::ensure!(
            mode.all_or_nothing.is_none() || matches!(operation, AuthoringOperation::Definition(_)),
            "only a definition can be an all-or-nothing change"
        );
        let control = self.basis.graph.get().await?.control();
        let mut ids = ComponentIds::for_request(
            control.allows_external_component_ids(),
            prior
                .as_ref()
                .map(prior_creation)
                .transpose()?
                .map(|record| record.allocations.clone()),
        );
        let mut directives = Vec::new();
        let mut compiled = false;
        // Whether the request writes the stored state as a whole or by
        // entry, and so is matched at check point 1 here (5.5).
        let mut matched = false;
        let mut owner = None;
        let mut ends_the_keeping = false;
        let (input, request_digest) = match operation {
            AuthoringOperation::Directed {
                input,
                directives: requested,
            } => {
                matched = true;
                let request_digest = digest(b"directed\0", &(&input, &requested))?;
                if let Some(receipt) = &prior {
                    anyhow::ensure!(
                        prior_creation(receipt)?.request_digest == request_digest,
                        ManagementError::RequestConflict
                    );
                    return Ok(receipt.clone());
                }
                directives = requested;
                (input, request_digest)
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
                ends_the_keeping = match self.basis.ends_the_keeping(&request, mode) {
                    // The open change is the answer then: no definition is taken now, with
                    // the word or without it.
                    Err(_) if self.basis.current.open_change().is_some() => true,
                    ends => ends?,
                };
                let prepared = self
                    .basis
                    .prepare_definition(&request, &mut ids, &control, mode)?;
                compiled = true;
                owner = request.owner().map(str::to_owned);
                directives = prepared.directives;
                (
                    ConfigurationRequest {
                        desired: Some(prepared.desired),
                        additions: Vec::new(),
                    },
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
                let mut desired = self.basis.current.desired.clone();
                edit(&mut desired)?;
                desired.configuration.retain_known(&desired.topology);
                // A host's own components follow the author's edit: an
                // input from a component it removes is dropped (4.7).
                if !crate::management::hosted::owned(&self.basis.current.desired).is_empty() {
                    let authored = crate::management::hosted::authored(&desired);
                    desired = self.basis.rehost(
                        &self.basis.current.desired,
                        authored,
                        &control,
                        &mut ids,
                    )?;
                }
                let input = ConfigurationRequest {
                    desired: Some(desired),
                    additions: Vec::new(),
                };
                let request_digest = match replay {
                    Some(replay) => replay,
                    None => digest(b"edit\0", &input)?,
                };
                (input, request_digest)
            }
        };
        if !self.confirmed.load(Ordering::Acquire) {
            self.refresh_committed().await?;
        }
        if expected != self.basis.current.revision {
            return Err(ManagementError::RevisionConflict {
                expected,
                actual: self.basis.current.revision,
            }
            .into());
        }
        let existing: BTreeSet<_> =
            super::super::declarations::identities(&self.basis.current.desired)
                .into_iter()
                .map(|component| component.id)
                .collect();
        let mut desired = input
            .desired
            .unwrap_or_else(|| self.basis.current.desired.clone());
        let mut components = Vec::new();
        // While a change is open the graph has the components from before it, so it does not
        // say which of `desired` are new. The request is refused anyway.
        let is_open = self.basis.current.open_change().is_some();
        for component in super::super::declarations::identities(&desired) {
            if !existing.contains(&component.id) {
                // A compiled definition's new components have the IDs its
                // compile allocated in this request.
                let assigned = compiled && ids.require_owned(&component.id).is_ok();
                if compiled && !is_open {
                    check_compiled_component(
                        &control,
                        &self.basis.current.desired,
                        &self.basis.applied,
                        &desired,
                        &component.id,
                        &component.name,
                    )?;
                } else if !is_open {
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
            let merged =
                self.basis
                    .compile_additions(&input.additions, &desired, &control, &mut ids)?;
            let before: BTreeSet<_> = super::super::declarations::identities(&desired)
                .into_iter()
                .map(|identity| identity.id)
                .collect();
            for component in super::super::declarations::identities(&merged) {
                if !before.contains(&component.id) {
                    if !is_open {
                        control.check_new_component(&component.id, &component.name, true)?;
                    }
                    components.push(AcceptedComponentIdentity {
                        id: component.id,
                        name: component.name,
                    });
                }
            }
            desired = merged;
        }
        // Check point 1 (5.5) for the requests that write the stored state
        // as a whole or by entry; a compiled definition was matched when it
        // was prepared.
        if matched {
            self.basis.check_configuration(&desired)?;
        }
        let desired = normalize_for_store(desired, self.basis.keeps())?;
        let creation = AcceptedComponentCreation {
            components,
            allocations: ids.finish()?,
            request_digest,
        };
        let proposed = desired.clone();
        // Deleting a component erases everything it holds; a child
        // instance erases the isolated components it ran.
        let deleted: BTreeSet<ComponentId> = self
            .basis
            .current
            .desired
            .topology
            .components
            .iter()
            .map(|node| node.descriptor.id())
            .filter(|id| {
                crate::management::isolation::group_of(&self.basis.current.desired, id).is_none()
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
                Proposal {
                    desired,
                    creation: Some(creation),
                    directives,
                    owner,
                    mode,
                    stores_values: false,
                    ends_the_keeping,
                },
            )
            .await;
        // What an all-or-nothing change deletes is erased after it is applied.
        if mode.all_or_nothing.is_none()
            && (result.is_ok()
                || !self.confirmed.load(Ordering::Acquire)
                || self.basis.current.desired == proposed)
        {
            self.erased.retain(|id| !deleted.contains(id));
            self.pending_deprovision.extend(deleted);
            if !self.confirmed.load(Ordering::Acquire) {
                self.pending_cleanup_target = Some(proposed.clone());
            }
        }
        result
    }
}

impl Basis {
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
        let host = self.host_facts();
        let context = crate::definition::CheckContext::new(
            &self.component_types,
            &self.temporary.providers,
            &host,
        )
        .with_current(&self.current.desired);
        crate::definition::check_configuration(desired, &context)?;
        Ok(())
    }
}
