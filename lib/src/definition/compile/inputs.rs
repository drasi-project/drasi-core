// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Inputs, labels, pipes, connection policy, bootstrap and control inputs
//! (3.4 to 3.6).

use std::{collections::BTreeMap, num::NonZeroUsize};

use drasi_contracts::resources::{QosChannelSettings, QosRecovery, QosRetention};

use super::super::{
    error::Location, Activation, BootstrapEntry, BootstrapMode, DefinitionIssue, DerivedSetting,
    GapPolicy, InputEntry, InputSettings, LagPolicy, PipeEntry, PipeKind, PolicyEntry, Retention,
    RoleSection, StateTransfer, SubscriptionStart, SubscriptionStartName,
};
use super::{failure_mode, values, Compiler};
use crate::graph::{self as g, ConfigurationValue};
use crate::management::ResourceOrigin;

/// The default capacity of a pipe that names none (3.9).
const DEFAULT_PIPE_CAPACITY: u64 = 32;

/// One resolved input of a component.
pub(super) struct Input {
    pub(super) producer: usize,
    pub(super) from_port: g::PortId,
    pub(super) label: String,
    pub(super) config: Option<ConfigurationValue>,
    /// Whether the input supplies the component's starting state.
    pub(super) supplies: bool,
    pub(super) relationship: g::DesiredRelationship,
}

/// A producer port read through `qos` pipes in one store.
pub(super) type ChannelKey = (usize, g::PortId, String);

/// The channel the `qos` pipes of one key share, and the settings they must
/// agree on.
pub(super) struct Channel {
    resource: g::ResourceId,
    settings: (u64, Retention, u64, Option<QosRecovery>),
    first: String,
}

impl Compiler<'_, '_> {
    pub(super) fn pipe_capacity(&self) -> u64 {
        self.definition
            .defaults
            .as_ref()
            .and_then(|defaults| defaults.pipe_capacity)
            .unwrap_or(DEFAULT_PIPE_CAPACITY)
    }

    /// Resolves every component's inputs and bootstrap provider.
    pub(super) fn connect(&mut self) {
        for index in 0..self.members.len() {
            if !self.members[index].valid || self.members[index].descriptor.is_none() {
                continue;
            }
            let inputs = self.inputs(index);
            let supplies = inputs.iter().any(|input| input.supplies);
            let provider = self.bootstrap_provider(index);
            let member = &mut self.members[index];
            member.inputs = inputs;
            member.bootstrap = supplies || provider;
        }
    }

    fn inputs(&mut self, index: usize) -> Vec<Input> {
        let member = &self.members[index];
        let entry = member.entry;
        let location = member.location.key("inputs");
        let consumer_kind = entry.kind.clone();
        let takes_labels = member.takes(DerivedSetting::InputLabels);
        let takes_inputs = member.takes(DerivedSetting::Inputs);
        let input_position_field = member.factory.as_ref().and_then(|factory| {
            member
                .derived
                .iter()
                .find(|(_, setting)| **setting == DerivedSetting::Inputs)
                .and_then(|(field, _)| {
                    factory
                        .descriptor()
                        .configuration
                        .fields
                        .get(field)
                        .cloned()
                })
        });
        if member.section == RoleSection::Sources {
            if let Some(BootstrapEntry::Mode(_)) = &entry.bootstrap {
                let at = member.location.key("bootstrap");
                self.issue(
                    &at,
                    "a source has no inputs: its `bootstrap` is absent or names a provider",
                );
            }
        }
        let member = &self.members[index];
        if !entry.inputs.is_empty() && !member.has_port(g::PortDirection::Input, g::PortKind::Data)
        {
            self.issue(
                &location,
                format!("kind `{consumer_kind}` has no input port, so it reads no inputs"),
            );
            return Vec::new();
        }
        let mode = match &entry.bootstrap {
            None => BootstrapMode::Inputs,
            Some(BootstrapEntry::Mode(mode)) => *mode,
            Some(BootstrapEntry::Provider(_)) => BootstrapMode::None,
        };
        let provider = matches!(entry.bootstrap, Some(BootstrapEntry::Provider(_)));
        let mut resolved: Vec<Input> = Vec::new();
        let mut endpoints: BTreeMap<(g::Endpoint, g::PortId), usize> = BTreeMap::new();
        let mut labels: BTreeMap<String, usize> = BTreeMap::new();
        for (position, input) in entry.inputs.iter().enumerate() {
            let at = location.index(position);
            let settings = match input {
                InputEntry::Name(text) => match self.producer_name(text) {
                    Some((name, port)) => InputSettings {
                        from: name.to_owned(),
                        port: port.map(str::to_owned),
                        ..InputSettings::default()
                    },
                    None => {
                        self.issue(
                            &at,
                            format!("`{text}` names no component declared in this definition"),
                        );
                        continue;
                    }
                },
                InputEntry::Map(settings) => settings.clone(),
            };
            let map = matches!(input, InputEntry::Map(_));
            let field = |name: &str| if map { at.key(name) } else { at.clone() };
            let Some(&producer) = self.by_name.get(&settings.from) else {
                self.issue(
                    &field("from"),
                    format!(
                        "`{}` names no component declared in this definition",
                        settings.from
                    ),
                );
                continue;
            };
            let source = &self.members[producer];
            match source.section {
                RoleSection::Reactions | RoleSection::Services => {
                    let message = format!(
                        "`{}` is a {}, which has no outputs to read",
                        settings.from,
                        if source.section == RoleSection::Reactions {
                            "reaction"
                        } else {
                            "service"
                        }
                    );
                    self.issue(&field("from"), message);
                    continue;
                }
                RoleSection::BootstrapProviders => {
                    let message = format!(
                        "`{}` is a bootstrap provider, which is named only through `bootstrap`",
                        settings.from
                    );
                    self.issue(&field("from"), message);
                    continue;
                }
                RoleSection::Sources | RoleSection::Transformers => {}
            }
            if !source.valid || source.descriptor.is_none() {
                continue;
            }
            let primary = source
                .primaries()
                .resolve(source.ports(), g::PortDirection::Output, None)
                .ok();
            let from_port = match &settings.port {
                Some(port) => match data_port(source.ports(), g::PortDirection::Output, port) {
                    Some(port) => port,
                    None => {
                        let message = format!(
                            "`{}` (kind `{}`) has no data output port `{port}`",
                            settings.from, source.entry.kind
                        );
                        self.issue(&field("port"), message);
                        continue;
                    }
                },
                None => match &primary {
                    Some(port) => port.clone(),
                    None => {
                        let message = format!(
                            "`{}` (kind `{}`) has no primary data output port; name the port",
                            settings.from, source.entry.kind
                        );
                        self.issue(&at, message);
                        continue;
                    }
                },
            };
            let consumer = &self.members[index];
            let to_port = match &settings.to_port {
                Some(port) => match data_port(consumer.ports(), g::PortDirection::Input, port) {
                    Some(port) => port,
                    None => {
                        let message =
                            format!("kind `{consumer_kind}` has no data input port `{port}`");
                        self.issue(&field("toPort"), message);
                        continue;
                    }
                },
                None => match consumer.primaries().resolve(
                    consumer.ports(),
                    g::PortDirection::Input,
                    None,
                ) {
                    Ok(port) => port,
                    Err(error) => {
                        let message =
                            format!("kind `{consumer_kind}` has no primary input port: {error}");
                        self.issue(&at, message);
                        continue;
                    }
                },
            };
            let lane = source
                .descriptor
                .as_ref()
                .is_some_and(|descriptor| descriptor.state_port_for(&from_port).is_some())
                && consumer
                    .descriptor
                    .as_ref()
                    .is_some_and(|descriptor| descriptor.state_port_for(&to_port).is_some());
            let Some(producer_id) = source.id.clone() else {
                continue;
            };
            let from = g::Endpoint::new(producer_id, from_port.clone());
            if let Some(first) = endpoints.insert((from.clone(), to_port.clone()), position) {
                self.issue(
                    &at,
                    format!(
                        "inputs[{first}] already reads `{}` port `{from_port}` into port `{to_port}`",
                        settings.from
                    ),
                );
                continue;
            }
            let label = settings.label.clone().unwrap_or_else(|| {
                if Some(&from_port) == primary.as_ref() {
                    settings.from.clone()
                } else {
                    format!("{}.{from_port}", settings.from)
                }
            });
            if settings.label.is_some() && !takes_labels {
                self.issue(
                    &field("as"),
                    format!(
                        "kind `{consumer_kind}` takes no input labels, so nothing would read `as`"
                    ),
                );
            }
            if let Some(first) = labels.insert(label.clone(), position) {
                self.issue(
                    &if settings.label.is_some() {
                        field("as")
                    } else {
                        at.clone()
                    },
                    format!(
                        "inputs[{first}] and inputs[{position}] both have the label `{label}`; give one a different `as`"
                    ),
                );
            }
            let config = match &settings.config {
                None => None,
                Some(_) if !takes_inputs => {
                    self.issue(
                        &field("config"),
                        format!("kind `{consumer_kind}` takes no per-input settings"),
                    );
                    None
                }
                Some(config) => {
                    self.input_config(config, input_position_field.as_ref(), &field("config"))
                }
            };
            if settings.initial_state == Some(true) && provider {
                self.issue(
                    &field("initialState"),
                    "with a bootstrap provider the inputs are not asked for starting state",
                );
            }
            let requested = settings
                .initial_state
                .unwrap_or(mode == BootstrapMode::Inputs);
            let consumer = &self.members[index];
            let supplies = requested && lane;
            let initial_state = (lane || !requested).then_some(requested);
            let Some(consumer_id) = consumer.id.clone() else {
                continue;
            };
            let policy = self.policy(
                settings.policy.as_ref(),
                initial_state,
                supplies,
                &field("policy"),
            );
            let edge = g::EdgeDefinition::new(
                from.clone(),
                g::Endpoint::new(consumer_id.clone(), to_port.clone()),
            );
            let pipe = match self.members[producer].journal.clone() {
                Some(journal) => self.journal_pipe(
                    settings.pipe.as_ref(),
                    &journal,
                    &consumer_id,
                    &field("pipe"),
                    &settings.from,
                ),
                None => self.pipe(settings.pipe.as_ref(), producer, &edge, &field("pipe")),
            };
            let Some(pipe) = pipe else {
                continue;
            };
            resolved.push(Input {
                producer,
                from_port,
                label,
                config,
                supplies,
                relationship: g::DesiredRelationship {
                    definition: edge,
                    policy,
                    pipe,
                },
            });
        }
        resolved
    }

    /// One input's own settings, as stored values in the item of the
    /// plugin's derived `inputs` setting.
    fn input_config(
        &mut self,
        config: &super::super::PluginConfig,
        field: Option<&g::ConfigurationField>,
        location: &Location,
    ) -> Option<ConfigurationValue> {
        for key in ["component", "port"] {
            if config.contains_key(key) {
                self.issue(
                    &location.key(key),
                    format!("`{key}` is derived from the input; an author never writes it"),
                );
                return None;
            }
        }
        let position = field
            .and_then(|field| field.constraint.as_ref())
            .map(|constraint| constraint.position().item())
            .unwrap_or_default();
        let scope = values::Scope {
            components: &self.ids,
            secret_stores: &self.secret_stores,
            own_secret_store: None,
            namespaces: None,
            uses_configuration: &self.uses_configuration,
        };
        let mut issues = Vec::new();
        let value = values::convert(
            &serde_json::Value::Object(config.clone()),
            &position,
            false,
            location,
            &scope,
            &mut issues,
        );
        let failed = !issues.is_empty();
        self.issues.extend(issues);
        (!failed).then_some(value)
    }

    fn policy(
        &mut self,
        entry: Option<&PolicyEntry>,
        initial_state: Option<bool>,
        supplies: bool,
        location: &Location,
    ) -> g::RelationshipPolicy {
        let defaults = g::RelationshipPolicy::default();
        let Some(entry) = entry else {
            return g::RelationshipPolicy {
                initial_state,
                activation: if supplies {
                    g::ActivationCoupling::RequiresRunning
                } else {
                    g::ActivationCoupling::Independent
                },
                ..defaults
            };
        };
        let state_transfer = match entry.state_transfer {
            None | Some(StateTransfer::Named(_)) => g::StateTransfer::Stream,
            Some(StateTransfer::TemporaryFile(file)) => {
                match std::num::NonZeroU64::new(file.temporary_file.max_file_bytes) {
                    Some(max_file_bytes) => g::StateTransfer::TemporaryFile { max_file_bytes },
                    None => {
                        self.issue(
                            &location
                                .key("stateTransfer")
                                .key("temporaryFile")
                                .key("maxFileBytes"),
                            "maxFileBytes is at least 1",
                        );
                        g::StateTransfer::Stream
                    }
                }
            }
        };
        let mut bootstrap_window = defaults.bootstrap_window;
        if let Some(window) = &entry.bootstrap_window {
            for (key, value, target) in [
                (
                    "maxEnvelopes",
                    window.max_envelopes,
                    &mut bootstrap_window.max_envelopes,
                ),
                (
                    "maxBytes",
                    window.max_bytes,
                    &mut bootstrap_window.max_bytes,
                ),
            ] {
                if let Some(value) = value {
                    match usize::try_from(value).ok().and_then(NonZeroUsize::new) {
                        Some(value) => *target = value,
                        None => self.issue(
                            &location.key("bootstrapWindow").key(key),
                            format!("{key} is at least 1"),
                        ),
                    }
                }
            }
        }
        g::RelationshipPolicy {
            initial_state,
            state_transfer,
            bootstrap_window,
            required_for_creation: entry
                .required_for_creation
                .unwrap_or(defaults.required_for_creation),
            required_for_binding: entry
                .required_for_binding
                .unwrap_or(defaults.required_for_binding),
            dynamically_replaceable: entry
                .dynamically_replaceable
                .unwrap_or(defaults.dynamically_replaceable),
            rebind_on_consumer_replace: entry
                .rebind_on_consumer_replace
                .unwrap_or(defaults.rebind_on_consumer_replace),
            activation: match entry.activation {
                Some(Activation::RequiresRunning) => g::ActivationCoupling::RequiresRunning,
                Some(Activation::Independent) => g::ActivationCoupling::Independent,
                None if supplies => g::ActivationCoupling::RequiresRunning,
                None => g::ActivationCoupling::Independent,
            },
            propagate_failure: entry
                .propagate_failure
                .unwrap_or(defaults.propagate_failure),
            fence_producer_on_failure: entry
                .fence_producer_on_failure
                .unwrap_or(defaults.fence_producer_on_failure),
            orphan_permitted: entry.orphan_permitted.unwrap_or(defaults.orphan_permitted),
        }
    }

    /// The pipe of an input that reads a source with `admission`: the
    /// source's journal, read with a strict gap policy (3.5).
    fn journal_pipe(
        &mut self,
        entry: Option<&PipeEntry>,
        journal: &Journal,
        consumer: &g::ComponentId,
        location: &Location,
        source: &str,
    ) -> Option<g::DesiredPipe> {
        let default = PipeEntry::default();
        let entry = entry.unwrap_or(&default);
        let mut ok = true;
        for (key, present) in [
            ("kind", entry.kind.is_some()),
            ("capacity", entry.capacity.is_some()),
            ("maxBytes", entry.max_bytes.is_some()),
            ("lagPolicy", entry.lag_policy.is_some()),
            ("storage", entry.storage.is_some()),
            ("retention", entry.retention.is_some()),
            ("gapPolicy", entry.gap_policy.is_some()),
            ("maxEntryBytes", entry.max_entry_bytes.is_some()),
            ("recovery", entry.recovery.is_some()),
        ] {
            if present {
                self.issue(
                    &location.key(key),
                    format!(
                        "`{source}` has `admission`, so this input reads its journal and its pipe may set only `subscriber` and `start`"
                    ),
                );
                ok = false;
            }
        }
        ok.then(|| {
            g::DesiredPipe::Qos(
                journal.definition.pipe(
                    journal.resource.clone(),
                    entry
                        .subscriber
                        .clone()
                        .unwrap_or_else(|| consumer.to_string()),
                    subscription_start(entry.start.as_ref()),
                ),
            )
        })
    }

    /// The stored pipe of one input (3.5).
    fn pipe(
        &mut self,
        entry: Option<&PipeEntry>,
        producer: usize,
        edge: &g::EdgeDefinition,
        location: &Location,
    ) -> Option<g::DesiredPipe> {
        let port = &edge.from.port;
        let consumer = &edge.to.component;
        let default = PipeEntry::default();
        let entry = entry.unwrap_or(&default);
        let kind = entry.kind.unwrap_or(PipeKind::Bounded);
        let allowed: &[&str] = match kind {
            PipeKind::Bounded => &["capacity", "maxBytes"],
            PipeKind::Broadcast => &["capacity", "lagPolicy"],
            PipeKind::Retained => &["storage", "capacity", "retention", "gapPolicy"],
            PipeKind::Qos => &[
                "storage",
                "capacity",
                "retention",
                "maxEntryBytes",
                "subscriber",
                "start",
                "gapPolicy",
                "recovery",
            ],
        };
        let mut ok = true;
        for (key, present) in [
            ("capacity", entry.capacity.is_some()),
            ("maxBytes", entry.max_bytes.is_some()),
            ("lagPolicy", entry.lag_policy.is_some()),
            ("storage", entry.storage.is_some()),
            ("retention", entry.retention.is_some()),
            ("gapPolicy", entry.gap_policy.is_some()),
            ("maxEntryBytes", entry.max_entry_bytes.is_some()),
            ("subscriber", entry.subscriber.is_some()),
            ("start", entry.start.is_some()),
            ("recovery", entry.recovery.is_some()),
        ] {
            if present && !allowed.contains(&key) {
                self.issue(
                    &location.key(key),
                    format!("`{key}` does not apply to a {} pipe", kind_name(kind)),
                );
                ok = false;
            }
        }
        let positive = |this: &mut Self, key: &str, value: u64| -> Option<usize> {
            match usize::try_from(value).ok().filter(|value| *value > 0) {
                Some(value) => Some(value),
                None => {
                    this.issue(&location.key(key), format!("{key} is at least 1"));
                    None
                }
            }
        };
        match kind {
            PipeKind::Bounded => {
                let capacity = positive(
                    self,
                    "capacity",
                    entry.capacity.unwrap_or(self.pipe_capacity()),
                )?;
                if !ok {
                    return None;
                }
                Some(match entry.max_bytes {
                    Some(max_bytes) => g::DesiredPipe::ByteBounded(g::ByteBoundedPipeConfig {
                        capacity,
                        max_bytes: positive(self, "maxBytes", max_bytes)?,
                    }),
                    None => g::DesiredPipe::Bounded { capacity },
                })
            }
            PipeKind::Broadcast => {
                let capacity = positive(
                    self,
                    "capacity",
                    entry.capacity.unwrap_or(self.pipe_capacity()),
                )?;
                ok.then_some(g::DesiredPipe::Broadcast {
                    capacity,
                    lag_policy: match entry.lag_policy {
                        Some(LagPolicy::SkipWithNotification) => {
                            g::BroadcastLagPolicy::SkipWithNotification
                        }
                        _ => g::BroadcastLagPolicy::Report,
                    },
                })
            }
            PipeKind::Retained => {
                if !ok {
                    return None;
                }
                self.retained(entry, edge, location)
            }
            PipeKind::Qos => {
                if !ok {
                    return None;
                }
                self.qos(entry, producer, port, consumer, location)
            }
        }
    }

    /// A `qos` pipe and the channel it shares with every other `qos` pipe
    /// that reads the same producer port through the same store.
    fn qos(
        &mut self,
        entry: &PipeEntry,
        producer: usize,
        port: &g::PortId,
        consumer: &g::ComponentId,
        location: &Location,
    ) -> Option<g::DesiredPipe> {
        let Some(storage) = entry.storage.clone() else {
            self.issue(&location.key("storage"), "a qos pipe names its `storage`");
            return None;
        };
        let Some(volatile) = self.stores.get(&storage).map(|store| store.volatile) else {
            self.issue(&location.key("storage"), super::undeclared_store(&storage));
            return None;
        };
        let Some(capacity) = entry.capacity else {
            self.issue(&location.key("capacity"), "a qos pipe names its `capacity`");
            return None;
        };
        let Some(capacity) = usize::try_from(capacity).ok().and_then(NonZeroUsize::new) else {
            self.issue(&location.key("capacity"), "capacity is at least 1");
            return None;
        };
        let max_entry_bytes = entry
            .max_entry_bytes
            .unwrap_or(drasi_contracts::resources::DEFAULT_MAX_ENTRY_BYTES.get() as u64);
        let Some(max_entry) = usize::try_from(max_entry_bytes)
            .ok()
            .and_then(NonZeroUsize::new)
        else {
            self.issue(
                &location.key("maxEntryBytes"),
                "maxEntryBytes is at least 1",
            );
            return None;
        };
        let recovery = match &entry.recovery {
            None => None,
            Some(recovery) => {
                let at = location.key("recovery");
                let scope = recovery.failure_scope.map(failure_mode);
                let receipts = recovery
                    .receipt_capacity
                    .and_then(|value| usize::try_from(value).ok())
                    .and_then(NonZeroUsize::new);
                match (scope, receipts) {
                    (Some(failure_scope), Some(receipt_capacity)) => Some(QosRecovery::Replay {
                        failure_scope,
                        receipt_capacity,
                    }),
                    (None, _) => {
                        self.issue(
                            &at.key("failureScope"),
                            "replay recovery names its `failureScope`",
                        );
                        return None;
                    }
                    (_, None) => {
                        self.issue(
                            &at.key("receiptCapacity"),
                            "replay recovery names its `receiptCapacity`, at least 1",
                        );
                        return None;
                    }
                }
            }
        };
        let retention = entry.retention.unwrap_or(Retention::Backpressure);
        let producer_member = &self.members[producer];
        let (Some(producer_id), Some(stream)) = (
            producer_member.id.clone(),
            producer_member.streams.get(port).cloned(),
        ) else {
            return None;
        };
        let settings = (
            capacity.get() as u64,
            retention,
            max_entry_bytes,
            recovery.clone(),
        );
        let key = (producer, port.clone(), storage.clone());
        let resource = match self.channels.get(&key) {
            Some(channel) if channel.settings != settings => {
                let first = channel.first.clone();
                self.issue(
                    location,
                    format!(
                        "this qos pipe shares its channel with the one at {first}, and their capacity, retention, maxEntryBytes and recovery must be equal"
                    ),
                );
                return None;
            }
            Some(channel) => channel.resource.clone(),
            None => {
                let Ok(resource) =
                    g::ResourceId::try_new(format!("qos/{producer_id}/{port}/{storage}"))
                else {
                    return None;
                };
                let durable = !volatile;
                if durable {
                    self.store_dependency(&resource, &storage);
                }
                self.resource(
                    resource.clone(),
                    g::ResourceRole::StateStore,
                    resource.as_str(),
                    g::ResourceEntry::Qos {
                        channel: QosChannelSettings {
                            stream: stream.clone(),
                            capacity,
                            durable,
                            retention: match retention {
                                Retention::Backpressure => QosRetention::Backpressure,
                                Retention::PruneOldest => QosRetention::PruneOldest,
                            },
                            max_entry_bytes: entry.max_entry_bytes.map(|_| max_entry),
                        },
                        provider: None,
                        recovery,
                    },
                    ResourceOrigin::Channel {
                        component: producer_id.clone(),
                        port: port.clone(),
                        storage: storage.clone(),
                    },
                );
                self.channels.insert(
                    key,
                    Channel {
                        resource: resource.clone(),
                        settings,
                        first: location.to_string(),
                    },
                );
                resource
            }
        };
        let definition = g::QosChannelDefinition {
            stream,
            capacity,
            durable: !volatile,
            retention: match retention {
                Retention::Backpressure => g::RetentionPolicy::Backpressure,
                Retention::PruneOldest => g::RetentionPolicy::PruneOldest,
            },
        };
        let mut pipe = definition.pipe(
            resource,
            entry
                .subscriber
                .clone()
                .unwrap_or_else(|| consumer.to_string()),
            subscription_start(entry.start.as_ref()),
        );
        if entry.gap_policy == Some(GapPolicy::SkipWithNotification) {
            pipe.gap_policy = g::ReplayGapPolicy::SkipWithNotification;
        }
        Some(g::DesiredPipe::Qos(pipe))
    }

    /// The connection from a component's bootstrap provider (3.6). Returns
    /// whether the component has one.
    fn bootstrap_provider(&mut self, index: usize) -> bool {
        let member = &self.members[index];
        let Some(BootstrapEntry::Provider(provider)) = &member.entry.bootstrap else {
            return false;
        };
        let location = member.location.key("bootstrap");
        let kind = member.entry.kind.clone();
        let Some(&source) = self.by_name.get(&provider.provider) else {
            self.issue(
                &location.key("provider"),
                format!(
                    "`{}` names no component declared in this definition",
                    provider.provider
                ),
            );
            return true;
        };
        let supplier = &self.members[source];
        if supplier.section != RoleSection::BootstrapProviders {
            self.issue(
                &location.key("provider"),
                format!(
                    "`{}` is not declared under bootstrapProviders",
                    provider.provider
                ),
            );
            return true;
        }
        let input = only_port(
            member.ports(),
            g::PortDirection::Input,
            g::PortKind::Bootstrap,
        );
        let Some(input) = input else {
            self.issue(
                &location,
                format!(
                    "kind `{kind}` has no bootstrap input port, so it takes no bootstrap provider"
                ),
            );
            return true;
        };
        if !supplier.valid || supplier.descriptor.is_none() {
            return true;
        }
        let Some(output) = only_port(
            supplier.ports(),
            g::PortDirection::Output,
            g::PortKind::Bootstrap,
        ) else {
            self.issue(
                &location.key("provider"),
                format!(
                    "`{}` has no single bootstrap output port",
                    provider.provider
                ),
            );
            return true;
        };
        let capacity = provider
            .pipe
            .and_then(|pipe| pipe.capacity)
            .or_else(|| {
                self.definition
                    .defaults
                    .as_ref()
                    .and_then(|defaults| defaults.bootstrap_pipe_capacity)
            })
            .unwrap_or(self.pipe_capacity());
        let Some(capacity) = usize::try_from(capacity)
            .ok()
            .filter(|capacity| *capacity > 0)
        else {
            self.issue(
                &location.key("pipe").key("capacity"),
                "capacity is at least 1",
            );
            return true;
        };
        let (Some(from), Some(to)) = (supplier.id.clone(), member.id.clone()) else {
            return true;
        };
        self.relationships.push(g::DesiredRelationship {
            definition: g::EdgeDefinition::new(
                g::Endpoint::new(from, output),
                g::Endpoint::new(to, input),
            ),
            policy: g::RelationshipPolicy::default(),
            pipe: g::DesiredPipe::Bounded { capacity },
        });
        true
    }

    /// The input connections and control inputs (5.2).
    pub(super) fn wire(&mut self) {
        let mut issues = Vec::new();
        for member in &mut self.members {
            for input in std::mem::take(&mut member.inputs) {
                self.relationships.push(input.relationship);
            }
            let Some(id) = &member.id else {
                continue;
            };
            for (position, name) in member.entry.control_inputs.iter().enumerate() {
                let at = member.location.key("controlInputs").index(position);
                match self.ids.get(name) {
                    None => issues.push(DefinitionIssue::new(
                        at.as_str(),
                        format!("`{name}` names no component declared in this definition"),
                    )),
                    Some(from) if from == id => issues.push(DefinitionIssue::new(
                        at.as_str(),
                        "a component cannot be its own control input",
                    )),
                    Some(from) => self.control_connections.push((from.clone(), id.clone())),
                }
            }
        }
        self.issues.extend(issues);
    }
}

impl Compiler<'_, '_> {
    /// A `retained` pipe and the history entry generated for it, kept in the
    /// pipe's store.
    fn retained(
        &mut self,
        entry: &PipeEntry,
        edge: &g::EdgeDefinition,
        location: &Location,
    ) -> Option<g::DesiredPipe> {
        let Some(storage) = entry.storage.clone() else {
            self.issue(
                &location.key("storage"),
                "a retained pipe names its `storage`",
            );
            return None;
        };
        let Some(volatile) = self.stores.get(&storage).map(|store| store.volatile) else {
            self.issue(&location.key("storage"), super::undeclared_store(&storage));
            return None;
        };
        let Some(capacity) = entry.capacity else {
            self.issue(
                &location.key("capacity"),
                "a retained pipe names its `capacity`",
            );
            return None;
        };
        let Some(capacity) = usize::try_from(capacity).ok().and_then(NonZeroUsize::new) else {
            self.issue(&location.key("capacity"), "capacity is at least 1");
            return None;
        };
        let retention = entry.retention.unwrap_or(Retention::Backpressure);
        let resource = g::ResourceId::try_new(format!(
            "retained/{}/{}/{}/{}",
            edge.to.component, edge.to.port, edge.from.component, edge.from.port
        ))
        .ok()?;
        let durable = !volatile;
        if durable {
            self.store_dependency(&resource, &storage);
        }
        self.resource(
            resource.clone(),
            g::ResourceRole::StateStore,
            resource.as_str(),
            g::ResourceEntry::RetainedHistory {
                capacity,
                retention: match retention {
                    Retention::Backpressure => QosRetention::Backpressure,
                    Retention::PruneOldest => QosRetention::PruneOldest,
                },
                durable,
            },
            ResourceOrigin::Pipe { edge: edge.clone() },
        );
        Some(g::DesiredPipe::Retained(g::RetainedPipeConfig {
            resource,
            capacity,
            durable,
            retention: match retention {
                Retention::Backpressure => g::RetentionPolicy::Backpressure,
                Retention::PruneOldest => g::RetentionPolicy::PruneOldest,
            },
            gap_policy: match entry.gap_policy {
                Some(GapPolicy::SkipWithNotification) => g::ReplayGapPolicy::SkipWithNotification,
                _ => g::ReplayGapPolicy::Strict,
            },
        }))
    }

    /// Records that `resource` is kept in store `storage`, generating the
    /// store's entry.
    pub(super) fn store_dependency(&mut self, resource: &g::ResourceId, storage: &str) {
        if let Some(store) = self.use_store(storage) {
            self.dependencies
                .entry(resource.clone())
                .or_default()
                .insert(store, g::ResourceRole::IndexBackend);
        }
    }
}

/// A source's admission journal: the one channel every reader reads.
#[derive(Clone)]
pub(super) struct Journal {
    pub(super) resource: g::ResourceId,
    pub(super) definition: g::QosChannelDefinition,
}

fn subscription_start(start: Option<&SubscriptionStart>) -> g::SubscriptionStart {
    match start {
        None | Some(SubscriptionStart::Named(SubscriptionStartName::Earliest)) => {
            g::SubscriptionStart::Earliest
        }
        Some(SubscriptionStart::Named(SubscriptionStartName::Latest)) => {
            g::SubscriptionStart::Latest
        }
        Some(SubscriptionStart::After(after)) => g::SubscriptionStart::After(after.after),
    }
}

fn kind_name(kind: PipeKind) -> &'static str {
    match kind {
        PipeKind::Bounded => "bounded",
        PipeKind::Broadcast => "broadcast",
        PipeKind::Retained => "retained",
        PipeKind::Qos => "qos",
    }
}

fn data_port(
    ports: &[g::PortDescriptor],
    direction: g::PortDirection,
    name: &str,
) -> Option<g::PortId> {
    ports
        .iter()
        .find(|port| {
            port.id().as_str() == name && port.direction() == direction && port.kind().is_data()
        })
        .map(|port| port.id().clone())
}

fn only_port(
    ports: &[g::PortDescriptor],
    direction: g::PortDirection,
    kind: g::PortKind,
) -> Option<g::PortId> {
    let mut matching = ports
        .iter()
        .filter(|port| port.direction() == direction && port.kind() == kind);
    match (matching.next(), matching.next()) {
        (Some(port), None) => Some(port.id().clone()),
        _ => None,
    }
}
