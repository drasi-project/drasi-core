// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Inputs and bootstrap (3.4 to 3.6).

use std::collections::BTreeMap;

use super::super::{
    error::Location, BootstrapEntry, BootstrapMode, InputEntry, InputSettings, RoleSection,
};
use super::Compiler;
use crate::graph as g;
use crate::management::InputField;
use drasi_contracts::definition::{instead_of_removed_key, KeyPlace};

/// One resolved input of a component.
pub(super) struct Input {
    pub(super) producer: usize,
    pub(super) from_port: g::PortId,
    pub(super) relationship: g::DesiredRelationship,
    /// Where the input is written.
    pub(super) location: Location,
}

/// What the normal form of one resolved input needs (3.13 rules 7 and 8).
pub(super) struct InputFacts {
    /// The input's index in `inputs`.
    pub(super) position: usize,
    pub(super) from_port: g::PortId,
    pub(super) to_port: g::PortId,
    /// Whether `from_port` is the producer's primary output port.
    pub(super) primary_from: bool,
    /// Whether `to_port` is the subscriber's primary input port.
    pub(super) primary_to: bool,
}

impl Compiler<'_, '_> {
    /// Resolves every component's inputs and bootstrap provider. A
    /// component whose `config` its component type refused has no known ports: its
    /// inputs and bootstrap are checked, and connect nothing.
    pub(super) fn connect(&mut self) {
        for index in 0..self.members.len() {
            let member = &self.members[index];
            if member.kept {
                continue;
            }
            let described = member.valid && member.descriptor.is_some();
            if !described && !member.config_refused {
                continue;
            }
            let inputs = self.inputs(index);
            self.bootstrap_provider(index);
            if described {
                self.members[index].inputs = inputs;
            }
        }
    }

    fn inputs(&mut self, index: usize) -> Vec<Input> {
        let member = &self.members[index];
        let entry = member.entry;
        let location = member.location.key("inputs");
        let subscriber_kind = entry.kind.clone();
        let gives_only = matches!(
            member.section,
            RoleSection::Sources | RoleSection::BootstrapProviders
        );
        if gives_only && entry.bootstrap.is_some() {
            let at = member.location.key("bootstrap");
            let message = match member.section {
                RoleSection::Sources => {
                    "a source gives its present state itself, so it has no `bootstrap`"
                }
                _ => "a bootstrap provider has no inputs, so it has no `bootstrap`",
            };
            self.issue(&at, message);
        }
        let member = &self.members[index];
        let described = member.descriptor.is_some();
        if described
            && !entry.inputs.is_empty()
            && !member.has_port(g::PortDirection::Input, g::PortKind::Data)
        {
            self.issue(
                &location,
                format!("kind `{subscriber_kind}` has no input port, so it reads no inputs"),
            );
            return Vec::new();
        }
        let mode = match &entry.bootstrap {
            None => BootstrapMode::Inputs,
            Some(BootstrapEntry::Mode(mode)) => *mode,
            Some(BootstrapEntry::Provider(_)) => BootstrapMode::None,
        };
        // An IN port has one sender, and an OUT port feeds one IN port of a reader
        // (`spec/mcg.qnt`, C1).
        let mut fed: BTreeMap<g::PortId, usize> = BTreeMap::new();
        let mut read: BTreeMap<g::Endpoint, usize> = BTreeMap::new();
        let mut resolved: Vec<Input> = Vec::new();
        let mut facts = Vec::new();
        let mut endpoints: BTreeMap<(g::Endpoint, g::PortId), usize> = BTreeMap::new();
        for (position, input) in entry.inputs.iter().enumerate() {
            let at = location.index(position);
            let settings = input.settings();
            let map = matches!(input, InputEntry::Map(_));
            let field = |name: &str| if map { at.key(name) } else { at.clone() };
            let Some(&producer) = self.by_name.get(&settings.from) else {
                if self.hidden(&settings.from) {
                    self.issue(
                        &field("from"),
                        super::undeclared_component(
                            &format!("`{}`", self.members[index].name),
                            &settings.from,
                        ),
                    );
                } else {
                    self.await_input(index, position, &settings, None, &at);
                }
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
                RoleSection::Sources | RoleSection::ContinuousModels => {}
            }
            // For a time: slice 8 of the wiring puts the bridge on the component contract.
            if self.crossing(producer, index) {
                let message = format!(
                    "`{}` cannot read `{}` in another isolation group: the bridge between them is \
                     not on the new data path yet",
                    self.members[index].name, settings.from
                );
                self.issue(&field("from"), message);
                continue;
            }
            // A producer or subscriber whose `config` was refused has no known
            // ports: the input's own settings are still checked.
            let source_described = source.valid && source.descriptor.is_some();
            let primary = source_described
                .then(|| only_data_port(source.ports(), g::PortDirection::Output).ok())
                .flatten();
            let from_port = match (&settings.port, source_described) {
                (port, false) => port
                    .as_deref()
                    .and_then(|port| g::PortId::try_new(port).ok()),
                (Some(port), true) => {
                    match data_port(source.ports(), g::PortDirection::Output, port) {
                        Some(port) => Some(port),
                        // The producer is another part, and its entry can change: the
                        // component waits for one that has the port (P7, T1).
                        None => {
                            self.await_input(index, position, &settings, Some(producer), &at);
                            continue;
                        }
                    }
                }
                (None, true) => match &primary {
                    Some(port) => Some(port.clone()),
                    None => {
                        self.await_input(index, position, &settings, Some(producer), &at);
                        continue;
                    }
                },
            };
            let subscriber = &self.members[index];
            let after_input = subscriber
                .names_ports_after_inputs()
                .then(|| self.in_ports_after_inputs(index)[position].clone());
            let to_port = match (&settings.to_port.clone().or(after_input.clone()), described) {
                (port, false) => port
                    .as_deref()
                    .and_then(|port| g::PortId::try_new(port).ok()),
                (Some(port), true) => {
                    match data_port(subscriber.ports(), g::PortDirection::Input, port) {
                        Some(port) => Some(port),
                        None => {
                            let message =
                                format!("kind `{subscriber_kind}` has no data input port `{port}`");
                            self.issue(&field("toPort"), message);
                            continue;
                        }
                    }
                }
                (None, true) => match only_data_port(subscriber.ports(), g::PortDirection::Input) {
                    Ok(port) => Some(port),
                    Err(error) => {
                        let message =
                            format!("kind `{subscriber_kind}` has no primary input port: {error}");
                        self.issue(&at, message);
                        continue;
                    }
                },
            };
            if let (Some(from_port), Some(to_port), Some(producer_id)) =
                (&from_port, &to_port, self.members[producer].id.clone())
            {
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
                if let Some(first) = fed.insert(to_port.clone(), position) {
                    let message = format!(
                        "inputs[{first}] already feeds port `{to_port}`, and an input port has one sender"
                    );
                    self.issue(&at, message);
                    continue;
                }
                if let Some(first) = read.insert(from, position) {
                    let message = format!(
                        "inputs[{first}] already reads `{}` port `{from_port}`, and a component reads an output port once",
                        settings.from
                    );
                    self.issue(&at, message);
                    continue;
                }
            }
            // A key that was a part of the format is refused with what to write.
            let removed = |config: &super::super::PluginConfig| {
                let mut keys = config.keys();
                keys.any(|key| instead_of_removed_key(KeyPlace::InputConfig, key).is_some())
            };
            if settings.config.as_ref().is_some_and(|it| !removed(it)) {
                self.issue(
                    &field("config"),
                    format!("kind `{subscriber_kind}` takes no per-input settings"),
                );
            }
            let (Some(from_port), Some(to_port)) = (from_port, to_port) else {
                continue;
            };
            let Some(producer_id) = self.members[producer].id.clone() else {
                continue;
            };
            let requested = mode == BootstrapMode::Inputs;
            let Some(subscriber_id) = self.members[index].id.clone() else {
                continue;
            };
            let edge = g::EdgeDefinition::new(
                g::Endpoint::new(producer_id, from_port.clone()),
                g::Endpoint::new(subscriber_id, to_port.clone()),
            );
            if settings.to_port.is_some()
                && after_input.is_some()
                && self.chooses_port(&edge, &settings.from)
            {
                self.authored_inputs
                    .insert((edge.clone(), InputField::ToPort));
            }
            let policy = policy(requested);
            let subscriber = &self.members[index];
            let subscriber_primary =
                only_data_port(subscriber.ports(), g::PortDirection::Input).ok();
            facts.push(InputFacts {
                position,
                from_port: from_port.clone(),
                to_port: to_port.clone(),
                primary_from: primary.as_ref() == Some(&from_port),
                primary_to: match &after_input {
                    Some(_) => settings.from == to_port.as_str(),
                    None => subscriber_primary.as_ref() == Some(&to_port),
                },
            });
            resolved.push(Input {
                producer,
                from_port,
                relationship: g::DesiredRelationship {
                    definition: edge,
                    policy,
                },
                location: at,
            });
        }
        self.members[index].facts = facts;
        resolved
    }

    /// Whether `text` names a component an author's entry cannot name: one
    /// with a host's reserved prefix (4.7), which only that host adds, so it
    /// is not a part the entry can wait for. `graph_topology.qnt` has no
    /// host-owned parts; the refusal stays as it was.
    fn hidden(&self, text: &str) -> bool {
        self.context.owner.is_none() && self.reserved_name(text).is_some()
    }

    /// Keeps input `position` of member `index` as written: its producer
    /// or the port it reads there is absent, so the component waits for it
    /// (`graph_topology.qnt`, T2) and the input has no connection yet. What
    /// the entry alone decides is still checked (T1): the input port it
    /// names.
    fn await_input(
        &mut self,
        index: usize,
        position: usize,
        settings: &InputSettings,
        producer: Option<usize>,
        at: &Location,
    ) {
        let member = &self.members[index];
        if let (Some(port), true) = (&settings.to_port, member.descriptor.is_some()) {
            if data_port(member.ports(), g::PortDirection::Input, port).is_none() {
                let kind = member.entry.kind.clone();
                self.issue(
                    &at.key("toPort"),
                    format!("kind `{kind}` has no data input port `{port}`"),
                );
            }
        }
        let member = &self.members[index];
        let written = self
            .authored
            .section(member.section)
            .get(member.name)
            .and_then(|entry| entry.inputs.get(position))
            .cloned();
        // A producer that is present is named by its ID (the input waits
        // only for its port): a rename with `id` keeps it.
        let producer =
            producer.and_then(|producer| self.ids.get(self.members[producer].name).cloned());
        if let Some(mut entry) = written {
            if let Some(id) = &producer {
                *entry.from_mut() = id.to_string();
            }
            self.members[index]
                .awaiting
                .inputs
                .push(crate::management::AwaitedInput {
                    position,
                    entry,
                    producer,
                });
        }
    }

    /// The connection from a component's bootstrap provider (3.6).
    fn bootstrap_provider(&mut self, index: usize) {
        let member = &self.members[index];
        let Some(BootstrapEntry::Provider(provider)) = &member.entry.bootstrap else {
            return;
        };
        // The kinds that have no `bootstrap` were refused with the inputs.
        let has_none = [RoleSection::Sources, RoleSection::BootstrapProviders];
        if has_none.contains(&member.section) {
            return;
        }
        let location = member.location.key("bootstrap");
        let kind = member.entry.kind.clone();
        let who = format!("`{}`", member.name);
        let Some(&source) = self.by_name.get(&provider.provider) else {
            // The provider is absent: the component waits for it, with no
            // connection yet (`graph_topology.qnt`, T2).
            let written = self
                .authored
                .section(member.section)
                .get(member.name)
                .and_then(|entry| match &entry.bootstrap {
                    Some(BootstrapEntry::Provider(provider)) => Some(provider.clone()),
                    _ => None,
                });
            self.members[index].awaiting.bootstrap = written;
            return;
        };
        let supplier = &self.members[source];
        if supplier.section != RoleSection::BootstrapProviders {
            self.issue(
                &location.key("provider"),
                format!(
                    "{who} requires bootstrap provider `{0}` [R3]; `{0}` is declared under \
                     `{1}`, not `bootstrapProviders`: name a declared bootstrap provider, or \
                     declare `{0}` under `bootstrapProviders`",
                    provider.provider,
                    supplier.section.key(),
                ),
            );
            return;
        }
        if member.descriptor.is_none() {
            // Its ports are unknown: its `config` was refused.
            return;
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
            return;
        };
        if !supplier.valid || supplier.descriptor.is_none() {
            return;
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
            return;
        };
        let (Some(from), Some(to)) = (supplier.id.clone(), member.id.clone()) else {
            return;
        };
        let edge =
            g::EdgeDefinition::new(g::Endpoint::new(from, output), g::Endpoint::new(to, input));
        self.connection_locations
            .insert(edge.clone(), location.clone());
        self.relationships.push(g::DesiredRelationship {
            definition: edge,
            policy: g::RelationshipPolicy::default(),
        });
    }

    /// The input connections (5.2).
    pub(super) fn wire(&mut self) {
        for member in self.members.iter_mut().filter(|member| !member.kept) {
            if member.inputs.len() > 1 {
                member.order = member
                    .inputs
                    .iter()
                    .map(|input| input.relationship.definition.clone())
                    .collect();
            }
            for input in std::mem::take(&mut member.inputs) {
                self.connection_locations
                    .insert(input.relationship.definition.clone(), input.location);
                self.relationships.push(input.relationship);
            }
        }
    }
}

/// The policy of an input that asks for the starting state of its producer (`requested`),
/// or does not.
pub(crate) fn policy(requested: bool) -> g::RelationshipPolicy {
    g::RelationshipPolicy {
        initial_state: (!requested).then_some(false),
        ..g::RelationshipPolicy::default()
    }
}

pub(crate) fn data_port(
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

/// The one data port of a direction, which an input without `port` or `toPort` means.
///
/// # Errors
///
/// Returns an error when the component has no such port, or several.
pub(crate) fn only_data_port(
    ports: &[g::PortDescriptor],
    direction: g::PortDirection,
) -> Result<g::PortId, g::ContractError> {
    let mut found = ports
        .iter()
        .filter(|port| port.direction() == direction && port.kind().is_data())
        .map(|port| port.id().clone());
    match (found.next(), found.next()) {
        (None, _) => Err(g::ContractError::NoEndpointPort { direction }),
        (Some(only), None) => Ok(only),
        (Some(first), Some(second)) => Err(g::ContractError::AmbiguousEndpointPort {
            direction,
            candidates: [first, second].into_iter().chain(found).collect(),
        }),
    }
}

pub(crate) fn only_port(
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
