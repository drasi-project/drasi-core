// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Isolated components (4.6): the `isolation` field of a component and the
//! bridge pair generated for each connection between components that run in
//! different instances. The subscriber reads the bridge source beside it; the
//! bridge reaction beside the producer reads the producer. Both are
//! generated components with the subscriber as their origin, so they keep their
//! IDs while the subscriber keeps the input, and an export never writes them.
//!
//! A bridge is volatile: a `qos` or `retained` pipe, or a source's admission
//! journal, does not cross an isolation boundary, and neither do control
//! inputs, a bootstrap provider or a snapshot reader. Starting state does:
//! the bridge reaction's input asks for the producer's current contents as
//! the subscriber's input does, and the bridge source serves them to the subscriber
//! as its starting state.

use std::collections::BTreeSet;

use serde_json::{json, Value};

use super::super::{error::Location, BootstrapEntry, PipeEntry, PipeKind, RecordNamespace};
use super::{values, Compiler, Mode};
use crate::graph::{self as g, ConfigurationValue};

/// The kind of the bridge source (4.6).
pub(crate) const BRIDGE_SOURCE_KIND: &str = "drasi.source/bridge";
/// The kind of the bridge reaction (4.6).
pub(crate) const BRIDGE_REACTION_KIND: &str = "drasi.reaction/bridge";
/// The field of the subscriber a bridge pair is generated for.
pub(crate) const BRIDGE_FIELD: &str = "inputs";

/// How long a bridge reaction keeps trying to reach its source before it
/// reports the delivery failed, for the graph to try again. A reaction
/// stopped while its source is gone waits at most this long, which keeps the
/// removal of a link within the instance's cleanup deadline, whichever end
/// goes first.
const BRIDGE_RETRY_BUDGET_MS: u64 = 2000;

/// The bridge source's output port.
pub(super) fn bridge_port() -> g::PortId {
    g::PortId::output()
}

/// Whether `name` can name an isolation group: 1 to 64 ASCII letters,
/// digits, `-` or `_`.
pub(crate) fn valid_group(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// The bridge pair of one input that crosses an isolation boundary.
#[derive(Clone)]
pub(super) struct Bridge {
    pub(super) source: g::ComponentId,
    pub(super) reaction: g::ComponentId,
    /// The bridge source's output stream, which the subscriber reads.
    pub(super) stream: g::StreamId,
    source_name: String,
    reaction_name: String,
    /// The input, in the subscriber's entry.
    location: Location,
}

/// One input whose producer runs in another instance.
pub(super) struct Crossing<'a> {
    pub(super) producer: usize,
    pub(super) subscriber: usize,
    pub(super) from_port: &'a g::PortId,
    pub(super) to_port: &'a g::PortId,
    pub(super) location: &'a Location,
    /// Where the input's `pipe` is written, when it is.
    pub(super) pipe: Option<Location>,
}

impl Compiler<'_, '_> {
    /// Whether a connection from `producer` to `subscriber` crosses an
    /// isolation boundary.
    pub(super) fn crossing(&self, producer: usize, subscriber: usize) -> bool {
        self.members[producer].isolation != self.members[subscriber].isolation
            && !self.without_child_instances()
    }

    /// Whether this host runs no child instance: `isolation` is then refused
    /// when the state is matched (M1.n, M1.m), and its inputs connect as
    /// they would in one instance.
    fn without_child_instances(&self) -> bool {
        self.mode == Mode::Compile
            && (!self.context.host.child_instances
                || self.context.host.temporary_directory.is_none())
    }

    /// Checks the `isolation` section and every component's `isolation`,
    /// and refuses what does not cross an isolation boundary.
    pub(super) fn isolation(&mut self) {
        let definition = self.definition;
        for (name, group) in &definition.isolation {
            let at = Location::root().key("isolation").key(name);
            if !valid_group(name) {
                self.issue(
                    &at,
                    "an isolation group's name is 1 to 64 ASCII letters, digits, `-` or `_`",
                );
            }
            if let Some(description) = &group.description {
                if let Err(message) = values::literal_text(description) {
                    self.issue(&at.key("description"), message);
                }
            }
        }
        let mut bridges_needed = false;
        for index in 0..self.members.len() {
            let member = &self.members[index];
            if member.kept {
                continue;
            }
            let at = member.location.key("isolation");
            if let Some(group) = member.entry.isolation.clone() {
                if !valid_group(&group) {
                    self.issue(
                        &at,
                        "an isolation group's name is 1 to 64 ASCII letters, digits, `-` or `_`",
                    );
                }
                if self.members[index].application {
                    let name = self.members[index].name;
                    self.issue(
                        &at,
                        format!(
                            "`{name}` requires this process [R3]; it is an application \
                             component, an object of this program, and `isolation` runs it in \
                             another process: remove `isolation`, or give `{name}` a plugin kind"
                        ),
                    );
                }
                bridges_needed = true;
            }
            self.isolated_references(index);
        }
        if bridges_needed && self.mode == Mode::Compile {
            for kind in [BRIDGE_SOURCE_KIND, BRIDGE_REACTION_KIND] {
                if self.context.factories.get_by_name(kind, None).is_err() {
                    self.issue(
                        &Location::root().key("isolation"),
                        format!(
                            "an isolated component connects through bridges, and kind `{kind}` is not registered"
                        ),
                    );
                }
            }
        }
    }

    /// Refuses a control input, bootstrap provider or snapshot reader of
    /// the member at `index` that runs in another instance.
    fn isolated_references(&mut self, index: usize) {
        let member = &self.members[index];
        let group = member.isolation.clone();
        let location = member.location.clone();
        let entry = member.entry;
        let elsewhere = |this: &Self, name: &str| {
            this.by_name
                .get(name)
                .is_some_and(|&other| this.members[other].isolation != group)
        };
        let mut issues = Vec::new();
        for (position, name) in entry.control_inputs.iter().enumerate() {
            if elsewhere(self, name) {
                issues.push((
                    location.key("controlInputs").index(position),
                    format!("`{name}` runs in another instance, and a control input does not cross an isolation boundary"),
                ));
            }
        }
        if let Some(BootstrapEntry::Provider(provider)) = &entry.bootstrap {
            if elsewhere(self, &provider.provider) {
                issues.push((
                    location.key("bootstrap"),
                    format!(
                        "bootstrap provider `{}` runs in another instance; a source and its provider run in one instance",
                        provider.provider
                    ),
                ));
            }
        }
        if let Some(snapshots) = &entry.snapshots {
            for (position, output) in snapshots.outputs.iter().enumerate() {
                let name = self
                    .producer_name(output)
                    .map_or(output.as_str(), |(name, _)| name);
                if elsewhere(self, name) {
                    issues.push((
                        location.key("snapshots").key("outputs").index(position),
                        format!("`{name}` runs in another instance, and current output is not read across an isolation boundary"),
                    ));
                }
            }
        }
        for (at, message) in issues {
            self.issue(&at, message);
        }
    }

    /// The bridge pair of an input that crosses an isolation boundary, with
    /// the IDs of its two components; `None`, with the problem reported,
    /// when the input cannot cross.
    pub(super) fn bridge(
        &mut self,
        crossing: &Crossing<'_>,
        pipe: Option<&PipeEntry>,
        ids: Option<&mut g::ComponentIds>,
    ) -> Option<Bridge> {
        let producer = &self.members[crossing.producer];
        let subscriber = &self.members[crossing.subscriber];
        let where_ = format!(
            "`{}` runs in {} and `{}` in {}",
            producer.name,
            group_name(producer.isolation.as_deref()),
            subscriber.name,
            group_name(subscriber.isolation.as_deref()),
        );
        let kind = pipe.and_then(|pipe| pipe.kind).unwrap_or(PipeKind::Bounded);
        if matches!(kind, PipeKind::Retained | PipeKind::Qos) {
            let at = crossing
                .pipe
                .clone()
                .unwrap_or_else(|| crossing.location.clone());
            self.issue(
                &at.key("kind"),
                format!(
                    "{where_}, so this input reads through a volatile bridge; a durable `qos` or `retained` pipe across an isolation boundary is not available"
                ),
            );
            return None;
        }
        if producer.journal.is_some() {
            self.issue(
                crossing.location,
                format!(
                    "{where_}; `{}` keeps what it accepts in its admission journal, which its subscribers read in its own instance",
                    producer.name
                ),
            );
            return None;
        }
        let (Some(producer_id), Some(subscriber_id)) = (producer.id.clone(), subscriber.id.clone())
        else {
            return None;
        };
        let link = format!("{producer_id}.{}/{}", crossing.from_port, crossing.to_port);
        let source_name = format!("__internal/{subscriber_id}/bridge/{link}/source");
        let reaction_name = format!("__internal/{subscriber_id}/bridge/{link}/reaction");
        let mut ids = ids;
        let source = self.generated_id(
            &subscriber_id,
            BRIDGE_FIELD,
            &source_name,
            &format!("bridge-source/{link}"),
            ids.as_deref_mut(),
        );
        let reaction = self.generated_id(
            &subscriber_id,
            BRIDGE_FIELD,
            &reaction_name,
            &format!("bridge-reaction/{link}"),
            ids,
        );
        let (Some(source), Some(reaction)) = (source, reaction) else {
            self.issue(
                crossing.location,
                "no ID can be allocated for the bridge of this input",
            );
            return None;
        };
        let stream = g::StreamId::try_new(format!("{source}/{}", bridge_port())).ok()?;
        Some(Bridge {
            source,
            reaction,
            stream,
            source_name,
            reaction_name,
            location: crossing.location.clone(),
        })
    }

    /// Generates the bridge pair of every input that crosses an isolation
    /// boundary, and the connection from the producer to its reaction.
    pub(super) fn bridges(&mut self) {
        // Without child instances or a temporary directory `isolation` is
        // refused when the state is matched (M1.n, M1.m), and nothing crosses
        // a boundary.
        if self.without_child_instances() {
            return;
        }
        let mut crossings = Vec::new();
        for (index, member) in self.members.iter().enumerate() {
            if !member.valid || member.kept {
                continue;
            }
            for input in &member.inputs {
                if let Some(bridge) = &input.bridge {
                    let reader = &input.relationship.policy;
                    // The producer's contents reach the subscriber as they would
                    // without the boundary.
                    let policy = g::RelationshipPolicy {
                        initial_state: reader.initial_state,
                        activation: reader.activation,
                        ..g::RelationshipPolicy::default()
                    };
                    crossings.push((
                        index,
                        input.producer,
                        input.from_port.clone(),
                        bridge.clone(),
                        policy,
                    ));
                }
            }
        }
        for (subscriber, producer, from_port, bridge, policy) in crossings {
            self.bridge_pair(subscriber, producer, &from_port, bridge, policy);
        }
    }

    fn bridge_pair(
        &mut self,
        subscriber: usize,
        producer: usize,
        from_port: &g::PortId,
        bridge: Bridge,
        policy: g::RelationshipPolicy,
    ) {
        let (Some(subscriber_id), Some(producer_id)) = (
            self.members[subscriber].id.clone(),
            self.members[producer].id.clone(),
        ) else {
            return;
        };
        let Some(producer_stream) = self.members[producer].streams.get(from_port).cloned() else {
            return;
        };
        let namespaces = match self.namespaces(producer, from_port, &mut BTreeSet::new()) {
            Ok(namespaces) if !namespaces.is_empty() => namespaces,
            Ok(_) => {
                self.issue(
                    &bridge.location,
                    format!(
                        "`{}` passes on the namespaces of its inputs and has none, so the bridge of this input has no namespace to carry",
                        self.members[producer].name
                    ),
                );
                return;
            }
            Err(message) => {
                self.issue(
                    &bridge.location,
                    format!(
                        "the bridge of this input declares the namespaces it carries: {message}"
                    ),
                );
                return;
            }
        };
        // A child runs under its parent's instance ID, so both ends of a
        // link name the one instance.
        let instance = self.context.instance_id;
        let simple = bridge.reaction.as_uuid().simple().to_string();
        let file = &simple[..12];
        let common = json!({
            "linkId": bridge.reaction.to_string(),
            "senderInstance": instance,
            "receiverInstance": instance,
            "senderEndpoint": bridge.reaction.to_string(),
            "receiverEndpoint": bridge.source.to_string(),
            "delivery": "events",
            "namespace": {"version": 1, "sourcePrefixes": namespaces.into_iter().collect::<Vec<_>>()},
            "transport": {"kind": "unix", "dataPath": format!("{file}.d"), "controlPath": format!("{file}.c")},
            "limits": {"retryBudgetMs": BRIDGE_RETRY_BUDGET_MS},
        });
        let mut source_config = common.clone();
        let mut reaction_config = common;
        if let (Some(source), Some(reaction)) = (
            source_config.as_object_mut(),
            reaction_config.as_object_mut(),
        ) {
            source.insert("stream".into(), Value::from(bridge.stream.to_string()));
            source.insert(
                "peerStream".into(),
                Value::from(producer_stream.to_string()),
            );
            reaction.insert("peerStream".into(), Value::from(bridge.stream.to_string()));
            reaction.insert("profile".into(), Value::from("volatile"));
        }
        let location = bridge.location.clone();
        let Some(source) = self.bridge_specification(
            BRIDGE_SOURCE_KIND,
            bridge.source.clone(),
            source_config,
            &location,
        ) else {
            return;
        };
        let Some(reaction) = self.bridge_specification(
            BRIDGE_REACTION_KIND,
            bridge.reaction.clone(),
            reaction_config,
            &location,
        ) else {
            return;
        };
        let Ok(input) = g::PortId::try_new("in") else {
            return;
        };
        let edge = g::EdgeDefinition::new(
            g::Endpoint::new(producer_id, from_port.clone()),
            g::Endpoint::new(bridge.reaction.clone(), input),
        );
        self.site(
            &Self::default_capacity_field(),
            crate::management::ReferenceAddress::Connection {
                edge: edge.clone(),
                setting: crate::management::ConnectionSetting::Capacity,
            },
        );
        self.relationships.push(g::DesiredRelationship {
            definition: edge,
            policy,
            pipe: g::DesiredPipe::Bounded {
                capacity: usize::try_from(self.pipe_capacity()).unwrap_or(usize::MAX),
            },
        });
        let reader_group = self.members[subscriber].isolation.clone();
        let producer_group = self.members[producer].isolation.clone();
        self.push_generated(
            &bridge.source_name,
            source,
            true,
            &subscriber_id,
            BRIDGE_FIELD,
            reader_group,
        );
        if let Some(component) = self.generated.last_mut() {
            component.streams =
                std::collections::BTreeMap::from([(bridge_port(), bridge.stream.clone())]);
        }
        self.push_generated(
            &bridge.reaction_name,
            reaction,
            true,
            &subscriber_id,
            BRIDGE_FIELD,
            producer_group,
        );
    }

    fn bridge_specification(
        &mut self,
        kind: &str,
        id: g::ComponentId,
        config: Value,
        location: &super::super::error::Location,
    ) -> Option<g::ComponentSpecification> {
        let factory = self.context.factories.get_by_name(kind, None).ok()?.clone();
        match factory.specification_from_config(id, ConfigurationValue::Literal(config)) {
            Ok(specification) => Some(specification),
            Err(error) => {
                self.issue(
                    location,
                    format!(
                        "the `{kind}` bridge of this input is refused: {chain_error}",
                        chain_error = drasi_contracts::ErrorChain(&error)
                    ),
                );
                None
            }
        }
    }

    /// The element namespaces of the records of `producer`'s `port`, as its
    /// factory declares them, following the inputs of a producer that
    /// passes on the namespaces its records arrive with.
    fn namespaces(
        &self,
        producer: usize,
        port: &g::PortId,
        seen: &mut BTreeSet<(usize, g::PortId)>,
    ) -> Result<BTreeSet<String>, String> {
        if !seen.insert((producer, port.clone())) {
            return Ok(BTreeSet::new());
        }
        let member = &self.members[producer];
        let (Some(factory), Some(specification), Some(id)) =
            (&member.factory, &member.specification, &member.id)
        else {
            return Err(format!(
                "`{}` declares no record namespace: it has no factory to declare one",
                member.name
            ));
        };
        match factory.record_namespace(specification, port) {
            Some(RecordNamespace::ComponentId) => Ok(BTreeSet::from([id.to_string()])),
            Some(RecordNamespace::OutputDataset) => {
                drasi_contracts::output::identity::dataset_namespace(
                    self.context.instance_id,
                    self.context.graph_id,
                    id,
                    port,
                )
                .map(|namespace| BTreeSet::from([namespace]))
                .map_err(|error| error.to_string())
            }
            Some(RecordNamespace::FromInput) => {
                let mut namespaces = BTreeSet::new();
                for input in &member.inputs {
                    namespaces.extend(self.namespaces(input.producer, &input.from_port, seen)?);
                }
                Ok(namespaces)
            }
            None => Err(format!(
                "kind `{}` declares no record namespace for its port `{port}`",
                member.entry.kind
            )),
        }
    }
}

fn group_name(group: Option<&str>) -> String {
    match group {
        Some(group) => format!("isolation group `{group}`"),
        None => "the instance itself".to_owned(),
    }
}
