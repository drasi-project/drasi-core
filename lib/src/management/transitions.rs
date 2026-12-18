// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::collections::BTreeSet;

use crate::graph::{
    ComponentConstruction, ComponentId, ConfigurationValue, DesiredTopology, ResourceId,
};

/// A definite pre-acceptance refusal, not an uncertain configuration commit.
#[derive(Debug, Clone, thiserror::Error)]
#[error("recovery configuration cannot change without verified drain or explicit retirement")]
pub struct RecoveryTransitionRequired {
    resources: BTreeSet<ResourceId>,
    components: BTreeSet<ComponentId>,
}

impl RecoveryTransitionRequired {
    pub(super) fn resources(&self) -> &BTreeSet<ResourceId> {
        &self.resources
    }

    pub(super) fn components(&self) -> &BTreeSet<ComponentId> {
        &self.components
    }
}

/// The removal authorization a request's `retire` directive gives (7.5): the
/// recovery domains the request changes, retired at the revision it was
/// computed against. The directive is recorded in the request's journaled
/// change and receipt; it is one-time, so a later request grants itself no
/// permission by carrying the state forward. Every resource and component
/// of the domain must be removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RecoveryRetirementAuthorization {
    /// The configuration revision the authorization applies to.
    pub(super) from_revision: u64,
    /// The caller accepts losing the domain's pending obligations.
    pub(super) allow_data_loss: bool,
    /// Every resource of the protected recovery domain.
    pub(super) resources: BTreeSet<ResourceId>,
    /// Every component that uses the domain.
    pub(super) components: BTreeSet<ComponentId>,
}

impl RecoveryRetirementAuthorization {
    /// The authorization of a `retire` directive for the domains `required`
    /// names, at revision `revision`.
    pub(super) fn retire(revision: u64, required: &RecoveryTransitionRequired) -> Self {
        Self {
            from_revision: revision,
            allow_data_loss: true,
            resources: required.resources.clone(),
            components: required.components.clone(),
        }
    }

    pub(super) fn validate_removed(&self, desired: &DesiredTopology) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.allow_data_loss && !self.resources.is_empty(),
            "retirement requires explicit data-loss authorization and a nonempty resource set"
        );
        anyhow::ensure!(
            desired
                .resources
                .iter()
                .all(|resource| !self.resources.contains(&resource.id))
                && desired
                    .components
                    .iter()
                    .all(|node| !self.components.contains(node.descriptor.id())),
            "loss authorization only permits complete domain removal, not in-place reuse"
        );
        Ok(())
    }

    pub(super) fn validate_transition(
        &self,
        persistent: bool,
        revision: u64,
        previous: &DesiredTopology,
        required: Option<&RecoveryTransitionRequired>,
    ) -> anyhow::Result<()> {
        let refusal = required
            .cloned()
            .unwrap_or_else(|| RecoveryTransitionRequired {
                resources: self.resources.clone(),
                components: self.components.clone(),
            });
        let result = (|| {
            anyhow::ensure!(
                persistent,
                "loss-authorized retirement requires durable configuration storage"
            );
            let required = required.ok_or_else(|| {
                anyhow::anyhow!("retirement authorization requires a protected domain removal")
            })?;
            anyhow::ensure!(
                self.from_revision == revision,
                "retirement authorization belongs to a different configuration revision"
            );
            anyhow::ensure!(self.resources == required.resources && self.components == required.components,
            "retirement must explicitly name every resource and component in the changed recovery domains");
            anyhow::ensure!(
                self.resources
                    .iter()
                    .all(|id| previous.resources.iter().any(|resource| &resource.id == id))
                    && self.components.iter().all(|id| previous
                        .components
                        .iter()
                        .any(|node| node.descriptor.id() == id)),
                "retirement may only abandon the existing managed recovery domain"
            );
            Ok(())
        })();
        result.map_err(|error: anyhow::Error| error.context(refusal))
    }
}

pub(super) struct PreparedRecoveryTransition {
    graph: crate::graph::RecoveryFreeze,
    groups: Vec<drasi_core::graph::TransactionGroupRetirement>,
    journals: Vec<crate::graph::QosRetirement>,
    standalone: Vec<drasi_core::graph::TransactionRetirement>,
    delivery_reactions: Vec<crate::graph::DeliveryRetirement>,
    bootstraps: Vec<Box<dyn crate::graph::BootstrapRetirement>>,
}

impl PreparedRecoveryTransition {
    pub(super) fn retire(self) {
        for bootstrap in self.bootstraps {
            bootstrap.retire();
        }
        for delivery_reaction in self.delivery_reactions {
            delivery_reaction.retire();
        }
        for owner in self.standalone {
            owner.retire();
        }
        for journal in self.journals {
            journal.retire();
        }
        for group in self.groups {
            group.retire();
        }
        self.graph.retire();
    }

    pub(super) fn resume(self) {
        for bootstrap in self.bootstraps {
            bootstrap.resume();
        }
        for delivery_reaction in self.delivery_reactions {
            delivery_reaction.resume();
        }
        for owner in self.standalone {
            owner.resume();
        }
        for journal in self.journals {
            journal.resume();
        }
        for group in self.groups {
            group.resume();
        }
        self.graph.resume();
    }
}

impl RecoveryTransitionRequired {
    pub(super) async fn prepare(
        &self,
        control: &crate::graph::GraphControl,
        previous: &DesiredTopology,
        allow_pending: bool,
    ) -> anyhow::Result<PreparedRecoveryTransition> {
        use crate::graph::{
            DeliveryReactionResource, ProcessingRecovery, QosChannel, QueryStateStoreResource,
            ResourcePurpose,
        };
        let resources = previous
            .resources
            .iter()
            .filter(|resource| self.resources.contains(&resource.id))
            .map(|resource| resource.id.clone())
            .collect();
        let components = previous
            .components
            .iter()
            .map(|node| node.descriptor.id())
            .filter(|id| self.components.contains(*id))
            .cloned()
            .collect();
        let graph = control
            .freeze_recovery(resources, components, allow_pending)
            .await
            .map_err(|error| anyhow::Error::from(error).context(self.clone()))?;
        let mut prepared = PreparedRecoveryTransition {
            graph,
            groups: Vec::new(),
            journals: Vec::new(),
            standalone: Vec::new(),
            delivery_reactions: Vec::new(),
            bootstraps: Vec::new(),
        };
        let result: anyhow::Result<()> = async {
            if allow_pending {
                let actual = control
                    .desired_snapshot()
                    .select(crate::graph::GraphSelection::All)?;
                let mut resources = self.resources.clone();
                let mut components = self.components.clone();
                loop {
                    let before = (resources.len(), components.len());
                    expand_domain(&actual, &mut resources, &mut components);
                    if before == (resources.len(), components.len()) {
                        break;
                    }
                }
                anyhow::ensure!(
                    resources == self.resources && components == self.components,
                    "loss authorization cannot omit live users outside the managed recovery domain"
                );
            }
            let mut journals = Vec::new();
            let mut providers = Vec::new();
            // A resource built over stores of the domain (a plugin's
            // processing, or a checkpoint its owner does not hold) keeps its
            // data in those stores, which retire with the domain.
            let store_backed = |id: &ResourceId| {
                previous
                    .resource_dependencies
                    .get(id)
                    .is_some_and(|stores| {
                        !stores.is_empty()
                            && stores.iter().all(|(store, purpose)| {
                                *purpose == ResourcePurpose::StateStore
                                    && prepared.graph.resources.contains_key(store)
                            })
                    })
            };
            for (id, resource) in &prepared.graph.resources {
                match resource.purpose() {
                    ResourcePurpose::StateStore => {
                        let provider = if resource.is::<DeliveryReactionResource>() {
                            let delivery_reaction = resource.get::<DeliveryReactionResource>()?;
                            anyhow::ensure!(
                                delivery_reaction.provider.transaction_group().is_none(),
                                "delivery reaction retirement requires a standalone delivery owner"
                            );
                            delivery_reaction.provider.clone()
                        } else {
                            resource.get::<QueryStateStoreResource>()?.0.clone()
                        };
                        if let Some(group) = provider.transaction_group() {
                            prepared.groups.push(group.freeze_for_retirement()?);
                        } else if !providers
                            .iter()
                            .any(|actual| std::sync::Arc::ptr_eq(actual, &provider))
                        {
                            providers.push(provider);
                        }
                    }
                    ResourcePurpose::State if !resource.is::<QosChannel>() => {
                        anyhow::ensure!(
                            store_backed(id),
                            "state resource {id} is not built over a store of the retired domain"
                        );
                    }
                    ResourcePurpose::State => {
                        let journal = resource.get::<QosChannel>()?;
                        if journal.is_shared() {
                            journals.push(journal);
                        } else {
                            prepared
                                .journals
                                .push(journal.freeze_for_retirement(allow_pending).await?);
                        }
                    }
                    ResourcePurpose::Component => {
                        resource
                            .get::<crate::graph::TransactionalContinuousModelRegistryResource>()?;
                    }
                    ResourcePurpose::Bootstrap => {
                        let bootstrap = resource.get::<crate::graph::QueryBootstrapResource>()?;
                        prepared
                            .bootstraps
                            .push(bootstrap.0.freeze_for_retirement()?);
                    }
                    ResourcePurpose::Checkpoint => {
                        let progress =
                            resource.get::<crate::graph::QuerySourceProgressResource>()?;
                        anyhow::ensure!(
                            prepared
                                .graph
                                .contracts
                                .iter()
                                .any(|contract| contract.committed_progress.as_ref().is_some_and(
                                    |actual| std::sync::Arc::ptr_eq(actual, &progress.0)
                                ))
                                || store_backed(id),
                            "checkpoint resource requires its actual processing owner"
                        );
                    }
                    ResourcePurpose::SecretStore => {
                        resource.get::<crate::graph::ConfigurationResolverResource>()?;
                    }
                    ResourcePurpose::Middleware => {
                        resource.get::<crate::graph::QueryMiddlewareResource>()?;
                    }
                    // The outputs a component may read as snapshots, and the
                    // reader limits: a policy with no state of its own.
                    ResourcePurpose::OutputCatalogue => {}
                    purpose => anyhow::bail!(
                        "resource {id} ({purpose:?}) does not support verified retirement"
                    ),
                }
            }
            anyhow::ensure!(
                !prepared.groups.is_empty()
                    || !prepared.journals.is_empty()
                    || !providers.is_empty(),
                "retirement requires an actual storage owner"
            );
            let mut journal_count = 0;
            for group in &prepared.groups {
                journal_count += group.journal_count()?;
                anyhow::ensure!(
                    group.has_processor()?,
                    "recover the shared producer before retirement"
                );
                anyhow::ensure!(
                    allow_pending || !group.has_scheduled_work().await?,
                    "scheduled processing remains"
                );
            }
            let mut producers = 0;
            for contract in &prepared.graph.contracts {
                if let Some(delivery) = &contract.delivery {
                    anyhow::ensure!(
                        contract.output_bindings.is_none() && contract.publication.is_none(),
                        "delivery reaction retirement cannot replace producer output proof"
                    );
                    let mut matched = None;
                    for provider in &providers {
                        if let Some(delivery_reaction) = delivery.freeze(provider, allow_pending)? {
                            prepared.delivery_reactions.push(delivery_reaction);
                            matched = Some(provider);
                            break;
                        }
                    }
                    let provider = matched.ok_or_else(|| {
                        anyhow::anyhow!("delivery owner is outside the declared storage domain")
                    })?;
                    if let Some(parent) = provider.state_store_dependency() {
                        anyhow::ensure!(
                            providers
                                .iter()
                                .any(|provider| std::sync::Arc::ptr_eq(provider, parent)),
                            "delivery provider prerequisite is outside the declared storage domain"
                        );
                    }
                } else if let Some(output) = &contract.output_bindings {
                    let mut standalone = false;
                    for provider in &providers {
                        // A stopped owner closed its transaction: nothing
                        // can write, and the frozen generation cannot reopen
                        // it. One that closed cleanly with no scheduled work
                        // drained; otherwise its scheduled work is unknown,
                        // so only an explicit retirement accepts it.
                        if output.standalone_drained(provider)?
                            || allow_pending && output.standalone_closed(provider)?
                        {
                            standalone = true;
                            break;
                        }
                        if let Some(owner) = output.freeze_standalone(provider)? {
                            prepared.standalone.push(owner);
                            standalone = true;
                            break;
                        }
                    }
                    output.validate_retirement(allow_pending)?;
                    if !standalone {
                        anyhow::ensure!(
                            !output.has_standalone_owner()?,
                            "standalone processing owner is outside the declared storage domain"
                        );
                        producers += 1;
                    }
                } else {
                    anyhow::ensure!(
                        !matches!(contract.processing, ProcessingRecovery::Atomic(_)),
                        "transactional producer has no initialized retirement evidence"
                    );
                }
            }
            // A store no processing owner claims holds no processing state,
            // and needs none: every atomic component of the domain claims its
            // store above or is refused (it has output bindings, and one
            // without a recorded owner fails the producer count below). Such
            // a store keeps only journals, checkpoints and component
            // progress, each checked here, and retires with the domain.
            for owner in &prepared.standalone {
                anyhow::ensure!(
                    allow_pending || !owner.has_scheduled_work().await?,
                    "scheduled processing remains"
                );
            }
            anyhow::ensure!(
                producers == prepared.groups.len(),
                "each shared owner requires an initialized producer"
            );
            anyhow::ensure!(
                journals.len() == journal_count,
                "every live journal must participate in retirement"
            );
            for journal in journals {
                journal
                    .validate_retirement(&prepared.groups, allow_pending)
                    .await?;
            }
            Ok(())
        }
        .await;
        if let Err(error) = result {
            prepared.resume();
            return Err(error.context(self.clone()));
        }
        Ok(prepared)
    }
}

/// Conservatively preserve a provider's recovery domains until retirement has
/// been verified. This never infers empty storage from stopped components or a
/// successful shutdown. Resource IDs are declarations, not proof of retirement.
///
/// Hosts identify recipes that can retain processing obligations. Custom
/// resolvers must include their persistent services too. Unrelated domains and
/// lifecycle-only settings can change without modifying a protected domain.
pub fn validate_recovery_resource_changes(
    previous: &DesiredTopology,
    desired: &DesiredTopology,
    protected: impl IntoIterator<Item = ResourceId>,
) -> Result<(), RecoveryTransitionRequired> {
    let mut remaining: BTreeSet<_> = protected.into_iter().collect();
    let mut changed_resources = BTreeSet::new();
    let mut changed_components = BTreeSet::new();
    while let Some(root) = remaining.pop_first() {
        let mut resources = BTreeSet::from([root]);
        let mut components = BTreeSet::new();
        loop {
            let before = (resources.len(), components.len());
            for topology in [previous, desired] {
                expand_domain(topology, &mut resources, &mut components);
            }
            if before == (resources.len(), components.len()) {
                break;
            }
        }
        remaining.retain(|id| !resources.contains(id));
        if !domain_unchanged(previous, desired, &resources, &components) {
            changed_resources.extend(resources);
            changed_components.extend(components);
        }
    }
    if changed_resources.is_empty() {
        Ok(())
    } else {
        Err(RecoveryTransitionRequired {
            resources: changed_resources,
            components: changed_components,
        })
    }
}

/// The two sides of a transition without the components only one of them
/// has: `previous` without the components `desired` removes, and `desired`
/// without the components it adds. Each
/// component goes with its connections and with the resources only its side
/// has that are built over resources both sides keep: its own state in a
/// store that stays. A resource built over nothing that stays (a store, or
/// one over a removed store) remains, so a request that adds or removes it
/// still changes its recovery domain, which only the `retire` directive
/// removes.
pub(super) fn without_membership_changes(
    previous: &DesiredTopology,
    desired: &DesiredTopology,
) -> (DesiredTopology, DesiredTopology) {
    (
        without(previous, desired, &only_in(previous, desired)),
        without(desired, previous, &only_in(desired, previous)),
    )
}

/// The components `side` has and `other` does not.
fn only_in(side: &DesiredTopology, other: &DesiredTopology) -> BTreeSet<ComponentId> {
    side.components
        .iter()
        .map(|node| node.descriptor.id())
        .filter(|id| {
            !other
                .components
                .iter()
                .any(|node| node.descriptor.id() == *id)
        })
        .cloned()
        .collect()
}

/// `side` without `members`, their connections and the resources only
/// `side` has that are built over resources `other` has too.
fn without(
    side: &DesiredTopology,
    other: &DesiredTopology,
    members: &BTreeSet<ComponentId>,
) -> DesiredTopology {
    let shared = |id: &ResourceId| other.resources.iter().any(|resource| &resource.id == id);
    let mut own = BTreeSet::new();
    loop {
        let found: Vec<ResourceId> = side
            .resources
            .iter()
            .map(|resource| &resource.id)
            .filter(|id| !shared(id) && !own.contains(*id))
            .filter(|id| {
                side.resource_dependencies.get(*id).is_some_and(|over| {
                    !over.is_empty()
                        && over
                            .keys()
                            .all(|store| shared(store) || own.contains(store))
                })
            })
            .cloned()
            .collect();
        if found.is_empty() {
            break;
        }
        own.extend(found);
    }
    let mut remaining = side.clone();
    remaining
        .components
        .retain(|node| !members.contains(node.descriptor.id()));
    for edges in [&mut remaining.relationships, &mut remaining.boundary_relationships] {
        edges.retain(|edge| {
            !members.contains(&edge.definition.from.component)
                && !members.contains(&edge.definition.to.component)
        });
    }
    for links in [&mut remaining.control_connections, &mut remaining.subscriptions] {
        links.retain(|(from, to)| !members.contains(from) && !members.contains(to));
    }
    remaining
        .recovery_requirements
        .retain(|requirement| !members.contains(&requirement.subscriber));
    remaining
        .readiness_required
        .retain(|id| !members.contains(id));
    remaining
        .component_resources
        .retain(|id, _| !members.contains(id));
    remaining
        .component_plugins
        .retain(|id, _| !members.contains(id));
    remaining
        .resources
        .retain(|resource| !own.contains(&resource.id));
    remaining
        .resource_configurations
        .retain(|id, _| !own.contains(id));
    remaining
        .resource_dependencies
        .retain(|id, _| !own.contains(id));
    remaining
}

fn domain_unchanged(
    previous: &DesiredTopology,
    desired: &DesiredTopology,
    resources: &BTreeSet<ResourceId>,
    components: &BTreeSet<ComponentId>,
) -> bool {
    let unchanged_resources = resources.iter().all(|id| {
        previous
            .resources
            .iter()
            .find(|resource| &resource.id == id)
            == desired.resources.iter().find(|resource| &resource.id == id)
            && previous.resource_configurations.get(id) == desired.resource_configurations.get(id)
            && previous.resource_dependencies.get(id) == desired.resource_dependencies.get(id)
    });
    let unchanged_components = components.iter().all(|id| {
        let left = previous
            .components
            .iter()
            .find(|node| node.descriptor.id() == id);
        let right = desired
            .components
            .iter()
            .find(|node| node.descriptor.id() == id);
        match (left, right) {
            (Some(left), Some(right)) => {
                left.descriptor == right.descriptor
                    && left.role == right.role
                    && left.completion == right.completion
                    && left.streams == right.streams
                    && left.input_merge == right.input_merge
                    && left.construction == right.construction
                    && previous.component_resources.get(id) == desired.component_resources.get(id)
                    && previous.component_plugins.get(id) == desired.component_plugins.get(id)
            }
            (None, None) => true,
            _ => false,
        }
    });
    let edges = |topology: &DesiredTopology| {
        let select = |edges: &[crate::graph::DesiredRelationship]| {
            edges
                .iter()
                .filter(|edge| {
                    components.contains(&edge.definition.from.component)
                        || components.contains(&edge.definition.to.component)
                })
                .cloned()
                .collect::<Vec<_>>()
        };
        (
            select(&topology.relationships),
            select(&topology.boundary_relationships),
        )
    };
    let controls = |topology: &DesiredTopology| {
        let select = |links: &[(ComponentId, ComponentId)]| {
            links
                .iter()
                .filter(|(from, to)| components.contains(from) || components.contains(to))
                .cloned()
                .collect::<Vec<_>>()
        };
        (
            select(&topology.control_connections),
            select(&topology.subscriptions),
        )
    };
    let recovery = |topology: &DesiredTopology| {
        topology
            .recovery_requirements
            .iter()
            .filter(|requirement| components.contains(&requirement.subscriber))
            .cloned()
            .collect::<Vec<_>>()
    };
    previous.graph_id == desired.graph_id
        && unchanged_resources
        && unchanged_components
        && edges(previous) == edges(desired)
        && controls(previous) == controls(desired)
        && recovery(previous) == recovery(desired)
}

fn expand_domain(
    topology: &DesiredTopology,
    resources: &mut BTreeSet<ResourceId>,
    components: &mut BTreeSet<ComponentId>,
) {
    topology.include_resource_dependents(resources);
    topology.include_resource_dependencies(resources);
    for resource in resources.iter() {
        components.extend(topology.component_resource_users(resource));
    }
    for edge in topology
        .relationships
        .iter()
        .chain(&topology.boundary_relationships)
    {
        let required = edge.pipe.resource_dependencies();
        if components.contains(&edge.definition.from.component)
            || components.contains(&edge.definition.to.component)
            || required.keys().any(|id| resources.contains(id))
        {
            components.insert(edge.definition.from.component.clone());
            components.insert(edge.definition.to.component.clone());
            resources.extend(required.into_keys());
        }
    }
    for (from, to) in topology
        .control_connections
        .iter()
        .chain(&topology.subscriptions)
    {
        if components.contains(from) || components.contains(to) {
            components.insert(from.clone());
            components.insert(to.clone());
        }
    }
    for node in &topology.components {
        let id = node.descriptor.id();
        if !components.contains(id) {
            continue;
        }
        resources.extend(
            topology
                .component_resources
                .get(id)
                .into_iter()
                .flatten()
                .cloned(),
        );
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{graph::*, management::DesiredInstance};
    use std::collections::BTreeMap;

    fn component(number: u128) -> ComponentId {
        ComponentId::from_uuid(uuid::Uuid::from_u128(number))
    }

    fn recipe(config: serde_json::Value) -> crate::graph::ResourceEntry {
        crate::graph::ResourceEntry::custom("test.host/storage", config).unwrap()
    }

    fn edit(entry: &mut crate::graph::ResourceEntry, key: &str, value: &str) {
        let crate::graph::ResourceEntry::Custom { config, .. } = entry else {
            panic!("custom fixture entry");
        };
        config[key] = value.into();
    }

    fn definition() -> DesiredTopology {
        let mut topology = DesiredInstance::default().topology;
        let resource = ResourceId::try_new("storage").unwrap();
        topology.resources.push(ResourceSpecification {
            id: resource.clone(),
            purpose: ResourcePurpose::State,
            ownership: ResourceOwnership::Graph,
            binding: "storage".into(),
        });
        topology
            .resource_configurations
            .insert(resource.clone(), recipe(serde_json::json!({"path": "old"})));
        for (number, name) in [(1, "owner"), (2, "reader"), (3, "independent")] {
            let id = component(number);
            let descriptor = ComponentDescriptor::try_new(id, vec![]).unwrap();
            topology.components.push(DesiredComponent {
                name: ComponentName::try_new(name).unwrap(),
                descriptor: descriptor.clone(),
                role: ComponentRole::Service,
                completion: None,
                streams: BTreeMap::new(),
                lifecycle: LifecyclePolicy::default(),
                input_merge: InputMergePolicy::default(),
                construction: ComponentConstruction::Factory(ComponentSpecification {
                    descriptor,
                    role: ComponentRole::Service,
                    completion: None,
                    implementation: ImplementationIdentity::try_new("test.service/fixture", "1")
                        .unwrap(),
                    configuration_version: 1,
                    configuration: BTreeMap::new(),
                    dependencies: if name == "owner" {
                        BTreeMap::from([("storage".into(), vec![resource.clone()])])
                    } else {
                        BTreeMap::new()
                    },
                }),
            });
        }
        topology
            .control_connections
            .push((component(1), component(2)));
        topology.validate_structure().unwrap();
        topology
    }

    fn validate(previous: &DesiredTopology, next: &DesiredTopology) -> anyhow::Result<()> {
        Ok(validate_recovery_resource_changes(
            previous,
            next,
            [ResourceId::try_new("storage").unwrap()],
        )?)
    }

    #[test]
    fn loss_authorized_retirement_requires_exact_revision_scope_and_complete_removal() {
        let previous = definition();
        let mut next = DesiredInstance::default();
        next.topology
            .components
            .push(previous.components[2].clone());
        let error = validate(&previous, &next.topology).unwrap_err();
        let required = error.downcast_ref::<RecoveryTransitionRequired>().unwrap();
        let authorization = RecoveryRetirementAuthorization {
            from_revision: 7,
            allow_data_loss: true,
            resources: required.resources.clone(),
            components: required.components.clone(),
        };
        authorization.validate_removed(&next.topology).unwrap();
        authorization
            .validate_transition(true, 7, &previous, Some(required))
            .unwrap();
        for (persistent, revision, required) in
            [(false, 7, Some(required)), (true, 8, Some(required)), (true, 7, None)]
        {
            assert!(authorization
                .validate_transition(persistent, revision, &previous, required)
                .unwrap_err()
                .is::<RecoveryTransitionRequired>());
        }
        for mutate in 0..4 {
            let mut invalid = authorization.clone();
            match mutate {
                0 => {
                    invalid.resources.clear();
                }
                1 => {
                    invalid.components.pop_first();
                }
                2 => {
                    invalid.components.insert(component(3));
                }
                _ => {
                    invalid
                        .resources
                        .insert(ResourceId::try_new("foreign").unwrap());
                }
            }
            assert!(invalid
                .validate_transition(true, 7, &previous, Some(required))
                .is_err());
        }
        assert!(authorization.validate_removed(&previous).is_err());
        let mut false_permission = authorization.clone();
        false_permission.allow_data_loss = false;
        assert!(false_permission.validate_removed(&next.topology).is_err());
        assert_eq!(
            RecoveryRetirementAuthorization::retire(7, required),
            authorization
        );
    }

    #[test]
    fn unchanged_recovery_domains_are_not_selected_for_retirement() {
        let mut previous = definition();
        let independent = ResourceId::try_new("independent-storage").unwrap();
        previous.resources.push(ResourceSpecification {
            id: independent.clone(),
            purpose: ResourcePurpose::State,
            ownership: ResourceOwnership::Graph,
            binding: "independent".into(),
        });
        previous.resource_configurations.insert(
            independent.clone(),
            recipe(serde_json::json!({"path": "other"})),
        );
        previous
            .component_resources
            .insert(component(3), BTreeSet::from([independent.clone()]));
        let mut desired = previous.clone();
        let changed = ResourceId::try_new("storage").unwrap();
        edit(
            desired.resource_configurations.get_mut(&changed).unwrap(),
            "path",
            "replacement",
        );
        let error = validate_recovery_resource_changes(
            &previous,
            &desired,
            [changed.clone(), independent.clone()],
        )
        .unwrap_err();
        let selected = &error;
        assert_eq!(selected.resources, BTreeSet::from([changed]));
        assert!(!selected.components.contains(&component(3)));
    }

    #[test]
    fn protected_changes_require_retirement_but_unrelated_and_lifecycle_changes_do_not() {
        let previous = definition();
        let mut next = previous.clone();
        edit(
            next.resource_configurations.values_mut().next().unwrap(),
            "path",
            "new",
        );
        assert!(validate(&previous, &next)
            .unwrap_err()
            .is::<RecoveryTransitionRequired>());
        let mut next = previous.clone();
        next.components
            .retain(|node| node.descriptor.id() != &component(2));
        next.control_connections.clear();
        assert!(validate(&previous, &next).is_err());
        let mut next = previous.clone();
        next.subscriptions = std::mem::take(&mut next.control_connections);
        assert!(validate(&previous, &next).is_err());
        let mut next = previous.clone();
        next.components[0].lifecycle.auto_start = !next.components[0].lifecycle.auto_start;
        validate(&previous, &next).unwrap();
        let mut next = previous.clone();
        let ComponentConstruction::Factory(spec) = &mut next.components[2].construction else {
            panic!("factory")
        };
        spec.configuration
            .insert("new".into(), ConfigurationValue::Literal(true.into()));
        validate(&previous, &next).unwrap();
        let mut next = previous.clone();
        let ComponentConstruction::Factory(spec) = &mut next.components[1].construction else {
            panic!("factory")
        };
        spec.configuration
            .insert("new".into(), ConfigurationValue::Literal(true.into()));
        assert!(validate(&previous, &next).is_err());
        validate_recovery_resource_changes(&previous, &next, []).unwrap();
    }

    #[test]
    fn prerequisite_changes_and_new_members_cannot_escape_the_existing_domain() {
        let mut previous = definition();
        let parent = ResourceId::try_new("parent").unwrap();
        previous.resources.push(ResourceSpecification {
            id: parent.clone(),
            purpose: ResourcePurpose::StateStore,
            ownership: ResourceOwnership::Graph,
            binding: "parent".into(),
        });
        previous.resource_configurations.insert(
            parent.clone(),
            recipe(serde_json::json!({"provider":"disk"})),
        );
        previous.resource_dependencies.insert(
            ResourceId::try_new("storage").unwrap(),
            BTreeMap::from([(parent.clone(), ResourcePurpose::StateStore)]),
        );
        let mut next = previous.clone();
        edit(
            next.resource_configurations.get_mut(&parent).unwrap(),
            "provider",
            "other",
        );
        assert!(validate(&previous, &next).is_err());
        let mut next = previous.clone();
        next.control_connections.push((component(1), component(3)));
        assert!(validate(&previous, &next).is_err());
        let mut next = previous.clone();
        next.resources.clear();
        next.resource_configurations.clear();
        next.resource_dependencies.clear();
        next.components.clear();
        next.control_connections.clear();
        assert!(validate(&previous, &next).is_err());
    }

    #[test]
    fn members_that_come_and_go_with_their_own_resources_leave_the_domain_unchanged() {
        let mut previous = definition();
        let storage = ResourceId::try_new("storage").unwrap();
        let own = ResourceId::try_new("processing/owner").unwrap();
        previous.resources.push(ResourceSpecification {
            id: own.clone(),
            purpose: ResourcePurpose::State,
            ownership: ResourceOwnership::Graph,
            binding: "processing".into(),
        });
        previous
            .resource_configurations
            .insert(own.clone(), recipe(serde_json::json!({})));
        previous.resource_dependencies.insert(
            own.clone(),
            BTreeMap::from([(storage.clone(), ResourcePurpose::State)]),
        );
        previous
            .component_resources
            .insert(component(1), BTreeSet::from([own.clone()]));
        let mut without_owner = previous.clone();
        without_owner
            .components
            .retain(|node| node.descriptor.id() != &component(1));
        without_owner.control_connections.clear();
        without_owner
            .resources
            .retain(|resource| resource.id != own);
        without_owner.resource_configurations.remove(&own);
        without_owner.resource_dependencies.remove(&own);
        without_owner.component_resources.remove(&component(1));
        assert!(validate(&previous, &without_owner).is_err());
        let (before, after) = without_membership_changes(&previous, &without_owner);
        validate(&before, &after).unwrap();
        let (before, after) = without_membership_changes(&without_owner, &previous);
        validate(&before, &after).unwrap();
        // The store goes too: its domain changes.
        let mut without_store = without_owner.clone();
        without_store
            .resources
            .retain(|resource| resource.id != storage);
        without_store.resource_configurations.remove(&storage);
        let (before, after) = without_membership_changes(&previous, &without_store);
        assert!(validate(&before, &after).is_err());
        // So does a store that stays and changes.
        let mut changed = without_owner.clone();
        edit(
            changed.resource_configurations.get_mut(&storage).unwrap(),
            "path",
            "new",
        );
        let (before, after) = without_membership_changes(&previous, &changed);
        assert!(validate(&before, &after).is_err());
    }
}
