// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Exporting a stored desired state as a graph definition (section 6).
//!
//! [`export`](fn@export) reads only the homes of 5.2: the desired topology,
//! the configuration record, the declared providers, `defaults`, `instance`
//! and `parameters`. It writes the definition in normal form (3.13): each
//! component by its role section and name with its `kind`, `version` and
//! `config` (less derived settings, IDs named, references in their `${...}`
//! spelling), its inputs from the connections in rank order, and each
//! structural field the author wrote, as the configuration record keeps it,
//! or that differs from its effective default. It
//! writes no derived setting, generated component, resource entry, port or
//! stream that is the default, and no ID unless asked for exact identity or
//! for the IDs the author wrote.

use std::collections::{BTreeMap, BTreeSet};

use drasi_contracts::definition::{NestedKind, ReferenceTarget, NESTED_KEYWORD, REFERENCE_KEYWORD};
use drasi_contracts::resources::QosRecovery as StoredQosRecovery;
use drasi_contracts::ConfigurationPosition;
use serde_json::Value;

use super::compile::{derived_setting, input_entry, secret_reference, DEFAULT_PIPE_CAPACITY};
use super::error::Location;
use super::{
    Activation, BootstrapEntry, BootstrapMode, BootstrapPipe, BootstrapProvider, BootstrapWindow,
    CompileContext, Completion, ComponentEntry, DerivedSetting, FailureScope, GapPolicy,
    GraphDefinition, Guarantee, IdentityProviderEntry, InputEntry, InputMerge, InputSettings,
    InstanceSettings, LagPolicy, PipeEntry, PipeKind, PluginConfig, PolicyEntry, QosRecovery,
    QosRecoveryKind, RecoveryEntry, ResourceRole, Retention, RoleSection, SecretStoreEntry,
    Setting, StartAfter, StateTransfer, StateTransferName, StepEntry, StoreEntry,
    SubscriptionStart, SubscriptionStartName, TemporaryFileLimits, TemporaryFileTransfer,
    MEMORY_STATE_STORE_KIND, REFERENCE_WORDS,
};
use crate::graph::{self as g, ConfigurationValue};
use crate::management::references::escape;
use crate::management::{
    AuthoredField, ConnectionSetting, DesiredInstance, DesiredProvider, IdentityBinding,
    InputField, ReferenceAddress, ReferenceSite, ResourceOrigin, ResourceSetting,
};

#[cfg(test)]
mod tests;

/// What an export writes besides the definition's choices (6.3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExportOptions {
    /// Also write every component's `id`, each step's `id` and
    /// `instance.id`, so that the document reproduces the instance exactly.
    /// The instance that reads it needs `instance.allowExternalComponentIds`
    /// for IDs it does not already have.
    pub exact: bool,
    /// Also write the component and step `id`s the author wrote, as the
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
/// `context` gives the registered factories, which say which settings are
/// derived, which positions name components and which ports are primary,
/// and the instance and graph IDs. The definition's references are written
/// as stored, never the values they last resolved to; a secret is never
/// written, because the stored state holds only its reference.
///
/// # Errors
///
/// Refuses, listing every item, a state that holds a custom resource entry,
/// any other resource with no recorded origin, an external pipe, or
/// anything else only the low-level API can store: a component the program
/// supplied as an object, a connection that waits for an endpoint, a
/// component whose kind is not registered, a literal at a secret setting or
/// an ID that names no component.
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
    let specification = match &component.construction {
        g::ComponentConstruction::Factory(specification) => specification,
        g::ComponentConstruction::External { .. } => {
            return Ok(ComponentExport::NoEntry(format!(
                "component `{}` is an object the program supplied, which has no kind",
                component.name
            )));
        }
    };
    match exporter.component(component) {
        Some(entry) if exporter.items.is_empty() => Ok(ComponentExport::Entry(entry)),
        Some(_) => Err(ExportRefused {
            items: exporter.items,
        }),
        None => Err(ExportRefused {
            items: vec![format!(
                "component `{}`: kind `{}` version `{}` is not registered, so its settings cannot be read",
                component.name,
                specification.implementation.name,
                specification.implementation.version
            )],
        }),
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
    /// The component and step IDs the author wrote.
    authored: BTreeSet<&'a g::ComponentId>,
}

/// The parts of `desired` that describe the instance as a whole, as a
/// definition would write them: its parameters, `instance` (without `id`),
/// `defaults` and declared stores, secret stores and identity providers, in
/// normal form. They are always written as authored, so this never refuses.
pub(crate) fn frame(desired: &DesiredInstance, context: &CompileContext<'_>) -> GraphDefinition {
    let mut exporter = Exporter::new(desired, context, ExportOptions::default(), None);
    let mut definition = GraphDefinition::new();
    definition.parameters = desired.parameters.clone();
    definition.instance = exporter.instance();
    definition.defaults = desired.defaults.clone();
    definition.isolation = desired.isolation.clone();
    for provider in &desired.providers {
        exporter.provider(provider, &mut definition);
    }
    definition
}

/// One connection into a component, with what the export knows of it.
struct Incoming<'a> {
    relationship: &'a g::DesiredRelationship,
    /// The item of the subscriber's derived `inputs` setting it fills.
    item: Option<usize>,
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

    /// Whether the export writes the component or step ID `id`.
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
        for relationship in &topology.relationships {
            if matches!(relationship.pipe, g::DesiredPipe::External { .. }) {
                let item = format!(
                    "the connection {} uses an external pipe, an object the program supplied",
                    self.edge(&relationship.definition)
                );
                self.refuse(item);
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
            match &component.construction {
                g::ComponentConstruction::External { .. } => self.refuse(format!(
                    "component `{}` is an object the program supplied, which has no kind",
                    component.name
                )),
                g::ComponentConstruction::Factory(specification)
                    if !crate::application::kinds::is_application(&specification.implementation)
                        && self
                            .desired
                            .configuration
                            .origin(component.descriptor.id())
                            .is_none()
                        && self.factory(&specification.implementation).is_none() =>
                {
                    self.refuse(format!(
                        "component `{}`: kind `{}` version `{}` is not registered, so its settings cannot be read",
                        component.name,
                        specification.implementation.name,
                        specification.implementation.version
                    ))
                }
                g::ComponentConstruction::Factory(_) => {}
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

    fn factory(
        &self,
        implementation: &g::ImplementationIdentity,
    ) -> Option<&'a std::sync::Arc<dyn g::ComponentFactory>> {
        let factories: &'a g::FactoryRegistry = self.context.factories;
        factories.get(implementation).or_else(|| {
            factories
                .get_by_name(&implementation.name, Some(&implementation.version))
                .ok()
        })
    }

    fn definition(&mut self) -> GraphDefinition {
        let desired = self.desired;
        let mut definition = GraphDefinition::new();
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
        let factory = !(memory || super::is_application_kind(&provider.kind));
        let descriptor = factory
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
            (None, Some(descriptor)) if factory => {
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
        let application = crate::application::kinds::is_application(&specification.implementation);
        let factory = if application {
            None
        } else {
            Some(self.factory(&specification.implementation)?)
        };
        let derived: BTreeMap<&str, DerivedSetting> = factory
            .map(|factory| {
                factory
                    .descriptor()
                    .configuration
                    .fields
                    .iter()
                    .filter_map(|(name, field)| Some((name.as_ref(), derived_setting(field)?)))
                    .collect()
            })
            .unwrap_or_default();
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
        // The stored settings in their authored spelling, derived ones
        // included, so that each input's own settings can be taken from the
        // derived `inputs` setting.
        let mut written = BTreeMap::new();
        if let Some(factory) = factory {
            let schema = &factory.descriptor().configuration;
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
                written.insert(key.to_string(), value);
            }
        }
        let config: PluginConfig = written
            .iter()
            .filter(|(key, _)| !derived.contains_key(key.as_str()))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        let field_of = |setting: DerivedSetting| {
            derived
                .iter()
                .find(|(_, each)| **each == setting)
                .map(|(field, _)| *field)
        };
        let raw = |setting: DerivedSetting| {
            field_of(setting)
                .and_then(|field| specification.configuration.get(field))
                .and_then(ConfigurationValue::literal)
        };
        let input_items = raw(DerivedSetting::Inputs);
        let input_configs = field_of(DerivedSetting::Inputs).and_then(|field| written.get(field));
        let labels = raw(DerivedSetting::InputLabels);
        let streams = raw(DerivedSetting::InputStreams);
        let (inputs, bootstrap) = self.inputs(
            component,
            &location,
            input_items.as_ref(),
            input_configs,
            labels.as_ref(),
            streams.as_ref(),
        );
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
        let mut control_inputs: Vec<String> = self
            .desired
            .topology
            .control_connections
            .iter()
            .filter(|(_, to)| to == id)
            .filter_map(|(from, _)| self.names.get(from).map(|name| (*name).to_owned()))
            .collect();
        control_inputs.sort();
        let topology = &self.desired.topology;
        Some(ComponentEntry {
            kind: if application {
                drasi_contracts::Role::from(component.role)
                    .application_kind()
                    .to_owned()
            } else {
                specification.implementation.name.to_string()
            },
            version: (!application).then(|| specification.implementation.version.to_string()),
            id: self.writes_id(id).then(|| id.clone()),
            description: record
                .and_then(|record| record.description.as_deref())
                .map(escape_literal),
            config: (!config.is_empty()).then_some(config),
            inputs,
            control_inputs,
            bootstrap,
            state_store: bindings.state_store,
            publication: bindings.publication,
            identity: bindings.identity.map(|identity| match identity {
                IdentityBinding::Provider(name) => name,
                IdentityBinding::None => super::NO_IDENTITY.to_owned(),
            }),
            admission: bindings.admission,
            delivery: bindings.delivery,
            snapshots: bindings.snapshots.map(|snapshots| super::SnapshotsEntry {
                outputs: snapshots
                    .outputs
                    .iter()
                    .filter_map(|output| {
                        let name = self.names.get(&output.component)?;
                        Some(match &output.port {
                            Some(port) => format!("{name}.{port}"),
                            None => (*name).to_owned(),
                        })
                    })
                    .collect(),
                max_readers: snapshots.max_readers,
                timeout_ms: snapshots.timeout_ms,
            }),
            recovery: topology
                .recovery_requirements
                .iter()
                .find(|requirement| &requirement.subscriber == id)
                .map(recovery),
            auto_start: (component.lifecycle.auto_start != auto_start
                || authored(AuthoredField::AutoStart))
            .then_some(component.lifecycle.auto_start),
            input_merge: match component.input_merge {
                g::InputMergePolicy::EventTimeAcrossStreams => Some(InputMerge::EventTime),
                g::InputMergePolicy::Arrival => {
                    authored(AuthoredField::InputMerge).then_some(InputMerge::Arrival)
                }
            },
            streams: component
                .streams
                .iter()
                .filter(|(port, stream)| {
                    stream.as_str() != format!("{id}/{port}")
                        || authored(AuthoredField::Stream {
                            port: (*port).clone(),
                        })
                })
                .map(|(port, stream)| (port.to_string(), stream.to_string()))
                .collect(),
            completion: if application {
                specification.completion.map(|completion| match completion {
                    g::ReactionCompletion::Accepted => Completion::Accepted,
                    g::ReactionCompletion::Handled => Completion::Handled,
                })
            } else {
                None
            },
            wait_for_subscribers: if topology.readiness_required.contains(id) {
                Some(true)
            } else {
                authored(AuthoredField::WaitForSubscribers).then_some(false)
            },
            isolation: record.and_then(|record| record.isolation.clone()),
        })
    }

    /// The inputs from the connections into `component`, in rank order, and
    /// its `bootstrap`.
    fn inputs(
        &mut self,
        component: &'a g::DesiredComponent,
        location: &Location,
        items: Option<&Value>,
        configs: Option<&Value>,
        labels: Option<&Value>,
        streams: Option<&Value>,
    ) -> (Vec<InputEntry>, Option<BootstrapEntry>) {
        let id = component.descriptor.id();
        let mut provider = None;
        let mut incoming = Vec::new();
        for relationship in &self.desired.topology.relationships {
            let edge = &relationship.definition;
            if &edge.to.component != id
                || matches!(relationship.pipe, g::DesiredPipe::External { .. })
            {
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
                provider = Some((producer, relationship));
            } else {
                incoming.push(Incoming {
                    relationship,
                    item: None,
                });
            }
        }
        let record = self.desired.configuration.components.get(id);
        let order = record
            .map(|record| record.inputs.as_slice())
            .unwrap_or_default();
        let incoming = self.rank(incoming, items, streams, order);
        let asks = incoming
            .iter()
            .any(|input| input.relationship.policy.initial_state != Some(false));
        let subscriber_primary = self.primary(component, g::PortDirection::Input);
        let mut inputs = Vec::new();
        for (position, input) in incoming.iter().enumerate() {
            let relationship = input.relationship;
            let edge = &relationship.definition;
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
            let default_label = match &port {
                Some(port) => format!("{from}.{port}"),
                None => from.clone(),
            };
            let label = labels
                .and_then(Value::as_object)
                .and_then(|labels| {
                    labels.iter().find_map(|(label, endpoint)| {
                        (endpoint.get("component").and_then(Value::as_str)
                            == Some(edge.from.component.as_str())
                            && endpoint.get("port").and_then(Value::as_str)
                                == Some(edge.from.port.as_str()))
                        .then(|| label.clone())
                    })
                })
                .filter(|label| {
                    *label != default_label || self.authored_input(edge, InputField::Label)
                });
            let requested = relationship.policy.initial_state != Some(false);
            let config = input
                .item
                .and_then(|item| configs?.as_array()?.get(item)?.as_object().cloned())
                .map(|mut config| {
                    config.remove("component");
                    config.remove("port");
                    config
                })
                .filter(|config| !config.is_empty());
            let field = location.key("inputs").index(position).key("pipe");
            let settings = InputSettings {
                from,
                port,
                to_port: (subscriber_primary.as_ref() != Some(&edge.to.port))
                    .then(|| edge.to.port.to_string()),
                label,
                initial_state: if record
                    .is_some_and(|record| record.authored_initial_state.contains(edge))
                {
                    Some(true)
                } else {
                    (provider.is_none() && asks && !requested).then_some(false)
                },
                pipe: self.pipe(relationship, &field),
                config,
                policy: self.policy(
                    relationship,
                    producer,
                    producer.descriptor.state_port_for(&source.port).is_some()
                        && component.descriptor.state_port_for(&edge.to.port).is_some(),
                ),
            };
            inputs.push(input_entry(settings, |name| {
                self.declared
                    .values()
                    .any(|component| component.name.as_str() == name)
            }));
        }
        let bootstrap = match provider {
            Some((provider, relationship)) => Some(BootstrapEntry::Provider(BootstrapProvider {
                provider: provider.name.to_string(),
                pipe: self
                    .bootstrap_capacity(relationship)
                    .map(|capacity| BootstrapPipe {
                        capacity: Some(capacity),
                    }),
            })),
            None if !inputs.is_empty() && !asks => Some(BootstrapEntry::Mode(BootstrapMode::None)),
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

    /// The inputs in rank order: the order of the subscriber's derived
    /// `inputs` or `inputStreams` setting, else the order its configuration
    /// record keeps, else the stored order of its connections.
    fn rank(
        &self,
        mut incoming: Vec<Incoming<'a>>,
        items: Option<&Value>,
        streams: Option<&Value>,
        order: &'a [g::EdgeDefinition],
    ) -> Vec<Incoming<'a>> {
        let stream_of = |endpoint: &g::Endpoint| {
            self.desired
                .topology
                .components
                .iter()
                .find(|component| component.descriptor.id() == &endpoint.component)
                .and_then(|component| component.streams.get(&endpoint.port))
                .map(|stream| stream.to_string())
        };
        let keys: Vec<Box<dyn Fn(&g::EdgeDefinition) -> bool + '_>> = match (
            items.and_then(Value::as_array),
            streams.and_then(Value::as_array),
        ) {
            (Some(items), _) => items
                .iter()
                .map(|item| {
                    let component = item.get("component").and_then(Value::as_str);
                    let port = item.get("port").and_then(Value::as_str);
                    Box::new(move |edge: &g::EdgeDefinition| {
                        Some(edge.from.component.as_str()) == component
                            && Some(edge.from.port.as_str()) == port
                    }) as Box<dyn Fn(&g::EdgeDefinition) -> bool>
                })
                .collect(),
            (None, Some(streams)) => streams
                .iter()
                .map(|stream| {
                    let stream = stream.as_str().map(str::to_owned);
                    let stream_of = &stream_of;
                    Box::new(move |edge: &g::EdgeDefinition| {
                        stream.is_some() && stream_of(&edge.from) == stream
                    }) as Box<dyn Fn(&g::EdgeDefinition) -> bool + '_>
                })
                .collect(),
            (None, None) => order
                .iter()
                .map(|recorded| {
                    Box::new(move |edge: &g::EdgeDefinition| edge == recorded)
                        as Box<dyn Fn(&g::EdgeDefinition) -> bool + '_>
                })
                .collect(),
        };
        let mut ranked = Vec::new();
        for (item, matches) in keys.iter().enumerate() {
            if let Some(position) = incoming
                .iter()
                .position(|input| matches(&input.relationship.definition))
            {
                let mut input = incoming.remove(position);
                input.item = items.is_some().then_some(item);
                ranked.push(input);
            }
        }
        ranked.append(&mut incoming);
        ranked
    }

    /// A component's primary port in `direction`.
    fn primary(
        &self,
        component: &g::DesiredComponent,
        direction: g::PortDirection,
    ) -> Option<g::PortId> {
        let primaries = match &component.construction {
            g::ComponentConstruction::Factory(specification) => self
                .factory(&specification.implementation)
                .map(|factory| factory.primary_ports())
                .unwrap_or_default(),
            g::ComponentConstruction::External { .. } => g::PortPrimaries::default(),
        };
        primaries
            .resolve(component.descriptor.ports(), direction, None)
            .ok()
    }

    /// The site of `setting` of the connection `edge`.
    fn connection_site(
        &self,
        edge: &g::EdgeDefinition,
        setting: ConnectionSetting,
    ) -> Option<&'a ReferenceSite> {
        self.desired.configuration.references.iter().find(|site| {
            matches!(&site.address, ReferenceAddress::Connection { edge: at, setting: which }
                if at == edge && *which == setting)
        })
    }

    /// The site of `setting` of `resource` written at `field`.
    fn resource_site(
        &self,
        resource: &g::ResourceId,
        setting: ResourceSetting,
        field: &Location,
    ) -> Option<&'a ReferenceSite> {
        self.desired.configuration.references.iter().find(|site| {
            site.location(&self.desired.topology) == field.as_str()
                && matches!(&site.address, ReferenceAddress::Resource { resource: at, setting: which }
                    if at == resource && *which == setting)
        })
    }

    /// A connection setting as written: its reference, unless it came from
    /// one of the `defaults` settings at `defaults`; otherwise its value
    /// when the author wrote it or it differs from `default` (3.13, rule 5).
    fn setting<T: PartialEq>(
        &self,
        edge: &g::EdgeDefinition,
        which: ConnectionSetting,
        value: T,
        default: Option<&T>,
        defaults: &[&str],
    ) -> Option<Setting<T>> {
        match self.connection_site(edge, which) {
            Some(site) if site.component.is_none() && defaults.contains(&site.field.as_str()) => {
                None
            }
            Some(site) => Some(Setting::Reference(site.expression.clone())),
            None if default == Some(&value)
                && !self.authored_input(edge, InputField::Setting(which)) =>
            {
                None
            }
            None => Some(Setting::Value(value)),
        }
    }

    /// Whether the author wrote `field` of the input `edge` (3.13, rule 5).
    fn authored_input(&self, edge: &g::EdgeDefinition, field: InputField) -> bool {
        self.desired
            .configuration
            .components
            .get(&edge.to.component)
            .is_some_and(|record| {
                record
                    .authored_inputs
                    .contains(&crate::management::authored_input(edge, field))
            })
    }

    /// The literal `defaults.pipeCapacity`, or 32 when it is not written;
    /// `None` when it is a reference.
    fn default_capacity(&self) -> Option<u64> {
        match self
            .desired
            .defaults
            .as_ref()
            .and_then(|defaults| defaults.pipe_capacity.as_ref())
        {
            None => Some(DEFAULT_PIPE_CAPACITY),
            Some(setting) => setting.value().copied(),
        }
    }

    fn capacity(&self, edge: &g::EdgeDefinition, capacity: usize) -> Option<Setting<u64>> {
        let default_field = Location::root().key("defaults").key("pipeCapacity");
        self.setting(
            edge,
            ConnectionSetting::Capacity,
            capacity as u64,
            self.default_capacity().as_ref(),
            &[default_field.as_str()],
        )
    }

    fn bootstrap_capacity(&self, relationship: &g::DesiredRelationship) -> Option<Setting<u64>> {
        let g::DesiredPipe::Bounded { capacity } = relationship.pipe else {
            return None;
        };
        let defaults = Location::root().key("defaults");
        let default = match self
            .desired
            .defaults
            .as_ref()
            .and_then(|defaults| defaults.bootstrap_pipe_capacity.as_ref())
        {
            None => self.default_capacity(),
            Some(setting) => setting.value().copied(),
        };
        self.setting(
            &relationship.definition,
            ConnectionSetting::Capacity,
            capacity as u64,
            default.as_ref(),
            &[
                defaults.key("bootstrapPipeCapacity").as_str(),
                defaults.key("pipeCapacity").as_str(),
            ],
        )
    }

    /// The input's `pipe`; `field` is where it is written.
    fn pipe(
        &mut self,
        relationship: &g::DesiredRelationship,
        field: &Location,
    ) -> Option<PipeEntry> {
        let edge = &relationship.definition;
        let mut pipe = PipeEntry::default();
        match &relationship.pipe {
            g::DesiredPipe::Bounded { capacity } => {
                pipe.capacity = self.capacity(edge, *capacity);
            }
            g::DesiredPipe::Ranked(ranked) => {
                pipe.capacity = self.capacity(edge, ranked.capacity);
            }
            g::DesiredPipe::ByteBounded(bounded) => {
                pipe.capacity = self.capacity(edge, bounded.capacity);
                pipe.max_bytes = self.setting(
                    edge,
                    ConnectionSetting::MaxBytes,
                    bounded.max_bytes as u64,
                    None,
                    &[],
                );
            }
            g::DesiredPipe::Broadcast {
                capacity,
                lag_policy,
            } => {
                pipe.kind = Some(PipeKind::Broadcast);
                pipe.capacity = self.capacity(edge, *capacity);
                pipe.lag_policy = self.setting(
                    edge,
                    ConnectionSetting::LagPolicy,
                    match lag_policy {
                        g::BroadcastLagPolicy::Report => LagPolicy::Report,
                        g::BroadcastLagPolicy::SkipWithNotification => {
                            LagPolicy::SkipWithNotification
                        }
                    },
                    Some(&LagPolicy::Report),
                    &[],
                );
            }
            g::DesiredPipe::Retained(retained) => {
                pipe.kind = Some(PipeKind::Retained);
                pipe.state_store = self.store_of(&retained.resource);
                if pipe.state_store.is_none() {
                    let item = format!(
                        "the retained pipe of the connection {} keeps no record of its store",
                        self.edge(edge)
                    );
                    self.refuse(item);
                }
                pipe.capacity = self.setting(
                    edge,
                    ConnectionSetting::Capacity,
                    retained.capacity.get() as u64,
                    None,
                    &[],
                );
                pipe.retention = self.setting(
                    edge,
                    ConnectionSetting::Retention,
                    retention(retained.retention),
                    Some(&Retention::Backpressure),
                    &[],
                );
                pipe.gap_policy = self.setting(
                    edge,
                    ConnectionSetting::GapPolicy,
                    gap_policy(retained.gap_policy),
                    Some(&GapPolicy::Strict),
                    &[],
                );
            }
            g::DesiredPipe::Qos(qos) => self.qos(&mut pipe, qos, edge, field),
            g::DesiredPipe::External { .. } => {}
        }
        if pipe.kind.is_none() && self.authored_input(edge, InputField::PipeKind) {
            pipe.kind = Some(match &relationship.pipe {
                g::DesiredPipe::Qos(_) => PipeKind::Qos,
                _ => PipeKind::Bounded,
            });
        }
        (pipe != PipeEntry::default()).then_some(pipe)
    }

    fn qos(
        &self,
        pipe: &mut PipeEntry,
        qos: &g::QosPipeConfig,
        edge: &g::EdgeDefinition,
        field: &Location,
    ) {
        let entry = self
            .desired
            .topology
            .resource_configurations
            .get(&qos.resource);
        let (channel, recovery) = match entry {
            Some(g::ResourceEntry::Qos {
                channel, recovery, ..
            }) => (Some(channel), recovery.as_ref()),
            _ => (None, None),
        };
        pipe.subscriber = self.setting(
            edge,
            ConnectionSetting::Subscriber,
            qos.subscriber.clone(),
            Some(&edge.to.component.to_string()),
            &[],
        );
        pipe.start = self.setting(
            edge,
            ConnectionSetting::Start,
            match qos.start {
                g::SubscriptionStart::Earliest => {
                    SubscriptionStart::Named(SubscriptionStartName::Earliest)
                }
                g::SubscriptionStart::Latest => {
                    SubscriptionStart::Named(SubscriptionStartName::Latest)
                }
                g::SubscriptionStart::After(after) => {
                    SubscriptionStart::After(StartAfter { after })
                }
            },
            Some(&SubscriptionStart::Named(SubscriptionStartName::Earliest)),
            &[],
        );
        // A source's admission journal: its subscribers choose only where they
        // start (3.5).
        if matches!(recovery, Some(StoredQosRecovery::Admission { .. })) {
            return;
        }
        pipe.kind = Some(PipeKind::Qos);
        pipe.state_store = match self
            .desired
            .configuration
            .resource_origins
            .get(&qos.resource)
        {
            Some(ResourceOrigin::Channel {
                state_store: storage,
                ..
            }) => Some(storage.clone()),
            _ => None,
        };
        pipe.capacity = self.setting(
            edge,
            ConnectionSetting::Capacity,
            qos.definition.capacity.get() as u64,
            None,
            &[],
        );
        pipe.retention = self.setting(
            edge,
            ConnectionSetting::Retention,
            retention(qos.definition.retention),
            Some(&Retention::Backpressure),
            &[],
        );
        pipe.gap_policy = self.setting(
            edge,
            ConnectionSetting::GapPolicy,
            gap_policy(qos.gap_policy),
            Some(&GapPolicy::Strict),
            &[],
        );
        let written = |setting, at: &Location| {
            self.resource_site(&qos.resource, setting, at)
                .map(|site| site.expression.clone())
        };
        pipe.max_entry_bytes = written(ResourceSetting::MaxEntryBytes, &field.key("maxEntryBytes"))
            .map(Setting::Reference)
            .or_else(|| {
                let bytes = channel
                    .and_then(|channel| channel.max_entry_bytes)
                    .unwrap_or(drasi_contracts::resources::DEFAULT_MAX_ENTRY_BYTES);
                (bytes != drasi_contracts::resources::DEFAULT_MAX_ENTRY_BYTES
                    || self.authored_input(edge, InputField::MaxEntryBytes))
                .then_some(Setting::Value(bytes.get() as u64))
            });
        if let Some(StoredQosRecovery::Replay { receipt_capacity }) = recovery {
            let at = field.key("recovery");
            pipe.recovery = Some(QosRecovery {
                kind: QosRecoveryKind::Replay,
                receipt_capacity: Some(
                    written(ResourceSetting::ReceiptCapacity, &at.key("receiptCapacity")).map_or(
                        Setting::Value(receipt_capacity.get() as u64),
                        Setting::Reference,
                    ),
                ),
            });
        }
    }

    /// The store of the retained pipe whose history is `resource`.
    fn store_of(&self, resource: &g::ResourceId) -> Option<String> {
        match self.desired.configuration.resource_origins.get(resource)? {
            ResourceOrigin::Pipe {
                state_store: storage,
                ..
            } => Some(storage.clone()),
            _ => None,
        }
    }

    /// The input's `policy`: each setting the author wrote or that differs
    /// from its default.
    fn policy(
        &self,
        relationship: &g::DesiredRelationship,
        producer: &g::DesiredComponent,
        lane: bool,
    ) -> Option<PolicyEntry> {
        use ConnectionSetting as S;
        let edge = &relationship.definition;
        let policy = &relationship.policy;
        let defaults = g::RelationshipPolicy::default();
        // The input supplies starting state through a state lane (3.4).
        let requires_running = policy.initial_state == Some(true) && lane && {
            // The default activation: the producer starts only after its
            // subscribers (3.4, R1) when it declares so or a paired provider is
            // attached to it.
            let check = super::CheckContext::new(
                self.context.factories,
                self.context.providers,
                self.context.host,
            );
            let id = producer.descriptor.id();
            let declared = super::stored_declaration(self.desired, &check, id);
            !super::starts_after_subscribers(
                self.desired,
                self.context.factories,
                declared.as_ref(),
                id,
            )
        };
        let flag = |which, value: bool, default: bool| {
            self.setting(edge, which, value, Some(&default), &[])
        };
        let window = BootstrapWindow {
            max_envelopes: self.setting(
                edge,
                S::BootstrapWindowEnvelopes,
                policy.bootstrap_window.max_envelopes.get() as u64,
                Some(&(defaults.bootstrap_window.max_envelopes.get() as u64)),
                &[],
            ),
            max_bytes: self.setting(
                edge,
                S::BootstrapWindowBytes,
                policy.bootstrap_window.max_bytes.get() as u64,
                Some(&(defaults.bootstrap_window.max_bytes.get() as u64)),
                &[],
            ),
        };
        let entry = PolicyEntry {
            state_transfer: match policy.state_transfer {
                g::StateTransfer::Stream => self
                    .authored_input(edge, InputField::StateTransfer)
                    .then_some(StateTransfer::Named(StateTransferName::Stream)),
                g::StateTransfer::TemporaryFile { max_file_bytes } => {
                    Some(StateTransfer::TemporaryFile(TemporaryFileTransfer {
                        temporary_file: TemporaryFileLimits {
                            max_file_bytes: self
                                .setting(edge, S::MaxFileBytes, max_file_bytes.get(), None, &[])
                                .unwrap_or(Setting::Value(max_file_bytes.get())),
                        },
                    }))
                }
            },
            bootstrap_window: (window != BootstrapWindow::default()).then_some(window),
            required_for_creation: flag(
                S::RequiredForCreation,
                policy.required_for_creation,
                defaults.required_for_creation,
            ),
            required_for_binding: flag(
                S::RequiredForBinding,
                policy.required_for_binding,
                defaults.required_for_binding,
            ),
            dynamically_replaceable: flag(
                S::DynamicallyReplaceable,
                policy.dynamically_replaceable,
                defaults.dynamically_replaceable,
            ),
            rebind_on_subscriber_replace: flag(
                S::RebindOnSubscriberReplace,
                policy.rebind_on_subscriber_replace,
                defaults.rebind_on_subscriber_replace,
            ),
            activation: self.setting(
                edge,
                S::Activation,
                match policy.activation {
                    g::ActivationCoupling::Independent => Activation::Independent,
                    g::ActivationCoupling::RequiresRunning => Activation::RequiresRunning,
                },
                Some(&if requires_running {
                    Activation::RequiresRunning
                } else {
                    Activation::Independent
                }),
                &[],
            ),
            propagate_failure: flag(
                S::PropagateFailure,
                policy.propagate_failure,
                defaults.propagate_failure,
            ),
            fence_producer_on_failure: flag(
                S::FenceProducerOnFailure,
                policy.fence_producer_on_failure,
                defaults.fence_producer_on_failure,
            ),
            orphan_permitted: flag(
                S::OrphanPermitted,
                policy.orphan_permitted,
                defaults.orphan_permitted,
            ),
        };
        (entry != PolicyEntry::default()).then_some(entry)
    }

    /// The name of the component `id` names, or of the producer port whose
    /// records carry `namespace`.
    fn name_of(&self, id: &str) -> Option<String> {
        self.declared
            .iter()
            .find(|(component, _)| component.as_str() == id)
            .map(|(_, component)| component.name.to_string())
    }

    fn namespace_of(&self, namespace: &str) -> Option<String> {
        if let Some(name) = self.name_of(namespace) {
            return Some(name);
        }
        for component in self.declared.values() {
            let primary = self.primary(component, g::PortDirection::Output);
            for port in component.descriptor.ports() {
                if port.direction() != g::PortDirection::Output || !port.kind().is_data() {
                    continue;
                }
                let dataset = drasi_contracts::output::identity::dataset_namespace(
                    self.context.instance_id,
                    self.context.graph_id,
                    component.descriptor.id(),
                    port.id(),
                );
                if dataset.as_deref().ok() == Some(namespace) {
                    return Some(if primary.as_ref() == Some(port.id()) {
                        component.name.to_string()
                    } else {
                        format!("{}.{}", component.name, port.id())
                    });
                }
            }
        }
        None
    }

    /// The `${...}` spelling of a stored reference.
    fn reference(&self, resource: &g::ResourceId, key: &str) -> Option<String> {
        if resource.as_str() == super::compile::CONFIGURATION_RESOURCE {
            return Some(format!("${{{key}}}"));
        }
        let store = self.secret_stores.get(resource)?;
        let (word, name) = ["secret-json:", "secret:"]
            .into_iter()
            .find_map(|word| Some((word, key.strip_prefix(word)?)))?;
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
            ConfigurationValue::Object(members) => {
                if self.is_nested(position).is_some() || self.is_target(position).is_some() {
                    if let Some(literal) = value.literal() {
                        return self.literal(&literal, position, pointer, secret);
                    }
                }
                Value::Object(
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
                )
            }
            ConfigurationValue::Array(items) => {
                if self.is_nested(position) == Some(NestedKind::Steps) {
                    return self.steps(items, pointer);
                }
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

    fn is_nested(&self, position: &ConfigurationPosition<'_>) -> Option<NestedKind> {
        position
            .keyword(NESTED_KEYWORD)
            .and_then(|kind| serde_json::from_value(kind.clone()).ok())
    }

    fn is_target(&self, position: &ConfigurationPosition<'_>) -> Option<ReferenceTarget> {
        position
            .keyword(REFERENCE_KEYWORD)
            .and_then(|target| serde_json::from_value(target.clone()).ok())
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
        match self.is_nested(position) {
            Some(NestedKind::Steps) => {
                if let Value::Array(items) = value {
                    let stored: Vec<_> = items
                        .iter()
                        .cloned()
                        .map(ConfigurationValue::Literal)
                        .collect();
                    return self.steps(&stored, pointer);
                }
            }
            None => {}
        }
        match (self.is_target(position), value) {
            (Some(ReferenceTarget::Component), Value::String(id)) => {
                return match self.exporter.name_of(id) {
                    Some(name) => Value::String(name),
                    None => {
                        self.exporter.refuse(format!(
                            "{} at `{pointer}` names component {id}, which the configuration does not have",
                            self.owner
                        ));
                        value.clone()
                    }
                };
            }
            (Some(ReferenceTarget::Namespace), Value::String(namespace)) => {
                return match self.exporter.namespace_of(namespace) {
                    Some(name) => Value::String(name),
                    None => {
                        self.exporter.refuse(format!(
                            "{} at `{pointer}` holds the namespace `{namespace}`, which no component's records carry",
                            self.owner
                        ));
                        value.clone()
                    }
                };
            }
            _ => {}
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

    /// The steps of a component that runs steps, from their stored form:
    /// each with its name, kind and version, its `id` when the export
    /// writes IDs (exact, or authored IDs with `authored_ids`), and its
    /// settings less the derived ones.
    fn steps(&mut self, stored: &[ConfigurationValue], pointer: &str) -> Value {
        let mut steps = Vec::new();
        for (index, item) in stored.iter().enumerate() {
            let text = |key: &str| match item {
                ConfigurationValue::Literal(Value::Object(members)) => members.get(key).cloned(),
                ConfigurationValue::Object(members) => {
                    members.get(key).and_then(ConfigurationValue::literal)
                }
                _ => None,
            };
            let configuration = match item {
                ConfigurationValue::Literal(Value::Object(members)) => members
                    .get("configuration")
                    .cloned()
                    .map(ConfigurationValue::Literal),
                ConfigurationValue::Object(members) => members.get("configuration").cloned(),
                _ => None,
            };
            let implementation = text("implementation")
                .and_then(|value| serde_json::from_value::<g::ImplementationIdentity>(value).ok());
            let (Some(name), Some(implementation)) = (
                text("name").and_then(|value| value.as_str().map(str::to_owned)),
                implementation,
            ) else {
                self.exporter.refuse(format!(
                    "{} at `{pointer}/{index}` holds a step without a name and kind",
                    self.owner
                ));
                continue;
            };
            let Some(factory) = self.exporter.factory(&implementation) else {
                self.exporter.refuse(format!(
                    "{} at `{pointer}/{index}`: step `{name}` is kind `{}` version `{}`, which is not registered",
                    self.owner, implementation.name, implementation.version
                ));
                continue;
            };
            let schema = &factory.descriptor().configuration;
            let members: BTreeMap<std::sync::Arc<str>, ConfigurationValue> = match configuration {
                Some(ConfigurationValue::Object(members)) => members,
                Some(ConfigurationValue::Literal(Value::Object(members))) => members
                    .into_iter()
                    .map(|(key, value)| {
                        (
                            std::sync::Arc::from(key.as_str()),
                            ConfigurationValue::Literal(value),
                        )
                    })
                    .collect(),
                _ => BTreeMap::new(),
            };
            let mut config = PluginConfig::new();
            for (key, value) in &members {
                let field = schema.fields.get(key);
                if field.and_then(derived_setting).is_some() {
                    continue;
                }
                let position = field
                    .and_then(|field| field.constraint.as_ref())
                    .map(|constraint| constraint.position())
                    .unwrap_or_default();
                let secret = field.is_some_and(|field| field.secret);
                let value = self.value(
                    value,
                    &position,
                    &format!("{pointer}/{index}/configuration/{}", escape(key)),
                    secret,
                );
                config.insert(key.to_string(), value);
            }
            steps.push(StepEntry {
                name,
                kind: implementation.name.to_string(),
                version: Some(implementation.version.to_string()),
                id: text("id")
                    .and_then(|value| value.as_str().map(str::to_owned))
                    .and_then(|id| g::ComponentId::try_new(id).ok())
                    .filter(|id| self.exporter.writes_id(id)),
                config: (!config.is_empty()).then_some(config),
            });
        }
        serde_json::to_value(steps).unwrap_or(Value::Null)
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

fn recovery(requirement: &g::RecoveryRequirement) -> RecoveryEntry {
    RecoveryEntry {
        failure_scope: match requirement.scope {
            g::RecoveryScope::MemoryLifetime => None,
            g::RecoveryScope::Failure(mode) => Some(scope(mode)),
        },
        guarantees: requirement
            .guarantees
            .iter()
            .map(|guarantee| match guarantee {
                g::RecoveryGuarantee::Acceptance => Guarantee::Acceptance,
                g::RecoveryGuarantee::Replay => Guarantee::Replay,
                g::RecoveryGuarantee::CommittedProcessing => Guarantee::CommittedProcessing,
                g::RecoveryGuarantee::Publication => Guarantee::Publication,
                g::RecoveryGuarantee::ExternalEffects => Guarantee::ExternalEffects,
            })
            .collect(),
    }
}

fn scope(mode: drasi_core_types::interface::FailureMode) -> FailureScope {
    use drasi_core_types::interface::FailureMode as M;
    match mode {
        M::ProcessRestart => FailureScope::ProcessRestart,
    }
}

fn retention(retention: g::RetentionPolicy) -> Retention {
    match retention {
        g::RetentionPolicy::Backpressure => Retention::Backpressure,
        g::RetentionPolicy::PruneOldest => Retention::PruneOldest,
    }
}

fn gap_policy(policy: g::ReplayGapPolicy) -> GapPolicy {
    match policy {
        g::ReplayGapPolicy::Strict => GapPolicy::Strict,
        g::ReplayGapPolicy::SkipWithNotification => GapPolicy::SkipWithNotification,
    }
}
