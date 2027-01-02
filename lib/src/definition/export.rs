// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Exporting a stored desired state as a graph definition (section 6).
//!
//! [`export`](fn@export) reads only the homes of 5.2: the desired topology,
//! the configuration record, the declared providers, `graph`, `defaults`,
//! `instance` and `parameters`. It writes the definition in normal form (3.13): each
//! component by its role section and name with its `kind`, `version` and
//! `config` (references in their `${...}` spelling), its inputs from the connections in rank order, and each
//! structural field the author wrote, as the configuration record keeps it,
//! or that differs from its effective default. It
//! writes no generated component, resource entry or port
//! that is the default, and no ID unless asked for exact identity or
//! for the IDs the author wrote.

use std::collections::{BTreeMap, BTreeSet};

use drasi_contracts::ConfigurationPosition;
use serde_json::Value;

use super::compile::{input_entry, secret_reference};
use super::error::Location;
use super::{
    BootstrapEntry, BootstrapMode, BootstrapProvider, CompileContext, ComponentEntry,
    GraphDefinition, IdentityProviderEntry, InputEntry, InputSettings, InstanceSettings,
    PluginConfig, ResourceRole, RoleSection, SecretStoreEntry, StoreEntry, MEMORY_STATE_STORE_KIND,
    REFERENCE_WORDS,
};
use crate::graph::{self as g, ConfigurationValue};
use crate::management::references::escape;
use crate::management::{
    AuthoredField, DesiredInstance, DesiredProvider, IdentityBinding, ReferenceAddress,
    ResourceOrigin,
};

#[cfg(test)]
mod tests;

/// What an export writes besides the definition's choices (6.3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExportOptions {
    /// Also write every component's `id` and
    /// `instance.id`, so that the document reproduces the instance exactly.
    /// The instance that reads it needs `instance.allowExternalComponentIds`
    /// for IDs it does not already have.
    pub exact: bool,
    /// Also write the component `id`s the author wrote, as the
    /// configuration record keeps them, and no other: a write-back keeps
    /// the author's IDs without turning allocated ones into authored ones.
    /// Implied by `exact`.
    pub authored_ids: bool,
}

impl ExportOptions {
    /// Every ID ([`Self::exact`]).
    pub fn exact() -> Self {
        Self {
            exact: true,
            ..Self::default()
        }
    }

    /// The IDs the author wrote ([`Self::authored_ids`]).
    pub fn authored_ids() -> Self {
        Self {
            authored_ids: true,
            ..Self::default()
        }
    }
}

/// The stored desired state holds something a definition cannot say (6.2).
/// Every such item is listed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the stored configuration cannot be exported as a definition: {}", .items.join("; "))]
pub struct ExportRefused {
    /// Each item the format cannot say, and why.
    pub items: Vec<String>,
}

/// Exports `desired` as a definition in normal form.
///
/// `context` gives the registered component types, which say which ports are primary,
/// and the instance and graph IDs. The definition's references are written
/// as stored, never the values they last resolved to; a secret is never
/// written, because the stored state holds only its reference.
///
/// # Errors
///
/// Refuses, listing every item, a state that holds a custom resource entry,
/// any other resource with no recorded origin, or
/// anything else only the low-level API can store: a component the program
/// supplied as an object, a connection that waits for an endpoint, a
/// literal at a secret setting or an ID that names no component.
///
/// The entry of a component whose kind is not registered is written as it is
/// stored (unit rule 26). No secret value comes out: an entry is accepted only
/// with its type present, and acceptance refuses a literal and a parameter in a
/// secret setting, so the stored form holds no literal that its type called
/// secret then. A reference is stored as a reference, is written as one, and is
/// never resolved.
pub fn export(
    desired: &DesiredInstance,
    context: &CompileContext<'_>,
    options: ExportOptions,
) -> Result<GraphDefinition, ExportRefused> {
    let mut exporter = Exporter::new(desired, context, options, None);
    exporter.refusals();
    let definition = exporter.definition();
    if exporter.items.is_empty() {
        Ok(definition)
    } else {
        Err(ExportRefused {
            items: exporter.items,
        })
    }
}

/// The components host `owner` added (4.7), as entries of a definition
/// with their `id`s, in the sections that declare them. They are not part
/// of the author's definition, which [`export`](fn@export) writes; a host's
/// change compiles them again when the author's change removes what they
/// read.
pub(crate) fn export_owned(
    desired: &DesiredInstance,
    context: &CompileContext<'_>,
    owner: &str,
) -> GraphDefinition {
    let mut exporter = Exporter::new(desired, context, ExportOptions::exact(), Some(owner));
    let mut definition = GraphDefinition::new();
    for provider in &desired.providers {
        if provider.owner.as_deref() == Some(owner) {
            exporter.provider(provider, &mut definition);
        }
    }
    let components: Vec<_> = exporter.components.values().copied().collect();
    for component in components {
        if let Some(entry) = exporter.component(component) {
            definition
                .section_mut(RoleSection::of(component.role))
                .insert(component.name.to_string(), entry);
        }
    }
    definition
}

/// What a definition writes for one component ([`export_component`]).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ComponentExport {
    /// The component's entry.
    Entry(ComponentEntry),
    /// A definition has no entry for the component: the reason.
    NoEntry(String),
}

/// The entry a definition writes for the component `id`, with the IDs the
/// author wrote. A definition has no entry for an object the program
/// supplied or for a component outside the author's configuration; what an
/// entry cannot say is refused. Unlike [`export`](fn@export), it does not
/// depend on the other components.
pub(crate) fn export_component(
    desired: &DesiredInstance,
    context: &CompileContext<'_>,
    id: &g::ComponentId,
) -> Result<ComponentExport, ExportRefused> {
    let mut exporter = Exporter::new(desired, context, ExportOptions::authored_ids(), None);
    let Some(component) = exporter.components.get(id).copied() else {
        return Ok(ComponentExport::NoEntry(format!(
            "component `{id}` is not part of the author's configuration"
        )));
    };
    match exporter.component(component) {
        Some(entry) if exporter.items.is_empty() => Ok(ComponentExport::Entry(entry)),
        Some(_) => Err(ExportRefused {
            items: exporter.items,
        }),
        None => Ok(ComponentExport::NoEntry(format!(
            "component `{}` is an object the program supplied, which has no kind",
            component.name
        ))),
    }
}

struct Exporter<'a> {
    desired: &'a DesiredInstance,
    context: &'a CompileContext<'a>,
    options: ExportOptions,
    items: Vec<String>,
    /// Every component the export writes, by ID: not generated, and of the
    /// author's configuration, or of the one host it exports for (4.7).
    components: BTreeMap<&'a g::ComponentId, &'a g::DesiredComponent>,
    /// Every component a definition or a host declares, by ID: what an
    /// exported entry can name.
    declared: BTreeMap<&'a g::ComponentId, &'a g::DesiredComponent>,
    /// Whether a secret reference always names its store: a host's entries
    /// are compiled again beside the author's stores, whose number may
    /// change (4.7).
    qualified: bool,
    /// The name of every component, generated ones included.
    names: BTreeMap<&'a g::ComponentId, &'a str>,
    /// The declared secret stores, by resource.
    secret_stores: BTreeMap<&'a g::ResourceId, &'a str>,
    /// The producer endpoint each generated bridge source carries (4.6).
    bridged: BTreeMap<&'a g::ComponentId, &'a g::Endpoint>,
    /// The component IDs the author wrote.
    authored: BTreeSet<&'a g::ComponentId>,
}

/// The parts of `desired` that describe the instance as a whole, as a
/// definition would write them: `graph`, its parameters, `instance` (without
/// `id`), `defaults` and declared stores, secret stores and identity providers, in
/// normal form. They are always written as authored, so this never refuses.
pub(crate) fn frame(desired: &DesiredInstance, context: &CompileContext<'_>) -> GraphDefinition {
    let mut exporter = Exporter::new(desired, context, ExportOptions::default(), None);
    let mut definition = GraphDefinition::new();
    definition.graph = desired.graph.clone();
    definition.parameters = desired.parameters.clone();
    definition.instance = exporter.instance();
    definition.defaults = desired.defaults.clone();
    definition.isolation = desired.isolation.clone();
    for provider in &desired.providers {
        exporter.provider(provider, &mut definition);
    }
    definition
}

/// The connections into a component in rank order: the order its configuration record keeps,
/// then the stored order.
fn rank<'a>(
    mut incoming: Vec<&'a g::DesiredRelationship>,
    order: &[g::EdgeDefinition],
) -> Vec<&'a g::DesiredRelationship> {
    let mut in_order = Vec::new();
    for recorded in order {
        let at = incoming.iter().position(|it| &it.definition == recorded);
        in_order.extend(at.map(|at| incoming.remove(at)));
    }
    in_order.append(&mut incoming);
    in_order
}

impl<'a> Exporter<'a> {
    fn new(
        desired: &'a DesiredInstance,
        context: &'a CompileContext<'a>,
        options: ExportOptions,
        owner: Option<&str>,
    ) -> Self {
        let topology = &desired.topology;
        let names = topology
            .components
            .iter()
            .map(|component| (component.descriptor.id(), component.name.as_str()))
            .collect();
        let declared: BTreeMap<_, _> = topology
            .components
            .iter()
            .filter(|component| {
                desired
                    .configuration
                    .origin(component.descriptor.id())
                    .is_none()
            })
            .map(|component| (component.descriptor.id(), component))
            .collect();
        let components = declared
            .iter()
            .filter(|(id, _)| desired.configuration.owner(id) == owner)
            .map(|(id, component)| (*id, *component))
            .collect();
        // The author's export counts and names only the author's secret
        // stores; a host's export names every store it may read (4.7).
        let secret_stores = desired
            .configuration
            .resource_origins
            .iter()
            .filter_map(|(resource, origin)| match origin {
                ResourceOrigin::Provider {
                    role: ResourceRole::SecretStore,
                    name,
                } if owner.is_some()
                    || desired
                        .providers
                        .iter()
                        .all(|provider| provider.name != *name || provider.owner.is_none()) =>
                {
                    Some((resource, name.as_str()))
                }
                _ => None,
            })
            .collect();
        Self {
            desired,
            context,
            options,
            items: Vec::new(),
            components,
            declared,
            qualified: owner.is_some(),
            names,
            secret_stores,
            bridged: bridged(desired),
            authored: desired
                .configuration
                .components
                .values()
                .flat_map(|record| &record.authored_ids)
                .collect(),
        }
    }

    /// Whether the export writes the component ID `id`.
    fn writes_id(&self, id: &g::ComponentId) -> bool {
        self.options.exact || (self.options.authored_ids && self.authored.contains(id))
    }

    fn refuse(&mut self, item: impl Into<String>) {
        let item = item.into();
        if !self.items.contains(&item) {
            self.items.push(item);
        }
    }

    /// What the format cannot say (6.2).
    fn refusals(&mut self) {
        let topology = &self.desired.topology;
        for resource in &topology.resources {
            match topology.resource_configurations.get(&resource.id) {
                Some(g::ResourceEntry::Custom { name, .. }) => self.refuse(format!(
                    "resource `{}` is a custom `{name}` entry, which no definition can produce",
                    resource.id
                )),
                _ if !self
                    .desired
                    .configuration
                    .resource_origins
                    .contains_key(&resource.id) =>
                {
                    self.refuse(format!(
                        "resource `{}` has no recorded origin, so no definition says what generates it",
                        resource.id
                    ))
                }
                _ => {}
            }
        }
        for relationship in &topology.boundary_relationships {
            let item = format!(
                "the connection {} waits for an endpoint the configuration does not declare",
                self.edge(&relationship.definition)
            );
            self.refuse(item);
        }
        for component in &topology.components {
            if let g::ComponentConstruction::External { .. } = &component.construction {
                self.refuse(format!(
                    "component `{}` is an object the program supplied, which has no kind",
                    component.name
                ));
            }
        }
    }

    fn edge(&self, edge: &g::EdgeDefinition) -> String {
        let name = |id: &g::ComponentId| {
            self.names
                .get(id)
                .map_or_else(|| id.to_string(), |name| (*name).to_owned())
        };
        format!(
            "from `{}.{}` to `{}.{}`",
            name(&edge.from.component),
            edge.from.port,
            name(&edge.to.component),
            edge.to.port
        )
    }

    fn component_type(
        &self,
        implementation: &g::ImplementationIdentity,
    ) -> Option<&'a std::sync::Arc<dyn g::component_type::TypeDescription>> {
        let component_types: &'a g::ComponentTypeRegistry = self.context.component_types;
        component_types.get(implementation).or_else(|| {
            component_types
                .get_by_name(&implementation.name, Some(&implementation.version))
                .ok()
        })
    }

    fn definition(&mut self) -> GraphDefinition {
        let desired = self.desired;
        let mut definition = GraphDefinition::new();
        definition.graph = desired.graph.clone();
        definition.parameters = desired.parameters.clone();
        definition.instance = self.instance();
        definition.defaults = desired.defaults.clone();
        definition.isolation = desired.isolation.clone();
        for provider in desired
            .providers
            .iter()
            .filter(|provider| provider.owner.is_none())
        {
            self.provider(provider, &mut definition);
        }
        let components: Vec<_> = self.components.values().copied().collect();
        for component in components {
            if let Some(entry) = self.component(component) {
                definition
                    .section_mut(RoleSection::of(component.role))
                    .insert(component.name.to_string(), entry);
            }
        }
        definition
    }

    fn instance(&self) -> Option<InstanceSettings> {
        let mut instance = self.desired.instance.clone().unwrap_or_default();
        instance.id = self
            .options
            .exact
            .then(|| self.context.instance_id.to_owned());
        (instance != InstanceSettings::default()).then_some(instance)
    }

    fn provider(&mut self, provider: &DesiredProvider, definition: &mut GraphDefinition) {
        let memory =
            provider.role == ResourceRole::StateStore && provider.kind == MEMORY_STATE_STORE_KIND;
        let component_type = !(memory || super::is_application_kind(&provider.kind));
        let descriptor = component_type
            .then(|| {
                self.context
                    .providers
                    .descriptors()
                    .into_iter()
                    .find(|descriptor| {
                        descriptor.role == provider.role
                            && descriptor.implementation.name.as_ref() == provider.kind
                            && provider.version.as_deref().is_none_or(|version| {
                                descriptor.implementation.version.as_ref() == version
                            })
                    })
            })
            .flatten();
        // A provider stored without its version takes the one the host has.
        let version = match (&provider.version, &descriptor) {
            (Some(version), _) => Some(version.clone()),
            (None, Some(descriptor)) if component_type => {
                Some(descriptor.implementation.version.to_string())
            }
            _ => None,
        };
        let sites: BTreeMap<String, String> = self
            .desired
            .configuration
            .references
            .iter()
            .filter_map(|site| match &site.address {
                ReferenceAddress::Provider {
                    role: section,
                    name,
                    pointer,
                    ..
                } if *section == provider.role && *name == provider.name => {
                    Some((pointer.clone(), site.expression.clone()))
                }
                _ => None,
            })
            .collect();
        let owner = format!("{}.{}", provider.role.section(), provider.name);
        let config = provider.config.as_ref().map(|config| {
            config
                .iter()
                .map(|(key, value)| {
                    let position = descriptor
                        .as_ref()
                        .and_then(|descriptor| descriptor.configuration.fields.get(key))
                        .and_then(|field| field.constraint.as_ref())
                        .map(|constraint| constraint.position())
                        .unwrap_or_default();
                    let secret = descriptor
                        .as_ref()
                        .and_then(|descriptor| descriptor.configuration.fields.get(key))
                        .is_some_and(|field| field.secret);
                    let mut values = Values {
                        exporter: self,
                        sites: &sites,
                        owner: &owner,
                    };
                    let value =
                        values.value(value, &position, &format!("/{}", escape(key)), secret);
                    (key.to_string(), value)
                })
                .collect::<PluginConfig>()
        });
        let description = provider.description.as_deref().map(escape_literal);
        match provider.role {
            ResourceRole::StateStore => {
                definition.state_stores.insert(
                    provider.name.clone(),
                    StoreEntry {
                        kind: provider.kind.clone(),
                        version,
                        description,
                        temporary: provider.temporary,
                        config,
                    },
                );
            }
            ResourceRole::SecretStore => {
                definition.secret_stores.insert(
                    provider.name.clone(),
                    SecretStoreEntry {
                        kind: provider.kind.clone(),
                        version,
                        description,
                        config,
                    },
                );
            }
            ResourceRole::IdentityProvider => {
                definition.identity_providers.insert(
                    provider.name.clone(),
                    IdentityProviderEntry {
                        kind: provider.kind.clone(),
                        version,
                        description,
                        config,
                        context: provider.context.clone(),
                    },
                );
            }
        }
    }

    fn component(&mut self, component: &'a g::DesiredComponent) -> Option<ComponentEntry> {
        let g::ComponentConstruction::Factory(specification) = &component.construction else {
            return None;
        };
        let id = component.descriptor.id();
        let section = RoleSection::of(component.role);
        let location = Location::root()
            .key(section.key())
            .key(component.name.as_str());
        // Without the type the settings are written as they are stored ([`export`](fn@export)).
        let component_type = self.component_type(&specification.implementation);
        let no_type = g::ConfigurationSchema::default();
        let schema = component_type.map_or(&no_type, |component_type| {
            &component_type.descriptor().configuration
        });
        let sites: BTreeMap<String, String> = self
            .desired
            .configuration
            .references
            .iter()
            .filter_map(|site| match &site.address {
                ReferenceAddress::Configuration {
                    component, pointer, ..
                } if component == id => Some((pointer.clone(), site.expression.clone())),
                _ => None,
            })
            .collect();
        // The stored settings in their authored spelling.
        let mut config = PluginConfig::new();
        for (key, value) in &specification.configuration {
            let field = schema.fields.get(key);
            let position = field
                .and_then(|field| field.constraint.as_ref())
                .map(|constraint| constraint.position())
                .unwrap_or_default();
            let secret = field.is_some_and(|field| field.secret);
            let owner = location.key("config").to_string();
            let mut values = Values {
                exporter: self,
                sites: &sites,
                owner: &owner,
            };
            let value = values.value(value, &position, &format!("/{}", escape(key)), secret);
            config.insert(key.to_string(), value);
        }
        let (inputs, bootstrap) = self.inputs(component);
        let record = self.desired.configuration.components.get(id);
        let authored = |field: AuthoredField| {
            record.is_some_and(|record| record.authored_fields.contains(&field))
        };
        let bindings = record
            .map(|record| record.bindings.clone())
            .unwrap_or_default();
        let auto_start = self
            .desired
            .defaults
            .as_ref()
            .and_then(|defaults| defaults.auto_start)
            .unwrap_or(true);
        Some(ComponentEntry {
            kind: specification.implementation.name.to_string(),
            version: Some(specification.implementation.version.to_string()),
            id: self.writes_id(id).then(|| id.clone()),
            description: record
                .and_then(|record| record.description.as_deref())
                .map(escape_literal),
            config: (!config.is_empty()).then_some(config),
            inputs,
            bootstrap,
            state_store: bindings.state_store,
            identity: bindings.identity.map(|identity| match identity {
                IdentityBinding::Provider(name) => name,
                IdentityBinding::None => super::NO_IDENTITY.to_owned(),
            }),
            auto_start: (component.lifecycle.auto_start != auto_start
                || authored(AuthoredField::AutoStart))
            .then_some(component.lifecycle.auto_start),
            isolation: record.and_then(|record| record.isolation.clone()),
            ports: bindings.ports,
            reorder_window_ms: bindings.reorder_window_ms,
        })
    }

    /// The inputs from the connections into `component`, in rank order, and
    /// its `bootstrap`.
    fn inputs(
        &mut self,
        component: &'a g::DesiredComponent,
    ) -> (Vec<InputEntry>, Option<BootstrapEntry>) {
        let id = component.descriptor.id();
        let mut provider = None;
        let mut incoming = Vec::new();
        for relationship in &self.desired.topology.relationships {
            let edge = &relationship.definition;
            if &edge.to.component != id {
                continue;
            }
            let from = self
                .bridged
                .get(&edge.from.component)
                .map_or(&edge.from.component, |endpoint| &endpoint.component);
            let Some(producer) = self.declared.get(from).copied() else {
                // A generated component's connection is generated with it.
                continue;
            };
            if producer.role == g::ComponentRole::BootstrapProvider {
                provider = Some(producer);
            } else {
                incoming.push(relationship);
            }
        }
        let record = self.desired.configuration.components.get(id);
        let order = record
            .map(|record| record.inputs.as_slice())
            .unwrap_or_default();
        let incoming = rank(incoming, order);
        let asks = incoming
            .iter()
            .any(|input| input.policy.initial_state != Some(false));
        let subscriber_primary = self.primary(component, g::PortDirection::Input);
        let mut inputs = Vec::new();
        for input in &incoming {
            let edge = &input.definition;
            // A bridged input names the producer its bridge carries (4.6).
            let source = self
                .bridged
                .get(&edge.from.component)
                .copied()
                .unwrap_or(&edge.from);
            let Some(producer) = self.declared.get(&source.component).copied() else {
                continue;
            };
            let from = producer.name.to_string();
            let port = (self.primary(producer, g::PortDirection::Output).as_ref()
                != Some(&source.port))
            .then(|| source.port.to_string());
            let after_input = self.names_ports_after_inputs(component);
            let to_port = if after_input {
                edge.to.port.as_str() != from
            } else {
                subscriber_primary.as_ref() != Some(&edge.to.port)
            };
            let settings = InputSettings {
                from,
                port,
                to_port: to_port.then(|| edge.to.port.to_string()),
                config: None,
            };
            inputs.push(input_entry(settings));
        }
        let bootstrap = match provider {
            Some(provider) => Some(BootstrapEntry::Provider(BootstrapProvider {
                provider: provider.name.to_string(),
            })),
            None if !inputs.is_empty() && !asks => Some(BootstrapEntry::Mode(BootstrapMode::None)),
            None if super::compile::normal::starts_empty(&component.descriptor) => {
                Some(BootstrapEntry::Mode(BootstrapMode::None))
            }
            None => record
                .is_some_and(|record| record.authored_fields.contains(&AuthoredField::Bootstrap))
                .then_some(BootstrapEntry::Mode(BootstrapMode::Inputs)),
        };
        // What the component waits for is written back as written, each
        // input at its place (`graph_topology.qnt`, T2).
        let Some(awaiting) = record.map(|record| &record.awaiting) else {
            return (inputs, bootstrap);
        };
        let mut awaited: Vec<_> = awaiting.inputs.iter().collect();
        awaited.sort_by_key(|input| input.position);
        for input in awaited {
            let at = input.position.min(inputs.len());
            inputs.insert(at, crate::management::written_awaited(input, self.desired));
        }
        let bootstrap = match &awaiting.bootstrap {
            Some(provider) => Some(BootstrapEntry::Provider(provider.clone())),
            None => bootstrap,
        };
        (inputs, bootstrap)
    }

    /// Whether an input without `toPort` goes to the IN port with the name of its
    /// producer.
    fn names_ports_after_inputs(&self, component: &g::DesiredComponent) -> bool {
        let g::ComponentConstruction::Factory(specification) = &component.construction else {
            return false;
        };
        let component_type = self.component_type(&specification.implementation);
        component_type
            .is_some_and(|component_type| component_type.names_ports_after_inputs(specification))
    }

    /// A component's primary port in `direction`.
    fn primary(
        &self,
        component: &g::DesiredComponent,
        direction: g::PortDirection,
    ) -> Option<g::PortId> {
        super::compile::only_data_port(component.descriptor.ports(), direction).ok()
    }

    /// The `${...}` spelling of a stored reference.
    fn reference(&self, resource: &g::ResourceId, key: &str) -> Option<String> {
        if resource.as_str() == super::compile::CONFIGURATION_RESOURCE {
            return Some(format!("${{{key}}}"));
        }
        let (word, name) = ["secret-json:", "secret:"]
            .into_iter()
            .find_map(|word| Some((word, key.strip_prefix(word)?)))?;
        let Some(store) = self.secret_stores.get(resource) else {
            // A store no entry declares, as it was written (T2): the scope's,
            // unqualified, or the one the reference names.
            if crate::management::scope_role(resource) == Some(ResourceRole::SecretStore) {
                return Some(format!("${{{word}{name}}}"));
            }
            let store = resource
                .as_str()
                .strip_prefix(ResourceRole::SecretStore.kebab())?
                .strip_prefix('/')?;
            return Some(secret_reference(word, store, name, false));
        };
        Some(secret_reference(
            word,
            store,
            name,
            self.secret_stores.len() == 1 && !self.qualified,
        ))
    }
}

/// Converts stored settings into their authored spelling.
struct Values<'e, 'a> {
    exporter: &'e mut Exporter<'a>,
    /// The parameter references by JSON pointer.
    sites: &'e BTreeMap<String, String>,
    /// Where the settings are written, for a refusal.
    owner: &'e str,
}

impl Values<'_, '_> {
    fn value(
        &mut self,
        value: &ConfigurationValue,
        position: &ConfigurationPosition<'_>,
        pointer: &str,
        secret: bool,
    ) -> Value {
        if let Some(expression) = self.sites.get(pointer) {
            return Value::String(expression.clone());
        }
        match value {
            ConfigurationValue::Literal(literal) => {
                self.literal(literal, position, pointer, secret)
            }
            ConfigurationValue::Reference { resource, key, .. } => {
                match self.exporter.reference(resource, key) {
                    Some(reference) => Value::String(reference),
                    None => {
                        self.exporter.refuse(format!(
                            "{} at `{pointer}` refers to resource `{resource}`, which is not a declared secret store",
                            self.owner
                        ));
                        Value::Null
                    }
                }
            }
            ConfigurationValue::Fallback {
                resource,
                key,
                default,
            } => {
                let default = match default {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                };
                match self
                    .exporter
                    .reference(resource, &format!("{key}:-{default}"))
                {
                    Some(reference) => Value::String(reference),
                    None => {
                        self.exporter.refuse(format!(
                            "{} at `{pointer}` refers to resource `{resource}`, which resolves no environment variable",
                            self.owner
                        ));
                        Value::Null
                    }
                }
            }
            ConfigurationValue::Object(members) => Value::Object(
                members
                    .iter()
                    .map(|(key, member)| {
                        let inner = position.member(key);
                        let secret = inner.is_secret();
                        (
                            key.to_string(),
                            self.value(
                                member,
                                &inner,
                                &format!("{pointer}/{}", escape(key)),
                                secret,
                            ),
                        )
                    })
                    .collect(),
            ),
            ConfigurationValue::Array(items) => {
                let item = position.item();
                let secret = item.is_secret();
                Value::Array(
                    items
                        .iter()
                        .enumerate()
                        .map(|(index, each)| {
                            self.value(each, &item, &format!("{pointer}/{index}"), secret)
                        })
                        .collect(),
                )
            }
        }
    }

    fn literal(
        &mut self,
        value: &Value,
        position: &ConfigurationPosition<'_>,
        pointer: &str,
        secret: bool,
    ) -> Value {
        if let Some(expression) = self.sites.get(pointer) {
            return Value::String(expression.clone());
        }
        match value {
            Value::String(text) => {
                if secret {
                    self.exporter.refuse(format!(
                        "{} at `{pointer}` holds a literal in a secret setting, which a definition never writes",
                        self.owner
                    ));
                    return Value::Null;
                }
                Value::String(escape_literal(text))
            }
            Value::Object(members) => Value::Object(
                members
                    .iter()
                    .map(|(key, member)| {
                        let inner = position.member(key);
                        let secret = inner.is_secret();
                        (
                            key.clone(),
                            self.literal(
                                member,
                                &inner,
                                &format!("{pointer}/{}", escape(key)),
                                secret,
                            ),
                        )
                    })
                    .collect(),
            ),
            Value::Array(items) => {
                let item = position.item();
                let secret = item.is_secret();
                Value::Array(
                    items
                        .iter()
                        .enumerate()
                        .map(|(index, each)| {
                            self.literal(each, &item, &format!("{pointer}/{index}"), secret)
                        })
                        .collect(),
                )
            }
            Value::Null => Value::Null,
            other => {
                if secret {
                    self.exporter.refuse(format!(
                        "{} at `{pointer}` holds a literal in a secret setting, which a definition never writes",
                        self.owner
                    ));
                    return Value::Null;
                }
                other.clone()
            }
        }
    }
}

/// The producer endpoint each generated bridge source of `desired`
/// carries: the input of the bridge reaction that sends to it (4.6).
pub(super) fn bridged(desired: &DesiredInstance) -> BTreeMap<&g::ComponentId, &g::Endpoint> {
    let topology = &desired.topology;
    let mut bridged = BTreeMap::new();
    for component in &topology.components {
        let id = component.descriptor.id();
        let g::ComponentConstruction::Factory(specification) = &component.construction else {
            continue;
        };
        if specification.implementation.name.as_ref() != super::compile::BRIDGE_REACTION_KIND
            || desired
                .configuration
                .origin(id)
                .is_none_or(|origin| origin.field != super::compile::BRIDGE_FIELD)
        {
            continue;
        }
        let Some(source) = specification
            .configuration
            .get("receiverEndpoint")
            .and_then(ConfigurationValue::literal)
            .and_then(|value| value.as_str().map(str::to_owned))
        else {
            continue;
        };
        let Some(source) = topology
            .components
            .iter()
            .map(|component| component.descriptor.id())
            .find(|candidate| candidate.as_str() == source)
        else {
            continue;
        };
        if let Some(edge) = topology
            .relationships
            .iter()
            .find(|relationship| &relationship.definition.to.component == id)
        {
            bridged.insert(source, &edge.definition.from);
        }
    }
    bridged
}

/// A stored literal string in its authored spelling: `$${` in front of
/// each `${` that starts a reference word, which the author escaped.
fn escape_literal(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        let after = &rest[start + 2..];
        output.push_str(&rest[..start]);
        if REFERENCE_WORDS.iter().any(|word| after.starts_with(word)) {
            output.push('$');
        }
        output.push_str("${");
        rest = after;
    }
    output.push_str(rest);
    output
}
