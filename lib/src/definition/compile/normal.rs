// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The normal form of a definition (3.13), worked out while it compiles:
//! the definition as written, with the facts only compiling learns (each
//! resolved `version`, primary ports, which inputs ask for starting state)
//! used to fill in versions and to omit every structural field equal to its
//! effective default.
//!
//! The configuration record and the instance's `defaults`, `instance` and
//! declared providers are stored in this form, so that a definition and its
//! normal form compile to one desired state, which is what an export reads
//! back (6.4).

use drasi_contracts::definition::{NestedKind, ReferenceTarget, NESTED_KEYWORD, REFERENCE_KEYWORD};
use drasi_contracts::ConfigurationPosition;
use serde_json::Value;

use super::super::{
    error::Location, Activation, Admission, BootstrapEntry, BootstrapMode, BootstrapProvider,
    ComponentEntry, Defaults, FailureScope, GapPolicy, GraphDefinition, IdentityProviderEntry,
    InputEntry, InputMerge, InputSettings, InstanceSettings, LagPolicy, LinkLimits, PipeEntry,
    PipeKind, PluginConfig, PolicyEntry, ProviderSection, Publication, RecordNamespace,
    ResultsEntry, Retention, RoleStorage, Sampling, SamplingName, SecretStoreEntry, Setting,
    SnapshotDefaults, SnapshotsEntry, StateTransfer, StateTransferName, StepEntry, StorageDefault,
    StoreEntry, SubscriptionStart, SubscriptionStartName, TelemetryEntry, TelemetryProfileName,
    APPLICATION_KIND, MEMORY_STORE, NO_IDENTITY,
};
use super::inputs::{InputFacts, DEFAULT_PIPE_CAPACITY};
use super::slots::{
    declares, ADMISSION_CAPACITY, ADMISSION_MAX_PRODUCERS, ADMISSION_RECEIPTS,
    SNAPSHOT_MAX_READERS, SNAPSHOT_TIMEOUT_MS,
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
        for (name, entry) in &authored.storage {
            normal.storage.insert(
                name.clone(),
                StoreEntry {
                    kind: entry.kind.clone(),
                    version: self.provider_version(ProviderSection::Storage, name),
                    description: entry.description.clone(),
                    temporary: entry.temporary.filter(|temporary| *temporary),
                    config: self.provider_config(
                        ProviderSection::Storage,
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
                    version: self.provider_version(ProviderSection::SecretStores, name),
                    description: entry.description.clone(),
                    config: self.provider_config(
                        ProviderSection::SecretStores,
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
                    version: self.provider_version(ProviderSection::IdentityProviders, name),
                    description: entry.description.clone(),
                    config: self.provider_config(
                        ProviderSection::IdentityProviders,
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
    fn provider_version(&self, section: ProviderSection, name: &str) -> Option<String> {
        self.providers
            .iter()
            .find(|provider| provider.section == section && provider.name == name)
            .and_then(|provider| provider.version.clone())
    }

    /// A provider's `config`, its secret references in their shortest
    /// spelling.
    fn provider_config(
        &self,
        section: ProviderSection,
        kind: &str,
        name: &str,
        config: Option<&PluginConfig>,
    ) -> Option<PluginConfig> {
        let config = config?;
        if kind == MEMORY_STORE || kind == APPLICATION_KIND {
            return Some(config.clone());
        }
        let version = self.provider_version(section, name);
        let descriptor = self.offered.iter().find(|descriptor| {
            descriptor.section == section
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
        let defaults = self.authored.defaults.as_ref();
        let (inputs, bootstrap) = self.normal_inputs(member, written);
        let id = member
            .id
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default();
        let takes_credentials = member.application
            || member
                .factory
                .as_deref()
                .is_some_and(|factory| declares(factory, "identity", g::ResourceRole::Identity));
        let default_identity = defaults
            .and_then(|defaults| defaults.identity.clone())
            .filter(|_| takes_credentials);
        let identity = written
            .identity
            .clone()
            .filter(|identity| match &default_identity {
                Some(default) => identity != default,
                None => identity != NO_IDENTITY,
            });
        let reads_replay = member
            .facts
            .iter()
            .any(|input| self.members[input.producer].entry.kind == g::LIB_QUERY_REPLAY);
        // The store a component that names none uses: none at all for a
        // source with `admission`, whose state lives in its journal, and for
        // an application component with nothing to keep (3.5, 3.12).
        let default_store = (written.admission.is_none()
            && (!member.application || written.delivery.is_some() || reads_replay))
            .then(|| self.default_store(member.section));
        let storage = written
            .storage
            .clone()
            .filter(|storage| Some(storage) != default_store.as_ref());
        let auto_start = defaults
            .and_then(|defaults| defaults.auto_start)
            .unwrap_or(true);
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
            storage,
            publication: written
                .publication
                .filter(|publication| *publication != Publication::Atomic),
            identity,
            admission: written.admission.as_ref().map(admission),
            results: written
                .results
                .clone()
                .filter(|results| *results != ResultsEntry::Enabled(false)),
            delivery: written.delivery.clone(),
            snapshots: written
                .snapshots
                .as_ref()
                .and_then(|snapshots| self.normal_snapshots(member, snapshots)),
            recovery: written.recovery.clone().map(|mut recovery| {
                recovery.guarantees.sort();
                recovery.guarantees.dedup();
                recovery
            }),
            auto_start: written.auto_start.filter(|value| *value != auto_start),
            input_merge: written
                .input_merge
                .filter(|merge| *merge != InputMerge::Arrival),
            streams: written
                .streams
                .iter()
                .filter(|(port, stream)| **stream != format!("{id}/{port}"))
                .map(|(port, stream)| (port.clone(), stream.clone()))
                .collect(),
            completion: written.completion,
            wait_for_readers: written.wait_for_readers.filter(|wait| *wait),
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
        let consumer = member
            .id
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default();
        let inputs = member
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
                let default_label = match &port {
                    Some(port) => format!("{}.{port}", settings.from),
                    None => settings.from.clone(),
                };
                let normal = InputSettings {
                    port,
                    to_port: (!facts.primary_to).then(|| facts.to_port.to_string()),
                    label: settings.label.filter(|label| *label != default_label),
                    initial_state: (provider.is_none() && asks && !facts.requested)
                        .then_some(false),
                    pipe: self.normal_pipe(settings.pipe.as_ref(), facts, &consumer),
                    config: settings
                        .config
                        .as_ref()
                        .and_then(|config| self.normal_input_config(member, config)),
                    policy: normal_policy(settings.policy.as_ref(), facts.requires_running),
                    from: settings.from,
                };
                Some(input_entry(normal, |name| self.by_name.contains_key(name)))
            })
            .collect();
        let bootstrap = match provider {
            Some(provider) => Some(BootstrapEntry::Provider(self.normal_bootstrap(provider))),
            None => (!member.facts.is_empty() && !asks)
                .then_some(BootstrapEntry::Mode(BootstrapMode::None)),
        };
        (inputs, bootstrap)
    }

    /// The literal default capacity of a pipe that names none; `None` when
    /// `defaults.pipeCapacity` is a reference.
    fn default_capacity(&self) -> Option<u64> {
        match self
            .authored
            .defaults
            .as_ref()
            .and_then(|defaults| defaults.pipe_capacity.as_ref())
        {
            None => Some(DEFAULT_PIPE_CAPACITY),
            Some(setting) => setting.value().copied(),
        }
    }

    fn normal_bootstrap(&self, provider: &BootstrapProvider) -> BootstrapProvider {
        let default = match self
            .authored
            .defaults
            .as_ref()
            .and_then(|defaults| defaults.bootstrap_pipe_capacity.as_ref())
        {
            None => self.default_capacity(),
            Some(setting) => setting.value().copied(),
        };
        let pipe = provider.pipe.clone().and_then(|mut pipe| {
            if pipe.capacity.as_ref().and_then(Setting::value) == default.as_ref() {
                pipe.capacity = None;
            }
            pipe.capacity.is_some().then_some(pipe)
        });
        BootstrapProvider {
            provider: provider.provider.clone(),
            pipe,
        }
    }

    fn normal_pipe(
        &self,
        entry: Option<&PipeEntry>,
        facts: &InputFacts,
        consumer: &str,
    ) -> Option<PipeEntry> {
        let mut pipe = entry?.clone();
        let kind = pipe.kind.unwrap_or(PipeKind::Bounded);
        if pipe.kind == Some(PipeKind::Bounded) {
            pipe.kind = None;
        }
        clear(&mut pipe.subscriber, &consumer.to_owned());
        clear(
            &mut pipe.start,
            &SubscriptionStart::Named(SubscriptionStartName::Earliest),
        );
        if !facts.journal {
            match kind {
                PipeKind::Bounded | PipeKind::Broadcast => {
                    if let Some(capacity) = self.default_capacity() {
                        clear(&mut pipe.capacity, &capacity);
                    }
                    clear(&mut pipe.lag_policy, &LagPolicy::Report);
                }
                PipeKind::Retained | PipeKind::Qos => {
                    clear(&mut pipe.retention, &Retention::Backpressure);
                    clear(&mut pipe.gap_policy, &GapPolicy::Strict);
                    clear(
                        &mut pipe.max_entry_bytes,
                        &(drasi_contracts::resources::DEFAULT_MAX_ENTRY_BYTES.get() as u64),
                    );
                }
            }
        }
        (pipe != PipeEntry::default()).then_some(pipe)
    }

    fn normal_snapshots(
        &self,
        member: &Member<'_>,
        written: &SnapshotsEntry,
    ) -> Option<SnapshotsEntry> {
        let defaults = self
            .authored
            .defaults
            .as_ref()
            .and_then(|defaults| defaults.snapshots.clone())
            .unwrap_or_default();
        let default = |setting: &Option<Setting<u64>>, fallback: u64| match setting {
            None => Some(fallback),
            Some(setting) => setting.value().copied(),
        };
        let mut snapshots = written.clone();
        if let Some(readers) = default(&defaults.max_readers, SNAPSHOT_MAX_READERS) {
            clear(&mut snapshots.max_readers, &readers);
        }
        if let Some(timeout) = default(&defaults.timeout_ms, SNAPSHOT_TIMEOUT_MS) {
            clear(&mut snapshots.timeout_ms, &timeout);
        }
        // The default outputs are the component's inputs, each with its port.
        let inputs = snapshots.outputs.len() == member.facts.len()
            && snapshots
                .outputs
                .iter()
                .zip(&member.facts)
                .all(|(output, input)| {
                    self.producer_name(output).is_some_and(|(name, port)| {
                        self.by_name.get(name) == Some(&input.producer)
                            && port == Some(input.from_port.as_str())
                    })
                });
        if inputs {
            snapshots.outputs.clear();
        }
        (snapshots != SnapshotsEntry::default()).then_some(snapshots)
    }

    /// The `config` of one input, against the item schema of the
    /// consumer's derived `inputs` setting.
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
            // A nested definition belongs to the instance it is for.
            Some(NestedKind::Definition) => return value.clone(),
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

/// Omits a literal setting equal to `default`.
fn clear<T: PartialEq>(setting: &mut Option<Setting<T>>, default: &T) {
    if setting.as_ref().and_then(Setting::value) == Some(default) {
        *setting = None;
    }
}

/// A connection's `policy` without the keys equal to their defaults; the
/// activation default follows from whether the input supplies starting
/// state (3.4).
fn normal_policy(entry: Option<&PolicyEntry>, requires_running: bool) -> Option<PolicyEntry> {
    let mut policy = entry?.clone();
    let defaults = g::RelationshipPolicy::default();
    clear(
        &mut policy.state_transfer,
        &StateTransfer::Named(StateTransferName::Stream),
    );
    if let Some(window) = &mut policy.bootstrap_window {
        clear(
            &mut window.max_envelopes,
            &(defaults.bootstrap_window.max_envelopes.get() as u64),
        );
        clear(
            &mut window.max_bytes,
            &(defaults.bootstrap_window.max_bytes.get() as u64),
        );
        if window.max_envelopes.is_none() && window.max_bytes.is_none() {
            policy.bootstrap_window = None;
        }
    }
    clear(
        &mut policy.required_for_creation,
        &defaults.required_for_creation,
    );
    clear(
        &mut policy.required_for_binding,
        &defaults.required_for_binding,
    );
    clear(
        &mut policy.dynamically_replaceable,
        &defaults.dynamically_replaceable,
    );
    clear(
        &mut policy.rebind_on_consumer_replace,
        &defaults.rebind_on_consumer_replace,
    );
    clear(
        &mut policy.activation,
        &if requires_running {
            Activation::RequiresRunning
        } else {
            Activation::Independent
        },
    );
    clear(&mut policy.propagate_failure, &defaults.propagate_failure);
    clear(
        &mut policy.fence_producer_on_failure,
        &defaults.fence_producer_on_failure,
    );
    clear(&mut policy.orphan_permitted, &defaults.orphan_permitted);
    (policy != PolicyEntry::default()).then_some(policy)
}

/// `admission` without the settings equal to their defaults (3.5).
fn admission(written: &Admission) -> Admission {
    let mut admission = written.clone();
    clear(&mut admission.capacity, &ADMISSION_CAPACITY);
    clear(&mut admission.retention, &Retention::Backpressure);
    clear(&mut admission.failure_scope, &FailureScope::ProcessRestart);
    clear(&mut admission.max_producers, &ADMISSION_MAX_PRODUCERS);
    clear(&mut admission.receipts_per_producer, &ADMISSION_RECEIPTS);
    clear(
        &mut admission.max_entry_bytes,
        &(drasi_contracts::resources::DEFAULT_MAX_ENTRY_BYTES.get() as u64),
    );
    admission
}

/// `instance` without `id` and without the settings equal to their
/// defaults (3.8); `None` when nothing is left.
pub(crate) fn instance(written: &InstanceSettings) -> Option<InstanceSettings> {
    let millis = |duration: std::time::Duration| duration.as_millis() as u64;
    let mut instance = written.clone();
    instance.id = None;
    instance.allow_external_component_ids =
        instance.allow_external_component_ids.filter(|allow| *allow);
    for (setting, default) in [
        (
            &mut instance.activation_timeout_ms,
            g::DEFAULT_ACTIVATION_TIMEOUT,
        ),
        (&mut instance.startup_timeout_ms, g::DEFAULT_STARTUP_TIMEOUT),
        (
            &mut instance.shutdown_timeout_ms,
            g::DEFAULT_SHUTDOWN_TIMEOUT,
        ),
        (
            &mut instance.construction_timeout_ms,
            g::DEFAULT_CONSTRUCTION_TIMEOUT,
        ),
        (
            &mut instance.resource_construction_timeout_ms,
            g::DEFAULT_RESOURCE_CONSTRUCTION_TIMEOUT,
        ),
        (&mut instance.cleanup_timeout_ms, g::DEFAULT_CLEANUP_TIMEOUT),
    ] {
        clear(setting, &millis(default));
    }
    clear(&mut instance.feedback_shutdown, &false);
    instance.telemetry = instance.telemetry.as_ref().and_then(telemetry);
    (instance != InstanceSettings::default()).then_some(instance)
}

fn telemetry(written: &TelemetryEntry) -> Option<TelemetryEntry> {
    let mut telemetry = written.clone();
    clear(&mut telemetry.profile, &TelemetryProfileName::Off);
    clear(&mut telemetry.tracing, &true);
    clear(&mut telemetry.metrics, &true);
    clear(
        &mut telemetry.sampling,
        &Sampling::Named(SamplingName::Always),
    );
    clear(&mut telemetry.require_distributed_tracing, &false);
    clear(&mut telemetry.require_plugin_metrics, &false);
    clear(&mut telemetry.require_plugin_query_observations, &false);
    // `{}` turns the timing on, so the entry stays when its limits go.
    if let Some(latency) = &mut telemetry.handled_branch_latency {
        let limits = drasi_contracts::telemetry::HandledBranchLimits::default();
        clear(&mut latency.max_records, &(limits.max_records as u64));
        clear(&mut latency.max_bytes, &(limits.max_bytes as u64));
    }
    if let Some(links) = &mut telemetry.link_limits {
        let limits = drasi_contracts::telemetry::TraceLinkLimits::default();
        clear(&mut links.max_links, &(limits.max_links as u64));
        clear(&mut links.max_bytes, &(limits.max_bytes as u64));
        if *links == LinkLimits::default() {
            telemetry.link_limits = None;
        }
    }
    (telemetry != TelemetryEntry::default()).then_some(telemetry)
}

/// `defaults` without the settings equal to their own defaults (3.9);
/// `None` when nothing is left.
pub(crate) fn defaults(written: &Defaults) -> Option<Defaults> {
    let mut defaults = written.clone();
    let capacity = match &written.pipe_capacity {
        None => Some(DEFAULT_PIPE_CAPACITY),
        Some(setting) => setting.value().copied(),
    };
    defaults.storage = match defaults.storage {
        Some(StorageDefault::All(store)) if store == MEMORY_STORE => None,
        Some(StorageDefault::ByRole(roles)) => {
            let keep = |store: Option<String>| store.filter(|store| store != MEMORY_STORE);
            let roles = RoleStorage {
                sources: keep(roles.sources),
                bootstrap_providers: keep(roles.bootstrap_providers),
                transformers: keep(roles.transformers),
                reactions: keep(roles.reactions),
                services: keep(roles.services),
            };
            (roles != RoleStorage::default()).then_some(StorageDefault::ByRole(roles))
        }
        other => other,
    };
    defaults.auto_start = defaults.auto_start.filter(|start| !*start);
    clear(&mut defaults.pipe_capacity, &DEFAULT_PIPE_CAPACITY);
    if let Some(capacity) = capacity {
        clear(&mut defaults.bootstrap_pipe_capacity, &capacity);
    }
    if let Some(snapshots) = &mut defaults.snapshots {
        clear(&mut snapshots.max_readers, &SNAPSHOT_MAX_READERS);
        clear(&mut snapshots.timeout_ms, &SNAPSHOT_TIMEOUT_MS);
        if *snapshots == SnapshotDefaults::default() {
            defaults.snapshots = None;
        }
    }
    (defaults != Defaults::default()).then_some(defaults)
}
