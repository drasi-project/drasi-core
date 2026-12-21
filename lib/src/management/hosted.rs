// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Host-owned components (4.7): components a host adds to an instance for a
//! feature it provides, kept out of the author's definition.
//!
//! Each is stored with its owner ([`super::ComponentRecord::owner`]) and a
//! name that begins with the owner's reserved prefix. An author's apply,
//! merge or preview never matches, adds, updates or removes one; when the
//! author's change removes or renames a component one reads, the same change
//! drops that input. The host changes its own components with
//! [`crate::DrasiLib::apply`] and [`super::Request::host`], through the same configuration
//! change as every other request, with the owner recorded on it.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::{DesiredInstance, ReferenceAddress, ResourceOrigin};
use crate::definition::{
    BootstrapEntry, ComponentEntry, GraphDefinition, InputEntry, ResourceRole,
};
use crate::graph::{ComponentConstruction, ComponentId, ConfigurationValue, ResourceId};

/// A host's change of its own components, stores and providers (4.7).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HostChange {
    /// The host, as declared with
    /// [`crate::DrasiLibBuilder::with_host_owner`].
    pub owner: String,
    /// What the host adds, or replaces as a whole: components in their role
    /// sections and stores, secret stores and identity providers in theirs,
    /// each named with the owner's prefix, `<owner>.`. Their inputs and
    /// references name the author's components and stores or the host's
    /// own. `instance`, `defaults`, `parameters` and `isolation` describe the
    /// author's instance and are refused.
    #[serde(default)]
    pub put: GraphDefinition,
    /// Components, stores and providers of the host's own that it removes; a
    /// component with everything it holds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove: Vec<String>,
}

/// The host-owned components of `desired`, with their owners.
pub(crate) fn owned(desired: &DesiredInstance) -> BTreeMap<ComponentId, &str> {
    desired
        .configuration
        .components
        .iter()
        .filter_map(|(id, record)| Some((id.clone(), record.owner.as_deref()?)))
        .collect()
}

/// The host-owned stores, secret stores and identity providers of
/// `desired`, by section and name, with their owners.
pub(crate) fn owned_providers(desired: &DesiredInstance) -> BTreeMap<(ResourceRole, String), &str> {
    desired
        .providers
        .iter()
        .filter_map(|provider| {
            Some((
                (provider.role, provider.name.clone()),
                provider.owner.as_deref()?,
            ))
        })
        .collect()
}

/// Every host that owns a component, store or provider of `desired`.
pub(crate) fn owners(desired: &DesiredInstance) -> BTreeSet<String> {
    owned(desired)
        .into_values()
        .chain(owned_providers(desired).into_values())
        .map(str::to_owned)
        .collect()
}

/// The hosts whose prefixes are reserved: those declared and those that
/// own something of `desired`.
pub(crate) fn reserved(declared: &BTreeSet<String>, desired: &DesiredInstance) -> BTreeSet<String> {
    let mut owners = declared.clone();
    owners.extend(self::owners(desired));
    owners
}

/// `desired` without its host-owned components, stores and providers: the
/// author's part.
pub(crate) fn authored(desired: &DesiredInstance) -> DesiredInstance {
    let owned: BTreeSet<ComponentId> = owned(desired).into_keys().collect();
    let providers: BTreeSet<(ResourceRole, String)> =
        owned_providers(desired).into_keys().collect();
    let mut authored = if owned.is_empty() {
        desired.clone()
    } else {
        super::apply::without(desired, &owned)
    };
    without_providers(&mut authored, &providers);
    authored
}

/// Takes the stores and providers `removed` out of `desired`, with their
/// resource entries and the references written in their settings.
pub(crate) fn without_providers(
    desired: &mut DesiredInstance,
    removed: &BTreeSet<(ResourceRole, String)>,
) {
    if removed.is_empty() {
        return;
    }
    desired
        .providers
        .retain(|provider| !removed.contains(&(provider.role, provider.name.clone())));
    let resources: BTreeSet<ResourceId> = desired
        .configuration
        .resource_origins
        .iter()
        .filter(|(_, origin)| {
            matches!(origin, ResourceOrigin::Provider { role: section, name } if removed.contains(&(*section, name.clone())))
        })
        .map(|(resource, _)| resource.clone())
        .collect();
    let topology = &mut desired.topology;
    topology
        .resources
        .retain(|resource| !resources.contains(&resource.id));
    topology
        .resource_configurations
        .retain(|id, _| !resources.contains(id));
    topology
        .resource_dependencies
        .retain(|id, _| !resources.contains(id));
    desired
        .configuration
        .resource_origins
        .retain(|id, _| !resources.contains(id));
    desired
        .configuration
        .references
        .retain(|site| match &site.address {
            ReferenceAddress::Provider {
                role: section,
                name,
                ..
            } => !removed.contains(&(*section, name.clone())),
            ReferenceAddress::Resource { resource, .. } => !resources.contains(resource),
            _ => true,
        });
}

/// Whether a component of `desired` uses the resource `resource`: in its
/// settings or its dependencies.
pub(crate) fn uses(desired: &DesiredInstance, resource: &ResourceId) -> Option<String> {
    desired
        .topology
        .components
        .iter()
        .find(|component| match &component.construction {
            ComponentConstruction::Factory(specification) => {
                specification
                    .dependencies
                    .values()
                    .flatten()
                    .any(|each| each == resource)
                    || specification
                        .configuration
                        .values()
                        .flat_map(ConfigurationValue::resources)
                        .any(|each| each == resource)
            }
            ComponentConstruction::External { .. } => false,
        })
        .map(|component| component.name.to_string())
}

/// `entry` as it reads after the author's change: what it reads from a
/// component of `gone` (removed, or renamed without `id`, which is a
/// removal and an addition) is dropped, and a component `renamed` with its
/// `id`, which is still the same component, is named by its new name. Its
/// inputs, control inputs, bootstrap provider and current-output readers
/// change. `names` are the names of the components it may read, to tell a
/// dotted name from `name.port`.
pub(crate) fn rewire(
    entry: &mut ComponentEntry,
    gone: &BTreeSet<String>,
    renamed: &BTreeMap<String, String>,
    names: &BTreeSet<String>,
) {
    let split = |text: &str| -> (String, Option<String>) {
        if names.contains(text) {
            return (text.to_owned(), None);
        }
        match text.rsplit_once('.') {
            Some((name, port)) => (name.to_owned(), Some(port.to_owned())),
            None => (text.to_owned(), None),
        }
    };
    let rename = |name: &mut String| {
        if let Some(new) = renamed.get(name.as_str()) {
            *name = new.clone();
        }
    };
    let rename_text = |text: &mut String| {
        let (mut name, port) = split(text);
        if renamed.contains_key(&name) {
            rename(&mut name);
            *text = match port {
                Some(port) => format!("{name}.{port}"),
                None => name,
            };
        }
    };
    entry.inputs.retain(|input| {
        let from = match input {
            InputEntry::Name(text) => split(text).0,
            InputEntry::Map(settings) => settings.from.clone(),
        };
        !gone.contains(&from)
    });
    for input in &mut entry.inputs {
        match input {
            InputEntry::Name(text) => rename_text(text),
            InputEntry::Map(settings) => rename(&mut settings.from),
        }
    }
    entry
        .control_inputs
        .retain(|producer| !gone.contains(producer));
    entry.control_inputs.iter_mut().for_each(rename);
    if matches!(&entry.bootstrap, Some(BootstrapEntry::Provider(provider)) if gone.contains(&provider.provider))
    {
        entry.bootstrap = None;
    }
    if let Some(BootstrapEntry::Provider(provider)) = &mut entry.bootstrap {
        rename(&mut provider.provider);
    }
    if let Some(snapshots) = &mut entry.snapshots {
        snapshots
            .outputs
            .retain(|output| !gone.contains(&split(output).0));
        snapshots.outputs.iter_mut().for_each(rename_text);
    }
}
