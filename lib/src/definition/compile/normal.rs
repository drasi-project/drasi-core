// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The normal form of a definition (3.13), worked out while it compiles:
//! the definition as written, with the facts only compiling learns (each
//! resolved `version`, primary ports)
//! used to fill in versions. A structural field the author wrote is kept,
//! even when it equals its effective default (rule 5).
//!
//! The configuration record and the instance's `graph`, `defaults`, `instance`
//! and declared providers are stored in this form, so that a definition and its
//! normal form compile to one desired state, which is what an export reads
//! back (6.4).

use drasi_contracts::{ComponentDescriptor, ConfigurationPosition, StartsFrom};
use serde_json::Value;

use super::super::{
    BootstrapEntry, BootstrapMode, ComponentEntry, Defaults, GraphDefinition,
    IdentityProviderEntry, InputEntry, InputSettings, InstanceSettings, PluginConfig, PortEntry,
    ResourceRole, SecretStoreEntry, StoreEntry, MEMORY_STATE_STORE_KIND,
};
use super::{Compiler, Member};
use crate::graph::ConfigurationSchema;
use crate::management::references::{self, Piece};

impl Compiler<'_, '_> {
    /// The normal form of the compiled definition.
    pub(super) fn normal_form(&self) -> GraphDefinition {
        let authored = self.authored;
        let mut normal = GraphDefinition::new();
        normal.graph = authored.graph.clone();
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
            version: member.component_type.as_ref().map(|component_type| {
                component_type
                    .descriptor()
                    .implementation
                    .version
                    .to_string()
            }),
            id: None,
            description: written.description.clone(),
            config: match &member.component_type {
                Some(component_type) => written.config.as_ref().and_then(|config| {
                    self.normal_config(config, &component_type.descriptor().configuration)
                }),
                None => None,
            },
            inputs,
            bootstrap,
            state_store: written.state_store.clone(),
            identity: written.identity.clone(),
            auto_start: written.auto_start,
            ports: written
                .ports
                .iter()
                .filter(|(_, port)| **port != PortEntry::default())
                .map(|(name, port)| (name.clone(), port.clone()))
                .collect(),
            reorder_window_ms: written.reorder_window_ms,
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
        let mut inputs: Vec<(usize, InputEntry)> = member
            .facts
            .iter()
            .filter_map(|facts| {
                let settings = written.inputs.get(facts.position)?.settings();
                let port = (!facts.primary_from).then(|| facts.from_port.to_string());
                let normal = InputSettings {
                    port,
                    to_port: (!facts.primary_to).then(|| facts.to_port.to_string()),
                    config: None,
                    from: settings.from,
                };
                Some((facts.position, input_entry(normal)))
            })
            .collect();
        // An input that waits for its producer or for a port of it is kept
        // as written, at its place (`graph_topology.qnt`, T2).
        inputs.extend(member.awaiting.inputs.iter().map(|input| {
            let mut entry = input.entry.clone();
            // A producer named by its ID is written under its name.
            let mut ids = self.ids.iter();
            if let Some((name, _)) = ids.find(|(_, id)| Some(*id) == input.producer.as_ref()) {
                *entry.from_mut() = name.clone();
            }
            (input.position, entry)
        }));
        inputs.sort_by_key(|(position, _)| *position);
        let inputs: Vec<InputEntry> = inputs.into_iter().map(|(_, entry)| entry).collect();
        let bootstrap = match provider {
            Some(provider) => Some(BootstrapEntry::Provider(provider.clone())),
            None if !member.facts.is_empty()
                && written.bootstrap == Some(BootstrapEntry::Mode(BootstrapMode::None)) =>
            {
                Some(BootstrapEntry::Mode(BootstrapMode::None))
            }
            // Also while each of its inputs waits for its producer (T2).
            None if member.descriptor.as_ref().is_some_and(starts_empty) => {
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
        match value {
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
}

/// An input in its shortest form (rule 7): the name of the producer, or the map when the
/// input says more.
pub(crate) fn input_entry(input: InputSettings) -> InputEntry {
    let name = InputEntry::Name(input.from.clone());
    if name.settings() == input {
        name
    } else {
        InputEntry::Map(input)
    }
}

/// The shortest spelling of a whole-value secret reference: without its
/// store when the definition declares one secret store, the reference names
/// that one and the secret's name has no `/`. A reference to a store the
/// definition does not declare keeps its store. `None` when `text` is not a
/// secret reference, or names no store and the definition declares none.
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
    Some(secret_reference(
        word,
        store,
        name,
        stores == [store].as_slice(),
    ))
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

/// Whether the definition says that the component starts empty (B1).
pub(crate) fn starts_empty(descriptor: &ComponentDescriptor) -> bool {
    descriptor.flow().starts_from == StartsFrom::Nothing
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
