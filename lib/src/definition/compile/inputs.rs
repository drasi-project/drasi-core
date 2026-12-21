// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Inputs, labels, pipes, connection policy, bootstrap and control inputs
//! (3.4 to 3.6).

use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroUsize,
};

use drasi_contracts::resources::{QosChannelSettings, QosRecovery};

use super::super::{
    error::Location, BootstrapEntry, BootstrapMode, DefinitionIssue, DerivedSetting, GapPolicy,
    InputEntry, InputSettings, PipeEntry, PipeKind, PolicyEntry, Retention, RoleSection,
};
use super::{lit, values, Compiler};
use crate::graph::{self as g, ConfigurationValue};
use crate::management::references;
use crate::management::{
    ConnectionSetting, InputField, ReferenceAddress, ResourceOrigin, ResourceSetting,
};

/// The default capacity of a pipe that names none (3.9).
pub(crate) const DEFAULT_PIPE_CAPACITY: u64 = 32;

/// One resolved input of a component.
pub(super) struct Input {
    pub(super) producer: usize,
    pub(super) from_port: g::PortId,
    pub(super) label: String,
    pub(super) config: Option<ConfigurationValue>,
    /// The parameter references in `config`.
    pub(super) config_sites: Vec<values::ConfigSite>,
    /// Whether the input supplies the component's starting state.
    pub(super) supplies: bool,
    /// Whether the author wrote `initialState: true`.
    pub(super) initial_state_written: bool,
    pub(super) relationship: g::DesiredRelationship,
    /// Where the connection's pipe is written: the input's `pipe`, else the
    /// input.
    pub(super) pipe_location: Location,
    /// The bridge pair the input reads through when its producer runs in
    /// another instance (4.6); the connection is then from its source.
    pub(super) bridge: Option<super::isolation::Bridge>,
}

/// What the normal form of one resolved input needs (3.13 rules 7 and 8).
pub(super) struct InputFacts {
    /// The input's index in `inputs`.
    pub(super) position: usize,
    pub(super) producer: usize,
    pub(super) from_port: g::PortId,
    pub(super) to_port: g::PortId,
    /// Whether `from_port` is the producer's primary output port.
    pub(super) primary_from: bool,
    /// Whether `to_port` is the subscriber's primary input port.
    pub(super) primary_to: bool,
    /// Whether the input asks for starting state.
    pub(super) requested: bool,
    /// Whether its activation defaults to `requiresRunning`.
    pub(super) requires_running: bool,
    /// Whether the author wrote its `policy.activation`.
    pub(super) activation_written: bool,
    /// Whether the author wrote `initialState: true` of an output with no
    /// state lane: the producer must give starting state by its declaration
    /// (M1.d).
    pub(super) starting_state_written: bool,
}

/// A producer port read through `qos` pipes in one store.
pub(super) type ChannelKey = (usize, g::PortId, String);

/// The channel the `qos` pipes of one key share, and the settings they must
/// agree on, resolved and as written.
pub(super) struct Channel {
    resource: g::ResourceId,
    settings: (
        u64,
        Retention,
        u64,
        Option<QosRecovery>,
        Vec<Option<String>>,
    ),
    first: String,
    /// Each subscriber that reads the channel, with where it is written.
    subscribers: BTreeMap<String, String>,
}

/// The settings of a `qos` pipe that its channel holds.
const CHANNEL_SETTINGS: [&str; 4] =
    ["capacity", "retention", "maxEntryBytes", "recovery.receiptCapacity"];

impl Compiler<'_, '_> {
    pub(super) fn pipe_capacity(&self) -> u64 {
        self.definition
            .defaults
            .as_ref()
            .and_then(|defaults| lit(&defaults.pipe_capacity))
            .unwrap_or(DEFAULT_PIPE_CAPACITY)
    }

    /// The field of `defaults.pipeCapacity`.
    pub(super) fn default_capacity_field() -> Location {
        Location::root().key("defaults").key("pipeCapacity")
    }

    /// Records the sites of a connection's settings written at `fields`.
    fn connection_sites(
        &mut self,
        edge: &g::EdgeDefinition,
        fields: impl IntoIterator<Item = (Location, ConnectionSetting)>,
    ) {
        let defaults = Location::root().key("defaults");
        for (field, setting) in fields {
            // A value the input takes from `defaults` is not the input's own.
            if self.written.contains(field.as_str())
                && !self.expressions.contains_key(field.as_str())
                && !field.as_str().starts_with(defaults.as_str())
            {
                self.authored_inputs
                    .insert((edge.clone(), InputField::Setting(setting)));
            }
            self.site(
                &field,
                ReferenceAddress::Connection {
                    edge: edge.clone(),
                    setting,
                },
            );
        }
    }

    /// Records the sites of a resource entry's settings written at `fields`.
    pub(super) fn resource_sites(
        &mut self,
        resource: &g::ResourceId,
        fields: impl IntoIterator<Item = (Location, ResourceSetting)>,
    ) {
        for (field, setting) in fields {
            self.site(
                &field,
                ReferenceAddress::Resource {
                    resource: resource.clone(),
                    setting,
                },
            );
        }
    }

    /// Settles the default `activation` of each input once every slot is
    /// bound (3.4): `requiresRunning` when the input supplies starting
    /// state, unless its producer starts only after its subscribers
    /// (`startsAfterSubscribers`, R1), which would then never start. An
    /// `activation` the author wrote is kept; a cycle it closes is refused
    /// when the state is matched.
    pub(super) fn activations(&mut self) {
        for index in 0..self.members.len() {
            if self.members[index].kept {
                continue;
            }
            for position in 0..self.members[index].facts.len() {
                let fact = &self.members[index].facts[position];
                if fact.starting_state_written {
                    let (producer, port, at) = (
                        fact.producer,
                        fact.from_port.clone(),
                        self.members[index]
                            .location
                            .key("inputs")
                            .index(fact.position)
                            .key("initialState"),
                    );
                    let gives = self.gives_starting_state(producer, &port, &mut BTreeSet::new());
                    if let Err(why) = gives {
                        let (subscriber, name) =
                            (self.members[index].name, self.members[producer].name);
                        self.issue(
                            &at,
                            match why {
                                None => format!(
                                    "`{subscriber}` requires `startingState` of `{name}` [M1.d]; `{name}` gives no starting state on this output: remove `initialState: true`, or read a producer that gives starting state"
                                ),
                                Some(why) => format!(
                                    "`{subscriber}` requires `startingState` of `{name}` [M1.d]; `{name}` relays its input's starting state, but {why}: remove `initialState: true`, or connect `{name}` to a producer that gives starting state"
                                ),
                            },
                        );
                    }
                }
                let fact = &self.members[index].facts[position];
                if !fact.requires_running || fact.activation_written {
                    continue;
                }
                if !self.starts_after_subscribers(fact.producer) {
                    continue;
                }
                let member = &mut self.members[index];
                member.facts[position].requires_running = false;
                if let Some(input) = member.inputs.get_mut(position) {
                    input.relationship.policy.activation = g::ActivationCoupling::Independent;
                }
            }
        }
    }

    /// Whether `producer` gives starting state on `port` by its
    /// declaration. An output that relays its input's starting state gives
    /// it only when every producer that input reads does: else why it gives
    /// none (`Err(Some(_))`); `Err(None)` when it declares none.
    fn gives_starting_state(
        &self,
        producer: usize,
        port: &g::PortId,
        seen: &mut BTreeSet<(usize, g::PortId)>,
    ) -> Result<(), Option<String>> {
        let declared = self.producer_declaration(producer).ok_or(None)?;
        let member = &self.members[producer];
        // Along a relay, a producer whose kind does not say whether it gives
        // starting state gives it on an output with a state lane, as the
        // matcher reads it.
        let lane = !seen.is_empty()
            && member
                .descriptor
                .as_ref()
                .is_some_and(|descriptor| descriptor.state_port_for(port).is_some())
            && !member.factory.as_ref().is_some_and(|factory| {
                let lists = factory.kind_capabilities();
                lists
                    .provides
                    .iter()
                    .chain(&lists.may_provide)
                    .any(|claim| claim.capability == drasi_contracts::Capability::StartingState)
            });
        if !lane
            && !declared.claims().provides(
                drasi_contracts::Capability::StartingState,
                &drasi_contracts::Site::Output(port.clone()),
            )
        {
            return Err(None);
        }
        let Some(input) = declared.relations.starting_state_relay(port) else {
            return Ok(());
        };
        if !seen.insert((producer, port.clone())) {
            return Err(Some(format!("its input `{input}` reads its own output")));
        }
        // A relay the change keeps is read through its entry, so that a
        // change of what it reads is matched as well.
        let read: Vec<(usize, g::PortId)> = if member.kept {
            self.kept_reads(producer, input)
        } else {
            member
                .facts
                .iter()
                .filter(|fact| &fact.to_port == input)
                .map(|fact| (fact.producer, fact.from_port.clone()))
                .collect()
        };
        if read.is_empty() {
            return Err(Some(format!("its input `{input}` reads nothing")));
        }
        for (upstream, from) in read {
            if self.gives_starting_state(upstream, &from, seen).is_err() {
                return Err(Some(format!(
                    "its input `{input}` reads `{}`, which gives none",
                    self.members[upstream].name
                )));
            }
        }
        Ok(())
    }

    /// The producers, with their output ports, that the member `subscriber`,
    /// which the change keeps, reads into its input `input` in the current
    /// state: by their names, so a producer the change rewrites is read as
    /// rewritten.
    fn kept_reads(&self, subscriber: usize, input: &g::PortId) -> Vec<(usize, g::PortId)> {
        let name = self.members[subscriber].name;
        let Some(kept) = self.kept.iter().find(|kept| kept.name == name) else {
            return Vec::new();
        };
        kept.reads
            .iter()
            .filter(|(_, edge)| &edge.to.port == input)
            .filter_map(|(producer, edge)| {
                Some((*self.by_name.get(producer)?, edge.from.port.clone()))
            })
            .collect()
    }

    /// Whether `producer` starts only after its subscribers have started: a
    /// bootstrap provider paired with it is attached (a graph fact), or its
    /// declaration says so.
    fn starts_after_subscribers(&self, producer: usize) -> bool {
        let member = &self.members[producer];
        if member.section == RoleSection::Sources {
            if let Some(BootstrapEntry::Provider(provider)) = &member.entry.bootstrap {
                if self
                    .by_name
                    .get(&provider.provider)
                    .and_then(|&index| self.members[index].factory.as_deref())
                    .is_some_and(|factory| factory.pairs_with_source())
                {
                    return true;
                }
            }
        }
        self.producer_declaration(producer)
            .is_some_and(|declared| declared.relations.starts_after_subscribers)
    }

    /// The declaration of the member at `producer`, with the values
    /// resolved now and what its bound stores provide.
    pub(super) fn producer_declaration(
        &self,
        producer: usize,
    ) -> Option<drasi_contracts::InstanceDeclaration> {
        let member = &self.members[producer];
        let kept = self
            .kept
            .iter()
            .find(|kept| kept.name == member.name)
            .and_then(|kept| match &kept.component.construction {
                g::ComponentConstruction::Factory(specification) => Some(specification),
                g::ComponentConstruction::External { .. } => None,
            });
        let specification = member.specification.as_ref().or(kept)?;
        // DrasiLib declares an application component itself.
        let factory = member.factory.clone().or_else(|| {
            crate::application::kinds::declaring_factory(&specification.implementation)
        })?;
        let checked = values::for_check(
            &specification.configuration,
            &factory.descriptor().configuration,
        );
        let persistence =
            vec![drasi_contracts::Claim::component(drasi_contracts::Capability::Persistence)];
        let bound: drasi_contracts::BoundClaims = specification
            .dependencies
            .iter()
            .map(|(slot, resources)| {
                let persistent = !resources.is_empty()
                    && resources
                        .iter()
                        .all(|resource| self.persistent_resource(resource));
                (
                    slot.to_string(),
                    if persistent {
                        persistence.clone()
                    } else {
                        Vec::new()
                    },
                )
            })
            .collect();
        factory
            .declare(&crate::graph::DeclareContext {
                specification,
                component_name: None,
                configuration: &checked.values,
                unresolved: &checked.unresolved,
                inputs: &[],
                bound: &bound,
            })
            .ok()
    }

    /// Whether a generated or declared resource keeps its data in a store
    /// that provides `persistence`.
    fn persistent_resource(&self, resource: &g::ResourceId) -> bool {
        if let Some(store) = self
            .stores
            .values()
            .find(|store| &store.resource == resource)
        {
            return !store.volatile;
        }
        self.dependencies.get(resource).is_some_and(|dependencies| {
            dependencies
                .keys()
                .any(|dependency| dependency != resource && self.persistent_resource(dependency))
        })
    }

    /// Resolves every component's inputs and bootstrap provider. A
    /// component whose `config` its factory refused has no known ports: its
    /// inputs and bootstrap are checked, and connect nothing.
    pub(super) fn connect(&mut self, mut ids: Option<&mut g::ComponentIds>) {
        for index in 0..self.members.len() {
            let member = &self.members[index];
            if member.kept {
                continue;
            }
            let described = member.valid && member.descriptor.is_some();
            if !described && !member.config_refused {
                continue;
            }
            let inputs = self.inputs(index, ids.as_deref_mut());
            let supplies = inputs.iter().any(|input| input.supplies);
            let provider = self.bootstrap_provider(index);
            if described {
                let member = &mut self.members[index];
                member.inputs = inputs;
                member.bootstrap = supplies || provider;
            }
        }
    }

    fn inputs(&mut self, index: usize, mut ids: Option<&mut g::ComponentIds>) -> Vec<Input> {
        let member = &self.members[index];
        let entry = member.entry;
        let location = member.location.key("inputs");
        let subscriber_kind = entry.kind.clone();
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
        let provider = matches!(entry.bootstrap, Some(BootstrapEntry::Provider(_)));
        let mut resolved: Vec<Input> = Vec::new();
        let mut facts = Vec::new();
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
                        if self.hidden(text) {
                            self.issue(
                                &at,
                                super::undeclared_component(
                                    &format!("`{}`", self.members[index].name),
                                    text,
                                ),
                            );
                        } else {
                            self.await_input(index, position, None, None, &at);
                        }
                        continue;
                    }
                },
                InputEntry::Map(settings) => settings.clone(),
            };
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
                    self.await_input(index, position, Some(&settings), None, &at);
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
            // A producer or subscriber whose `config` was refused has no known
            // ports: the input's own settings are still checked.
            let source_described = source.valid && source.descriptor.is_some();
            let primary = source_described
                .then(|| {
                    source
                        .primaries()
                        .resolve(source.ports(), g::PortDirection::Output, None)
                        .ok()
                })
                .flatten();
            let from_port = match (&settings.port, source_described) {
                (port, false) => port
                    .as_deref()
                    .and_then(|port| g::PortId::try_new(port).ok()),
                (Some(port), true) => {
                    match data_port(source.ports(), g::PortDirection::Output, port) {
                        Some(port) => Some(port),
                        None => {
                            let message = format!(
                                "`{}` (kind `{}`) has no data output port `{port}`",
                                settings.from, source.entry.kind
                            );
                            self.issue(&field("port"), message);
                            continue;
                        }
                    }
                }
                (None, true) => match &primary {
                    Some(port) => Some(port.clone()),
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
            let subscriber = &self.members[index];
            let to_port = match (&settings.to_port, described) {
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
                (None, true) => match subscriber.primaries().resolve(
                    subscriber.ports(),
                    g::PortDirection::Input,
                    None,
                ) {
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
                if let Some(first) = endpoints.insert((from, to_port.clone()), position) {
                    self.issue(
                        &at,
                        format!(
                            "inputs[{first}] already reads `{}` port `{from_port}` into port `{to_port}`",
                            settings.from
                        ),
                    );
                    continue;
                }
            }
            let label =
                settings
                    .label
                    .clone()
                    .unwrap_or_else(|| match (&from_port, source_described) {
                        (Some(port), true) if Some(port) != primary.as_ref() => {
                            format!("{}.{port}", settings.from)
                        }
                        (Some(_), true) => settings.from.clone(),
                        _ => match &settings.port {
                            Some(port) => format!("{}.{port}", settings.from),
                            None => settings.from.clone(),
                        },
                    });
            if settings.label.is_some() && !takes_labels {
                self.issue(
                    &field("as"),
                    format!(
                        "kind `{subscriber_kind}` takes no input labels, so nothing would read `as`"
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
            let (config, config_sites) = match &settings.config {
                None => (None, Vec::new()),
                Some(_) if !takes_inputs => {
                    self.issue(
                        &field("config"),
                        format!("kind `{subscriber_kind}` takes no per-input settings"),
                    );
                    (None, Vec::new())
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
            let (Some(from_port), Some(to_port)) = (from_port, to_port) else {
                self.unconnected_input(
                    index,
                    producer,
                    &settings,
                    &field("pipe"),
                    &field("policy"),
                );
                continue;
            };
            // The store of the input's pipe is absent: the input waits for
            // it, with no connection yet (`graph_topology.qnt`, T2).
            if settings
                .pipe
                .as_ref()
                .filter(|pipe| matches!(pipe.kind, Some(PipeKind::Qos | PipeKind::Retained)))
                .and_then(|pipe| pipe.state_store.as_ref())
                .is_some_and(|store| !self.stores.contains_key(store))
            {
                self.await_input(index, position, Some(&settings), Some(producer), &at);
                continue;
            }
            let bridge = match self.crossing(producer, index) {
                false => None,
                true => {
                    let crossing = super::isolation::Crossing {
                        producer,
                        subscriber: index,
                        from_port: &from_port,
                        to_port: &to_port,
                        location: &at,
                        pipe: settings.pipe.as_ref().map(|_| field("pipe")),
                    };
                    match self.bridge(&crossing, settings.pipe.as_ref(), ids.as_deref_mut()) {
                        Some(bridge) => Some(bridge),
                        None => continue,
                    }
                }
            };
            let (source, subscriber) = (&self.members[producer], &self.members[index]);
            // Starting state crosses an isolation boundary: the bridge pair
            // carries the producer's current contents (4.6).
            let lane = source
                .descriptor
                .as_ref()
                .is_some_and(|descriptor| descriptor.state_port_for(&from_port).is_some())
                && subscriber
                    .descriptor
                    .as_ref()
                    .is_some_and(|descriptor| descriptor.state_port_for(&to_port).is_some());
            let Some(producer_id) = source.id.clone() else {
                continue;
            };
            let from = match &bridge {
                Some(bridge) => {
                    g::Endpoint::new(bridge.source.clone(), super::isolation::bridge_port())
                }
                None => g::Endpoint::new(producer_id, from_port.clone()),
            };
            let requested = settings
                .initial_state
                .unwrap_or(mode == BootstrapMode::Inputs);
            let subscriber = &self.members[index];
            let supplies = requested && lane;
            // The default activation waits for a producer that supplies
            // starting state, unless the producer starts only after its
            // subscribers; that is known once its slots are bound
            // (`activations`).
            let requires_running = supplies;
            let initial_state = (lane || !requested).then_some(requested);
            let activation_written = settings
                .policy
                .as_ref()
                .is_some_and(|policy| policy.activation.is_some());
            let Some(subscriber_id) = subscriber.id.clone() else {
                continue;
            };
            let edge = g::EdgeDefinition::new(
                from.clone(),
                g::Endpoint::new(subscriber_id.clone(), to_port.clone()),
            );
            for (written, authored) in [
                (settings.label.is_some(), InputField::Label),
                (
                    settings
                        .pipe
                        .as_ref()
                        .is_some_and(|pipe| pipe.kind.is_some()),
                    InputField::PipeKind,
                ),
                (
                    settings
                        .policy
                        .as_ref()
                        .is_some_and(|policy| policy.state_transfer.is_some()),
                    InputField::StateTransfer,
                ),
            ] {
                if written {
                    self.authored_inputs.insert((edge.clone(), authored));
                }
            }
            let policy = self.policy(
                settings.policy.as_ref(),
                initial_state,
                requires_running,
                &field("policy"),
                &edge,
            );
            let pipe = match self.members[producer].journal.clone() {
                Some(journal) if bridge.is_none() => self.journal_pipe(
                    settings.pipe.as_ref(),
                    &journal,
                    &edge,
                    &field("pipe"),
                    &settings.from,
                ),
                _ => self.pipe(settings.pipe.as_ref(), producer, &edge, &field("pipe")),
            };
            let Some(pipe) = pipe else {
                continue;
            };
            let subscriber = &self.members[index];
            let subscriber_primary = subscriber
                .primaries()
                .resolve(subscriber.ports(), g::PortDirection::Input, None)
                .ok();
            facts.push(InputFacts {
                position,
                producer,
                from_port: from_port.clone(),
                to_port: to_port.clone(),
                primary_from: primary.as_ref() == Some(&from_port),
                primary_to: subscriber_primary.as_ref() == Some(&to_port),
                requested,
                requires_running,
                activation_written,
                starting_state_written: settings.initial_state == Some(true) && !lane,
            });
            resolved.push(Input {
                producer,
                from_port,
                label,
                config,
                config_sites,
                supplies,
                initial_state_written: settings.initial_state == Some(true),
                relationship: g::DesiredRelationship {
                    definition: edge,
                    policy,
                    pipe,
                },
                pipe_location: if settings.pipe.is_some() {
                    field("pipe")
                } else {
                    at.clone()
                },
                bridge,
            });
        }
        self.members[index].facts = facts;
        resolved
    }

    /// Checks the pipe and policy of an input that is not connected because
    /// its producer's or subscriber's ports are unknown (its `config` was
    /// refused), over the ports it names, else `out` and `in`.
    fn unconnected_input(
        &mut self,
        index: usize,
        producer: usize,
        settings: &InputSettings,
        pipe: &Location,
        policy: &Location,
    ) {
        let port = |name: Option<&String>, default: &str| {
            g::PortId::try_new(name.map_or(default, String::as_str)).ok()
        };
        let (Some(from), Some(to), Some(producer_id), Some(subscriber_id)) = (
            port(settings.port.as_ref(), "out"),
            port(settings.to_port.as_ref(), "in"),
            self.members[producer].id.clone(),
            self.members[index].id.clone(),
        ) else {
            return;
        };
        let edge = g::EdgeDefinition::new(
            g::Endpoint::new(producer_id, from),
            g::Endpoint::new(subscriber_id, to),
        );
        self.policy(settings.policy.as_ref(), None, false, policy, &edge);
        match self.members[producer].journal.clone() {
            Some(journal) => {
                self.journal_pipe(
                    settings.pipe.as_ref(),
                    &journal,
                    &edge,
                    pipe,
                    &settings.from,
                );
            }
            None => {
                self.pipe(settings.pipe.as_ref(), producer, &edge, pipe);
            }
        }
    }

    /// One input's own settings, as stored values in the item of the
    /// plugin's derived `inputs` setting.
    fn input_config(
        &mut self,
        config: &super::super::PluginConfig,
        field: Option<&g::ConfigurationField>,
        location: &Location,
    ) -> (Option<ConfigurationValue>, Vec<values::ConfigSite>) {
        for key in ["component", "port"] {
            if config.contains_key(key) {
                self.issue(
                    &location.key(key),
                    format!("`{key}` is derived from the input; an author never writes it"),
                );
                return (None, Vec::new());
            }
        }
        let position = field
            .and_then(|field| field.constraint.as_ref())
            .map(|constraint| constraint.position().item())
            .unwrap_or_default();
        let sites = std::cell::RefCell::new(Vec::new());
        let scope = values::Scope {
            components: &self.ids,
            secret_stores: &self.secret_stores,
            own_secret_store: None,
            namespaces: None,
            uses_configuration: &self.uses_configuration,
            run: self.run(),
            sites: &sites,
        };
        let mut issues = Vec::new();
        let value = values::convert(
            &serde_json::Value::Object(config.clone()),
            &values::At::new(&position, location, ""),
            false,
            &scope,
            &mut issues,
        );
        let failed = !issues.is_empty();
        self.issues.extend(issues);
        if failed {
            return (None, Vec::new());
        }
        (Some(value), sites.into_inner())
    }

    fn policy(
        &mut self,
        entry: Option<&PolicyEntry>,
        initial_state: Option<bool>,
        requires_running: bool,
        location: &Location,
        edge: &g::EdgeDefinition,
    ) -> g::RelationshipPolicy {
        let defaults = g::RelationshipPolicy::default();
        let Some(entry) = entry else {
            return g::RelationshipPolicy {
                initial_state,
                activation: if requires_running {
                    g::ActivationCoupling::RequiresRunning
                } else {
                    g::ActivationCoupling::Independent
                },
                ..defaults
            };
        };
        let max_file_bytes = location
            .key("stateTransfer")
            .key("temporaryFile")
            .key("maxFileBytes");
        let state_transfer = match &entry.state_transfer {
            None => g::StateTransfer::Stream,
            Some(transfer) => match references::state_transfer(transfer) {
                Ok(transfer) => transfer,
                Err(message) => {
                    self.issue(&max_file_bytes, message);
                    g::StateTransfer::Stream
                }
            },
        };
        let mut bootstrap_window = defaults.bootstrap_window;
        if let Some(window) = &entry.bootstrap_window {
            for (key, value, target) in [
                (
                    "maxEnvelopes",
                    lit(&window.max_envelopes),
                    &mut bootstrap_window.max_envelopes,
                ),
                (
                    "maxBytes",
                    lit(&window.max_bytes),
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
        let window = location.key("bootstrapWindow");
        self.connection_sites(
            edge,
            [
                (max_file_bytes, ConnectionSetting::MaxFileBytes),
                (
                    window.key("maxEnvelopes"),
                    ConnectionSetting::BootstrapWindowEnvelopes,
                ),
                (
                    window.key("maxBytes"),
                    ConnectionSetting::BootstrapWindowBytes,
                ),
                (
                    location.key("requiredForCreation"),
                    ConnectionSetting::RequiredForCreation,
                ),
                (
                    location.key("requiredForBinding"),
                    ConnectionSetting::RequiredForBinding,
                ),
                (
                    location.key("dynamicallyReplaceable"),
                    ConnectionSetting::DynamicallyReplaceable,
                ),
                (
                    location.key("rebindOnSubscriberReplace"),
                    ConnectionSetting::RebindOnSubscriberReplace,
                ),
                (location.key("activation"), ConnectionSetting::Activation),
                (
                    location.key("propagateFailure"),
                    ConnectionSetting::PropagateFailure,
                ),
                (
                    location.key("fenceProducerOnFailure"),
                    ConnectionSetting::FenceProducerOnFailure,
                ),
                (
                    location.key("orphanPermitted"),
                    ConnectionSetting::OrphanPermitted,
                ),
            ],
        );
        g::RelationshipPolicy {
            initial_state,
            state_transfer,
            bootstrap_window,
            required_for_creation: lit(&entry.required_for_creation)
                .unwrap_or(defaults.required_for_creation),
            required_for_binding: lit(&entry.required_for_binding)
                .unwrap_or(defaults.required_for_binding),
            dynamically_replaceable: lit(&entry.dynamically_replaceable)
                .unwrap_or(defaults.dynamically_replaceable),
            rebind_on_subscriber_replace: lit(&entry.rebind_on_subscriber_replace)
                .unwrap_or(defaults.rebind_on_subscriber_replace),
            activation: match lit(&entry.activation) {
                Some(activation) => references::activation(activation),
                None if requires_running => g::ActivationCoupling::RequiresRunning,
                None => g::ActivationCoupling::Independent,
            },
            propagate_failure: lit(&entry.propagate_failure).unwrap_or(defaults.propagate_failure),
            fence_producer_on_failure: lit(&entry.fence_producer_on_failure)
                .unwrap_or(defaults.fence_producer_on_failure),
            orphan_permitted: lit(&entry.orphan_permitted).unwrap_or(defaults.orphan_permitted),
        }
    }

    /// The pipe of an input that reads a source with `admission`: the
    /// source's journal, read with a strict gap policy (3.5).
    fn journal_pipe(
        &mut self,
        entry: Option<&PipeEntry>,
        journal: &Journal,
        edge: &g::EdgeDefinition,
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
            ("stateStore", entry.state_store.is_some()),
            ("retention", entry.retention.is_some()),
            ("gapPolicy", entry.gap_policy.is_some()),
            ("maxEntryBytes", entry.max_entry_bytes.is_some()),
            ("recovery", entry.recovery.is_some()),
        ] {
            if present {
                self.issue(
                    &location.key(key),
                    format!(
                        "this input sets `{key}` on its pipe from `{source}` [R5]; `{source}` has \
                         `admission` and offers only its journal, whose subscribers set only \
                         `subscriber` and `start`: remove `{key}`, or remove `admission` from \
                         `{source}`"
                    ),
                );
                ok = false;
            }
        }
        if !ok {
            return None;
        }
        self.connection_sites(
            edge,
            [
                (journal.field.key("capacity"), ConnectionSetting::Capacity),
                (journal.field.key("retention"), ConnectionSetting::Retention),
                (location.key("subscriber"), ConnectionSetting::Subscriber),
                (location.key("start"), ConnectionSetting::Start),
            ],
        );
        Some(g::DesiredPipe::Qos(
            journal.definition.pipe(
                journal.resource.clone(),
                lit(&entry.subscriber).unwrap_or_else(|| edge.to.component.to_string()),
                lit(&entry.start)
                    .as_ref()
                    .map(references::subscription_start)
                    .unwrap_or(g::SubscriptionStart::Earliest),
            ),
        ))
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
        let default = PipeEntry::default();
        let entry = entry.unwrap_or(&default);
        let kind = entry.kind.unwrap_or(PipeKind::Bounded);
        let ok = self.pipe_fields(entry, location);
        let positive = |this: &mut Self, key: &str, value: u64| -> Option<usize> {
            match usize::try_from(value).ok().filter(|value| *value > 0) {
                Some(value) => Some(value),
                None => {
                    this.issue(&location.key(key), format!("{key} is at least 1"));
                    None
                }
            }
        };
        let capacity_field = match entry.capacity {
            Some(_) => location.key("capacity"),
            None => Self::default_capacity_field(),
        };
        match kind {
            PipeKind::Bounded => {
                let capacity = positive(
                    self,
                    "capacity",
                    lit(&entry.capacity).unwrap_or(self.pipe_capacity()),
                )?;
                if !ok {
                    return None;
                }
                let pipe = match lit(&entry.max_bytes) {
                    Some(max_bytes) => g::DesiredPipe::ByteBounded(g::ByteBoundedPipeConfig {
                        capacity,
                        max_bytes: positive(self, "maxBytes", max_bytes)?,
                    }),
                    None => g::DesiredPipe::Bounded { capacity },
                };
                self.connection_sites(
                    edge,
                    [
                        (capacity_field, ConnectionSetting::Capacity),
                        (location.key("maxBytes"), ConnectionSetting::MaxBytes),
                    ],
                );
                Some(pipe)
            }
            PipeKind::Broadcast => {
                let capacity = positive(
                    self,
                    "capacity",
                    lit(&entry.capacity).unwrap_or(self.pipe_capacity()),
                )?;
                if !ok {
                    return None;
                }
                self.connection_sites(
                    edge,
                    [
                        (capacity_field, ConnectionSetting::Capacity),
                        (location.key("lagPolicy"), ConnectionSetting::LagPolicy),
                    ],
                );
                Some(g::DesiredPipe::Broadcast {
                    capacity,
                    lag_policy: lit(&entry.lag_policy)
                        .map(references::lag_policy)
                        .unwrap_or(g::BroadcastLagPolicy::Report),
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
                self.qos(entry, producer, port, edge, location)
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
        edge: &g::EdgeDefinition,
        location: &Location,
    ) -> Option<g::DesiredPipe> {
        let subscriber = &edge.to.component;
        let Some(storage) = entry.state_store.clone() else {
            self.issue(
                &location.key("stateStore"),
                "a qos pipe names its `stateStore`",
            );
            return None;
        };
        let Some(volatile) = self.stores.get(&storage).map(|store| store.volatile) else {
            self.issue(
                &location.key("stateStore"),
                super::undeclared_store("this pipe", &storage),
            );
            return None;
        };
        let Some(capacity) = lit(&entry.capacity) else {
            self.issue(&location.key("capacity"), "a qos pipe names its `capacity`");
            return None;
        };
        let Some(capacity) = usize::try_from(capacity).ok().and_then(NonZeroUsize::new) else {
            self.issue(&location.key("capacity"), "capacity is at least 1");
            return None;
        };
        let max_entry_bytes = lit(&entry.max_entry_bytes)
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
                let receipts = lit(&recovery.receipt_capacity)
                    .and_then(|value| usize::try_from(value).ok())
                    .and_then(NonZeroUsize::new);
                match receipts {
                    Some(receipt_capacity) => Some(QosRecovery::Replay { receipt_capacity }),
                    None => {
                        self.issue(
                            &at.key("receiptCapacity"),
                            "replay recovery names its `receiptCapacity`, at least 1",
                        );
                        return None;
                    }
                }
            }
        };
        let retention = lit(&entry.retention).unwrap_or(Retention::Backpressure);
        let producer_member = &self.members[producer];
        let (Some(producer_id), Some(stream)) = (
            producer_member.id.clone(),
            producer_member.streams.get(port).cloned(),
        ) else {
            return None;
        };
        let written = CHANNEL_SETTINGS
            .iter()
            .map(|key| {
                let field = key
                    .split('.')
                    .fold(location.clone(), |field, key| field.key(key));
                self.expressions.get(field.as_str()).cloned()
            })
            .collect();
        let settings = (
            capacity.get() as u64,
            retention,
            max_entry_bytes,
            recovery.clone(),
            written,
        );
        let key = (producer, port.clone(), storage.clone());
        let resource = match self.channels.get(&key) {
            Some(channel) if channel.settings != settings => {
                let first = channel.first.clone();
                self.issue(
                    location,
                    format!(
                        "this qos pipe shares its channel with the one at {first}, and their capacity, retention, maxEntryBytes and recovery must be written the same [R6]"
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
                    g::ResourcePurpose::State,
                    resource.as_str(),
                    g::ResourceEntry::Qos {
                        channel: QosChannelSettings {
                            stream: stream.clone(),
                            capacity,
                            durable,
                            retention: references::qos_retention(retention),
                            max_entry_bytes: written_limit(
                                entry.max_entry_bytes.is_some(),
                                max_entry,
                                self.expressions
                                    .contains_key(location.key("maxEntryBytes").as_str()),
                            ),
                        },
                        provider: None,
                        recovery,
                    },
                    ResourceOrigin::Channel {
                        component: producer_id.clone(),
                        port: port.clone(),
                        state_store: storage.clone(),
                    },
                );
                self.channels.insert(
                    key.clone(),
                    Channel {
                        resource: resource.clone(),
                        settings,
                        first: location.to_string(),
                        subscribers: BTreeMap::new(),
                    },
                );
                resource
            }
        };
        // One owner per subscriber of a channel (R6).
        let subscriber = lit(&entry.subscriber).unwrap_or_else(|| subscriber.to_string());
        if let Some(channel) = self.channels.get_mut(&key) {
            if let Some(first) = channel.subscribers.get(&subscriber).cloned() {
                self.issue(
                    &location.key("subscriber"),
                    format!(
                        "subscriber `{subscriber}` of this channel is already read at {first} [R6]: give each input its own `subscriber`"
                    ),
                );
                return None;
            }
            channel
                .subscribers
                .insert(subscriber.clone(), location.to_string());
        }
        let recovery = location.key("recovery");
        self.resource_sites(
            &resource,
            [
                (location.key("capacity"), ResourceSetting::Capacity),
                (location.key("retention"), ResourceSetting::Retention),
                (
                    location.key("maxEntryBytes"),
                    ResourceSetting::MaxEntryBytes,
                ),
                (
                    recovery.key("receiptCapacity"),
                    ResourceSetting::ReceiptCapacity,
                ),
            ],
        );
        self.connection_sites(
            edge,
            [
                (location.key("capacity"), ConnectionSetting::Capacity),
                (location.key("retention"), ConnectionSetting::Retention),
                (location.key("gapPolicy"), ConnectionSetting::GapPolicy),
                (location.key("subscriber"), ConnectionSetting::Subscriber),
                (location.key("start"), ConnectionSetting::Start),
            ],
        );
        // The channel keeps `maxEntryBytes` only when it differs from its
        // default; the connection records that its author wrote it.
        let max_entry = location.key("maxEntryBytes");
        if self.written.contains(max_entry.as_str())
            && !self.expressions.contains_key(max_entry.as_str())
        {
            self.authored_inputs
                .insert((edge.clone(), InputField::MaxEntryBytes));
        }
        let definition = g::QosChannelDefinition {
            stream,
            capacity,
            durable: !volatile,
            retention: references::retention_policy(retention),
        };
        let mut pipe = definition.pipe(
            resource,
            subscriber,
            lit(&entry.start)
                .as_ref()
                .map(references::subscription_start)
                .unwrap_or(g::SubscriptionStart::Earliest),
        );
        if let Some(policy) = lit(&entry.gap_policy) {
            pipe.gap_policy = references::gap_policy(policy);
        }
        Some(g::DesiredPipe::Qos(pipe))
    }

    /// Refuses each field of `entry` that does not apply to its kind of
    /// pipe; returns whether every field applies.
    fn pipe_fields(&mut self, entry: &PipeEntry, location: &Location) -> bool {
        let kind = entry.kind.unwrap_or(PipeKind::Bounded);
        let allowed: &[&str] = match kind {
            PipeKind::Bounded => &["capacity", "maxBytes"],
            PipeKind::Broadcast => &["capacity", "lagPolicy"],
            PipeKind::Retained => &["stateStore", "capacity", "retention", "gapPolicy"],
            PipeKind::Qos => &[
                "stateStore",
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
            ("stateStore", entry.state_store.is_some()),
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
        ok
    }

    /// Whether `text` names a component an author's entry cannot name: one
    /// with a host's reserved prefix (4.7), which only that host adds, so it
    /// is not a part the entry can wait for. `graph_topology.qnt` has no
    /// host-owned parts; the refusal stays as it was.
    fn hidden(&self, text: &str) -> bool {
        self.context.owner.is_none()
            && (self.reserved_name(text).is_some()
                || text
                    .rsplit_once('.')
                    .is_some_and(|(name, _)| self.reserved_name(name).is_some()))
    }

    /// Keeps input `position` of member `index` as written: its producer,
    /// or the store of its pipe, is absent, so the component waits for it
    /// (`graph_topology.qnt`, T2) and the input has no connection yet. What
    /// the entry alone decides is still checked (T1): the input port it
    /// names, and the fields of its pipe.
    fn await_input(
        &mut self,
        index: usize,
        position: usize,
        settings: Option<&InputSettings>,
        producer: Option<usize>,
        at: &Location,
    ) {
        if let Some(settings) = settings {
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
            if let Some(pipe) = &settings.pipe {
                let location = at.key("pipe");
                if self.pipe_fields(pipe, &location) {
                    let kind = pipe.kind.unwrap_or(PipeKind::Bounded);
                    let stored = matches!(kind, PipeKind::Qos | PipeKind::Retained);
                    if stored && pipe.state_store.is_none() {
                        self.issue(
                            &location.key("stateStore"),
                            format!("a {} pipe names its `stateStore`", kind_name(kind)),
                        );
                    }
                    if stored && pipe.capacity.is_none() {
                        self.issue(
                            &location.key("capacity"),
                            format!("a {} pipe names its `capacity`", kind_name(kind)),
                        );
                    }
                    for (key, value) in [
                        ("capacity", lit(&pipe.capacity)),
                        ("maxBytes", lit(&pipe.max_bytes)),
                        ("maxEntryBytes", lit(&pipe.max_entry_bytes)),
                    ] {
                        if value == Some(0) {
                            self.issue(&location.key(key), format!("{key} is at least 1"));
                        }
                    }
                }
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
        // only for its pipe's store): a rename with `id` keeps it.
        let producer =
            producer.and_then(|producer| self.ids.get(self.members[producer].name).cloned());
        let entry = match (written, &producer) {
            (Some(InputEntry::Map(mut settings)), Some(id)) => {
                settings.from = id.to_string();
                Some(InputEntry::Map(settings))
            }
            (written, _) => written,
        };
        if let Some(entry) = entry {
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

    /// The connection from a component's bootstrap provider (3.6). Returns
    /// whether the component has one.
    fn bootstrap_provider(&mut self, index: usize) -> bool {
        let member = &self.members[index];
        let Some(BootstrapEntry::Provider(provider)) = &member.entry.bootstrap else {
            return false;
        };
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
            return false;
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
            return true;
        }
        if member.descriptor.is_none() {
            // Its ports are unknown: its `config` was refused.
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
        let defaults = self.definition.defaults.as_ref();
        let (capacity, field) = match (
            provider.pipe.as_ref().and_then(|pipe| lit(&pipe.capacity)),
            defaults.and_then(|defaults| lit(&defaults.bootstrap_pipe_capacity)),
        ) {
            (Some(capacity), _) => (capacity, location.key("pipe").key("capacity")),
            (None, Some(capacity)) => (
                capacity,
                Location::root()
                    .key("defaults")
                    .key("bootstrapPipeCapacity"),
            ),
            (None, None) => (self.pipe_capacity(), Self::default_capacity_field()),
        };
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
        let edge =
            g::EdgeDefinition::new(g::Endpoint::new(from, output), g::Endpoint::new(to, input));
        self.connection_sites(&edge, [(field, ConnectionSetting::Capacity)]);
        self.connection_locations
            .insert(edge.clone(), location.clone());
        self.relationships.push(g::DesiredRelationship {
            definition: edge,
            policy: g::RelationshipPolicy::default(),
            pipe: g::DesiredPipe::Bounded { capacity },
        });
        true
    }

    /// The input connections and control inputs (5.2).
    pub(super) fn wire(&mut self) {
        let mut issues = Vec::new();
        for member in self.members.iter_mut().filter(|member| !member.kept) {
            let keeps_order = member.derived.values().any(|setting| {
                matches!(
                    setting,
                    DerivedSetting::Inputs | DerivedSetting::InputStreams
                )
            });
            if member.inputs.len() > 1 && !keeps_order {
                member.order = member
                    .inputs
                    .iter()
                    .map(|input| input.relationship.definition.clone())
                    .collect();
            }
            for input in std::mem::take(&mut member.inputs) {
                if input.initial_state_written {
                    member
                        .authored_initial_state
                        .insert(input.relationship.definition.clone());
                }
                self.connection_locations
                    .insert(input.relationship.definition.clone(), input.pipe_location);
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
                        super::undeclared_component(&format!("`{}`", member.name), name),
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
        let Some(storage) = entry.state_store.clone() else {
            self.issue(
                &location.key("stateStore"),
                "a retained pipe names its `stateStore`",
            );
            return None;
        };
        let Some(volatile) = self.stores.get(&storage).map(|store| store.volatile) else {
            self.issue(
                &location.key("stateStore"),
                super::undeclared_store("this pipe", &storage),
            );
            return None;
        };
        let Some(capacity) = lit(&entry.capacity) else {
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
        let retention = lit(&entry.retention).unwrap_or(Retention::Backpressure);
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
            g::ResourcePurpose::State,
            resource.as_str(),
            g::ResourceEntry::RetainedHistory {
                capacity,
                retention: references::qos_retention(retention),
                durable,
            },
            ResourceOrigin::Pipe {
                edge: edge.clone(),
                state_store: storage.clone(),
            },
        );
        self.resource_sites(
            &resource,
            [
                (location.key("capacity"), ResourceSetting::Capacity),
                (location.key("retention"), ResourceSetting::Retention),
            ],
        );
        self.connection_sites(
            edge,
            [
                (location.key("capacity"), ConnectionSetting::Capacity),
                (location.key("retention"), ConnectionSetting::Retention),
                (location.key("gapPolicy"), ConnectionSetting::GapPolicy),
            ],
        );
        Some(g::DesiredPipe::Retained(g::RetainedPipeConfig {
            resource,
            capacity,
            durable,
            retention: references::retention_policy(retention),
            gap_policy: references::gap_policy(lit(&entry.gap_policy).unwrap_or(GapPolicy::Strict)),
        }))
    }

    /// Records that `resource` is kept in store `storage`, generating the
    /// store's entry.
    pub(super) fn store_dependency(&mut self, resource: &g::ResourceId, storage: &str) {
        if let Some(store) = self.use_store(storage) {
            self.dependencies
                .entry(resource.clone())
                .or_default()
                .insert(store, g::ResourcePurpose::StateStore);
        }
    }
}

/// A source's admission journal: the one channel every subscriber reads.
#[derive(Clone)]
pub(super) struct Journal {
    pub(super) resource: g::ResourceId,
    pub(super) definition: g::QosChannelDefinition,
    /// The source's `admission` field.
    pub(super) field: Location,
}

/// A written `maxEntryBytes`: kept unless it is the literal default, which
/// is stored as unwritten so that the normal form compiles alike (6.4). A
/// reference is kept, because each start resolves it again.
pub(super) fn written_limit(
    written: bool,
    value: NonZeroUsize,
    reference: bool,
) -> Option<NonZeroUsize> {
    (written && (reference || value != drasi_contracts::resources::DEFAULT_MAX_ENTRY_BYTES))
        .then_some(value)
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
