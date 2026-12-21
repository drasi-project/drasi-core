// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The normal form of a definition (3.13), worked out while it compiles:
//! the definition as written, with the facts only compiling learns (each
//! resolved `version`, primary ports, which inputs ask for starting state)
//! used to fill in versions. A structural field the author wrote is kept,
//! even when it equals its effective default (rule 5).
//!
//! The configuration record and the instance's `defaults`, `instance` and
//! declared providers are stored in this form, so that a definition and its
//! normal form compile to one desired state, which is what an export reads
//! back (6.4).

use drasi_contracts::definition::{NestedKind, ReferenceTarget, NESTED_KEYWORD, REFERENCE_KEYWORD};
use drasi_contracts::ConfigurationPosition;
use serde_json::Value;

use super::super::{
    error::Location, BootstrapEntry, BootstrapMode, BootstrapProvider, ComponentEntry, Defaults,
    GraphDefinition, IdentityProviderEntry, InputEntry, InputSettings, InstanceSettings, PipeEntry,
    PluginConfig, PolicyEntry, RecordNamespace, ResourceRole, SecretStoreEntry, StepEntry,
    StoreEntry, MEMORY_STATE_STORE_KIND,
};
use super::{Compiler, Member};
use crate::graph::{self as g, ConfigurationSchema};
use crate::management::references::{self, Piece};

impl Compiler<'_, '_> {
    /// The normal form of the compiled definition.
    pub(super) fn normal_form(&self) -> GraphDefinition {
        let authored = self.authored;
        let mut normal = GraphDefinition::new();
        normal.parameters = authored.parameters.clone();
        normal.instance = authored.instance.as_ref().and_then(instance);
        normal.defaults = authored.defaults.as_ref().and_then(defaults);
        normal.isolation = authored.isolation.clone();
        for (name, entry) in &authored.state_stores {
            normal.state_stores.insert(
                name.clone(),
                StoreEntry {
                    kind: entry.kind.clone(),
                    version: self.provider_version(ResourceRole::StateStore, name),
                    description: entry.description.clone(),
                    temporary: entry.temporary,
                    config: self.provider_config(
                        ResourceRole::StateStore,
                        &entry.kind,
                        name,
                        entry.config.as_ref(),
                    ),
                },
            );
        }
        for (name, entry) in &authored.secret_stores {
            normal.secret_stores.insert(
                name.clone(),
                SecretStoreEntry {
                    kind: entry.kind.clone(),
                    version: self.provider_version(ResourceRole::SecretStore, name),
                    description: entry.description.clone(),
                    config: self.provider_config(
                        ResourceRole::SecretStore,
                        &entry.kind,
                        name,
                        entry.config.as_ref(),
                    ),
                },
            );
        }
        for (name, entry) in &authored.identity_providers {
            normal.identity_providers.insert(
                name.clone(),
                IdentityProviderEntry {
                    kind: entry.kind.clone(),
                    version: self.provider_version(ResourceRole::IdentityProvider, name),
                    description: entry.description.clone(),
                    config: self.provider_config(
                        ResourceRole::IdentityProvider,
                        &entry.kind,
                        name,
                        entry.config.as_ref(),
                    ),
                    context: entry.context.clone(),
                },
            );
        }
        for member in &self.members {
            let Some(written) = authored.section(member.section).get(member.name) else {
                continue;
            };
            let entry = self.normal_component(member, written);
            normal
                .section_mut(member.section)
                .insert(member.name.to_owned(), entry);
        }
        normal
    }

    /// The version stored for a declared store or provider: the one the
    /// host resolved for a provider factory.
    fn provider_version(&self, role: ResourceRole, name: &str) -> Option<String> {
        self.providers
            .iter()
            .find(|provider| provider.role == role && provider.name == name)
            .and_then(|provider| provider.version.clone())
    }

    /// A provider's `config`, its secret references in their shortest
    /// spelling.
    fn provider_config(
        &self,
        role: ResourceRole,
        kind: &str,
        name: &str,
        config: Option<&PluginConfig>,
    ) -> Option<PluginConfig> {
        let config = config?;
        if kind == MEMORY_STATE_STORE_KIND || super::super::is_application_kind(kind) {
            return Some(config.clone());
        }
        let version = self.provider_version(role, name);
        let descriptor = self.offered.iter().find(|descriptor| {
            descriptor.role == role
                && descriptor.implementation.name.as_ref() == kind
                && version
                    .as_deref()
                    .is_none_or(|version| descriptor.implementation.version.as_ref() == version)
        });
        match descriptor {
            Some(descriptor) => self.normal_config(config, &descriptor.configuration),
            None => Some(config.clone()),
        }
    }

    fn normal_component(&self, member: &Member<'_>, written: &ComponentEntry) -> ComponentEntry {
        let (inputs, bootstrap) = self.normal_inputs(member, written);
        ComponentEntry {
            kind: written.kind.clone(),
            version: member
                .factory
                .as_ref()
                .map(|factory| factory.descriptor().implementation.version.to_string()),
            id: None,
            description: written.description.clone(),
            config: match &member.factory {
                Some(factory) => written.config.as_ref().and_then(|config| {
                    self.normal_config(config, &factory.descriptor().configuration)
                }),
                None => None,
            },
            inputs,
            control_inputs: {
                let mut names = written.control_inputs.clone();
                names.sort();
                names
            },
            bootstrap,
            state_store: written.state_store.clone(),
            publication: written.publication,
            identity: written.identity.clone(),
            admission: written.admission.clone(),
            delivery: written.delivery.clone(),
            snapshots: written.snapshots.clone(),
            recovery: written.recovery.clone().map(|mut recovery| {
                recovery.guarantees.sort();
                recovery.guarantees.dedup();
                recovery
            }),
            auto_start: written.auto_start,
            input_merge: written.input_merge,
            streams: written.streams.clone(),
            completion: written.completion,
            wait_for_subscribers: written.wait_for_subscribers,
            isolation: written.isolation.clone(),
        }
    }

    /// The inputs in their shortest form, and `bootstrap` (rules 7 and 8).
    fn normal_inputs(
        &self,
        member: &Member<'_>,
        written: &ComponentEntry,
    ) -> (Vec<InputEntry>, Option<BootstrapEntry>) {
        let provider = match &written.bootstrap {
            Some(BootstrapEntry::Provider(provider)) => Some(provider),
            _ => None,
        };
        let asks = member.facts.iter().any(|input| input.requested);
        let mut inputs: Vec<(usize, InputEntry)> = member
            .facts
            .iter()
            .filter_map(|facts| {
                let settings = match written.inputs.get(facts.position)? {
                    InputEntry::Name(text) => {
                        let (from, port) = self.producer_name(text)?;
                        InputSettings {
                            from: from.to_owned(),
                            port: port.map(str::to_owned),
                            ..InputSettings::default()
                        }
                    }
                    InputEntry::Map(settings) => settings.clone(),
                };
                let port = (!facts.primary_from).then(|| facts.from_port.to_string());
                let normal = InputSettings {
                    port,
                    to_port: (!facts.primary_to).then(|| facts.to_port.to_string()),
                    label: settings.label,
                    initial_state: if settings.initial_state == Some(true) && provider.is_none() {
                        Some(true)
                    } else {
                        (provider.is_none() && asks && !facts.requested).then_some(false)
                    },
                    pipe: settings.pipe.filter(|pipe| *pipe != PipeEntry::default()),
                    config: settings
                        .config
                        .as_ref()
                        .and_then(|config| self.normal_input_config(member, config)),
                    policy: settings
                        .policy
                        .filter(|policy| *policy != PolicyEntry::default()),
                    from: settings.from,
                };
                Some((
                    facts.position,
                    input_entry(normal, |name| self.by_name.contains_key(name)),
                ))
            })
            .collect();
        // An input that waits for its producer or its pipe's store is kept
        // as written, at its place (`graph_topology.qnt`, T2).
        inputs.extend(member.awaiting.inputs.iter().map(|input| {
            let mut entry = input.entry.clone();
            // A producer named by its ID is written under its name.
            if let (Some(producer), InputEntry::Map(settings)) = (&input.producer, &mut entry) {
                if let Some((name, _)) = self.ids.iter().find(|(_, id)| *id == producer) {
                    settings.from = name.clone();
                }
            }
            (input.position, entry)
        }));
        inputs.sort_by_key(|(position, _)| *position);
        let inputs: Vec<InputEntry> = inputs.into_iter().map(|(_, entry)| entry).collect();
        let bootstrap = match provider {
            Some(provider) => Some(BootstrapEntry::Provider(self.normal_bootstrap(provider))),
            None if !member.facts.is_empty() && !asks => {
                Some(BootstrapEntry::Mode(BootstrapMode::None))
            }
            // `inputs` as written, when it is what the inputs ask for.
            None => written
                .bootstrap
                .clone()
                .filter(|bootstrap| *bootstrap == BootstrapEntry::Mode(BootstrapMode::Inputs)),
        };
        (inputs, bootstrap)
    }

    fn normal_bootstrap(&self, provider: &BootstrapProvider) -> BootstrapProvider {
        BootstrapProvider {
            provider: provider.provider.clone(),
            pipe: provider.pipe.clone().filter(|pipe| pipe.capacity.is_some()),
        }
    }

    /// The `config` of one input, against the item schema of the
    /// subscriber's derived `inputs` setting.
    fn normal_input_config(
        &self,
        member: &Member<'_>,
        config: &PluginConfig,
    ) -> Option<PluginConfig> {
        let factory = member.factory.as_ref()?;
        let field = member
            .derived
            .iter()
            .find(|(_, setting)| **setting == super::DerivedSetting::Inputs)
            .and_then(|(field, _)| factory.descriptor().configuration.fields.get(field));
        let position = field
            .and_then(|field| field.constraint.as_ref())
            .map(|constraint| constraint.position().item())
            .unwrap_or_default();
        match self.normal_value(&Value::Object(config.clone()), &position) {
            Value::Object(config) if !config.is_empty() => Some(config),
            _ => None,
        }
    }

    /// A `config` block against `schema`; `None` when it is empty.
    fn normal_config(
        &self,
        config: &PluginConfig,
        schema: &ConfigurationSchema,
    ) -> Option<PluginConfig> {
        let normal: PluginConfig = config
            .iter()
            .map(|(key, value)| {
                let position = schema
                    .fields
                    .get(key.as_str())
                    .and_then(|field| field.constraint.as_ref())
                    .map(|constraint| constraint.position())
                    .unwrap_or_default();
                (key.clone(), self.normal_value(value, &position))
            })
            .collect();
        (!normal.is_empty()).then_some(normal)
    }

    fn normal_value(&self, value: &Value, position: &ConfigurationPosition<'_>) -> Value {
        match position
            .keyword(NESTED_KEYWORD)
            .and_then(|kind| serde_json::from_value::<NestedKind>(kind.clone()).ok())
        {
            Some(NestedKind::Steps) => return self.normal_steps(value),
            None => {}
        }
        let target = position
            .keyword(REFERENCE_KEYWORD)
            .and_then(|target| serde_json::from_value::<ReferenceTarget>(target.clone()).ok());
        match value {
            Value::String(text) if target == Some(ReferenceTarget::Namespace) => {
                Value::String(self.normal_namespace(text))
            }
            Value::String(text) => Value::String(
                canonical_secret(text, &self.secret_store_names()).unwrap_or_else(|| text.clone()),
            ),
            Value::Object(members) => Value::Object(
                members
                    .iter()
                    .map(|(key, member)| {
                        (
                            key.clone(),
                            self.normal_value(member, &position.member(key)),
                        )
                    })
                    .collect(),
            ),
            Value::Array(items) => {
                let item = position.item();
                Value::Array(
                    items
                        .iter()
                        .map(|each| self.normal_value(each, &item))
                        .collect(),
                )
            }
            other => other.clone(),
        }
    }

    fn secret_store_names(&self) -> Vec<&str> {
        self.secret_stores.keys().map(String::as_str).collect()
    }

    /// The steps of a component that runs steps, each with its resolved
    /// `version` and without its `id`.
    fn normal_steps(&self, value: &Value) -> Value {
        let Ok(steps) = serde_json::from_value::<Vec<StepEntry>>(value.clone()) else {
            return value.clone();
        };
        let steps: Vec<StepEntry> = steps
            .into_iter()
            .map(|step| {
                let factory = self
                    .find_kind(&Location::root(), &step.kind, step.version.as_deref())
                    .ok();
                StepEntry {
                    version: factory
                        .as_ref()
                        .map(|factory| factory.descriptor().implementation.version.to_string())
                        .or(step.version),
                    id: None,
                    config: match &factory {
                        Some(factory) => step.config.as_ref().and_then(|config| {
                            self.normal_config(config, &factory.descriptor().configuration)
                        }),
                        None => step.config,
                    },
                    name: step.name,
                    kind: step.kind,
                }
            })
            .collect();
        serde_json::to_value(steps).unwrap_or_else(|_| value.clone())
    }

    /// `name` or `name.port` at a namespace position: `name` when the
    /// producer's records carry its own ID on every port, or when the port
    /// is its primary one.
    fn normal_namespace(&self, text: &str) -> String {
        let Some((name, port)) = self.producer_name(text) else {
            return text.to_owned();
        };
        let producer = &self.members[self.by_name[name]];
        let primary = producer
            .primaries()
            .resolve(producer.ports(), g::PortDirection::Output, None)
            .ok();
        let Some(port) = port
            .and_then(|port| g::PortId::try_new(port).ok())
            .or_else(|| primary.clone())
        else {
            return text.to_owned();
        };
        let declared = match (&producer.factory, &producer.specification) {
            (Some(factory), Some(specification)) => factory.record_namespace(specification, &port),
            _ => None,
        };
        if declared == Some(RecordNamespace::ComponentId) || primary.as_ref() == Some(&port) {
            name.to_owned()
        } else {
            format!("{name}.{port}")
        }
    }
}

/// An input in its shortest form (rule 7): `name`, then `name.port`, then
/// the map. A producer whose name has a dot, or whose `name.port` is also
/// a component's name, is written as a map.
pub(crate) fn input_entry(input: InputSettings, declared: impl Fn(&str) -> bool) -> InputEntry {
    let only_endpoint = InputSettings {
        from: input.from.clone(),
        port: input.port.clone(),
        ..InputSettings::default()
    } == input;
    let name = match &input.port {
        _ if !only_endpoint || input.from.contains('.') => None,
        None => Some(input.from.clone()),
        Some(port) => Some(format!("{}.{port}", input.from)).filter(|text| !declared(text)),
    };
    match name {
        Some(name) => InputEntry::Name(name),
        None => InputEntry::Map(input),
    }
}

/// The shortest spelling of a whole-value secret reference: without its
/// store when the definition declares one secret store and the secret's
/// name has no `/`. `None` when `text` is not a secret reference.
pub(crate) fn canonical_secret(text: &str, stores: &[&str]) -> Option<String> {
    let pieces = references::scan(text).ok()?;
    let [Piece::Reference { word, body }] = pieces.as_slice() else {
        return None;
    };
    if *word != "secret:" && *word != "secret-json:" {
        return None;
    }
    let (store, name) = match body.split_once('/') {
        Some((store, name)) => (store, name),
        None => (*stores.first()?, *body),
    };
    Some(secret_reference(word, store, name, stores.len() == 1))
}

/// A secret reference to `name` in `store`, written without the store when
/// it is the definition's only secret store and the name has no `/`.
pub(crate) fn secret_reference(word: &str, store: &str, name: &str, only_store: bool) -> String {
    if only_store && !name.contains('/') {
        format!("${{{word}{name}}}")
    } else {
        format!("${{{word}{store}/{name}}}")
    }
}

/// `instance` without `id`, which selects the stored configuration
/// (3.8); `None` when nothing is left. A setting the author wrote stays even
/// when it equals its default (3.13, rule 5).
pub(crate) fn instance(written: &InstanceSettings) -> Option<InstanceSettings> {
    let mut instance = written.clone();
    instance.id = None;
    (instance != InstanceSettings::default()).then_some(instance)
}

/// `defaults` as written; `None` when it writes nothing. A setting the
/// author wrote stays even when it equals its own default (3.13, rule 5).
pub(crate) fn defaults(written: &Defaults) -> Option<Defaults> {
    (*written != Defaults::default()).then(|| written.clone())
}
