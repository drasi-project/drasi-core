// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Stores, secret stores and identity providers: their names, their
//! provider factories and their resource entries (3.7, 5.3).

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use drasi_contracts::resources::{ProviderReference, ProviderSelector};

use super::super::{
    error::Location, is_application_kind, PluginConfig, ResourceRole, MEMORY_STATE_STORE_KIND,
    MEMORY_STORE,
};
use super::{settings::json_type, values, Compiler, ProviderDescriptor, Store};
use crate::graph as g;
use crate::management::references::{self, escape};
use crate::management::{DesiredProvider, ReferenceAddress, ResourceOrigin};

/// A declared store, secret store or identity provider, whatever its section.
struct Declared<'d> {
    role: ResourceRole,
    name: &'d str,
    kind: &'d str,
    version: Option<&'d str>,
    description: Option<&'d String>,
    temporary: Option<bool>,
    config: Option<&'d PluginConfig>,
    context: Option<&'d BTreeMap<String, String>>,
}

impl Compiler<'_, '_> {
    /// Declares the stores and providers and generates their entries. Secret
    /// stores come first, because every other `config` may read from them.
    pub(super) fn providers(&mut self) {
        let definition = self.definition;
        let mut declared = Vec::new();
        for (name, entry) in &definition.secret_stores {
            declared.push(Declared {
                role: ResourceRole::SecretStore,
                name,
                kind: &entry.kind,
                version: entry.version.as_deref(),
                description: entry.description.as_ref(),
                temporary: None,
                config: entry.config.as_ref(),
                context: None,
            });
        }
        for (name, entry) in &definition.identity_providers {
            declared.push(Declared {
                role: ResourceRole::IdentityProvider,
                name,
                kind: &entry.kind,
                version: entry.version.as_deref(),
                description: entry.description.as_ref(),
                temporary: None,
                config: entry.config.as_ref(),
                context: Some(&entry.context),
            });
        }
        for (name, entry) in &definition.state_stores {
            declared.push(Declared {
                role: ResourceRole::StateStore,
                name,
                kind: &entry.kind,
                version: entry.version.as_deref(),
                description: entry.description.as_ref(),
                temporary: entry.temporary,
                config: entry.config.as_ref(),
                context: None,
            });
        }
        if let Some(resource) = resource_id(ResourceRole::StateStore, MEMORY_STORE) {
            self.stores.insert(
                MEMORY_STORE.into(),
                Store {
                    volatile: true,
                    resource,
                    entry: g::ResourceEntry::MemoryStateStore {
                        enable_archive: false,
                    },
                },
            );
        }
        let mut seen: BTreeMap<&str, ResourceRole> = BTreeMap::new();
        let mut valid = BTreeSet::new();
        for (index, provider) in declared.iter().enumerate() {
            let location = Location::root()
                .key(provider.role.section())
                .key(provider.name);
            let mut ok = true;
            if let Err(error) = g::ComponentName::try_new(provider.name) {
                self.issue(&location, format!("invalid name: {error}"));
                ok = false;
            }
            if provider.name.contains('/') {
                self.issue(
                    &location,
                    "a store, secret store or identity provider name contains no `/`",
                );
                ok = false;
            }
            if !self.framed.contains(provider.name) {
                if let Some(message) = self.reserved_name(provider.name) {
                    self.issue(&location, message);
                    ok = false;
                }
            }
            if provider.name == MEMORY_STORE {
                self.issue(
                    &location,
                    "`memory` is reserved: it is the store that always exists",
                );
                ok = false;
            }
            if let Some(first) = seen.insert(provider.name, provider.role) {
                self.issue(
                    &location,
                    format!(
                        "`{}` is also declared under {}; store, secret store and identity provider names are unique across the three sections",
                        provider.name,
                        first.section()
                    ),
                );
                ok = false;
            }
            let resource = resource_id(provider.role, provider.name);
            if let (true, Some(resource)) = (ok, resource) {
                valid.insert(index);
                match provider.role {
                    ResourceRole::SecretStore => {
                        self.secret_stores
                            .insert(provider.name.to_owned(), resource);
                    }
                    ResourceRole::IdentityProvider => {
                        self.identity_providers
                            .insert(provider.name.to_owned(), resource);
                    }
                    ResourceRole::StateStore => {}
                }
            }
        }
        for (index, provider) in declared.iter().enumerate() {
            if valid.contains(&index) {
                self.provider(provider);
            }
        }
    }

    fn provider(&mut self, provider: &Declared<'_>) {
        let location = Location::root()
            .key(provider.role.section())
            .key(provider.name);
        let Some(resource) = resource_id(provider.role, provider.name) else {
            return;
        };
        // A kind names its role, which is its section's.
        if let Some(problem) = super::kind_problem(provider.kind, provider.role.role()) {
            self.issue(&location.key("kind"), problem);
            return;
        }
        let mut config = None;
        let reference = if is_application_kind(provider.kind) {
            if provider.version.is_some() {
                self.issue(
                    &location.key("version"),
                    "an application provider has no factory, so it takes no `version`",
                );
            }
            if provider.config.is_some() {
                self.issue(
                    &location.key("config"),
                    "an application provider takes no `config`; the program builds it",
                );
            }
            if provider.temporary == Some(true) {
                self.issue(
                    &location.key("temporary"),
                    "the program builds an application store, so DrasiLib cannot give it a temporary location",
                );
            }
            Some(ProviderReference::Instance(provider.name.to_owned()))
        } else if provider.role == ResourceRole::StateStore
            && provider.kind == MEMORY_STATE_STORE_KIND
        {
            if provider.version.is_some() {
                self.issue(
                    &location.key("version"),
                    "a memory store has no factory version",
                );
            }
            if provider.temporary.is_some() {
                self.issue(
                    &location.key("temporary"),
                    "a memory store has no location, so it takes no `temporary`",
                );
            }
            let mut enable_archive = false;
            let mut resolved = provider.config.cloned();
            for (key, value) in resolved.iter_mut().flatten() {
                let at = location.key("config").key(key);
                if let serde_json::Value::String(text) = &*value {
                    if references::has_parameter(text) {
                        let expression = text.clone();
                        match references::evaluate(&expression, &self.run())
                            .and_then(|value| references::convert::<bool>(&value))
                        {
                            Ok(flag) => *value = serde_json::Value::Bool(flag),
                            Err(message) => {
                                self.issue(&at, format!("`{expression}`: {message}"));
                                continue;
                            }
                        }
                        self.record_site(
                            at.as_str(),
                            expression,
                            ReferenceAddress::Provider {
                                role: provider.role,
                                name: provider.name.to_owned(),
                                pointer: format!("/{}", escape(key)),
                                json_type: Some("boolean".into()),
                            },
                        );
                    }
                }
                match (key.as_str(), &*value) {
                    ("enableArchive", serde_json::Value::Bool(value)) => enable_archive = *value,
                    ("enableArchive", _) => {
                        self.issue(&at, "enableArchive is `true` or `false`");
                    }
                    _ => self.issue(
                        &at,
                        "unknown setting; a memory store's one setting is `enableArchive`",
                    ),
                }
            }
            if let Some(resolved) = resolved {
                config = Some(
                    resolved
                        .into_iter()
                        .map(|(key, value)| {
                            (
                                Arc::from(key.as_str()),
                                g::ConfigurationValue::Literal(value),
                            )
                        })
                        .collect(),
                );
            }
            self.stores.insert(
                provider.name.to_owned(),
                Store {
                    volatile: true,
                    resource,
                    entry: g::ResourceEntry::MemoryStateStore { enable_archive },
                },
            );
            self.record(provider, None, config);
            return;
        } else {
            self.factory_provider(provider, &location, &mut config)
        };
        // A provider built by a factory is stored with the version the host
        // resolved, which an export writes (3.13 rule 9).
        let version = match &reference {
            Some(ProviderReference::Factory(selector)) => selector.version.clone(),
            _ => provider.version.map(str::to_owned),
        };
        self.record(provider, version, config);
        let Some(reference) = reference else {
            return;
        };
        let origin = ResourceOrigin::Provider {
            role: provider.role,
            name: provider.name.to_owned(),
        };
        match provider.role {
            ResourceRole::SecretStore => self.resource(
                resource,
                g::ResourcePurpose::SecretStore,
                provider.name,
                g::ResourceEntry::SecretStore {
                    provider: reference,
                },
                origin,
            ),
            ResourceRole::IdentityProvider => self.resource(
                resource,
                g::ResourcePurpose::Identity,
                provider.name,
                g::ResourceEntry::IdentityProvider {
                    provider: reference,
                    context: provider.context.cloned().unwrap_or_default(),
                },
                origin,
            ),
            ResourceRole::StateStore => {
                // A store is persistent when it provides `persistence` for
                // its configuration: its kind's pure declaration, or the
                // claims of the application store the program supplies. A
                // temporary store is removed at shutdown, so its data is lost
                // at restart whatever its provider declares. An application
                // store the program has not supplied yet is matched when the
                // instance starts, which refuses it if it is still missing
                // (R3); until then it is taken as keeping its data.
                let persistent = |claims: &[drasi_contracts::Claim]| {
                    claims.contains(&drasi_contracts::Claim::component(
                        drasi_contracts::Capability::Persistence,
                    ))
                };
                let volatile = provider.temporary == Some(true)
                    || match &reference {
                        ProviderReference::Factory(selector) => self
                            .offered
                            .iter()
                            .find(|descriptor| {
                                descriptor.role == ResourceRole::StateStore
                                    && descriptor.implementation.name.as_ref() == selector.kind
                                    && selector.version.as_deref().is_none_or(|version| {
                                        descriptor.implementation.version.as_ref() == version
                                    })
                            })
                            .is_none_or(|descriptor| {
                                let checked = super::values::for_check(
                                    &selector.configuration,
                                    &descriptor.configuration,
                                );
                                let values = serde_json::Value::Object(
                                    checked
                                        .values
                                        .into_iter()
                                        .map(|(key, value)| (key.to_string(), value))
                                        .collect(),
                                );
                                descriptor
                                    .claims(&values)
                                    .map_or(true, |claims| !persistent(&claims))
                            }),
                        ProviderReference::Instance(name) => self
                            .context
                            .host
                            .application_stores
                            .get(name)
                            .is_some_and(|claims| !persistent(claims)),
                    };
                self.stores.insert(
                    provider.name.to_owned(),
                    Store {
                        volatile,
                        resource,
                        entry: g::ResourceEntry::StateStore {
                            provider: reference,
                            implementation: None,
                            configuration_version: None,
                            temporary: provider.temporary.unwrap_or(false),
                        },
                    },
                );
            }
        }
    }

    /// A provider built by a registered provider factory: its kind, version
    /// and validated `config`.
    fn factory_provider(
        &mut self,
        provider: &Declared<'_>,
        location: &Location,
        config: &mut Option<BTreeMap<Arc<str>, g::ConfigurationValue>>,
    ) -> Option<ProviderReference> {
        let candidates: Vec<_> = self
            .offered
            .iter()
            .filter(|descriptor| {
                descriptor.role == provider.role
                    && descriptor.implementation.name.as_ref() == provider.kind
            })
            .collect();
        let versions = || {
            candidates
                .iter()
                .map(|descriptor| descriptor.implementation.version.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let descriptor = match (provider.version, candidates.as_slice()) {
            (_, []) => {
                self.issue(
                    &location.key("kind"),
                    format!(
                        "kind `{}` is not a registered {}",
                        provider.kind,
                        provider.role.words()
                    ),
                );
                return None;
            }
            (Some(version), _) => match candidates
                .iter()
                .find(|descriptor| descriptor.implementation.version.as_ref() == version)
            {
                Some(descriptor) => *descriptor,
                None => {
                    let message = format!(
                        "kind `{}` has no registered version `{version}`; registered: {}",
                        provider.kind,
                        versions()
                    );
                    self.issue(&location.key("version"), message);
                    return None;
                }
            },
            (None, [descriptor]) => *descriptor,
            (None, _) => {
                let message = format!(
                    "kind `{}` has several registered versions ({}); write `version`",
                    provider.kind,
                    versions()
                );
                self.issue(&location.key("kind"), message);
                return None;
            }
        };
        let descriptor = descriptor.clone();
        let schema = &descriptor.configuration;
        let components = BTreeMap::new();
        let sites = std::cell::RefCell::new(Vec::new());
        let scope = values::Scope {
            components: &components,
            secret_stores: &self.secret_stores,
            own_secret_store: (provider.role == ResourceRole::SecretStore).then_some(provider.name),
            namespaces: None,
            uses_configuration: &self.uses_configuration,
            run: self.run(),
            sites: &sites,
        };
        let mut issues = Vec::new();
        let converted: BTreeMap<Arc<str>, g::ConfigurationValue> = provider
            .config
            .into_iter()
            .flatten()
            .map(|(key, value)| {
                let field = schema.fields.get(key.as_str());
                let position = field
                    .and_then(|field| field.constraint.as_ref())
                    .map(|constraint| constraint.position())
                    .unwrap_or_default();
                let secret = field.is_some_and(|field| field.secret) || position.is_secret();
                let at = values::At::new(
                    &position,
                    &location.key("config").key(key),
                    &format!("/{}", escape(key)),
                )
                .with_type(field.and_then(|field| json_type(field.value_type)));
                (
                    Arc::from(key.as_str()),
                    values::convert(value, &at, secret, &scope, &mut issues),
                )
            })
            .collect();
        let failed = !issues.is_empty();
        self.issues.extend(issues);
        for site in sites.into_inner() {
            self.record_site(
                &site.field,
                site.expression,
                ReferenceAddress::Provider {
                    role: provider.role,
                    name: provider.name.to_owned(),
                    pointer: site.pointer,
                    json_type: site.json_type,
                },
            );
        }
        let mut validated = converted.clone();
        if provider.temporary == Some(true) {
            if let Some(key) = self.temporary_location(provider, &descriptor, location) {
                // DrasiLib fills the location when it constructs the store.
                validated.insert(
                    Arc::from(key.as_str()),
                    g::ConfigurationValue::Literal(serde_json::Value::from(".")),
                );
            }
        }
        if !failed {
            if let Err(error) =
                schema.validate_values(&validated, &self.declarations(), &BTreeMap::new())
            {
                self.issue(&location.key("config"), error.to_string());
            }
        }
        if provider.config.is_some() {
            *config = Some(converted.clone());
        }
        Some(ProviderReference::Factory(ProviderSelector {
            kind: provider.kind.to_owned(),
            version: Some(descriptor.implementation.version.to_string()),
            configuration_version: descriptor.configuration_version,
            configuration: converted,
        }))
    }

    /// The location setting of a `temporary` store, which DrasiLib fills
    /// with a new subdirectory of the instance's temporary directory (3.7).
    fn temporary_location(
        &mut self,
        provider: &Declared<'_>,
        descriptor: &ProviderDescriptor,
        location: &Location,
    ) -> Option<String> {
        let Some(key) = descriptor.location_setting().map(str::to_owned) else {
            self.issue(
                &location.key("temporary"),
                format!(
                    "kind `{}` marks no location setting (x-drasi-location), so its store cannot be temporary",
                    provider.kind
                ),
            );
            return None;
        };
        if provider
            .config
            .is_some_and(|config| config.contains_key(key.as_str()))
        {
            self.issue(
                &location.key("config").key(&key),
                format!(
                    "`{key}` is the location of a temporary store, which DrasiLib fills from the instance's temporary directory; remove it, or make the store not temporary"
                ),
            );
        }
        Some(key)
    }

    fn record(
        &mut self,
        provider: &Declared<'_>,
        version: Option<String>,
        config: Option<BTreeMap<Arc<str>, g::ConfigurationValue>>,
    ) {
        self.providers.push(DesiredProvider {
            name: provider.name.to_owned(),
            role: provider.role,
            kind: provider.kind.to_owned(),
            version,
            description: provider
                .description
                .and_then(|text| values::literal_text(text).ok()),
            // Kept as written, `false` included (3.13 rule 5).
            temporary: provider.temporary,
            context: provider.context.cloned().unwrap_or_default(),
            config,
            owner: self
                .context
                .owner
                .filter(|_| !self.framed.contains(provider.name))
                .map(str::to_owned),
        });
    }

    /// The role of every resource a stored reference may name.
    pub(super) fn declarations(&self) -> BTreeMap<g::ResourceId, g::ResourcePurpose> {
        let mut declarations: BTreeMap<_, _> = self
            .secret_stores
            .values()
            .map(|resource| (resource.clone(), g::ResourcePurpose::SecretStore))
            .collect();
        if let Ok(configuration) = g::ResourceId::try_new(values::CONFIGURATION_RESOURCE) {
            declarations.insert(configuration, g::ResourcePurpose::SecretStore);
        }
        declarations
    }
}

impl Compiler<'_, '_> {
    /// The resource of store `name`, generating its entry on first use: an
    /// entry exists only for a store some component, pipe or journal uses.
    /// A store no entry declares has no entry: its resource is bound by
    /// the ID its declaration will have, and what is bound to it waits for
    /// it (`graph_topology.qnt`, T2).
    pub(super) fn use_store(&mut self, name: &str) -> Option<g::ResourceId> {
        let Some(store) = self.stores.get(name) else {
            return resource_id(ResourceRole::StateStore, name);
        };
        let (resource, entry) = (store.resource.clone(), store.entry.clone());
        self.resource(
            resource.clone(),
            g::ResourcePurpose::StateStore,
            name,
            entry,
            ResourceOrigin::Provider {
                role: ResourceRole::StateStore,
                name: name.to_owned(),
            },
        );
        Some(resource)
    }
}

/// The resource of a declared store or provider; `None` for an invalid name.
fn resource_id(role: ResourceRole, name: &str) -> Option<g::ResourceId> {
    crate::management::provider_resource(role, name)
}
