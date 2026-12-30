// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Compiling a definition into the desired state it describes (section 5).
//!
//! [`compile`](fn@compile) resolves every kind to a registered factory, matches entries
//! to the current components and assigns IDs, declares the stores and
//! providers with their resource entries, turns each component's `config`
//! into stored values with its derived settings, and resolves inputs,
//! and bootstrap into connections. It changes nothing and
//! reports every problem it finds at its place in the document.
//!
//! It then generates each source's admission journal, binds every
//! factory's dependency slots to generated resource entries on the
//! component's store and identity (5.3), and generates a scheduled source
//! for each component whose factory asks for one (4.5). An entry exists only
//! for a store something uses. The built-in kinds' slots are bound as 4.5
//! says for each kind; a transaction's steps resolve among the registered
//! factories; a durable time merge, middleware continuous model or
//! transaction is read only through durable `qos` pipes.
//!
//! Environment and parameter references are resolved with the values of
//! this run before anything is compiled; the compiled state holds the
//! resolved values, and the configuration record keeps each reference and
//! the place its value lands (3.10). A reference where the graph's shape is
//! written is refused.
//!
//! The authored facts the desired state keeps as written (the configuration
//! record, `defaults`, `instance` and the declared providers) are kept in
//! normal form (3.13), which the compile works out as it goes
//! ([`normalize`](fn@normalize) returns it), so that a definition and its
//! normal form compile to one desired state and an export reads it back.

use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, LazyLock},
};

use serde_json::Value;

use super::error::Location;
use super::registry::{ProviderDescriptor, ProviderRegistry};
use super::settings::Settings;
use super::{
    ComponentEntry, DefinitionError, DefinitionIssue, DerivedSetting, GraphDefinition,
    ResourceRole, RoleSection, StateStoreDefault, DERIVED_KEYWORD,
};
use crate::graph::{self as g, ComponentFactory, FactoryRegistry};
use crate::management::references::{self, Run};
use drasi_contracts::configuration_change::SnapshotsBinding;

use crate::management::{
    AuthoredField, ComponentBindings, ComponentRecord, ConfigurationRecord, DesiredInstance,
    DesiredProvider, IdentityBinding, InputField, ReferenceAddress, ReferenceSite, ResourceOrigin,
};

mod generated;
mod inputs;
mod isolation;
mod normal;
mod predictable;
mod providers;
mod recovery;
mod settings;
mod slots;
mod steps;
#[cfg(test)]
pub(crate) mod tests;
mod values;

pub(super) use inputs::DEFAULT_PIPE_CAPACITY;
pub(crate) use isolation::{BRIDGE_FIELD, BRIDGE_REACTION_KIND, BRIDGE_SOURCE_KIND};
pub(super) use normal::{input_entry, secret_reference};
use predictable::placeholder_id;
pub(crate) use values::CONFIGURATION_RESOURCE;
pub(super) use values::{for_check, CheckedValues, ResolvedReference};

/// The kinds DrasiLib generates itself; a definition never names one.
pub(super) const INTERNAL_KINDS: [&str; 1] = [g::QUERY_SCHEDULED_KIND];

/// What is wrong with `kind` written in the section of `role`: it is not
/// written `<publisher>.<role>/<name>`, or it names another role.
pub(super) fn kind_problem(kind: &str, role: drasi_contracts::Role) -> Option<String> {
    match drasi_contracts::Kind::parse(kind) {
        Err(error) => Some(error.to_string()),
        Ok(parsed) if parsed.role() != role => Some(format!(
            "kind `{kind}` is a {} kind; declare it under `{}`",
            parsed.role().words(),
            section_key(parsed.role())
        )),
        Ok(_) => None,
    }
}

/// The key of the definition section that holds `role`'s entries.
pub(super) fn section_key(role: drasi_contracts::Role) -> &'static str {
    role.section()
}

/// The prefix that begins the name of every component host `owner` adds
/// (4.7), and no authored name: `<owner>.`.
pub fn host_prefix(owner: &str) -> String {
    format!("{owner}.")
}

/// What a definition is compiled against.
///
/// Compiling reads the registered factories and, when the instance already
/// has configuration, its current desired state; it changes neither.
#[derive(Clone, Copy)]
pub struct CompileContext<'a> {
    /// The registered component factories.
    pub factories: &'a FactoryRegistry,
    /// The registry of the provider factories the host offers for stores,
    /// secret stores and identity providers, read once per compile.
    pub providers: &'a ProviderRegistry,
    /// The instance's current desired state, when it has one. Entries are
    /// matched to its components by `id`, then by name (7.2).
    pub current: Option<&'a DesiredInstance>,
    /// The instance's ID.
    pub instance_id: &'a str,
    /// The ID of the instance's graph.
    pub graph_id: &'a str,
    /// What the host contributes (5.5): the application components and
    /// stores the program supplies, the temporary directory, whether child
    /// instances run isolated components, and the configuration store.
    pub host: &'a super::HostFacts,
    /// The parameter values given for this run. They are not stored.
    pub parameters: &'a BTreeMap<String, Value>,
    /// Whether this process accepts component IDs DrasiLib did not
    /// allocate, which a builder call may set for the process (3.8); `None`
    /// takes the definition's `instance.allowExternalComponentIds`.
    pub(crate) external_ids: Option<bool>,
    /// The hosts that own components of the instance (4.7); an authored
    /// name may not begin with one's reserved prefix, `<owner>.`.
    pub host_owners: &'a BTreeSet<String>,
    /// The host whose own components the definition holds, when it is a
    /// host's change (4.7): each entry's name begins with its prefix, and
    /// each compiled entry is stored with it as its owner.
    pub(crate) owner: Option<&'a str>,
    /// Whether the instance was seeded. The first definition applied to an
    /// instance built without one seeds it, fixing what only seeding fixes.
    pub(crate) seeded: bool,
}

static NO_NAMES: BTreeSet<String> = BTreeSet::new();
static NO_HOST: LazyLock<super::HostFacts> = LazyLock::new(super::HostFacts::new);
static NO_VALUES: BTreeMap<String, Value> = BTreeMap::new();
static NO_PROVIDERS: LazyLock<ProviderRegistry> = LazyLock::new(ProviderRegistry::new);

impl<'a> CompileContext<'a> {
    /// A context with the registered `factories` and the instance's ID, no
    /// provider factories, no current state and no application components.
    pub fn new(factories: &'a FactoryRegistry, instance_id: &'a str) -> Self {
        Self {
            factories,
            providers: &NO_PROVIDERS,
            current: None,
            instance_id,
            graph_id: g::instance::components::INSTANCE_GRAPH_ID,
            host: &NO_HOST,
            parameters: &NO_VALUES,
            external_ids: None,
            host_owners: &NO_NAMES,
            owner: None,
            seeded: true,
        }
    }

    /// Compiles the first definition applied to an instance built without
    /// one: it seeds the instance.
    pub(crate) fn unseeded(mut self) -> Self {
        self.seeded = false;
        self
    }

    /// The hosts that own components of the instance (4.7): their reserved
    /// prefixes are refused at the start of an authored name.
    pub fn with_host_owners(mut self, owners: &'a BTreeSet<String>) -> Self {
        self.host_owners = owners;
        self
    }

    /// Compiles a host's change of its own components (4.7).
    pub(crate) fn with_owner(mut self, owner: &'a str) -> Self {
        self.owner = Some(owner);
        self
    }

    /// This process's policy for component IDs DrasiLib did not allocate.
    pub(crate) fn with_external_ids(mut self, allowed: bool) -> Self {
        self.external_ids = Some(allowed);
        self
    }

    /// The parameter values given for this run
    /// ([`crate::DrasiLibBuilder::with_parameters`]).
    pub fn with_parameters(mut self, parameters: &'a BTreeMap<String, Value>) -> Self {
        self.parameters = parameters;
        self
    }

    /// The registry of the provider factories the host offers.
    pub fn with_provider_registry(mut self, providers: &'a ProviderRegistry) -> Self {
        self.providers = providers;
        self
    }

    /// What the host contributes: application objects, the temporary
    /// directory, child instances and the configuration store (5.5).
    pub fn with_host_facts(mut self, host: &'a super::HostFacts) -> Self {
        self.host = host;
        self
    }

    /// The instance's current desired state.
    pub fn with_current(mut self, current: &'a DesiredInstance) -> Self {
        self.current = Some(current);
        self
    }
}

/// Compiles `definition` into the desired state it describes.
///
/// The definition is one that [`super::GraphDefinitionExt`] loaded: its
/// structure is checked. Its environment and parameter references resolve
/// with the process environment and the parameter values of `context`.
/// Every component kind resolves to a factory in `context`, and each entry
/// keeps the ID of the current component it matches.
///
/// # Errors
///
/// Returns every problem found, each at its place in the document, for
/// example `continuousModels.late-orders.config.query`.
pub fn compile(
    definition: &GraphDefinition,
    context: &CompileContext<'_>,
) -> Result<DesiredInstance, DefinitionError> {
    compile_into(
        definition,
        context,
        None,
        Mode::Compile,
        &[],
        BTreeSet::new(),
    )
    .map(|(desired, _)| desired)
}

/// The normal form of `definition` (3.13): the definition as written, with
/// every `version` the host resolves filled in, every structural field the
/// author wrote kept as written, inputs in their shortest form,
/// `bootstrap` and `initialState` as rule 8 says, no `id` and no
/// `instance.id`, and secret references in their shortest spelling.
/// References, parameters included, stay as written.
///
/// Normalizing compiles the definition with the factories, provider
/// factories and parameter values of `context`, to learn the versions and
/// ports it needs, and refuses a definition that does not compile. It does
/// not need what only a run supplies: the program's application components,
/// a temporary directory, or the instance the definition names.
///
/// # Errors
///
/// Returns every problem of the definition, each at its place in the
/// document.
pub fn normalize(
    definition: &GraphDefinition,
    context: &CompileContext<'_>,
) -> Result<GraphDefinition, DefinitionError> {
    compile_into(
        definition,
        context,
        None,
        Mode::Normalize,
        &[],
        BTreeSet::new(),
    )
    .map(|(_, normal)| normal)
}

/// Whether a compile is for a run, or only to learn a definition's normal
/// form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Compile,
    /// Skips the checks that depend on the run rather than the document:
    /// the program supplying each application component, the instance's
    /// temporary directory, the instance a definition names, and whether a
    /// chosen `id` is allowed.
    Normalize,
}

/// Compiles `definition` as [`compile`](fn@compile) does, taking the ID of each new
/// component from `ids`, the allocator of a DrasiLib configuration request.
/// DrasiLib accepts a new
/// component only with an ID it allocated, unless the instance allows
/// external IDs, and a retried request replays the same allocations.
///
/// # Errors
///
/// As for [`compile`](fn@compile); an `id` the instance does not have is refused unless
/// the instance allows external IDs.
pub fn compile_with_ids(
    definition: &GraphDefinition,
    context: &CompileContext<'_>,
    ids: &mut g::ComponentIds,
) -> Result<DesiredInstance, DefinitionError> {
    compile_into(
        definition,
        context,
        Some(ids),
        Mode::Compile,
        &[],
        BTreeSet::new(),
    )
    .map(|(desired, _)| desired)
}

/// A component of the current state that a merge keeps as it is (7.8):
/// the merged entries may name it. Its entry holds what naming it needs.
pub(crate) struct Kept {
    section: RoleSection,
    pub(super) name: String,
    entry: ComponentEntry,
    pub(super) component: g::DesiredComponent,
    journal: Option<inputs::Journal>,
    /// The connections into it in the current state, each with its
    /// producer's name.
    pub(super) reads: Vec<(String, g::EdgeDefinition)>,
}

/// Compiles the entries of `definition` merged into the current state of
/// `context` (7.8): nothing the definition does not mention is compiled
/// again. A name in `inputs`, `bootstrap`, `stateStore` or
/// `identity` resolves to the
/// definition's entry, else to what the instance has: its components (by
/// their stored IDs, ports and streams), its declared stores and providers
/// and its parameters. The stored `defaults` and `instance` apply; the
/// definition may write them only as they are.
///
/// The result holds the instance-wide parts of the merged state (providers,
/// parameters, `defaults`, `instance`) and, for the entries only, their
/// components, generated components, connections, resources and records;
/// the caller lays it over the current state.
///
/// # Errors
///
/// As for [`compile_with_ids`]; also `instance` or `defaults` that differ
/// from the stored ones, and a name an entry takes from a kept component.
pub(crate) fn compile_merge(
    definition: &GraphDefinition,
    context: &CompileContext<'_>,
    ids: &mut g::ComponentIds,
) -> Result<DesiredInstance, DefinitionError> {
    let Some(current) = context.current else {
        return compile_with_ids(definition, context, ids);
    };
    let frame = super::frame(current, context);
    let mut merged = definition.clone();
    merged.parameters = frame.parameters;
    merged.parameters.extend(definition.parameters.clone());
    merged.instance = definition.instance.clone().or(frame.instance);
    merged.defaults = definition.defaults.clone().or(frame.defaults);
    for (name, group) in frame.isolation {
        merged.isolation.entry(name).or_insert(group);
    }
    let named: BTreeSet<&String> = definition
        .state_stores
        .keys()
        .chain(definition.secret_stores.keys())
        .chain(definition.identity_providers.keys())
        .collect();
    let framed: BTreeSet<String> = frame
        .state_stores
        .keys()
        .chain(frame.secret_stores.keys())
        .chain(frame.identity_providers.keys())
        .filter(|name| !named.contains(name))
        .cloned()
        .collect();
    for (name, entry) in frame.state_stores {
        if !named.contains(&name) {
            merged.state_stores.insert(name, entry);
        }
    }
    for (name, entry) in frame.secret_stores {
        if !named.contains(&name) {
            merged.secret_stores.insert(name, entry);
        }
    }
    for (name, entry) in frame.identity_providers {
        if !named.contains(&name) {
            merged.identity_providers.insert(name, entry);
        }
    }
    let kept = kept(current, context.owner.is_some());
    resolve_waits(definition, &mut merged, current, context)?;
    let (mut desired, _) = compile_into(&merged, context, Some(ids), Mode::Compile, &kept, framed)?;
    // A store or provider the merge keeps keeps its owner (4.7).
    for provider in &mut desired.providers {
        if let Some(stored) = current
            .providers
            .iter()
            .find(|stored| stored.role == provider.role && stored.name == provider.name)
        {
            if !named.contains(&provider.name) {
                provider.owner = stored.owner.clone();
            }
        }
    }
    let mut issues = Vec::new();
    if definition.instance.is_some() && desired.instance != current.instance {
        issues.push(DefinitionIssue::new(
            "instance",
            "`instance` describes the whole instance: a merge may write it only as the instance has it; apply the whole definition to change it",
        ));
    }
    if definition.defaults.is_some() && desired.defaults != current.defaults {
        issues.push(DefinitionIssue::new(
            "defaults",
            "`defaults` describes the whole instance: a merge may write it only as the instance has it; apply the whole definition to change it",
        ));
    }
    if issues.is_empty() {
        issues.extend(closed_cycles(definition, current, &desired));
    }
    if issues.is_empty() {
        Ok(desired)
    } else {
        Err(DefinitionError { issues })
    }
}

/// The data cycles the merge closes, each refused at an entry of the merge
/// on it (`graph_topology.qnt`, rule "cycle"): a name a component waits for
/// counts, since the merge that adds the part connects it.
fn closed_cycles(
    definition: &GraphDefinition,
    current: &DesiredInstance,
    compiled: &DesiredInstance,
) -> Vec<DefinitionIssue> {
    let merged = crate::management::apply::overlay(current, compiled.clone());
    let Err(error) = merged.topology.validate_structure() else {
        return Vec::new();
    };
    let message = error.to_string();
    if !message.contains("cycle") {
        return Vec::new();
    }
    let mut readers: BTreeMap<&g::ComponentId, BTreeSet<&g::ComponentId>> = BTreeMap::new();
    for edge in &merged.topology.relationships {
        readers
            .entry(&edge.definition.from.component)
            .or_default()
            .insert(&edge.definition.to.component);
    }
    let on_cycle = |start: &g::ComponentId| {
        let mut seen = BTreeSet::new();
        let mut next: Vec<&g::ComponentId> =
            readers.get(start).into_iter().flatten().copied().collect();
        while let Some(id) = next.pop() {
            if id == start {
                return true;
            }
            if seen.insert(id) {
                next.extend(readers.get(id).into_iter().flatten().copied());
            }
        }
        false
    };
    definition
        .components()
        .filter(|(_, name, _)| {
            compiled
                .topology
                .components
                .iter()
                .find(|component| component.name.as_str() == name.as_str())
                .is_some_and(|component| on_cycle(component.descriptor.id()))
        })
        .map(|(section, name, _)| {
            DefinitionIssue::new(
                Location::root().key(section.key()).key(name).as_str(),
                format!("the compiled graph is invalid: {message}"),
            )
        })
        .collect()
}

/// Adds to `merged` the entry of each component of `current` that waits
/// for a part the merge of `definition` adds, renames to or declares
/// (`graph_topology.qnt`, T4): a producer or bootstrap provider by the name
/// it waits for, a store, secret store or identity provider it is bound to
/// that is absent, or a secret store or identity provider its scope lacks
/// (the merge declares one of that role). Each is compiled again from its
/// export, so its wait is resolved
/// by this request: the input is connected and bound to the part's ID, and
/// what the compiler derives from the part is derived now. The graph never
/// resolves a wait by itself.
fn resolve_waits(
    definition: &GraphDefinition,
    merged: &mut GraphDefinition,
    current: &DesiredInstance,
    context: &CompileContext<'_>,
) -> Result<(), DefinitionError> {
    let names: BTreeSet<&str> = merged
        .components()
        .map(|(_, name, _)| name.as_str())
        .chain(
            current
                .topology
                .components
                .iter()
                .map(|component| component.name.as_str()),
        )
        .collect();
    let declared: BTreeSet<g::ResourceId> = definition
        .state_stores
        .keys()
        .filter_map(|name| crate::management::provider_resource(ResourceRole::StateStore, name))
        .chain(definition.identity_providers.keys().filter_map(|name| {
            crate::management::provider_resource(ResourceRole::IdentityProvider, name)
        }))
        .chain(definition.secret_stores.keys().filter_map(|name| {
            crate::management::provider_resource(ResourceRole::SecretStore, name)
        }))
        .collect();
    // The scope's store or provider of a role is resolved by a merge that
    // declares one of that role.
    let scope: BTreeSet<ResourceRole> = [
        (
            ResourceRole::SecretStore,
            !definition.secret_stores.is_empty(),
        ),
        (
            ResourceRole::IdentityProvider,
            !definition.identity_providers.is_empty(),
        ),
    ]
    .into_iter()
    .filter(|(_, declared)| *declared)
    .map(|(role, _)| role)
    .collect();
    let present: BTreeSet<&g::ResourceId> = current
        .topology
        .resources
        .iter()
        .map(|resource| &resource.id)
        .collect();
    let mut entries = Vec::new();
    let mut owned_export: Option<GraphDefinition> = None;
    for component in &current.topology.components {
        let id = component.descriptor.id();
        if current.configuration.origin(id).is_some()
            || current.configuration.owner(id) != context.owner
        {
            continue;
        }
        let section = RoleSection::of(component.role);
        if merged
            .section(section)
            .contains_key(component.name.as_str())
        {
            continue;
        }
        let awaiting = current
            .configuration
            .components
            .get(id)
            .map(|record| &record.awaiting);
        let producer = awaiting.is_some_and(|awaiting| {
            awaiting.inputs.iter().any(|input| {
                crate::management::names_present(&input.entry, &names)
                    || crate::management::awaited_store(&input.entry)
                        .is_some_and(|store| definition.state_stores.contains_key(store))
            }) || awaiting
                .bootstrap
                .as_ref()
                .is_some_and(|provider| names.contains(provider.provider.as_str()))
        });
        let resource = !producer
            && (needed_resources(current, component).iter().any(|resource| {
                !present.contains(resource)
                    && (declared.contains(resource)
                        || crate::management::scope_role(resource)
                            .is_some_and(|role| scope.contains(&role)))
            }) || awaiting
                .is_some_and(|awaiting| awaiting.scope.iter().any(|role| scope.contains(role))));
        if !producer && !resource {
            continue;
        }
        // A host's component is compiled again from the host's own export.
        if let Some(owner) = context.owner {
            let owned =
                owned_export.get_or_insert_with(|| super::export_owned(current, context, owner));
            if let Some(entry) = owned.section(section).get(component.name.as_str()) {
                entries.push((section, component.name.to_string(), entry.clone()));
            }
            continue;
        }
        match super::export_component(current, context, id) {
            Ok(super::ComponentExport::Entry(entry)) => {
                entries.push((section, component.name.to_string(), entry))
            }
            Ok(super::ComponentExport::NoEntry(_)) => {}
            Err(refused) => {
                return Err(DefinitionError::single(
                    Location::root()
                        .key(section.key())
                        .key(component.name.as_str())
                        .as_str(),
                    refused.to_string(),
                ))
            }
        }
    }
    for (section, name, entry) in entries {
        merged.section_mut(section).insert(name, entry);
    }
    Ok(())
}

/// The resources `component` is bound to and those its settings read from
/// (a secret store), with every resource they depend on.
fn needed_resources(
    desired: &DesiredInstance,
    component: &g::DesiredComponent,
) -> BTreeSet<g::ResourceId> {
    let g::ComponentConstruction::Factory(specification) = &component.construction else {
        return BTreeSet::new();
    };
    let mut needed: BTreeSet<g::ResourceId> = BTreeSet::new();
    let mut next: Vec<g::ResourceId> = specification
        .dependencies
        .values()
        .flatten()
        .chain(
            specification
                .configuration
                .values()
                .flat_map(g::ConfigurationValue::resources),
        )
        .cloned()
        .collect();
    while let Some(resource) = next.pop() {
        if needed.insert(resource.clone()) {
            next.extend(
                desired
                    .topology
                    .resource_dependencies
                    .get(&resource)
                    .into_iter()
                    .flat_map(|dependencies| dependencies.keys().cloned()),
            );
        }
    }
    needed
}

/// The declared components of `current`, as a merge can name them: a
/// host's own components only for a host's change (4.7).
fn kept(current: &DesiredInstance, host: bool) -> Vec<Kept> {
    let topology = &current.topology;
    let names: BTreeMap<&g::ComponentId, &g::DesiredComponent> = topology
        .components
        .iter()
        .map(|component| (component.descriptor.id(), component))
        .collect();
    topology
        .components
        .iter()
        .filter(|component| {
            let id = component.descriptor.id();
            current.configuration.origin(id).is_none()
                && (host || current.configuration.owner(id).is_none())
        })
        .map(|component| {
            let id = component.descriptor.id();
            let section = RoleSection::of(component.role);
            let bindings = current
                .configuration
                .components
                .get(id)
                .map(|record| record.bindings.clone())
                .unwrap_or_default();
            let (kind, version) = match &component.construction {
                g::ComponentConstruction::Factory(specification)
                    if !crate::application::kinds::is_application(
                        &specification.implementation,
                    ) =>
                {
                    (
                        specification.implementation.name.to_string(),
                        Some(specification.implementation.version.to_string()),
                    )
                }
                _ => (
                    drasi_contracts::Role::from(component.role)
                        .application_kind()
                        .to_owned(),
                    None,
                ),
            };
            let bootstrap = topology.relationships.iter().find_map(|edge| {
                let provider = names.get(&edge.definition.from.component)?;
                (edge.definition.to.component == *id
                    && provider.role == g::ComponentRole::BootstrapProvider)
                    .then(|| {
                        super::BootstrapEntry::Provider(super::BootstrapProvider {
                            provider: provider.name.to_string(),
                            pipe: None,
                        })
                    })
            });
            let journal =
                current
                    .configuration
                    .resource_origins
                    .iter()
                    .find_map(|(resource, origin)| {
                        let ResourceOrigin::Channel { component, .. } = origin else {
                            return None;
                        };
                        let Some(g::ResourceEntry::Qos {
                            channel,
                            recovery:
                                Some(drasi_contracts::resources::QosRecovery::Admission { .. }),
                            ..
                        }) = topology.resource_configurations.get(resource)
                        else {
                            return None;
                        };
                        (component == id).then(|| inputs::Journal {
                            resource: resource.clone(),
                            definition: g::QosChannelDefinition {
                                stream: channel.stream.clone(),
                                capacity: channel.capacity,
                                durable: channel.durable,
                                retention: channel.retention.into(),
                            },
                            field: Location::root()
                                .key(section.key())
                                .key(component.as_str())
                                .key("admission"),
                        })
                    });
            Kept {
                section,
                name: component.name.to_string(),
                entry: ComponentEntry {
                    kind,
                    version,
                    id: Some(id.clone()),
                    isolation: current.configuration.isolation(id).map(str::to_owned),
                    state_store: bindings.state_store,
                    admission: bindings.admission,
                    publication: bindings.publication,
                    bootstrap,
                    ..ComponentEntry::default()
                },
                component: component.clone(),
                journal,
                reads: topology
                    .relationships
                    .iter()
                    .filter(|relationship| relationship.definition.to.component == *id)
                    .filter_map(|relationship| {
                        let producer = names.get(&relationship.definition.from.component)?;
                        Some((producer.name.to_string(), relationship.definition.clone()))
                    })
                    .collect(),
            }
        })
        .collect()
}

fn compile_into(
    definition: &GraphDefinition,
    context: &CompileContext<'_>,
    ids: Option<&mut g::ComponentIds>,
    mode: Mode,
    kept: &[Kept],
    framed: BTreeSet<String>,
) -> Result<(DesiredInstance, GraphDefinition), DefinitionError> {
    if mode == Mode::Normalize || !context.host.predictable_component_ids {
        return compile_pass(
            definition,
            context,
            ids,
            mode,
            kept,
            framed,
            Allocation::Random,
        )
        .map(|(desired, normal, _)| (desired, normal));
    }
    // Predictable IDs (7.2), in passes in dependency order. Each pass gives
    // every new component whose ID is not derived yet a placeholder, and
    // derives the IDs of those whose producers have their own IDs in it,
    // from the fingerprints and graph facts it compiles them with; a last
    // pass compiles with every ID.
    let mut resolved = definition.clone();
    Settings::new(
        Run {
            declarations: &definition.parameters,
            parameters: context.parameters,
        },
        true,
    )
    .definition(&mut resolved);
    let mut derived = BTreeMap::new();
    loop {
        let (pass, _, allocated) = compile_pass(
            definition,
            context,
            None,
            mode,
            kept,
            framed.clone(),
            Allocation::Deriving(derived.clone()),
        )?;
        if allocated.is_empty() {
            return compile_pass(
                definition,
                context,
                ids,
                mode,
                kept,
                framed,
                Allocation::Random,
            )
            .map(|(desired, normal, _)| (desired, normal));
        }
        let pending: BTreeSet<String> = allocated
            .into_iter()
            .filter(|name| !derived.contains_key(name))
            .collect();
        if pending.is_empty() {
            break;
        }
        let more = predictable::derive(&pass, &resolved, &pending, context)
            .map_err(|issues| DefinitionError { issues })?;
        // Without progress, the last pass reports the IDs not derived.
        if more.is_empty() {
            break;
        }
        derived.extend(more);
    }
    compile_pass(
        definition,
        context,
        ids,
        mode,
        kept,
        framed,
        Allocation::Predictable(derived),
    )
    .map(|(desired, normal, _)| (desired, normal))
}

fn compile_pass(
    definition: &GraphDefinition,
    context: &CompileContext<'_>,
    ids: Option<&mut g::ComponentIds>,
    mode: Mode,
    kept: &[Kept],
    framed: BTreeSet<String>,
    allocation: Allocation,
) -> Result<(DesiredInstance, GraphDefinition, BTreeSet<String>), DefinitionError> {
    let run = Run {
        declarations: &definition.parameters,
        parameters: context.parameters,
    };
    let mut settings = Settings::new(run, true);
    let mut resolved = definition.clone();
    settings.definition(&mut resolved);
    let mut compiler = Compiler::new(&resolved, definition, context);
    compiler.mode = mode;
    compiler.kept = kept;
    compiler.framed = framed;
    compiler.allocation = allocation;
    compiler.issues.extend(run.undeclared());
    compiler.issues.extend(settings.issues);
    compiler.expressions = settings.expressions;
    compiler.shape();
    compiler.instance();
    compiler.providers();
    compiler.defaults();
    compiler.declare();
    let mut ids = ids;
    compiler.identify(ids.as_deref_mut());
    compiler.keep();
    compiler.isolation();
    compiler.describe();
    compiler.admission();
    compiler.connect(ids.as_deref_mut());
    compiler.settle();
    compiler.bind();
    compiler.activations();
    compiler.generate(ids);
    compiler.wire();
    compiler.recovery();
    if !compiler.issues.is_empty() {
        return Err(DefinitionError {
            issues: compiler.issues,
        });
    }
    let allocated = std::mem::take(&mut compiler.allocated);
    let normal = compiler.normal_form();
    let desired = compiler.assemble(&normal)?;
    Ok((desired, normal, allocated))
}

/// A store a definition can name: `memory` or a declared one. Its entry is
/// generated when something uses it ([`Compiler::use_store`]).
struct Store {
    volatile: bool,
    resource: g::ResourceId,
    entry: g::ResourceEntry,
}

/// One declared component.
struct Member<'d> {
    section: RoleSection,
    name: &'d str,
    entry: &'d ComponentEntry,
    location: Location,
    /// The factory; `None` for an application component or an unresolved
    /// kind.
    factory: Option<Arc<dyn ComponentFactory>>,
    application: bool,
    /// Whether the member compiled so far without a problem that leaves it
    /// unusable for later steps.
    valid: bool,
    /// Whether its factory refused its `config`, so its ports are unknown;
    /// its inputs and bootstrap are still checked (4.1: every error).
    config_refused: bool,
    id: Option<g::ComponentId>,
    /// The authored `config` as stored values, without derived settings.
    config: BTreeMap<Arc<str>, g::ConfigurationValue>,
    /// The factory's derived settings, by field name.
    derived: BTreeMap<Arc<str>, DerivedSetting>,
    specification: Option<g::ComponentSpecification>,
    descriptor: Option<g::ComponentDescriptor>,
    streams: BTreeMap<g::PortId, g::StreamId>,
    inputs: Vec<inputs::Input>,
    /// Whether any input supplies starting state, or a provider does.
    bootstrap: bool,
    store: String,
    /// The admission journal of a source with `admission`.
    journal: Option<inputs::Journal>,
    /// What the normal form of each resolved input needs (3.13).
    facts: Vec<inputs::InputFacts>,
    /// The input connections in rank order, when nothing else keeps it.
    order: Vec<g::EdgeDefinition>,
    /// The input connections the author wrote with `initialState: true`.
    authored_initial_state: BTreeSet<g::EdgeDefinition>,
    /// The inputs and bootstrap provider it names that the graph does not
    /// have yet, as written (`graph_topology.qnt`, T2).
    awaiting: crate::management::Awaiting,
    /// A component of the current state a merge keeps as it is: it can be
    /// named, and is compiled no further.
    kept: bool,
    /// The isolation group the member runs in; none for the instance itself.
    isolation: Option<String>,
}

impl Member<'_> {
    fn ports(&self) -> &[g::PortDescriptor] {
        self.descriptor
            .as_ref()
            .map(g::ComponentDescriptor::ports)
            .unwrap_or_default()
    }

    fn has_port(&self, direction: g::PortDirection, kind: g::PortKind) -> bool {
        self.ports()
            .iter()
            .any(|port| port.direction() == direction && port.kind() == kind)
    }

    fn primaries(&self) -> g::PortPrimaries {
        self.factory
            .as_ref()
            .map(|factory| factory.primary_ports())
            .unwrap_or_default()
    }

    fn takes(&self, setting: DerivedSetting) -> bool {
        self.derived.values().any(|derived| *derived == setting)
    }
}

pub(super) struct Compiler<'d, 'c> {
    /// The definition with every setting's reference resolved.
    definition: &'d GraphDefinition,
    /// The definition as written.
    authored: &'d GraphDefinition,
    context: &'c CompileContext<'c>,
    /// Each setting's reference as written, by the field it was written in.
    expressions: BTreeMap<String, String>,
    /// Every field the definition writes, outside `config` blocks.
    written: BTreeSet<String>,
    /// The input fields the author wrote, by connection (3.13, rule 5).
    authored_inputs: BTreeSet<(g::EdgeDefinition, InputField)>,
    issues: Vec<DefinitionIssue>,
    uses_configuration: Cell<bool>,
    secret_stores: BTreeMap<String, g::ResourceId>,
    identity_providers: BTreeMap<String, g::ResourceId>,
    stores: BTreeMap<String, Store>,
    providers: Vec<DesiredProvider>,
    /// The provider factories the host offers, read when compiling starts.
    offered: Vec<ProviderDescriptor>,
    resources: Vec<g::ResourceSpecification>,
    entries: BTreeMap<g::ResourceId, g::ResourceEntry>,
    /// The configuration-only facts of the components and resources.
    configuration: ConfigurationRecord,
    members: Vec<Member<'d>>,
    by_name: BTreeMap<String, usize>,
    ids: BTreeMap<String, g::ComponentId>,
    relationships: Vec<g::DesiredRelationship>,
    /// Where each authored connection is written, for the problems the
    /// graph's own validation finds in it.
    connection_locations: BTreeMap<g::EdgeDefinition, Location>,
    channels: BTreeMap<inputs::ChannelKey, inputs::Channel>,
    /// Each generated entry's dependencies on other resources.
    dependencies: BTreeMap<g::ResourceId, BTreeMap<g::ResourceId, g::ResourcePurpose>>,
    /// The components DrasiLib generated, with their stored form.
    generated: Vec<g::DesiredComponent>,
    /// Components with `waitForSubscribers`.
    readiness: BTreeSet<g::ComponentId>,
    /// Components whose `scheduling` slot is bound, with its entry; each is
    /// served by a generated scheduled source.
    scheduled: Vec<(usize, g::ResourceId)>,
    /// The fresh ID of each new transaction step, by component and step
    /// name, so that every description of the component gives it one ID.
    new_step_ids: std::cell::RefCell<BTreeMap<(usize, String), g::ComponentId>>,
    /// The step IDs the author wrote, by component.
    authored_step_ids: std::cell::RefCell<BTreeMap<usize, BTreeSet<g::ComponentId>>>,
    /// Every step ID, by component.
    step_ids: std::cell::RefCell<BTreeMap<usize, BTreeSet<g::ComponentId>>>,
    mode: Mode,
    /// The components of the current state a merge keeps.
    kept: &'d [Kept],
    /// The stores and providers of the current state a merge keeps, which
    /// the merged definition restates: their names were checked when they
    /// were declared, and their owners are as stored.
    framed: BTreeSet<String>,
    /// How a new component without an `id` gets its ID.
    allocation: Allocation,
    /// The names of the new components without an `id`, which this compile
    /// allocated an ID for.
    allocated: BTreeSet<String>,
}

/// How a compile allocates the ID of a new component without an `id` (7.2).
#[derive(Debug, Clone, Default)]
enum Allocation {
    /// A random ID.
    #[default]
    Random,
    /// A pass of predictable IDs: the IDs derived so far, by name, and for
    /// every other new component a placeholder named after it, which no
    /// other compile gives, so that the fingerprints and graph facts the IDs
    /// are derived from are the same in every run.
    Deriving(BTreeMap<String, g::ComponentId>),
    /// The predictable IDs derived by the passes, by name.
    Predictable(BTreeMap<String, g::ComponentId>),
}

impl<'d, 'c> Compiler<'d, 'c> {
    fn new(
        definition: &'d GraphDefinition,
        authored: &'d GraphDefinition,
        context: &'c CompileContext<'c>,
    ) -> Self {
        Self {
            definition,
            authored,
            context,
            expressions: BTreeMap::new(),
            written: {
                let mut written = BTreeSet::new();
                if let Ok(document) = serde_json::to_value(authored) {
                    fields(&document, &Location::root(), &mut written);
                }
                written
            },
            authored_inputs: BTreeSet::new(),
            issues: Vec::new(),
            uses_configuration: Cell::new(false),
            secret_stores: BTreeMap::new(),
            identity_providers: BTreeMap::new(),
            stores: BTreeMap::new(),
            providers: Vec::new(),
            offered: context.providers.descriptors(),
            resources: Vec::new(),
            entries: BTreeMap::new(),
            configuration: ConfigurationRecord::default(),
            members: Vec::new(),
            by_name: BTreeMap::new(),
            ids: BTreeMap::new(),
            relationships: Vec::new(),
            connection_locations: BTreeMap::new(),
            channels: BTreeMap::new(),
            dependencies: BTreeMap::new(),
            generated: Vec::new(),
            readiness: BTreeSet::new(),
            scheduled: Vec::new(),
            new_step_ids: Default::default(),
            authored_step_ids: Default::default(),
            step_ids: Default::default(),
            mode: Mode::Compile,
            kept: &[],
            framed: BTreeSet::new(),
            allocation: Allocation::Random,
            allocated: BTreeSet::new(),
        }
    }

    /// Whether this compile allocates predictable IDs (either pass).
    pub(super) fn predictable(&self) -> bool {
        !matches!(self.allocation, Allocation::Random)
    }

    fn issue(&mut self, location: &Location, message: impl Into<String>) {
        self.issues
            .push(DefinitionIssue::new(location.as_str(), message));
    }

    /// The values references resolve against in this run.
    fn run(&self) -> Run<'_> {
        Run {
            declarations: &self.authored.parameters,
            parameters: self.context.parameters,
        }
    }

    /// Records that the value of the setting written at `field` lands at
    /// `address`, when that setting is a reference.
    fn site(&mut self, field: &Location, address: ReferenceAddress) {
        if let Some(expression) = self.expressions.get(field.as_str()).cloned() {
            self.record_site(field.as_str(), expression, address);
        }
    }

    /// Records that the value of `expression`, written at `field`, lands at
    /// `address`.
    fn record_site(&mut self, field: &str, expression: String, address: ReferenceAddress) {
        let site = ReferenceSite {
            component: None,
            field: field.to_owned(),
            expression,
            address,
        };
        if !self.configuration.references.contains(&site) {
            self.configuration.references.push(site);
        }
    }

    /// Refuses a reference where the graph's shape is written: every
    /// reference outside a `config` block that is not a setting's (3.10).
    fn shape(&mut self) {
        let Ok(document) = serde_json::to_value(self.authored) else {
            return;
        };
        let mut found = Vec::new();
        if let Value::Object(sections) = &document {
            for (key, value) in sections {
                if key != "parameters" {
                    shaped(value, &Location::root().key(key), &mut found);
                }
            }
        }
        for (location, field) in found {
            if !self.expressions.contains_key(location.as_str()) {
                self.issue(
                    &location,
                    format!(
                        "`{field}` takes no reference: it is part of the graph's shape, so a change at start would rename, rewire or remove components; write its value"
                    ),
                );
            }
        }
    }

    fn allows_external_ids(&self) -> bool {
        self.context
            .external_ids
            .unwrap_or_else(|| self.written_external_ids())
    }

    /// The definition's `instance.allowExternalComponentIds`.
    fn written_external_ids(&self) -> bool {
        self.definition
            .instance
            .as_ref()
            .and_then(|instance| instance.allow_external_component_ids)
            .unwrap_or(false)
    }

    /// The `instance` section's checks that need the current state.
    fn instance(&mut self) {
        let location = Location::root().key("instance");
        if let Some(id) = self
            .definition
            .instance
            .as_ref()
            .and_then(|instance| instance.id.as_deref())
        {
            if id != self.context.instance_id && self.mode == Mode::Compile {
                self.issue(
                    &location.key("id"),
                    format!(
                        "the definition is for instance `{id}`, and this instance is `{}`",
                        self.context.instance_id
                    ),
                );
            }
        }
        if let Some(current) = self.context.current.filter(|_| self.context.seeded) {
            let stored = current
                .instance
                .as_ref()
                .and_then(|instance| instance.allow_external_component_ids)
                .unwrap_or(false);
            if stored != self.written_external_ids() {
                self.issue(
                    &location.key("allowExternalComponentIds"),
                    format!(
                        "allowExternalComponentIds cannot change after the instance is seeded; it is {stored}"
                    ),
                );
            }
        }
    }

    /// The pipe capacities of `defaults` are at least 1. A store or
    /// identity provider `defaults` names that is absent is no fault: each
    /// component that takes it waits for it (`graph_topology.qnt`, T2).
    fn defaults(&mut self) {
        let Some(defaults) = &self.definition.defaults else {
            return;
        };
        let location = Location::root().key("defaults");
        for (key, value) in [
            ("pipeCapacity", lit(&defaults.pipe_capacity)),
            (
                "bootstrapPipeCapacity",
                lit(&defaults.bootstrap_pipe_capacity),
            ),
        ] {
            if value == Some(0) {
                self.issue(&location.key(key), "a pipe capacity is at least 1");
            }
        }
    }

    /// The store of a component that names none.
    fn default_store(&self, section: RoleSection) -> String {
        let defaults = self
            .definition
            .defaults
            .as_ref()
            .and_then(|defaults| defaults.state_store.as_ref());
        match defaults {
            Some(StateStoreDefault::All(store)) => store.clone(),
            Some(StateStoreDefault::ByRole(roles)) => match section {
                RoleSection::Sources => roles.sources.clone(),
                RoleSection::BootstrapProviders => roles.bootstrap_providers.clone(),
                RoleSection::ContinuousModels => roles.continuous_models.clone(),
                RoleSection::Reactions => roles.reactions.clone(),
                RoleSection::Services => roles.services.clone(),
            }
            .unwrap_or_else(|| super::MEMORY_STORE.into()),
            None => super::MEMORY_STORE.into(),
        }
    }

    /// Names, kinds, versions and roles (3.2, 5.1 step 2).
    fn declare(&mut self) {
        let definition = self.definition;
        let mut declared_in: BTreeMap<&str, RoleSection> = BTreeMap::new();
        for (section, name, entry) in definition.components() {
            let location = Location::root().key(section.key()).key(name);
            let mut member = Member {
                section,
                name,
                entry,
                location: location.clone(),
                factory: None,
                application: super::is_application_kind(&entry.kind),
                valid: true,
                config_refused: false,
                id: None,
                config: BTreeMap::new(),
                derived: BTreeMap::new(),
                specification: None,
                descriptor: None,
                streams: BTreeMap::new(),
                inputs: Vec::new(),
                bootstrap: false,
                store: entry
                    .state_store
                    .clone()
                    .unwrap_or_else(|| self.default_store(section)),
                journal: None,
                facts: Vec::new(),
                order: Vec::new(),
                authored_initial_state: BTreeSet::new(),
                awaiting: crate::management::Awaiting::default(),
                kept: false,
                isolation: entry.isolation.clone(),
            };
            // A kind names its role, which is its section's (3.2).
            let kind_named = match kind_problem(&entry.kind, section.role().into()) {
                Some(problem) => {
                    self.issue(&location.key("kind"), problem);
                    member.valid = false;
                    member.application = false;
                    false
                }
                None => true,
            };
            if let Err(error) = g::ComponentName::try_new(name.as_str()) {
                self.issue(&location, format!("invalid component name: {error}"));
                member.valid = false;
            } else if let Some(message) = self.reserved_name(name) {
                self.issue(&location, message);
                member.valid = false;
            }
            if self.context.owner.is_some() && entry.isolation.is_some() {
                self.issue(
                    &location.key("isolation"),
                    "a host's own component runs in the instance itself, never in an isolation group",
                );
            }
            if let Some(first) = declared_in.insert(name, section) {
                self.issue(
                    &location,
                    format!(
                        "component `{name}` is also declared under {}; component names are unique across all role sections",
                        first.key()
                    ),
                );
                member.valid = false;
            }
            if member.application {
                if entry.version.is_some() {
                    self.issue(
                        &location.key("version"),
                        "an application component has no factory, so it takes no `version`",
                    );
                }
                if entry.config.is_some() {
                    self.issue(
                        &location.key("config"),
                        "an application component takes no `config`; a component that needs settings registers a factory with its own kind",
                    );
                }
                if self.mode == Mode::Compile
                    && !self.context.host.application_components.contains(name)
                {
                    self.issue(
                        &location.key("kind"),
                        format!(
                            "`{name}` requires an application component of the program [R3]; \
                             the program supplies no constructor for `{name}`: supply one \
                             (`DrasiLibBuilder::with_application_component`), or give `{name}` \
                             a plugin kind"
                        ),
                    );
                }
            } else if kind_named {
                match self.resolve_kind(&location, &entry.kind, entry.version.as_deref()) {
                    Some(factory) => {
                        // A registered factory's kind names the factory's
                        // role (`FactoryRegistry::register`); this holds for
                        // a registry built another way.
                        let role = factory.descriptor().role;
                        if role != section.role() {
                            self.issue(
                                &location.key("kind"),
                                format!(
                                    "kind `{}` is registered as a {}; declare it under `{}`",
                                    entry.kind,
                                    drasi_contracts::Role::from(role).words(),
                                    RoleSection::of(role).key()
                                ),
                            );
                            member.valid = false;
                        }
                        member.factory = Some(factory);
                    }
                    None => member.valid = false,
                }
                if entry.completion.is_some() {
                    self.issue(
                        &location.key("completion"),
                        format!(
                            "`completion` applies to an application reaction; kind `{}` declares its own",
                            entry.kind
                        ),
                    );
                }
            }
            self.fields(&member);
            self.by_name.insert(name.clone(), self.members.len());
            self.members.push(member);
        }
        let declared: BTreeSet<_> = self
            .members
            .iter()
            .filter(|member| member.application)
            .map(|member| member.name)
            .collect();
        let extra: Vec<_> = self
            .context
            .host
            .application_components
            .iter()
            .filter(|name| !declared.contains(name.as_str()))
            .cloned()
            .collect();
        if self.mode == Mode::Compile {
            for name in extra {
                self.issue(
                    &Location::root(),
                    format!(
                        "the program supplies a constructor for application component `{name}` \
                         [R3]; the definition declares no application component `{name}`: \
                         declare it, or remove the constructor"
                    ),
                );
            }
        }
    }

    /// Why `name` cannot be declared here (4.7): an authored name that
    /// begins with a host's reserved prefix, or a host's component whose
    /// name does not begin with its own.
    fn reserved_name(&self, name: &str) -> Option<String> {
        match self.context.owner {
            Some(owner) => (!name.starts_with(&host_prefix(owner))).then(|| {
                format!(
                    "a component of host `{owner}` is named with its prefix `{}`",
                    host_prefix(owner)
                )
            }),
            None => self
                .context
                .host_owners
                .iter()
                .find(|owner| name.starts_with(&host_prefix(owner)))
                .map(|owner| {
                    format!(
                        "names beginning with `{}` are reserved for the components host `{owner}` adds; choose another name",
                        host_prefix(owner)
                    )
                }),
        }
    }

    /// Fields whose applicability is known without the factory's ports.
    fn fields(&mut self, member: &Member<'_>) {
        let entry = member.entry;
        let location = &member.location;
        // A store or identity provider the entry names that is absent is no
        // fault: the component waits for it (`graph_topology.qnt`, T2).
        if let Some(description) = &entry.description {
            // A reference here is refused as part of the shape.
            if let (Err(message), false) = (
                values::literal_text(description),
                super::holds_reference(description),
            ) {
                self.issue(&location.key("description"), message);
            }
        }
        if entry.admission.is_some() && member.section != RoleSection::Sources {
            self.issue(
                &location.key("admission"),
                "`admission` applies only to a source",
            );
        }
        if entry.delivery.is_some() && member.section != RoleSection::Reactions {
            self.issue(
                &location.key("delivery"),
                "`delivery` applies only to a reaction",
            );
        }
        if member.application {
            if entry.publication.is_some() {
                self.issue(
                    &location.key("publication"),
                    "`publication` applies to a plugin with indexed processing, not an application component",
                );
            }
            match (member.section, entry.completion) {
                (RoleSection::Reactions, None) => self.issue(
                    &location.key("completion"),
                    "an application reaction says when it completes an input: `accepted` or `handled`",
                ),
                (RoleSection::Reactions, Some(_)) | (_, None) => {}
                (_, Some(_)) => self.issue(
                    &location.key("completion"),
                    "`completion` applies only to a reaction",
                ),
            }
        }
    }

    fn resolve_kind(
        &mut self,
        location: &Location,
        kind: &str,
        version: Option<&str>,
    ) -> Option<Arc<dyn ComponentFactory>> {
        match self.find_kind(location, kind, version) {
            Ok(factory) => Some(factory),
            Err(issue) => {
                self.issues.push(issue);
                None
            }
        }
    }

    /// The registered factory of `kind` and `version`, for the entry at
    /// `location`.
    pub(super) fn find_kind(
        &self,
        location: &Location,
        kind: &str,
        version: Option<&str>,
    ) -> Result<Arc<dyn ComponentFactory>, DefinitionIssue> {
        let refuse = |at: Location, message: String| DefinitionIssue::new(at.as_str(), message);
        if INTERNAL_KINDS.contains(&kind) {
            return Err(refuse(
                location.key("kind"),
                format!("kind `{kind}` is internal: DrasiLib generates it and a definition cannot name it"),
            ));
        }
        let candidates: Vec<_> = self
            .context
            .factories
            .implementations()
            .filter(|(identity, _)| identity.name.as_ref() == kind)
            .collect();
        if candidates.is_empty() {
            return Err(refuse(
                location.key("kind"),
                format!("kind `{kind}` is not registered"),
            ));
        }
        let versions = || {
            candidates
                .iter()
                .map(|(identity, _)| identity.version.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        };
        match version {
            Some(version) => match candidates
                .iter()
                .find(|(identity, _)| identity.version.as_ref() == version)
            {
                Some((_, factory)) => Ok(Arc::clone(factory)),
                None => Err(refuse(
                    location.key("version"),
                    format!(
                        "kind `{kind}` has no registered version `{version}`; registered: {}",
                        versions()
                    ),
                )),
            },
            None if candidates.len() == 1 => Ok(Arc::clone(candidates[0].1)),
            None => Err(refuse(
                location.key("kind"),
                format!(
                    "kind `{kind}` has several registered versions ({}); write `version`",
                    versions()
                ),
            )),
        }
    }

    /// Matches entries to current components and assigns IDs (7.2).
    fn identify(&mut self, mut allocator: Option<&mut g::ComponentIds>) {
        // An author's definition never matches a host's own component (4.7).
        let host = self.context.owner.is_some();
        let current: Vec<&g::DesiredComponent> = self
            .context
            .current
            .map(|current| {
                current
                    .topology
                    .components
                    .iter()
                    .filter(|component| {
                        let id = component.descriptor.id();
                        current.configuration.origin(id).is_none()
                            && (host || current.configuration.owner(id).is_none())
                    })
                    .collect()
            })
            .unwrap_or_default();
        let kind_of = |component: &g::DesiredComponent| match &component.construction {
            g::ComponentConstruction::Factory(specification)
                if !crate::application::kinds::is_application(&specification.implementation) =>
            {
                specification.implementation.name.to_string()
            }
            _ => drasi_contracts::Role::from(component.role)
                .application_kind()
                .to_owned(),
        };
        // The instance that runs a current component: moving a component to
        // another one deletes it and creates it again there (4.6).
        let state = self.context.current;
        let group_of = |component: &g::DesiredComponent| {
            state.and_then(|current| {
                current
                    .configuration
                    .isolation(component.descriptor.id())
                    .map(str::to_owned)
            })
        };
        let mut claimed: BTreeMap<g::ComponentId, usize> = BTreeMap::new();
        let allows_external = self.allows_external_ids();
        let mut issues = Vec::new();
        for index in 0..self.members.len() {
            let member = &self.members[index];
            let Some(id) = member.entry.id.clone() else {
                continue;
            };
            if let Some(&other) = claimed.get(&id) {
                issues.push(DefinitionIssue::new(
                    member.location.key("id").as_str(),
                    format!(
                        "`{}` and `{}` resolve to one component ({id})",
                        self.members[other].name, member.name
                    ),
                ));
                continue;
            }
            match current
                .iter()
                .find(|component| component.descriptor.id() == &id)
            {
                Some(component) => {
                    let kind = kind_of(component);
                    if kind != member.entry.kind {
                        issues.push(DefinitionIssue::new(
                            member.location.key("kind").as_str(),
                            format!(
                                "component {id} is kind `{kind}`; a component's kind cannot change in place, so remove `id` to replace it"
                            ),
                        ));
                    }
                    let group = group_of(component);
                    if group != member.entry.isolation {
                        let runs = group.map_or_else(
                            || "in the instance itself".to_owned(),
                            |group| format!("in isolation group `{group}`"),
                        );
                        issues.push(DefinitionIssue::new(
                            member.location.key("isolation").as_str(),
                            format!(
                                "component {id} runs {runs}; moving a component to another instance deletes it and creates a new one, so remove `id` to move it"
                            ),
                        ));
                    }
                }
                None => {
                    let refused = self.mode == Mode::Compile && !allows_external
                        || allocator
                            .as_deref_mut()
                            .is_some_and(|ids| ids.allocate_requested(Some(id.clone())).is_err());
                    if refused {
                        issues.push(DefinitionIssue::new(
                            member.location.key("id").as_str(),
                            format!(
                                "the instance has no component {id}; a new component with a chosen ID needs instance.allowExternalComponentIds"
                            ),
                        ));
                    }
                }
            }
            claimed.insert(id.clone(), index);
            self.members[index].id = Some(id);
        }
        let mut newly_allocated = Vec::new();
        for index in 0..self.members.len() {
            let member = &self.members[index];
            if member.entry.id.is_some() {
                continue;
            }
            let matched = current
                .iter()
                .find(|component| component.name.as_str() == member.name);
            let id = match matched {
                Some(component)
                    if kind_of(component) == member.entry.kind
                        && group_of(component) == member.entry.isolation =>
                {
                    let id = component.descriptor.id().clone();
                    if let Some(&other) = claimed.get(&id) {
                        issues.push(DefinitionIssue::new(
                            member.location.as_str(),
                            format!(
                                "`{}` and `{}` resolve to one component ({id}): `{}` names it by `id` and `{}` by name",
                                self.members[other].name, member.name, self.members[other].name, member.name
                            ),
                        ));
                        continue;
                    }
                    claimed.insert(id.clone(), index);
                    id
                }
                _ => {
                    let allocated = match &self.allocation {
                        Allocation::Random => match allocator.as_deref_mut() {
                            None => Ok(g::ComponentId::generate()),
                            Some(ids) => ids.allocate(),
                        },
                        Allocation::Deriving(derived) => {
                            Ok(derived.get(member.name).cloned().unwrap_or_else(|| {
                                placeholder_id(self.context.instance_id, member.name)
                            }))
                        }
                        Allocation::Predictable(assigned) => {
                            match (assigned.get(member.name), allocator.as_deref_mut()) {
                                (Some(id), Some(ids)) => ids.allocate_predictable(id.clone()),
                                (Some(id), None) => Ok(id.clone()),
                                (None, _) => Err(g::GraphError::topology(
                                    "the predictable ID was not derived",
                                )),
                            }
                        }
                    };
                    match allocated {
                        Ok(id) => {
                            newly_allocated.push(member.name.to_owned());
                            id
                        }
                        Err(error) => {
                            issues.push(DefinitionIssue::new(
                                member.location.as_str(),
                                format!("no ID can be allocated: {error}"),
                            ));
                            continue;
                        }
                    }
                }
            };
            self.members[index].id = Some(id);
        }
        self.allocated.extend(newly_allocated);
        self.issues.extend(issues);
        for member in &self.members {
            if let Some(id) = &member.id {
                self.ids.insert(member.name.to_owned(), id.clone());
            }
        }
    }

    /// Adds the components of the current state a merge keeps, which no
    /// entry matched, so that the entries can name them (7.8).
    fn keep(&mut self) {
        let claimed: BTreeSet<g::ComponentId> = self
            .members
            .iter()
            .filter_map(|member| member.id.clone())
            .collect();
        let kept = self.kept;
        for kept in kept {
            let id = kept.component.descriptor.id();
            if claimed.contains(id) {
                continue;
            }
            if let Some(&other) = self.by_name.get(&kept.name) {
                let location = self.members[other].location.clone();
                self.issue(
                    &location,
                    format!(
                        "`{}` is the name of component {id}, which the merge keeps; a name belongs to one component",
                        kept.name
                    ),
                );
                continue;
            }
            let (factory, specification) = match &kept.component.construction {
                g::ComponentConstruction::Factory(specification) => (
                    self.context
                        .factories
                        .get(&specification.implementation)
                        .cloned(),
                    Some(specification.clone()),
                ),
                g::ComponentConstruction::External { .. } => (None, None),
            };
            let store = kept
                .entry
                .state_store
                .clone()
                .unwrap_or_else(|| self.default_store(kept.section));
            self.by_name.insert(kept.name.clone(), self.members.len());
            self.ids.insert(kept.name.clone(), id.clone());
            self.members.push(Member {
                section: kept.section,
                name: &kept.name,
                entry: &kept.entry,
                location: Location::root().key(kept.section.key()).key(&kept.name),
                factory,
                application: super::is_application_kind(&kept.entry.kind),
                valid: true,
                config_refused: false,
                id: Some(id.clone()),
                config: BTreeMap::new(),
                derived: BTreeMap::new(),
                specification,
                descriptor: Some(kept.component.descriptor.clone()),
                streams: kept.component.streams.clone(),
                inputs: Vec::new(),
                bootstrap: false,
                store,
                journal: kept.journal.clone(),
                facts: Vec::new(),
                order: Vec::new(),
                authored_initial_state: BTreeSet::new(),
                awaiting: crate::management::Awaiting::default(),
                kept: true,
                isolation: kept.entry.isolation.clone(),
            });
        }
    }

    /// Records a generated resource entry.
    fn resource(
        &mut self,
        id: g::ResourceId,
        purpose: g::ResourcePurpose,
        binding: &str,
        entry: g::ResourceEntry,
        origin: ResourceOrigin,
    ) {
        if self.entries.contains_key(&id) {
            return;
        }
        self.resources.push(g::ResourceSpecification {
            id: id.clone(),
            purpose,
            ownership: g::ResourceOwnership::Graph,
            binding: Arc::from(binding),
        });
        self.entries.insert(id.clone(), entry);
        self.configuration.resource_origins.insert(id, origin);
    }

    /// Makes each reference site written in a component's entry relative to
    /// that component, which it then names by ID: a rename changes nothing
    /// stored.
    fn relative_sites(&mut self) {
        let prefixes: Vec<(String, g::ComponentId)> = self
            .members
            .iter()
            .filter_map(|member| {
                Some((format!("{}.", member.location.as_str()), member.id.clone()?))
            })
            .collect();
        for site in &mut self.configuration.references {
            let Some((prefix, id)) = prefixes
                .iter()
                .filter(|(prefix, _)| site.field.starts_with(prefix.as_str()))
                .max_by_key(|(prefix, _)| prefix.len())
            else {
                continue;
            };
            site.field = site.field[prefix.len()..].to_owned();
            site.component = Some(id.clone());
        }
    }

    /// The desired state, checked by the graph's own validation.
    fn assemble(mut self, normal: &GraphDefinition) -> Result<DesiredInstance, DefinitionError> {
        if self.uses_configuration.get() {
            if let Ok(id) = g::ResourceId::try_new(values::CONFIGURATION_RESOURCE) {
                self.resource(
                    id,
                    g::ResourcePurpose::SecretStore,
                    values::CONFIGURATION_RESOURCE,
                    g::ResourceEntry::Configuration {},
                    ResourceOrigin::Graph,
                );
            }
        }
        self.relative_sites();
        // A provider is built from its resolved settings, so each resource
        // they read from is built before it (5.3).
        for (id, entry) in &self.entries {
            let reads = crate::management::provider_dependencies(entry);
            if !reads.is_empty() {
                self.dependencies
                    .entry(id.clone())
                    .or_default()
                    .extend(reads);
            }
        }
        let mut topology = DesiredInstance::default().topology;
        topology.graph_id = self.context.graph_id.to_owned();
        if let Some(current) = self.context.current {
            topology.revision = current.topology.revision;
        }
        // Each component's fingerprints (7.3), when its kind computes them;
        // a component whose kind computes none is planned from its stored
        // specification (DrasiLib's fallback), which the record need not
        // keep.
        let declarations: Vec<Option<drasi_contracts::InstanceDeclaration>> =
            (0..self.members.len())
                .map(|index| {
                    (!self.members[index].kept)
                        .then(|| self.producer_declaration(index))
                        .flatten()
                })
                .collect();
        // What each component requires of its scope that only a secret store
        // or an identity provider provides: what its kind always requires
        // and what its declaration requires.
        let scope_needs: Vec<BTreeSet<drasi_contracts::Capability>> = declarations
            .iter()
            .zip(&self.members)
            .map(|(declared, member)| {
                let always = member
                    .factory
                    .as_ref()
                    .map(|factory| factory.kind_capabilities().with_laws().requires)
                    .unwrap_or_default();
                let declared = declared
                    .as_ref()
                    .map(|declared| declared.claims().with_laws().requires)
                    .unwrap_or_default();
                always
                    .into_iter()
                    .chain(declared)
                    .filter(|claim| claim.site == drasi_contracts::Site::Component)
                    .map(|claim| claim.capability)
                    .filter(|capability| {
                        matches!(
                            capability,
                            drasi_contracts::Capability::Secrets
                                | drasi_contracts::Capability::Identity
                        )
                    })
                    .collect()
            })
            .collect();
        let fingerprints: Vec<Option<drasi_contracts::Fingerprints>> = declarations
            .into_iter()
            .map(|declared| declared.and_then(|declared| declared.fingerprints))
            .collect();
        let mut locations = BTreeMap::new();
        for (index, member) in std::mem::take(&mut self.members).into_iter().enumerate() {
            if member.kept {
                continue;
            }
            let (Some(id), Some(descriptor)) = (member.id.clone(), member.descriptor.clone())
            else {
                continue;
            };
            locations.insert(id.to_string(), member.location.clone());
            let entry = member.entry;
            // The IDs written now, and those an author wrote before that
            // the component and its steps keep (matched by name). A host's
            // components are never in the author's export, and their entries
            // are compiled again with every ID written (4.7), so none of
            // theirs is recorded.
            let mut authored_ids = self
                .authored_step_ids
                .borrow_mut()
                .remove(&index)
                .unwrap_or_default();
            if entry.id.is_some() {
                authored_ids.insert(id.clone());
            }
            let steps = self
                .step_ids
                .borrow_mut()
                .remove(&index)
                .unwrap_or_default();
            if self.context.owner.is_some() {
                authored_ids.clear();
            } else if let Some(before) = self
                .context
                .current
                .and_then(|current| current.configuration.components.get(&id))
            {
                authored_ids.extend(
                    before
                        .authored_ids
                        .iter()
                        .filter(|kept| **kept == id || steps.contains(*kept))
                        .cloned(),
                );
            }
            let Some(specification) = member.specification else {
                continue;
            };
            let mut awaiting = member.awaiting.clone();
            awaiting.scope = self.scope_waits(
                member.isolation.as_deref(),
                scope_needs.get(index).cloned().unwrap_or_default(),
                &specification,
            );
            let construction = g::ComponentConstruction::Factory(specification);
            let role = member.section.role();
            topology.components.push(g::DesiredComponent {
                name: match g::ComponentName::try_new(member.name) {
                    Ok(name) => name,
                    Err(_) => continue,
                },
                descriptor,
                role,
                completion: match &construction {
                    g::ComponentConstruction::Factory(specification) => specification.completion,
                    g::ComponentConstruction::External { .. } => None,
                },
                streams: member.streams,
                lifecycle: g::LifecyclePolicy {
                    auto_start: entry.auto_start.unwrap_or_else(|| {
                        self.definition
                            .defaults
                            .as_ref()
                            .and_then(|defaults| defaults.auto_start)
                            .unwrap_or(true)
                    }),
                },
                input_merge: match entry.input_merge {
                    Some(super::InputMerge::EventTime) => {
                        g::InputMergePolicy::EventTimeAcrossStreams
                    }
                    _ => g::InputMergePolicy::Arrival,
                },
                construction,
            });
            // The record keeps the settings as written, references included,
            // in normal form, so that a definition and its normal form
            // compile to one desired state (6.4).
            let entry = normal
                .section(member.section)
                .get(member.name)
                .unwrap_or(entry);
            let record = ComponentRecord {
                description: entry
                    .description
                    .as_deref()
                    .and_then(|text| values::literal_text(text).ok()),
                bindings: ComponentBindings {
                    state_store: entry.state_store.clone(),
                    identity: entry.identity.as_ref().map(|identity| {
                        if identity == super::NO_IDENTITY {
                            IdentityBinding::None
                        } else {
                            IdentityBinding::Provider(identity.clone())
                        }
                    }),
                    delivery: entry.delivery.clone(),
                    snapshots: entry.snapshots.as_ref().map(|snapshots| SnapshotsBinding {
                        max_readers: snapshots.max_readers.clone(),
                        timeout_ms: snapshots.timeout_ms.clone(),
                    }),
                    admission: entry.admission.clone(),
                    publication: entry.publication,
                },
                origin: None,
                isolation: entry.isolation.clone(),
                owner: self.context.owner.map(str::to_owned),
                inputs: member.order.clone(),
                authored_ids,
                authored_initial_state: member.authored_initial_state.clone(),
                authored_fields: authored_fields(entry),
                authored_inputs: BTreeSet::new(),
                fingerprints: fingerprints.get(index).cloned().flatten(),
                awaiting,
            };
            if !record.is_empty() {
                self.configuration.components.insert(id.clone(), record);
            }
            if let Some(recovery) = &entry.recovery {
                topology.recovery_requirements.push(g::RecoveryRequirement {
                    subscriber: id.clone(),
                    scope: match recovery.failure_scope {
                        Some(scope) => g::RecoveryScope::Failure(failure_mode(scope)),
                        None => g::RecoveryScope::MemoryLifetime,
                    },
                    guarantees: recovery
                        .guarantees
                        .iter()
                        .map(|guarantee| match guarantee {
                            super::Guarantee::Acceptance => g::RecoveryGuarantee::Acceptance,
                            super::Guarantee::Replay => g::RecoveryGuarantee::Replay,
                            super::Guarantee::CommittedProcessing => {
                                g::RecoveryGuarantee::CommittedProcessing
                            }
                            super::Guarantee::Publication => g::RecoveryGuarantee::Publication,
                            super::Guarantee::ExternalEffects => {
                                g::RecoveryGuarantee::ExternalEffects
                            }
                        })
                        .collect(),
                });
            }
        }
        for (edge, field) in std::mem::take(&mut self.authored_inputs) {
            if !self
                .relationships
                .iter()
                .any(|relationship| relationship.definition == edge)
            {
                continue;
            }
            self.configuration
                .components
                .entry(edge.to.component.clone())
                .or_default()
                .authored_inputs
                .insert(crate::management::authored_input(&edge, field));
        }
        topology.components.append(&mut self.generated);
        topology.relationships = std::mem::take(&mut self.relationships);
        topology.resources = std::mem::take(&mut self.resources);
        topology.resource_configurations = std::mem::take(&mut self.entries);
        topology.resource_dependencies = std::mem::take(&mut self.dependencies);
        topology.readiness_required = std::mem::take(&mut self.readiness);
        if let Some(defaults) = &self.definition.defaults {
            topology.requirements = g::PipeRequirements::new(
                defaults
                    .pipe_requirements
                    .iter()
                    .map(|requirement| pipe_capability(*requirement)),
            );
        }
        topology
            .components
            .sort_by(|left, right| left.descriptor.id().cmp(right.descriptor.id()));
        // A merge's topology holds only its entries; the state it is laid
        // over is checked whole.
        if self.kept.is_empty() {
            if let Err(error) = topology.validate_structure() {
                return Err(self.graph_error(&topology, &error.to_string(), &locations));
            }
        }
        let mut providers = std::mem::take(&mut self.providers);
        providers.sort_by(|left, right| (left.role, &left.name).cmp(&(right.role, &right.name)));
        let desired = DesiredInstance {
            version: crate::management::DESIRED_INSTANCE_VERSION,
            topology,
            providers,
            defaults: normal.defaults.clone(),
            instance: normal.instance.clone(),
            parameters: normal.parameters.clone(),
            isolation: normal.isolation.clone(),
            configuration: std::mem::take(&mut self.configuration),
        };
        // Every site resolves to the value just compiled; a start resolves
        // them again with the values of its run.
        let resolution = references::resolve(&desired, self.context.parameters)?;
        if let Some(site) = resolution.changed.first() {
            return Err(DefinitionError::single(
                site.location(&desired.topology),
                format!(
                    "`{}` does not land where it was compiled; this is a defect in DrasiLib",
                    site.expression
                ),
            ));
        }
        Ok(desired)
    }
}

/// The value of a setting whose reference is resolved.
fn lit<T: Clone>(setting: &Option<super::Setting<T>>) -> Option<T> {
    setting.as_ref().and_then(super::Setting::value).cloned()
}

fn undeclared_store(who: &str, store: &str) -> String {
    format!(
        "{who} requires store `{store}` [R3]; this definition declares no store `{store}` under \
         `stateStores`: declare it there, or name a declared store or `memory`, which always exists"
    )
}

/// R3 for a component name (5.5): who names it, what the definition
/// declares, and the remedies. `who` is quoted, or a phrase such as "this
/// setting".
fn undeclared_component(who: &str, name: &str) -> String {
    format!(
        "{who} requires component `{name}` [R3]; this definition declares no component \
         `{name}`: declare it, or name a component this definition declares"
    )
}

/// The structural fields `entry` writes whose home in the topology keeps
/// only the effective value (3.13, rule 5).
fn authored_fields(entry: &ComponentEntry) -> BTreeSet<AuthoredField> {
    let mut fields = BTreeSet::new();
    for (written, field) in [
        (entry.auto_start.is_some(), AuthoredField::AutoStart),
        (entry.input_merge.is_some(), AuthoredField::InputMerge),
        (
            entry.wait_for_subscribers.is_some(),
            AuthoredField::WaitForSubscribers,
        ),
        (
            entry.bootstrap == Some(super::BootstrapEntry::Mode(super::BootstrapMode::Inputs)),
            AuthoredField::Bootstrap,
        ),
    ] {
        if written {
            fields.insert(field);
        }
    }
    fields.extend(
        entry
            .streams
            .keys()
            .filter_map(|port| g::PortId::try_new(port.as_str()).ok())
            .map(|port| AuthoredField::Stream { port }),
    );
    fields
}

fn failure_mode(scope: super::FailureScope) -> drasi_core_types::interface::FailureMode {
    references::failure_mode(scope)
}

/// Every field `value` writes at `location`, outside `config` blocks.
fn fields(value: &Value, location: &Location, written: &mut BTreeSet<String>) {
    written.insert(location.to_string());
    match value {
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                fields(item, &location.index(index), written);
            }
        }
        Value::Object(members) => {
            for (key, member) in members {
                if key != "config" {
                    fields(member, &location.key(key), written);
                }
            }
        }
        _ => {}
    }
}

/// Collects every string and key outside a `config` block that holds a
/// reference, with the field it is written in.
fn shaped(value: &Value, location: &Location, found: &mut Vec<(Location, String)>) {
    match value {
        Value::String(text) if super::holds_reference(text) => {
            let field = location
                .as_str()
                .rsplit('.')
                .next()
                .unwrap_or_default()
                .split('[')
                .next()
                .unwrap_or_default()
                .to_owned();
            found.push((location.clone(), field));
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                shaped(item, &location.index(index), found);
            }
        }
        Value::Object(members) => {
            for (key, member) in members {
                let at = location.key(key);
                if super::holds_reference(key) {
                    found.push((at.clone(), "name".to_owned()));
                }
                if key != "config" {
                    shaped(member, &at, found);
                }
            }
        }
        _ => {}
    }
}
fn pipe_capability(requirement: super::PipeRequirement) -> g::PipeCapability {
    use super::PipeRequirement as R;
    match requirement {
        R::FifoPerStream => g::PipeCapability::FifoPerStream,
        R::RankedEventOrder => g::PipeCapability::RankedEventOrder,
        R::Backpressure => g::PipeCapability::Backpressure,
        R::DurableAcceptance => g::PipeCapability::DurableAcceptance,
        R::ExplicitAcknowledgement => g::PipeCapability::ExplicitAcknowledgement,
        R::Replay => g::PipeCapability::Replay,
        R::RetainedHistory => g::PipeCapability::RetainedHistory,
        R::Transactions => g::PipeCapability::Transactions,
        R::ExactlyOnce => g::PipeCapability::ExactlyOnce,
    }
}

impl Compiler<'_, '_> {
    /// What a component in isolation group `group` (none: the instance
    /// itself) that requires `needs` of its scope waits for
    /// (`graph_topology.qnt`, `ScopeNotProvided`): a secret store when it
    /// requires `secrets` and its scope has none, an identity provider when it
    /// requires `identity` and its scope has none. Whether the scope has one is
    /// the check's own answer ([`super::scope_resources`]), so a component the
    /// check would not build waits. A component whose entry names a store or
    /// provider of that role (a secret reference, `identity`) waits for that
    /// one instead, so the wait has one cause.
    fn scope_waits(
        &self,
        group: Option<&str>,
        needs: BTreeSet<drasi_contracts::Capability>,
        specification: &g::ComponentSpecification,
    ) -> BTreeSet<ResourceRole> {
        let scope = super::Scope::of(group, self.context.owner);
        let has = super::scope_resources(&scope, &self.providers, &self.resources);
        let names = |role: ResourceRole, resource: &g::ResourceId| {
            resource
                .as_str()
                .strip_prefix(role.kebab())
                .is_some_and(|rest| rest.starts_with('/'))
        };
        let reads_a_secret_store = specification
            .configuration
            .values()
            .flat_map(g::ConfigurationValue::resources)
            .any(|resource| names(ResourceRole::SecretStore, resource));
        let names_an_identity_provider = specification
            .dependencies
            .values()
            .flatten()
            .any(|resource| names(ResourceRole::IdentityProvider, resource));
        let mut waits = BTreeSet::new();
        if needs.contains(&drasi_contracts::Capability::Secrets)
            && !has.contains(&drasi_contracts::Capability::Secrets)
            && !reads_a_secret_store
        {
            waits.insert(ResourceRole::SecretStore);
        }
        if needs.contains(&drasi_contracts::Capability::Identity)
            && !has.contains(&drasi_contracts::Capability::Identity)
            && !names_an_identity_provider
        {
            waits.insert(ResourceRole::IdentityProvider);
        }
        waits
    }

    /// A failure of the graph's own validation, at the most specific place
    /// it can be traced to: the one connection whose check fails on its own,
    /// else the first component the message names, else the document.
    fn graph_error(
        &self,
        topology: &g::DesiredTopology,
        message: &str,
        locations: &BTreeMap<String, Location>,
    ) -> DefinitionError {
        let connection = topology.relationships.iter().find_map(|relationship| {
            let location = self.connection_locations.get(&relationship.definition)?;
            let mut alone = topology.clone();
            alone.relationships = vec![relationship.clone()];
            alone
                .validate_structure()
                .err()
                .filter(|error| error.to_string() == message)
                .map(|_| location.clone())
        });
        let location = connection.unwrap_or_else(|| {
            locations
                .iter()
                .filter_map(|(id, location)| message.find(id.as_str()).map(|at| (at, location)))
                .min_by_key(|(at, _)| *at)
                .map(|(_, location)| location.clone())
                .unwrap_or_default()
        });
        let required = self
            .definition
            .defaults
            .as_ref()
            .is_some_and(|defaults| !defaults.pipe_requirements.is_empty());
        let hint = if required && message.contains("does not support required capability") {
            "; `defaults.pipeRequirements`, or a port of the connection, requires it"
        } else {
            ""
        };
        DefinitionError::single(
            location.as_str(),
            format!("the compiled graph is invalid: {message}{hint}"),
        )
    }
}

/// The derived setting a configuration field is, from its marker.
pub(super) fn derived_setting(field: &g::ConfigurationField) -> Option<DerivedSetting> {
    let schema = field.constraint.as_ref()?.schema();
    let marker = schema.get(DERIVED_KEYWORD).or_else(|| {
        schema
            .get("allOf")
            .and_then(Value::as_array)
            .and_then(|all| all.iter().find_map(|schema| schema.get(DERIVED_KEYWORD)))
    })?;
    DerivedSetting::parse(marker.as_str()?)
}
