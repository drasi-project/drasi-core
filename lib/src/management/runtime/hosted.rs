// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A host's change of its own components, and the author's change laid
//! under them (4.7).

use super::*;
use crate::definition::{
    CompileContext, DefinitionError, DefinitionIssue, GraphDefinition, RoleSection,
};
use crate::management::apply as requests;
use crate::management::hosted::{self, HostChange};

impl Driver {
    /// The whole proposed state of `change`: the current configuration
    /// without the components it removes, with the components it puts
    /// merged in (7.8) as the owner's own.
    pub(super) fn compile_host(
        &self,
        change: &HostChange,
        control: &GraphControl,
        ids: &mut ComponentIds,
    ) -> Result<DesiredInstance> {
        let current = &self.current.desired;
        let owner = change.owner.as_str();
        let mut issues = Vec::new();
        if !self.host_owners.contains(owner) {
            issues.push(DefinitionIssue::new(
                "owner",
                format!(
                    "`{owner}` is not a host of this instance; the program declares its hosts with `with_host_owner`"
                ),
            ));
            return Err(DefinitionError { issues }.into());
        }
        let put = &change.put;
        for (key, written) in [
            ("instance", put.instance.is_some()),
            ("defaults", put.defaults.is_some()),
            ("parameters", !put.parameters.is_empty()),
            ("isolation", !put.isolation.is_empty()),
        ] {
            if written {
                issues.push(DefinitionIssue::new(
                    format!("put.{key}"),
                    format!(
                        "`{key}` describes the author's instance; a host's change cannot write it"
                    ),
                ));
            }
        }
        let owned = hosted::owned(current);
        let owned_providers = hosted::owned_providers(current);
        let mut removed = BTreeSet::new();
        let mut removed_providers = BTreeSet::new();
        for (index, name) in change.remove.iter().enumerate() {
            let component = current
                .topology
                .components
                .iter()
                .find(|component| component.name.as_str() == name)
                .map(|component| component.descriptor.id())
                .filter(|id| owned.get(*id).is_some_and(|holder| *holder == owner));
            let provider = owned_providers
                .iter()
                .find(|((_, each), holder)| each == name && **holder == owner)
                .map(|(key, _)| key.clone());
            match (component, provider) {
                (Some(id), _) => {
                    removed.insert(id.clone());
                }
                (None, Some(provider)) => {
                    removed_providers.insert(provider);
                }
                (None, None) => issues.push(DefinitionIssue::new(
                    format!("remove[{index}]"),
                    format!("`{name}` is not a component, store or provider of host `{owner}`"),
                )),
            }
        }
        // Where each name the request puts is written.
        let mut putting: BTreeMap<&String, String> = put
            .components()
            .map(|(section, name, _)| (name, format!("put.{}.{name}", section.key())))
            .collect();
        for (key, names) in [
            ("stateStores", put.state_stores.keys().collect::<Vec<_>>()),
            ("secretStores", put.secret_stores.keys().collect()),
            ("identityProviders", put.identity_providers.keys().collect()),
        ] {
            for name in names {
                putting.insert(name, format!("put.{key}.{name}"));
            }
        }
        for (name, location) in &putting {
            let location = location.clone();
            if change.remove.iter().any(|each| each == *name) {
                issues.push(DefinitionIssue::new(
                    location,
                    format!("the request both puts and removes `{name}`"),
                ));
                continue;
            }
            let component = current
                .topology
                .components
                .iter()
                .find(|each| each.name.as_str() == name.as_str())
                .map(|each| owned.get(each.descriptor.id()).copied());
            let provider = current
                .providers
                .iter()
                .find(|each| &each.name == *name)
                .map(|each| each.owner.as_deref());
            if let Some(holder) = component
                .or(provider)
                .filter(|holder| *holder != Some(owner))
            {
                let holder = holder.map_or_else(
                    || "the author's configuration".to_owned(),
                    |holder| format!("host `{holder}`"),
                );
                issues.push(DefinitionIssue::new(
                    location,
                    format!("`{name}` belongs to {holder}"),
                ));
            }
        }
        let mut base = requests::without(current, &removed);
        for (section, name) in &removed_providers {
            let Some(resource) = crate::management::provider_resource(*section, name) else {
                continue;
            };
            if let Some(user) = hosted::uses(&base, &resource) {
                issues.push(DefinitionIssue::new(
                    "remove",
                    format!("component `{user}` uses `{name}`, which the request removes; remove it or put it without that"),
                ));
            }
        }
        if !issues.is_empty() {
            return Err(DefinitionError { issues }.into());
        }
        hosted::without_providers(&mut base, &removed_providers);
        // No removal is refused for what a reader requires
        // (`lib/spec/graph_topology.qnt`, T1, T3): each component that stays
        // and reads a removed one is compiled again from its export, taken
        // before the removal, and waits for the removed name. The owner's
        // own readers go with its `put`; another owner's are compiled as
        // that owner's.
        let mut definition = put.clone();
        definition.version = GraphDefinition::new().version;
        let mut others: BTreeMap<Option<String>, GraphDefinition> = BTreeMap::new();
        for (holder, section, name, entry) in self.waiting_readers(current, &removed, &putting)? {
            if holder.as_deref() == Some(owner) {
                definition.section_mut(section).insert(name, entry);
            } else {
                others
                    .entry(holder)
                    .or_default()
                    .section_mut(section)
                    .insert(name, entry);
            }
        }
        for (holder, readers) in others {
            base =
                self.compile_definition(&readers, &base, true, control, ids, holder.as_deref())?;
        }
        if definition.components().next().is_none()
            && definition.state_stores.is_empty()
            && definition.secret_stores.is_empty()
            && definition.identity_providers.is_empty()
        {
            return Ok(base);
        }
        // A refusal is located in the request, under `put`.
        self.compile_definition(&definition, &base, true, control, ids, Some(owner))
            .map_err(|error| match error.downcast::<DefinitionError>() {
                Ok(mut refused) => {
                    for issue in &mut refused.issues {
                        issue.location = if issue.location.is_empty() {
                            "put".to_owned()
                        } else {
                            format!("put.{}", issue.location)
                        };
                    }
                    refused.into()
                }
                Err(error) => error,
            })
    }

    /// The entry of each component of `current` that stays when `removed`
    /// go and reads one of them, except those named in `putting`, with its
    /// owner: as its export writes it before the removal, so that compiled
    /// again it waits for the removed name (`lib/spec/graph_topology.qnt`,
    /// T3). A reader that has no entry cannot wait: the removal is refused
    /// at `remove`.
    fn waiting_readers(
        &self,
        current: &DesiredInstance,
        removed: &BTreeSet<ComponentId>,
        putting: &BTreeMap<&String, String>,
    ) -> Result<
        Vec<(
            Option<String>,
            RoleSection,
            String,
            crate::definition::ComponentEntry,
        )>,
    > {
        let export = CompileContext::new(&self.factories, &self.instance_id)
            .with_provider_registry(&self.temporary.providers);
        let named = |id: &ComponentId| {
            current
                .topology
                .components
                .iter()
                .find(|component| component.descriptor.id() == id)
        };
        let gone: BTreeSet<String> = removed
            .iter()
            .filter_map(&named)
            .map(|component| component.name.to_string())
            .collect();
        let names: BTreeSet<String> = current
            .topology
            .components
            .iter()
            .map(|component| component.name.to_string())
            .collect();
        let mut exports: BTreeMap<Option<String>, GraphDefinition> = BTreeMap::new();
        let mut readers = Vec::new();
        let mut issues = Vec::new();
        for id in requests::readers_of(current, removed) {
            let Some(reader) = named(&id).filter(|reader| {
                !putting
                    .keys()
                    .any(|name| name.as_str() == reader.name.as_str())
            }) else {
                continue;
            };
            let holder = current.configuration.owner(&id).map(str::to_owned);
            let section = RoleSection::of(reader.role);
            let name = reader.name.to_string();
            let entry = match &holder {
                Some(holder) => exports
                    .entry(Some(holder.clone()))
                    .or_insert_with(|| crate::definition::export_owned(current, &export, holder))
                    .section(section)
                    .get(&name)
                    .cloned(),
                None => match crate::definition::export_component(current, &export, &id) {
                    Ok(crate::definition::ComponentExport::Entry(entry)) => Some(entry),
                    Ok(crate::definition::ComponentExport::NoEntry(_)) => None,
                    Err(refused) => {
                        issues.push(DefinitionIssue::new(
                            format!("{}.{name}", section.key()),
                            refused.to_string(),
                        ));
                        continue;
                    }
                },
            };
            match entry {
                Some(mut entry) => {
                    hosted::rewire(&mut entry, &gone, &BTreeMap::new(), &names);
                    readers.push((holder, section, name, entry));
                }
                None => issues.push(DefinitionIssue::new(
                    "remove",
                    format!(
                        "component `{name}` reads a component the request removes and cannot wait for it (it has no entry); remove it too"
                    ),
                )),
            }
        }
        if !issues.is_empty() {
            return Err(DefinitionError { issues }.into());
        }
        Ok(readers)
    }

    /// `proposed`, the author's change of `current`, with the host-owned
    /// components of `current` laid over it again (4.7). Each is compiled
    /// again from its export, so that what its settings derive from its
    /// inputs follows them: an input from a component the change removes
    /// (a rename without `id` included) is kept as written and waits for
    /// that name (`lib/spec/graph_topology.qnt`, T2, T3), and one from a
    /// component renamed with its `id` is kept under the new name.
    pub(super) fn rehost(
        &self,
        current: &DesiredInstance,
        proposed: DesiredInstance,
        control: &GraphControl,
        ids: &mut ComponentIds,
    ) -> Result<DesiredInstance> {
        let owned = hosted::owned(current);
        let owners = hosted::owners(current);
        if owners.is_empty() {
            return Ok(proposed);
        }
        let named = |desired: &DesiredInstance| -> BTreeMap<ComponentId, String> {
            desired
                .topology
                .components
                .iter()
                .filter(|component| {
                    desired
                        .configuration
                        .origin(component.descriptor.id())
                        .is_none()
                })
                .map(|component| {
                    (
                        component.descriptor.id().clone(),
                        component.name.to_string(),
                    )
                })
                .collect()
        };
        let before = named(current);
        let mut result = proposed;
        let registry = self.factories.clone();
        for owner in owners.iter().map(String::as_str) {
            let after = named(&result);
            // A component the change removes is gone; one renamed with its
            // `id` keeps its ID, and is read under its new name.
            let gone: BTreeSet<String> = before
                .iter()
                .filter(|(id, _)| !owned.contains_key(*id) && !after.contains_key(*id))
                .map(|(_, name)| name.clone())
                .collect();
            let renamed: BTreeMap<String, String> = before
                .iter()
                .filter(|(id, _)| !owned.contains_key(*id))
                .filter_map(|(id, name)| {
                    let new = after.get(id)?;
                    (new != name).then(|| (name.clone(), new.clone()))
                })
                .collect();
            let names: BTreeSet<String> = before.values().cloned().collect();
            let export = CompileContext::new(&registry, &self.instance_id)
                .with_provider_registry(&self.temporary.providers);
            let mut definition = crate::definition::export_owned(current, &export, owner);
            for section in RoleSection::ALL {
                for entry in definition.section_mut(section).values_mut() {
                    hosted::rewire(entry, &gone, &renamed, &names);
                }
            }
            // The owner's components as they are, so that each entry keeps
            // its ID and what was generated for it.
            let mut base = result.clone();
            for component in &current.topology.components {
                let id = component.descriptor.id();
                let holder = owned.get(id).copied().or_else(|| {
                    current
                        .configuration
                        .origin(id)
                        .and_then(|origin| owned.get(&origin.component).copied())
                });
                if holder == Some(owner) {
                    base.topology.components.push(component.clone());
                    if let Some(record) = current.configuration.components.get(id) {
                        base.configuration
                            .components
                            .insert(id.clone(), record.clone());
                    }
                }
            }
            let compiled = {
                let parameters: BTreeMap<String, serde_json::Value> = self
                    .parameters
                    .iter()
                    .filter(|(name, _)| base.parameters.contains_key(*name))
                    .map(|(name, value)| (name.clone(), value.clone()))
                    .collect();
                let owners = hosted::reserved(&self.host_owners, current);
                // A host's own definition supplies no application component.
                let mut host = self.host_facts();
                host.application_components.clear();
                let context = CompileContext::new(&self.factories, &self.instance_id)
                    .with_provider_registry(&self.temporary.providers)
                    .with_parameters(&parameters)
                    .with_host_facts(&host)
                    .with_current(&base)
                    .with_external_ids(control.allows_external_component_ids())
                    .with_host_owners(&owners)
                    .with_owner(owner);
                crate::definition::compile_merge(&definition, &context, ids)?
            };
            result = requests::overlay(&result, compiled);
        }
        Ok(result)
    }

    /// The host-owned components of `proposed` the request recreates: those
    /// whose inputs it changes while they are built and their factory binds
    /// its own inputs. Until inputs can be rebound in place (CW-94), adding
    /// or removing such an input recreates the component (4.7).
    pub(super) fn host_recreations(
        &self,
        proposed: &DesiredInstance,
        control: &GraphControl,
    ) -> Vec<ComponentId> {
        let publication = control.registry_snapshot();
        hosted::owned(proposed)
            .into_keys()
            .filter(|id| {
                self.current
                    .desired
                    .topology
                    .components
                    .iter()
                    .find(|component| component.descriptor.id() == id)
                    .is_some_and(|before| match &before.construction {
                        ComponentConstruction::Factory(specification) => {
                            self.rebinds_inputs(&publication, proposed, id, specification)
                        }
                        ComponentConstruction::External { .. } => false,
                    })
            })
            .collect()
    }
}
