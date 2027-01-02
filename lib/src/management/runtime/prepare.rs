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

/// Refuses a new component of a compiled definition whose ID or name a component of the graph
/// has that stays: one that is not of the configuration (`current`, or `ours` that the graph can
/// have), or that `proposed` has with that name. One that leaves, or goes back with its change,
/// may be named in the same request, and in a later one while it is still there (T1, T3). The
/// graph carries that change out when the component has left.
fn check_compiled_component(
    control: &GraphControl,
    current: &DesiredInstance,
    ours: &DesiredTopology,
    proposed: &DesiredInstance,
    id: &ComponentId,
    name: &ComponentName,
) -> Result<()> {
    let publication = control.registry_snapshot();
    let is_ours = |id: &ComponentId| current.topology.has_component(id) || ours.has_component(id);
    anyhow::ensure!(
        publication.desired.component_by_id(id).is_none() || is_ours(id),
        "the graph already has a component {id}"
    );
    let holder = publication.desired.component_by_name(name);
    let holder = holder.map(|node| node.descriptor.id());
    if let Some(holder) = holder.filter(|holder| *holder != id) {
        let mut proposed = proposed.topology.components.iter();
        let stays = proposed.any(|it| it.descriptor.id() == holder && &it.name == name);
        anyhow::ensure!(
            is_ours(holder) && !stays,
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
        let directives;
        let mut compiled = false;
        // Whether the request writes the stored state as a whole or by
        // entry, and so is matched at check point 1 here (5.5).
        let mut matched = false;
        let mut owner = None;
        let mut at_once = None;
        let mut ends_the_keeping = false;
        let (input, request_digest) = match operation {
            AuthoringOperation::Directed {
                input,
                directives: requested,
                at_once: cut,
            } => {
                matched = true;
                at_once = Some(cut);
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
                    },
                    request_digest,
                )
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
        let desired = input
            .desired
            .unwrap_or_else(|| self.basis.current.desired.clone());
        let mut components = Vec::new();
        // While a change is open the graph has the components from before it, so it does not
        // say which of `desired` are new. The request is refused anyway.
        let is_open = self.basis.current.open_change().is_some();
        let ours = self.what_the_graph_can_have();
        for component in super::super::declarations::identities(&desired) {
            if !existing.contains(&component.id) {
                // A compiled definition's new components have the IDs its
                // compile allocated in this request.
                let assigned = compiled && ids.require_owned(&component.id).is_ok();
                if compiled && !is_open {
                    check_compiled_component(
                        &control,
                        &self.basis.current.desired,
                        &ours,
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
        self.commit_prepared(
            expected,
            request,
            Proposal {
                desired,
                creation: Some(creation),
                directives,
                owner,
                mode,
                at_once,
                stores_values: false,
                ends_the_keeping,
            },
        )
        .await
    }
}

impl Basis {
    /// Check point 1 (5.5): the whole proposed state against what this
    /// process provides, with the plugin's own rules for what it adds or
    /// updates.
    pub(super) fn check_configuration(&self, desired: &DesiredInstance) -> Result<()> {
        let host = self.host_facts();
        crate::definition::check_configuration(desired, &self.check_context(&host))?;
        Ok(())
    }
}
