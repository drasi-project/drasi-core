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
//! (`internals::apply_operations`) without compiling anything.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use anyhow::Context;
use async_trait::async_trait;
use drasi_contracts::configuration_change::ChangeDirective;

use super::DesiredInstance;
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
    /// The directives of the parent's accepted change for components the
    /// child runs, by ID: the words of the request, which the child plans.
    /// Each applies to the child only while it runs the component
    /// (`internals::applicable_directives`).
    pub directives: Vec<ChangeDirective>,
    /// The components of the group whose change in the parent says that it stops them at once
    /// ([`super::ChangeRequest::stop_at_once`]), for `internals::apply_operations`. Every
    /// other one that the share stops finishes its work first.
    pub at_once: BTreeSet<ComponentId>,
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
pub(crate) fn group_of<'a>(desired: &'a DesiredInstance, id: &ComponentId) -> Option<&'a str> {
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
/// their records name no group. The child has their data in a place of its own, so the
/// beginning of each has the name of the group in it
/// ([`ComponentRecord::beginning`](super::ComponentRecord::beginning)).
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
        .component_resources
        .retain(|id, _| members.contains(id));
    topology
        .component_plugins
        .retain(|id, _| members.contains(id));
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
    if let Some(group) = group {
        for record in share.configuration.components.values_mut() {
            record.isolation = None;
            let beginning = super::beginnings::in_a_group(group, record.beginning.as_deref());
            record.beginning = Some(beginning);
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
/// `proposed`: those of the components it runs.
#[cfg(feature = "internals")]
pub(crate) fn applicable_directives(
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
    let kept = |ids: &[ComponentId]| ids.iter().filter(|id| has(id)).cloned().collect();
    directives
        .iter()
        .map(|directive| match directive {
            ChangeDirective::Replace(ids) => ChangeDirective::Replace(kept(ids)),
            ChangeDirective::BeginAgain(ids) => ChangeDirective::BeginAgain(kept(ids)),
            ChangeDirective::Restart(ids) => ChangeDirective::Restart(kept(ids)),
        })
        .filter(|directive| !directive.components().is_empty())
        .collect()
}
