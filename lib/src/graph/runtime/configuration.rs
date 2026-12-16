// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Configuration-owner operations: renames, query updates and removals.

use super::*;

impl Runtime {
    pub(crate) fn attach_configuration_owner(
        &self,
        owner: Weak<OnceLock<crate::management::Management>>,
    ) -> anyhow::Result<()> {
        self.configuration_owner
            .set(owner)
            .map_err(|_| anyhow::anyhow!("configuration owner already attached"))
    }

    pub(super) fn configuration_owner(
        &self,
    ) -> anyhow::Result<Arc<OnceLock<crate::management::Management>>> {
        self.configuration_owner
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| anyhow::anyhow!("configuration owner is unavailable"))
    }

    pub(crate) async fn rename_owned(
        &self,
        id: ComponentId,
        name: ComponentName,
    ) -> anyhow::Result<()> {
        let generation = self.control()?.component_handle_by_id(&id)?.generation();
        self.rename_owned_at(id, generation, name).await
    }

    pub(super) async fn rename_owned_at(
        &self,
        id: ComponentId,
        generation: ComponentGeneration,
        name: ComponentName,
    ) -> anyhow::Result<()> {
        let owner = self.configuration_owner()?;
        let owner = owner
            .get()
            .ok_or_else(|| anyhow::anyhow!("configuration owner is not initialized"))?;
        let receipt = owner
            .accept_auto(crate::management::AuthoringOperation::Edit {
                generations: BTreeMap::from([(id.clone(), generation)]),
                replay: None,
                edit: Box::new(move |desired| {
                    if let Some(record) = desired
                        .topology
                        .components
                        .iter_mut()
                        .find(|record| record.descriptor.id() == &id)
                    {
                        record.name = name;
                    } else {
                        anyhow::bail!("component {id} is not owned by this configuration");
                    }
                    Ok(())
                }),
            })
            .await?;
        let status = owner.wait_applied(receipt.revision).await?;
        anyhow::ensure!(
            status.error.is_none(),
            "rename reconciliation failed: {:?}",
            status.error
        );
        Ok(())
    }

    pub(super) async fn update_owned_query(
        &self,
        id: &ComponentId,
        config: QueryConfig,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            &config.id == id,
            "replacement query ID does not match '{id}'"
        );
        let publication = self.control()?.registry_snapshot();
        let current = self.graph_query_configuration_at(&publication, id)?;
        anyhow::ensure!(
            current.name == config.name,
            "use rename_component to change a component name"
        );
        let id = id.clone();
        let generation = self.control()?.component_handle_by_id(&id)?.generation();
        let owner = self.configuration_owner()?;
        let owner = owner
            .get()
            .ok_or_else(|| anyhow::anyhow!("configuration owner is unavailable"))?;
        let mut bound = config.clone();
        super::query_assembly::bind_inputs(&mut bound, &publication);
        let operation = if bound.clone().into_settings() == current.clone().into_settings() {
            // Unchanged settings reconstruct nothing; a different auto-start
            // changes only the lifecycle policy of the query and its helpers.
            if bound.auto_start == current.auto_start {
                return Ok(());
            }
            let members: BTreeSet<_> = super::graph_query::query_members(&publication, &id)
                .into_keys()
                .collect();
            let auto_start = bound.auto_start;
            crate::management::AuthoringOperation::Edit {
                generations: BTreeMap::from([(id.clone(), generation)]),
                replay: None,
                edit: Box::new(move |desired| {
                    for node in &mut desired.topology.components {
                        if members.contains(node.descriptor.id()) {
                            node.lifecycle.auto_start = auto_start;
                        }
                    }
                    Ok(())
                }),
            }
        } else {
            crate::management::AuthoringOperation::QueryUpdate {
                id,
                generation,
                configuration: config,
            }
        };
        let receipt = owner.accept_auto(operation).await?;
        let status = owner.wait_applied(receipt.revision).await?;
        anyhow::ensure!(
            status.error.is_none(),
            "query replacement failed: {:?}",
            status.error
        );
        owner.wait_updates(&receipt.updates()?).await?;
        Ok(())
    }

    /// Route accepted removal to the actual cleanup owner without releasing it early.
    pub(crate) async fn prepare_owned_resource_deletion(
        &self,
        components: &BTreeSet<ComponentId>,
    ) -> anyhow::Result<BTreeSet<ComponentId>> {
        if components.is_empty() {
            return Ok(BTreeSet::new());
        }
        let publication = self.control()?.registry_snapshot();
        let queries = self.query_declarations_at(&publication)?;
        let mut erased = BTreeSet::new();
        for id in components {
            if queries.get(id).is_some_and(|declaration| {
                declaration.failure.is_some() || !declaration.waiting.is_empty()
            }) {
                // Failed or unresolved authoring has not allocated query-owned state.
            } else {
                erased.insert(id.clone());
            }
        }
        Ok(erased)
    }

    /// Remove one source, query or reaction through the configuration owner.
    /// A retry with the same request ID and options returns the original receipt,
    /// even after the component is gone.
    pub(crate) async fn remove_requested(
        &self,
        id: &ComponentId,
        removal: crate::management::ComponentRemoval,
    ) -> anyhow::Result<crate::management::AcceptanceReceipt> {
        let crate::management::ComponentRemoval {
            request_id,
            expected_revision,
        } = removal;
        let replay = serde_json::to_vec(&("remove-component", id))?;
        if let Some(request) = &request_id {
            let owner = self.configuration_owner()?;
            let owner = owner
                .get()
                .ok_or_else(|| anyhow::anyhow!("configuration owner is unavailable"))?;
            if owner.receipt(request.clone()).await?.is_some() {
                let receipt = owner
                    .accept_with(
                        expected_revision,
                        Some(request.clone()),
                        crate::management::AuthoringOperation::Edit {
                            generations: BTreeMap::new(),
                            edit: Box::new(|_| Ok(())),
                            replay: Some(replay),
                        },
                    )
                    .await?;
                let status = owner.wait_applied(receipt.revision).await?;
                anyhow::ensure!(
                    status.error.is_none() && status.resource_errors.is_empty(),
                    "component removal is incomplete: {status:?}"
                );
                return Ok(receipt);
            }
        }
        let kind = {
            let publication = self.control()?.registry_snapshot();
            publication
                .desired
                .nodes
                .iter()
                .find(|node| node.descriptor.id() == id)
                .and_then(|node| Self::public_component_kind(&publication.desired, node))
                .ok_or_else(|| crate::error::ComponentNotFoundError::new("component", id.clone()))?
        };
        self.remove_owned_with(id, kind, request_id, expected_revision, Some(replay))
            .await
    }

    pub(super) async fn remove_owned(&self, id: &ComponentId, kind: &str) -> anyhow::Result<()> {
        self.remove_owned_with(id, kind, None, None, None)
            .await
            .map(drop)
    }

    async fn remove_owned_with(
        &self,
        id: &ComponentId,
        kind: &str,
        request: Option<String>,
        expected: Option<u64>,
        replay: Option<Vec<u8>>,
    ) -> anyhow::Result<crate::management::AcceptanceReceipt> {
        let control = self.control()?;
        let publication = control.registry_snapshot();
        let Removal {
            members,
            dependents,
        } = self.removal(&publication, id, kind)?;
        let id = id.clone();
        let selected: BTreeSet<_> = members.keys().cloned().collect();
        let owner = self.configuration_owner()?;
        let owner = owner
            .get()
            .ok_or_else(|| anyhow::anyhow!("configuration owner is unavailable"))?;
        anyhow::ensure!(
            dependents.is_empty(),
            "Depended on by: {}",
            dependents
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        );
        let candidates = publication
            .desired
            .select(GraphSelection::Exact(selected.iter().cloned().collect()))?
            .resources;
        let infrastructure = self.infrastructure_resources(&publication, &BTreeSet::new())?;
        let log_key = self.component_log_key(&publication, &id)?;
        let receipt = owner
            .accept_with(
                expected,
                request,
                crate::management::AuthoringOperation::Edit {
                    generations: members,
                    replay,
                    edit: Box::new(move |desired| {
                        let before = desired.topology.components.len();
                        desired
                            .topology
                            .components
                            .retain(|node| !selected.contains(node.descriptor.id()));
                        anyhow::ensure!(
                            before != desired.topology.components.len(),
                            "component {id} is not owned by this configuration"
                        );
                        desired.topology.relationships.retain(|edge| {
                            !selected.contains(&edge.definition.from.component)
                                && !selected.contains(&edge.definition.to.component)
                        });
                        desired.topology.boundary_relationships.retain(|edge| {
                            !selected.contains(&edge.definition.from.component)
                                && !selected.contains(&edge.definition.to.component)
                        });
                        desired.topology.subscriptions.retain(|(from, to)| {
                            !selected.contains(from) && !selected.contains(to)
                        });
                        desired.topology.control_connections.retain(|(from, to)| {
                            !selected.contains(from) && !selected.contains(to)
                        });
                        desired
                            .topology
                            .component_resources
                            .retain(|id, _| !selected.contains(id));
                        desired
                            .topology
                            .component_plugins
                            .retain(|id, _| !selected.contains(id));
                        desired
                            .topology
                            .readiness_required
                            .retain(|id| !selected.contains(id));
                        desired
                            .topology
                            .recovery_requirements
                            .retain(|requirement| !selected.contains(&requirement.subscriber));
                        graph_query::remove_unused_resources(
                            &mut desired.topology,
                            candidates,
                            &infrastructure,
                        )?;
                        Ok(())
                    }),
                },
            )
            .await?;
        let status = owner.wait_applied(receipt.revision).await?;
        anyhow::ensure!(
            status.error.is_none() && status.resource_errors.is_empty(),
            "component removal is incomplete: {status:?}"
        );
        self.logs.remove_component_by_key(&log_key).await?;
        self.notify();
        Ok(receipt)
    }

    /// The components that keep the component `id` from being removed, as
    /// its removal decides under the component's own role.
    pub(crate) fn removal_dependents(
        &self,
        id: &ComponentId,
    ) -> anyhow::Result<BTreeSet<ComponentId>> {
        let publication = self.control()?.registry_snapshot();
        let kind = publication
            .desired
            .nodes
            .iter()
            .find(|node| node.descriptor.id() == id)
            .and_then(|node| Self::public_component_kind(&publication.desired, node))
            .ok_or_else(|| crate::error::ComponentNotFoundError::new("component", id.clone()))?;
        Ok(self.removal(&publication, id, kind)?.dependents)
    }

    /// What removing the component `id` of role `kind` deletes, the
    /// component or a query with its own helpers, and the components outside
    /// it that read it. A host's own component that reads it only loses that
    /// input (4.7), so it is not a dependent.
    fn removal(
        &self,
        publication: &GraphRegistrySnapshot,
        id: &ComponentId,
        kind: &str,
    ) -> anyhow::Result<Removal> {
        let kind = match kind {
            "source" => "source",
            "continuousModel" => "continuousModel",
            "reaction" => "reaction",
            _ => anyhow::bail!("unsupported component kind {kind}"),
        };
        let observed = self.component_observation_at(publication, id, kind)?;
        let members = if Self::is_query_at(publication, id) {
            graph_query::query_members(publication, id)
        } else {
            BTreeMap::from([(id.clone(), observed.generation)])
        };
        let owner = self.configuration_owner()?;
        let owner = owner
            .get()
            .ok_or_else(|| anyhow::anyhow!("configuration owner is unavailable"))?;
        let configuration = owner.configuration()?.desired.configuration;
        let dependents = members
            .keys()
            .flat_map(|member| publication.desired.data_dependents(member))
            .filter(|dependent| !members.contains_key(dependent))
            .filter(|dependent| configuration.owner(dependent).is_none())
            .collect();
        Ok(Removal {
            members,
            dependents,
        })
    }
}

/// What a removal deletes, and the components that keep it from being made.
struct Removal {
    /// The removed components, with their generations.
    members: BTreeMap<ComponentId, ComponentGeneration>,
    /// The components outside `members` that read them.
    dependents: BTreeSet<ComponentId>,
}
