// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Isolated components (4.6): the share of the configuration each instance
//! runs, and the host that runs the child instances.
//!
//! The parent stores the whole graph, assigns every name and ID and
//! computes one configuration change. Each component's record names the
//! isolation group that runs it; [`share`] projects the desired state onto
//! one instance: the parent's own components, or one group's. The parent
//! gives its graph its own share and an [`IsolationHost`] each group's
//! share, with the one-time directives for its components, by ID. A child
//! keeps no configuration of its own: the host sends it its whole share
//! when it starts, and each change after that; the child applies the
//! operations that make its configuration the share
//! ([`crate::DrasiLib::apply_operations`]) without compiling anything.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use anyhow::Context;
use async_trait::async_trait;
use drasi_contracts::configuration_change::{
    AcceptedPlan, ChangeDirective, ConfigurationOperation, RecordKey,
};

use super::{AcceptedComponentUpdate, DesiredInstance};
use crate::graph::{ComponentConstruction, ComponentId, ConfigurationValue, ResourceId};

/// The longest Unix socket path a bridge accepts.
const MAX_SOCKET_PATH: usize = 100;

/// One child instance's share of the configuration (4.6), with the
/// environment the parent gives it.
#[derive(Debug, Clone, PartialEq)]
pub struct IsolatedShare {
    /// The isolation group.
    pub group: String,
    /// The parent's configuration revision the share belongs to.
    pub revision: u64,
    /// The instance ID the child's DrasiLib runs under: the parent's.
    pub instance_id: String,
    /// What the child runs: its components, their resources and
    /// connections, under the IDs and names the parent assigned, with the
    /// bridge paths of this run.
    pub desired: DesiredInstance,
    /// The `replace` and `restart` directives of the parent's accepted
    /// change for components the child runs, by ID. Each applies to the
    /// child only while it runs the component ([`applicable_directives`]).
    pub directives: Vec<ChangeDirective>,
    /// The updates the parent planned for components the child runs that a
    /// rebuild in another instance causes (7.3), by ID: a rebuilt
    /// producer's bridge source and what reads it, down the child's graph.
    /// The child applies them as planned ([`share_operations`]); it plans
    /// the rebuilds its own components cause itself.
    pub rebuilds: BTreeMap<ComponentId, AcceptedPlan>,
    /// The parameter values of this run.
    pub parameters: BTreeMap<String, serde_json::Value>,
    /// The child's temporary directory, beneath the parent's.
    pub temporary_directory: PathBuf,
}

/// Runs the child instances of isolation groups (4.6). A host that can run
/// child instances gives one to the builder
/// ([`crate::DrasiLibBuilder::with_isolation_host`]); without one, a
/// definition with `isolation` is refused at the field.
#[async_trait]
pub trait IsolationHost: Send + Sync {
    /// Has the group's child instance run `share`: starts the child when it
    /// does not run and sends it the operations that make its configuration
    /// the share. Returns once the child applied them. The host keeps the
    /// latest share and sends it again whenever it starts the child again.
    async fn apply(&self, share: IsolatedShare) -> anyhow::Result<()>;

    /// Stops and releases the child instance of every group not in
    /// `groups`.
    async fn retain(&self, groups: &BTreeSet<String>) -> anyhow::Result<()>;
}

/// The isolation group that runs component `id` of `desired`; none for the
/// instance itself.
pub fn group_of<'a>(desired: &'a DesiredInstance, id: &ComponentId) -> Option<&'a str> {
    desired.configuration.isolation(id)
}

/// The isolation groups that run at least one component of `desired`.
pub fn groups(desired: &DesiredInstance) -> BTreeSet<String> {
    desired
        .configuration
        .components
        .values()
        .filter_map(|record| record.isolation.clone())
        .collect()
}

/// The resources the components and connections of `desired` use.
fn used_resources(desired: &DesiredInstance) -> BTreeSet<ResourceId> {
    let topology = &desired.topology;
    let mut used = BTreeSet::new();
    for component in &topology.components {
        if let ComponentConstruction::Factory(specification) = &component.construction {
            used.extend(specification.dependencies.values().flatten().cloned());
            used.extend(
                specification
                    .configuration
                    .values()
                    .flat_map(ConfigurationValue::resources)
                    .cloned(),
            );
        }
    }
    used.extend(topology.component_resources.values().flatten().cloned());
    for edge in topology
        .relationships
        .iter()
        .chain(&topology.boundary_relationships)
    {
        used.extend(edge.pipe.resource_dependencies().into_keys());
    }
    topology.include_resource_dependencies(&mut used);
    used
}

/// The share of `desired` that `group` runs: the instance's own share for
/// `None`, else the share of that isolation group's child instance.
///
/// A share holds its components, the connections between them, the
/// resources they use and the records of all of these. The instance's own
/// share also keeps what no component uses (its declared stores and
/// providers, the isolation groups and the resources nothing reads), so a
/// configuration without isolation is its own share. A group's share holds
/// the stores and providers its components use, and every secret store and
/// identity provider of the group's scope
/// (`definition::scope_resources`), and its components are its own:
/// their records name no group.
pub fn share(desired: &DesiredInstance, group: Option<&str>) -> DesiredInstance {
    let members: BTreeSet<&ComponentId> = desired
        .topology
        .components
        .iter()
        .map(|component| component.descriptor.id())
        .filter(|id| group_of(desired, id) == group)
        .collect();
    if group.is_none() && members.len() == desired.topology.components.len() {
        return desired.clone();
    }
    let mut share = desired.clone();
    let topology = &mut share.topology;
    topology
        .components
        .retain(|component| members.contains(component.descriptor.id()));
    topology.relationships.retain(|relationship| {
        members.contains(&relationship.definition.from.component)
            && members.contains(&relationship.definition.to.component)
    });
    topology
        .boundary_relationships
        .retain(|relationship| members.contains(&relationship.definition.to.component));
    topology
        .subscriptions
        .retain(|(_, subscriber)| members.contains(subscriber));
    topology
        .readiness_required
        .retain(|id| members.contains(id));
    topology
        .component_resources
        .retain(|id, _| members.contains(id));
    topology
        .component_plugins
        .retain(|id, _| members.contains(id));
    topology
        .recovery_requirements
        .retain(|requirement| members.contains(&requirement.subscriber));
    let mut used = used_resources(&share);
    if group.is_none() {
        let elsewhere = used_resources(desired);
        used.extend(
            desired
                .topology
                .resources
                .iter()
                .map(|resource| resource.id.clone())
                .filter(|id| !elsewhere.contains(id)),
        );
    } else if let Some(group) = group {
        // The secret stores and identity providers of the group's scope stay
        // declared, used or not: a member whose kind requires `secrets` or
        // `identity` of its scope is matched in the child against the scope
        // the parent matched it against, so it is built there, or waits
        // (`graph_topology.qnt`, T2), and never fails its build.
        let scope = crate::definition::Scope::Group(group.to_owned());
        share.providers.retain(|provider| {
            super::provider_resource(provider.role, &provider.name)
                .is_some_and(|resource| used.contains(&resource))
                || (matches!(
                    provider.role,
                    crate::definition::ResourceRole::SecretStore
                        | crate::definition::ResourceRole::IdentityProvider
                ) && scope.sees(provider))
        });
        share.isolation.clear();
    }
    let topology = &mut share.topology;
    topology
        .resources
        .retain(|resource| used.contains(&resource.id));
    topology
        .resource_configurations
        .retain(|id, _| used.contains(id));
    topology
        .resource_dependencies
        .retain(|id, _| used.contains(id));
    share.configuration.retain_known(&share.topology);
    if group.is_some() {
        for record in share.configuration.components.values_mut() {
            record.isolation = None;
        }
        share.configuration.canonicalize();
    }
    share
}

/// Puts the bridges of `share`, a share of `desired`, on this run's
/// sockets: each generated bridge endpoint's relative socket paths are made
/// relative to the directory `directory` gives on first use, and marked
/// with the group of the link's bridge source, which binds them, so that a
/// link that moves to another child never meets the socket of the child it
/// leaves. An absolute path, one an earlier placement gave, is kept.
pub(crate) fn place_bridges(
    share: &mut DesiredInstance,
    desired: &DesiredInstance,
    directory: &mut dyn FnMut() -> anyhow::Result<PathBuf>,
) -> anyhow::Result<()> {
    let tag = |receiver: Option<&ComponentId>| {
        receiver
            .and_then(|receiver| group_of(desired, receiver))
            .map(|group| {
                use sha2::Digest;
                let digest = sha2::Sha256::digest(group.as_bytes());
                format!("-{:02x}{:02x}", digest[0], digest[1])
            })
    };
    let bridges: BTreeSet<ComponentId> = share
        .topology
        .components
        .iter()
        .map(|component| component.descriptor.id().clone())
        .filter(|id| {
            share
                .configuration
                .origin(id)
                .is_some_and(|origin| origin.field == crate::definition::BRIDGE_FIELD)
        })
        .collect();
    let mut placed: Option<PathBuf> = None;
    for component in &mut share.topology.components {
        if !bridges.contains(component.descriptor.id()) {
            continue;
        }
        let ComponentConstruction::Factory(specification) = &mut component.construction else {
            continue;
        };
        let receiver = specification
            .configuration
            .get("receiverEndpoint")
            .and_then(ConfigurationValue::literal)
            .and_then(|value| value.as_str().and_then(|id| ComponentId::try_new(id).ok()));
        let tag = tag(receiver.as_ref());
        let Some(ConfigurationValue::Literal(serde_json::Value::Object(transport))) =
            specification.configuration.get_mut("transport")
        else {
            continue;
        };
        for key in ["dataPath", "controlPath"] {
            let Some(path) = transport.get(key).and_then(|path| path.as_str()) else {
                continue;
            };
            if Path::new(path).is_absolute() {
                continue;
            }
            let directory = match &placed {
                Some(directory) => directory.clone(),
                None => placed.insert(directory()?).clone(),
            };
            let file = match (&tag, path.rsplit_once('.')) {
                (Some(tag), Some((stem, extension))) => format!("{stem}{tag}.{extension}"),
                _ => path.to_owned(),
            };
            let socket = directory.join(file);
            let socket = socket
                .to_str()
                .with_context(|| format!("bridge socket path {} is not UTF-8", socket.display()))?
                .to_owned();
            anyhow::ensure!(
                socket.len() <= MAX_SOCKET_PATH,
                "bridge socket path {socket} is longer than {MAX_SOCKET_PATH} bytes; give the instance a shorter temporary directory"
            );
            transport.insert(key.to_owned(), serde_json::Value::from(socket));
        }
    }
    Ok(())
}

/// Whether component `id` of `desired` is a bridge source DrasiLib
/// generated for an isolated component's input.
fn generated_bridge_source(
    desired: &DesiredInstance,
    component: &crate::graph::DesiredComponent,
) -> bool {
    matches!(
        &component.construction,
        ComponentConstruction::Factory(specification)
            if specification.implementation.name.as_ref() == crate::definition::BRIDGE_SOURCE_KIND
    ) && desired
        .configuration
        .origin(component.descriptor.id())
        .is_some_and(|origin| origin.field == crate::definition::BRIDGE_FIELD)
}

/// What the child instances run while the instance moves from `previous`
/// to `next`, when that differs from `next`: `next` with each generated
/// bridge source of `previous` that `next` removes kept where it ran
/// (4.6). A bridge reaction that a change
/// removes, or that sends elsewhere, drains its input to its source, so the
/// source has to outlive it: the children take this state first, the
/// instance then takes `next`, and the children last.
pub(crate) fn transitional(
    previous: &DesiredInstance,
    next: &DesiredInstance,
) -> Option<DesiredInstance> {
    let mut transition = next.clone();
    let mut kept = false;
    for component in &previous.topology.components {
        let id = component.descriptor.id();
        if !generated_bridge_source(previous, component) {
            continue;
        }
        if next
            .topology
            .components
            .iter()
            .any(|component| component.descriptor.id() == id)
        {
            continue;
        }
        let topology = &mut transition.topology;
        topology
            .components
            .retain(|component| component.descriptor.id() != id);
        topology.relationships.retain(|relationship| {
            relationship.definition.from.component != *id
                && relationship.definition.to.component != *id
        });
        topology.components.push(component.clone());
        match previous.configuration.components.get(id) {
            Some(record) => {
                transition
                    .configuration
                    .components
                    .insert(id.clone(), record.clone());
            }
            None => {
                transition.configuration.components.remove(id);
            }
        }
        kept = true;
    }
    if !kept {
        return None;
    }
    transition.configuration.retain_known(&transition.topology);
    Some(transition)
}

/// The directives of `directives` that apply to an instance that runs
/// `proposed`: `replace` and `restart` of the components it runs.
pub fn applicable_directives(
    proposed: &DesiredInstance,
    directives: &[ChangeDirective],
) -> Vec<ChangeDirective> {
    let has = |id: &ComponentId| {
        proposed
            .topology
            .components
            .iter()
            .any(|component| component.descriptor.id() == id)
    };
    directives
        .iter()
        .filter_map(|directive| {
            let directive = match directive {
                ChangeDirective::Replace(ids) => {
                    ChangeDirective::Replace(ids.iter().filter(|id| has(id)).cloned().collect())
                }
                ChangeDirective::Restart(ids) => {
                    ChangeDirective::Restart(ids.iter().filter(|id| has(id)).cloned().collect())
                }
                _ => return None,
            };
            match &directive {
                ChangeDirective::Replace(ids) | ChangeDirective::Restart(ids) if ids.is_empty() => {
                    None
                }
                _ => Some(directive),
            }
        })
        .collect()
}

/// The bridge source at the other end of the bridge reaction `id` of
/// `desired`, when DrasiLib generated both for an input that crosses an
/// isolation boundary (4.6); none for any other component. A rebuild of
/// the reaction's producer reaches the source's subscriber through the pair.
pub(crate) fn bridge_partner(desired: &DesiredInstance, id: &ComponentId) -> Option<ComponentId> {
    desired
        .configuration
        .origin(id)
        .filter(|origin| origin.field == crate::definition::BRIDGE_FIELD)?;
    let component = desired
        .topology
        .components
        .iter()
        .find(|component| component.descriptor.id() == id)?;
    let ComponentConstruction::Factory(specification) = &component.construction else {
        return None;
    };
    if specification.implementation.name.as_ref() != crate::definition::BRIDGE_REACTION_KIND {
        return None;
    }
    let receiver = specification
        .configuration
        .get("receiverEndpoint")
        .and_then(ConfigurationValue::literal)?
        .as_str()
        .and_then(|receiver| ComponentId::try_new(receiver).ok())?;
    desired
        .topology
        .components
        .iter()
        .any(|component| {
            component.descriptor.id() == &receiver && generated_bridge_source(desired, component)
        })
        .then_some(receiver)
}

/// The updates of `pending` that a rebuild in another instance causes in
/// the child of `group` (7.3): each one of a generated bridge source the
/// group runs, and each one of a component of the group that reads such a
/// source, directly or through other components of the group.
pub(crate) fn crossing_rebuilds(
    desired: &DesiredInstance,
    pending: &[AcceptedComponentUpdate],
    group: &str,
) -> BTreeMap<ComponentId, AcceptedPlan> {
    let planned: BTreeMap<&ComponentId, &AcceptedComponentUpdate> = pending
        .iter()
        .filter(|update| group_of(desired, &update.component_id) == Some(group))
        .map(|update| (&update.component_id, update))
        .collect();
    let mut reached: Vec<&ComponentId> = desired
        .topology
        .components
        .iter()
        .filter(|component| {
            planned.contains_key(component.descriptor.id())
                && generated_bridge_source(desired, component)
        })
        .map(|component| component.descriptor.id())
        .collect();
    let mut rebuilds = BTreeMap::new();
    while let Some(id) = reached.pop() {
        let Some(update) = planned.get(id) else {
            continue;
        };
        if rebuilds
            .insert(
                id.clone(),
                AcceptedPlan::new(update.operation_id.clone(), update.plan),
            )
            .is_some()
        {
            continue;
        }
        reached.extend(
            desired
                .topology
                .relationships
                .iter()
                .filter(|edge| &edge.definition.from.component == id)
                .map(|edge| &edge.definition.to.component),
        );
    }
    rebuilds
}

/// The operations that make `current`, the configuration of the child of
/// `share`'s group, its share: their difference ([`super::diff`]), with
/// each update the parent planned for a component the child keeps attached
/// to its component's `updated` operation, one with equal images when
/// nothing else of it changes. A component the share adds is built from
/// it, and takes no plan.
///
/// # Errors
///
/// As for [`super::diff`].
pub fn share_operations(
    current: &DesiredInstance,
    share: &IsolatedShare,
) -> crate::error::Result<Vec<ConfigurationOperation>> {
    let mut operations = super::diff(current, &share.desired)?;
    if share.rebuilds.is_empty() {
        return Ok(operations);
    }
    let before = super::configuration_records(current)?;
    let after = super::configuration_records(&share.desired)?;
    for (id, plan) in &share.rebuilds {
        let key = RecordKey::Component(id.clone());
        if let Some(operation) = operations
            .iter_mut()
            .find(|operation| operation.key() == key)
        {
            operation.set_plan(plan.clone());
            continue;
        }
        if let (Some(before), Some(after)) = (before.get(&key), after.get(&key)) {
            let position = operations.partition_point(|operation| operation.key() < key);
            operations.insert(
                position,
                ConfigurationOperation::Updated {
                    before: before.clone(),
                    after: after.clone(),
                    plan: Some(plan.clone()),
                },
            );
        }
    }
    Ok(operations)
}
