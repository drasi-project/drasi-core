// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Each component's settings: its `config` as stored values, and what its component type
//! says of them (4.1 to 4.3).

use std::{collections::BTreeMap, num::NonZeroUsize, sync::Arc};

use drasi_contracts::contract::{
    graph_side::{ReadOutPort, ReadPorts},
    Schema,
};
use drasi_contracts::definition::TransformEntry;
use drasi_contracts::{FlowSettings, StartsFrom};
use drasi_graph_runner::{refusal_of_rows, refusal_of_transform, PortSide};
use serde_json::{Map, Value};

use super::super::{
    error::Location, BootstrapEntry, BootstrapMode, DefinitionError, DefinitionIssue, InputEntry,
};
use super::{values, Compiler};
use crate::graph::{self as g, ConfigurationValue};
use crate::management::references::escape;
use crate::management::ReferenceAddress;

pub(super) const BUFFER_TOO_SMALL: &str = "a buffer holds at least 1 record";

/// The size of a buffer; None for one that holds nothing.
pub(super) fn buffer_size(records: u64) -> Option<NonZeroUsize> {
    NonZeroUsize::new(usize::try_from(records).ok()?)
}

/// The `config` of a transform as it is meant: `$${` is `${`. A reference in it is refused,
/// because the data flow has no part in what a reference gives.
fn without_references(config: &Map<String, Value>) -> Result<Map<String, Value>, String> {
    fn plain(value: &Value) -> Result<Value, String> {
        Ok(match value {
            Value::String(text) => Value::String(values::literal_text(text).map_err(|_| {
                format!("the `config` of a transform takes no reference, and `{text}` is one")
            })?),
            Value::Array(items) => Value::Array(items.iter().map(plain).collect::<Result<_, _>>()?),
            Value::Object(members) => Value::Object(without_references(members)?),
            other => other.clone(),
        })
    }
    let members = config.iter();
    members
        .map(|(name, value)| Ok((name.clone(), plain(value)?)))
        .collect()
}

impl Compiler<'_, '_> {
    /// Each component's `config` as stored values, a first description of
    /// its ports and its output streams.
    pub(super) fn describe(&mut self) {
        for index in 0..self.members.len() {
            if !self.members[index].valid || self.members[index].kept {
                continue;
            }
            self.describe_plugin(index);
            if self.members[index].descriptor.is_some() {
                self.streams(index);
            }
        }
    }

    fn describe_plugin(&mut self, index: usize) {
        let member = &self.members[index];
        if member.component_type.is_none() {
            return;
        }
        let (config, issues, _) = self.convert_config(index);
        let failed = !issues.is_empty();
        self.issues.extend(issues);
        if failed {
            self.members[index].valid = false;
            self.members[index].config_refused = true;
            return;
        }
        match self.specify(index, config) {
            Some(specification) => {
                let member = &mut self.members[index];
                member.descriptor = Some(specification.descriptor.clone());
                member.specification = Some(specification);
                self.check_flow(index);
            }
            None => {
                self.members[index].valid = false;
                self.members[index].config_refused = true;
            }
        }
    }

    /// Refuses, each at its place, the settings of the data flow that the component
    /// cannot have.
    fn check_flow(&mut self, index: usize) {
        let member = &self.members[index];
        let (entry, kind) = (member.entry, &member.entry.kind);
        let mut issues = Vec::new();
        let mut issue = |at: Location, message: String| {
            issues.push(DefinitionIssue::new(at.as_str(), message));
        };
        let window = member.location.key("reorderWindowMs");
        if entry.reorder_window_ms.is_some()
            && !member.has_port(g::PortDirection::Input, g::PortKind::Data)
        {
            let message = format!("kind `{kind}` has no input, so it waits for none");
            issue(window, message);
        }
        if entry.inputs.is_empty() && member.names_ports_after_inputs() {
            let message = format!("kind `{kind}` needs an input: name the component that it reads");
            issue(member.location.key("inputs"), message);
        }
        for (name, settings) in &entry.ports {
            let at = member.location.key("ports").key(name);
            let port = member.ports().iter();
            let mut port = port.filter(|port| port.id().as_str() == name && port.kind().is_data());
            let Some(port) = port.next() else {
                issue(at, format!("kind `{kind}` has no port `{name}`"));
                continue;
            };
            let is_input = port.direction() == g::PortDirection::Input;
            let side = if is_input {
                PortSide::In
            } else {
                PortSide::Out
            };
            let rows = settings.schema.as_ref().map(|schema| schema.rows.len());
            // What goes into the transforms has the form in the code.
            let carries_rows = !is_input
                && (rows.is_some_and(|rows| rows > 0)
                    || self.carries_rows(index, name, &FlowSettings::default()));
            for (number, transform) in settings.transforms.iter().enumerate() {
                let at = at.key("transforms").index(number);
                let refusal = without_references(&transform.config)
                    .and_then(|config| {
                        let transform = TransformEntry {
                            config,
                            ..transform.clone()
                        };
                        refusal_of_transform(&transform, side).map_or(Ok(()), Err)
                    })
                    .err();
                let of_rows = || refusal_of_rows(&transform.kind).filter(|_| carries_rows);
                if let Some(refusal) = refusal.or_else(of_rows) {
                    issue(at, refusal);
                }
            }
            if settings.schema.is_some() && is_input {
                let message = format!(
                    "`{name}` is an input port: a schema belongs to an output port, and every \
                     reader of that port gets it"
                );
                issue(at.key("schema"), message);
            } else if rows.is_some_and(|rows| rows > 1) {
                let message = "all rows of a port have one label, so there is one entry here";
                issue(at.key("schema").key("rows"), message.into());
            }
            let Some(size) = settings.buffer else {
                continue;
            };
            if is_input {
                let message = format!(
                    "`{name}` is an input port: a buffer belongs to an output port, and serves all \
                     its readers. Set the buffer of the port that `{name}` reads"
                );
                issue(at.key("buffer"), message);
            } else if buffer_size(size).is_none() {
                issue(at.key("buffer"), BUFFER_TOO_SMALL.into());
            }
        }
        self.issues.extend(issues);
    }

    /// Whether an output port says that it carries rows, with these settings of the flow.
    fn carries_rows(&self, index: usize, port: &str, flow: &FlowSettings) -> bool {
        let member = &self.members[index];
        let says = || {
            let mut specification = member.specification.clone()?;
            specification.descriptor = specification.descriptor.with_flow(flow.clone());
            let ports = member.component_type.as_ref()?.ports(&specification).ok()?;
            let mut ports = ports.out_ports().iter();
            let port = ports.find(|declared| declared.name() == port)?;
            let mut schemas = port.schemas().iter();
            Some(schemas.any(|schema| matches!(schema, Schema::Row(_))))
        };
        says().unwrap_or_default()
    }

    /// Refuses, at an input port whose sender sends rows, the transforms that work on a
    /// graph. An output port has its refusals in [`Self::check_flow`].
    pub(super) fn transforms_of_rows(&mut self) {
        let mut issues = Vec::new();
        for member in self.members.iter().filter(|member| !member.kept) {
            for input in &member.inputs {
                let to = input.relationship.definition.to.port.as_str();
                let Some(port) = member.entry.ports.get(to) else {
                    continue;
                };
                let sender = self.members[input.producer].descriptor.as_ref();
                let Some(flow) = sender.map(g::ComponentDescriptor::flow) else {
                    continue;
                };
                if port.transforms.is_empty()
                    || !self.carries_rows(input.producer, input.from_port.as_str(), flow)
                {
                    continue;
                }
                let at = member.location.key("ports").key(to).key("transforms");
                for (number, transform) in port.transforms.iter().enumerate() {
                    if let Some(refusal) = refusal_of_rows(&transform.kind) {
                        issues.push(DefinitionIssue::new(at.index(number).as_str(), refusal));
                    }
                }
            }
        }
        self.issues.extend(issues);
    }

    /// What the entry and the defaults say of the data flow at the component
    /// (`spec/mcg.qnt`: B1 to B3, C2, C5). [`Self::check_flow`] has refused what is wrong.
    fn flow(&self, index: usize, descriptor: &g::ComponentDescriptor) -> FlowSettings {
        let entry = self.members[index].entry;
        let defaults = self.definition.defaults.as_ref();
        let starts_from = match &entry.bootstrap {
            None | Some(BootstrapEntry::Mode(BootstrapMode::Inputs)) => StartsFrom::Inputs,
            Some(BootstrapEntry::Mode(BootstrapMode::None)) => StartsFrom::Nothing,
            Some(BootstrapEntry::Provider(provider)) => {
                let provider = self.by_name.get(&provider.provider);
                StartsFrom::Provider(provider.and_then(|index| self.members[*index].id.clone()))
            }
        };
        let data = |direction| {
            let ports = descriptor.ports().iter();
            ports.filter(move |port| port.direction() == direction && port.kind().is_data())
        };
        let buffers = data(g::PortDirection::Output).filter_map(|port| {
            let own = entry.ports.get(port.id().as_str());
            let size = own.and_then(|own| own.buffer);
            let size = size.or_else(|| defaults.and_then(|defaults| defaults.buffer));
            Some((port.id().clone(), buffer_size(size?)?))
        });
        let ports = || {
            let ports = descriptor.ports().iter();
            let ports = ports.filter(|port| port.kind().is_data());
            ports.filter_map(|port| Some((port.id(), entry.ports.get(port.id().as_str())?)))
        };
        let transforms = ports().filter(|(_, port)| !port.transforms.is_empty());
        let transforms = transforms.map(|(id, port)| {
            let transforms = port.transforms.iter().map(|transform| TransformEntry {
                config: without_references(&transform.config).unwrap_or_default(),
                ..transform.clone()
            });
            (id.clone(), transforms.collect())
        });
        let schemas = ports().filter_map(|(id, port)| Some((id.clone(), port.schema.clone()?)));
        let window = entry
            .reorder_window_ms
            .or_else(|| defaults.and_then(|defaults| defaults.reorder_window_ms))
            .filter(|_| data(g::PortDirection::Input).next().is_some());
        FlowSettings {
            starts_from,
            buffers: buffers.collect(),
            transforms: transforms.collect(),
            schemas: schemas.collect(),
            reorder_window_ms: window.unwrap_or_default(),
        }
    }

    /// The stream of each data output port: `<component id>/<port>`.
    fn streams(&mut self, index: usize) {
        let member = &self.members[index];
        let (Some(id), Some(descriptor)) = (&member.id, &member.descriptor) else {
            return;
        };
        let ports = descriptor.ports().iter();
        let ports = ports
            .filter(|port| port.direction() == g::PortDirection::Output && port.kind().is_data());
        let mut streams = BTreeMap::new();
        let mut issues = Vec::new();
        for port in ports {
            match g::StreamId::try_new(format!("{id}/{}", port.id())) {
                Ok(stream) => {
                    streams.insert(port.id().clone(), stream);
                }
                Err(error) => issues.push(DefinitionIssue::new(
                    member.location.as_str(),
                    error.to_string(),
                )),
            }
        }
        self.issues.extend(issues);
        self.members[index].streams = streams;
    }

    /// The authored `config` as stored values.
    fn convert_config(
        &self,
        index: usize,
    ) -> (
        BTreeMap<Arc<str>, ConfigurationValue>,
        Vec<DefinitionIssue>,
        Vec<values::ConfigSite>,
    ) {
        let member = &self.members[index];
        let mut issues = Vec::new();
        let mut converted = BTreeMap::new();
        let Some(component_type) = &member.component_type else {
            return (converted, issues, Vec::new());
        };
        let schema = &component_type.descriptor().configuration;
        let sites = std::cell::RefCell::new(Vec::new());
        let scope = values::Scope {
            secret_stores: &self.secret_stores,
            host_owners: self.context.host_owners,
            own_secret_store: None,
            uses_configuration: &self.uses_configuration,
            run: self.run(),
            sites: &sites,
        };
        let location = member.location.key("config");
        for (key, value) in member.entry.config.iter().flatten() {
            let at = location.key(key);
            let field = schema.fields.get(key.as_str());
            let position = field
                .and_then(|field| field.constraint.as_ref())
                .map(|constraint| constraint.position())
                .unwrap_or_default();
            let secret = field.is_some_and(|field| field.secret) || position.is_secret();
            let pointer = format!("/{}", escape(key));
            let place = values::At::new(&position, &at, &pointer)
                .with_type(field.and_then(|field| json_type(field.value_type)));
            converted.insert(
                Arc::from(key.as_str()),
                values::convert(value, &place, secret, &scope, &mut issues),
            );
        }
        (converted, issues, sites.into_inner())
    }

    /// The IN ports that the inputs of the entry name: `toPort`, or the name of the
    /// producer, which can be absent.
    fn in_port_names(&self, index: usize) -> Vec<String> {
        let mut names = Vec::new();
        for name in self.in_ports_after_inputs(index) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        names
    }

    /// The IN port of each input of a component that names its ports after its inputs:
    /// `toPort`, or the port through which it reads this producer now, or the name of the
    /// producer. So a producer with another name and the same ID keeps the port of its
    /// reader, which is no change of the reader (unit rule 10).
    pub(super) fn in_ports_after_inputs(&self, index: usize) -> Vec<String> {
        let entries = self.members[index].entry.inputs.iter();
        let inputs: Vec<(&str, Option<&str>, Option<&str>)> = entries
            .map(|input| match input {
                InputEntry::Map(settings) => (
                    settings.from.as_str(),
                    settings.port.as_deref(),
                    settings.to_port.as_deref(),
                ),
                InputEntry::Name(name) => (name.as_str(), None, None),
            })
            .collect();
        let named = |from: &str, port: &str| {
            let mut inputs = inputs.iter();
            inputs.any(|(other, its, _)| *other == from && *its == Some(port))
        };
        let mut kept: Vec<Option<&str>> = inputs
            .iter()
            .map(|(from, port, to_port)| match to_port {
                Some(_) => None,
                None => self.port_read_now(index, from, |edge| match port {
                    Some(port) => edge.from.port.as_str() == *port,
                    None => !named(from, edge.from.port.as_str()),
                }),
            })
            .collect();
        let port_of = |kept: &[Option<&str>], at: usize| {
            let (from, _, to_port) = inputs[at];
            to_port.or(kept[at]).unwrap_or(from).to_owned()
        };
        // An input port has one sender. An input that names the port has it, and the
        // producer that had it before goes to the port with its own name.
        loop {
            let taken = (0..inputs.len()).find(|at| {
                kept[*at].is_some_and(|port| {
                    (0..inputs.len()).any(|other| {
                        other != *at && kept[other].is_none() && port_of(&kept, other) == port
                    })
                })
            });
            match taken {
                Some(at) => kept[at] = None,
                None => break,
            }
        }
        (0..inputs.len()).map(|at| port_of(&kept, at)).collect()
    }

    /// The IN port through which the member reads the producer `from` in the current
    /// state, by the one connection that `is_it` finds. None when the author chose that
    /// port with a `toPort`: an entry without it chooses no port any more.
    fn port_read_now(
        &self,
        index: usize,
        from: &str,
        is_it: impl Fn(&g::EdgeDefinition) -> bool,
    ) -> Option<&str> {
        let current = self.context.current?;
        let reader = self.members[index].id.as_ref()?;
        let producer = self.members[*self.by_name.get(from)?].id.as_ref()?;
        let edges = current.topology.relationships.iter();
        let mut edges = edges.map(|edge| &edge.definition).filter(|edge| {
            &edge.to.component == reader && &edge.from.component == producer && is_it(edge)
        });
        let edge = edges.next().filter(|_| edges.next().is_none())?;
        (!self.chose_port(current, edge)).then(|| edge.to.port.as_str())
    }

    /// Whether the author of the current state wrote the `toPort` of this connection.
    fn chose_port(
        &self,
        current: &crate::management::DesiredInstance,
        edge: &g::EdgeDefinition,
    ) -> bool {
        let record = current.configuration.components.get(&edge.to.component);
        record.is_some_and(|record| {
            let field = crate::management::InputField::ToPort;
            let written = crate::management::authored_input(edge, field);
            record.authored_inputs.contains(&written)
        })
    }

    /// Whether the `toPort` of an input is a choice of the author: another port than the
    /// name of the producer, and not only the port that the connection has kept since the
    /// producer had another name, which an export writes too.
    pub(super) fn chooses_port(&self, edge: &g::EdgeDefinition, from: &str) -> bool {
        let kept = self.context.current.is_some_and(|current| {
            let mut edges = current.topology.relationships.iter();
            edges.any(|other| &other.definition == edge) && !self.chose_port(current, edge)
        });
        edge.to.port.as_str() != from && !kept
    }

    /// The component type's description of a component from its stored settings;
    /// a refusal carries the plugin's own message at the setting it names.
    fn specify(
        &mut self,
        index: usize,
        configuration: BTreeMap<Arc<str>, ConfigurationValue>,
    ) -> Option<g::ComponentSpecification> {
        let member = &self.members[index];
        let (Some(component_type), Some(id)) = (member.component_type.clone(), member.id.clone())
        else {
            return None;
        };
        let location = member.location.clone();
        let authored = member.entry.config.clone().unwrap_or_default();
        let names = self.in_port_names(index);
        let names: Vec<_> = names.iter().map(String::as_str).collect();
        // The type is asked for its ports with the values of now.
        let checked = values::for_check(&configuration, &component_type.descriptor().configuration);
        let configuration = values::collapse_object(configuration);
        match component_type.specification(id.clone(), configuration, &names) {
            Err(error) => {
                let refused = refusals(&location, &authored, &error);
                for (at, message) in self.with_references(index, checked, refused) {
                    self.issue(&at, message);
                }
                None
            }
            Ok(specification) => {
                let mut specification = specification;
                let flow = self.flow(index, &specification.descriptor);
                specification.descriptor = specification.descriptor.with_flow(flow);
                Some(specification)
            }
        }
    }

    /// The refusals of a component type's description, each with the references that gave the
    /// refused setting its value. `checked` has the values of the environment.
    fn with_references(
        &self,
        index: usize,
        checked: values::CheckedValues,
        refused: Vec<(Location, String)>,
    ) -> Vec<(Location, String)> {
        let config = self.members[index].location.key("config");
        let below = |at: &str| {
            let rest = at.strip_prefix(config.as_str())?;
            match rest.strip_prefix('.') {
                Some(place) => Some(Some(place.to_owned())),
                None => rest.is_empty().then_some(None),
            }
        };
        let (_, _, sites) = self.convert_config(index);
        let parameters = sites.into_iter().filter_map(|site| {
            Some(values::ResolvedReference {
                place: below(&site.field)??,
                expression: site.expression,
            })
        });
        let references: Vec<_> = parameters.chain(checked.resolved).collect();
        let missing: Vec<_> = checked
            .missing
            .iter()
            .filter(|value| !value.secret)
            .collect();
        let explain = |(at, message): (Location, String)| {
            let Some(place) = below(at.as_str()) else {
                return (at, message);
            };
            let of_place = |value: &&&values::MissingValue| {
                let place = place.as_deref();
                place.is_some_and(|place| values::touches(&value.place, place))
            };
            if let Some(value) = missing.iter().find(of_place) {
                let message = format!(
                    "`{}` has no value, because {}, and the ports of the component depend on this \
                     setting",
                    value.expression, value.why
                );
                return (at, message);
            }
            let mut message = values::naming_references(message, place.as_deref(), &references);
            if !missing.is_empty() {
                let names = missing
                    .iter()
                    .map(|value| format!("`{}`", value.expression));
                let names: Vec<_> = names.collect();
                message.push_str(&format!(
                    " (a value that fits stands for {}, which has none now)",
                    names.join(" and ")
                ));
            }
            (at, message)
        };
        refused.into_iter().map(explain).collect()
    }

    /// Whether the component type accepts `configuration` with its environment
    /// references resolved now: a check of 5.4 that needs a referenced value
    /// runs on the value of this compile (3.10). A refusal names the
    /// setting and the references in it.
    fn environment_accepted(
        &mut self,
        index: usize,
        configuration: &BTreeMap<Arc<str>, ConfigurationValue>,
    ) -> bool {
        let member = &self.members[index];
        let (Some(component_type), Some(id)) = (member.component_type.clone(), member.id.clone())
        else {
            return true;
        };
        let entry = member.location.clone();
        let location = entry.key("config");
        let mut resolved = Vec::new();
        let mut problems = Vec::new();
        let values = values::with_environment(
            configuration,
            &component_type.descriptor().configuration,
            &mut resolved,
            &mut problems,
        );
        let accepted = problems.is_empty();
        for (field, message) in problems {
            self.issue(&location.key(&field), message);
        }
        if resolved.is_empty() || !accepted {
            return accepted;
        }
        let names = self.in_port_names(index);
        let names: Vec<_> = names.iter().map(String::as_str).collect();
        let values = values::collapse_object(values);
        let Err(error) = component_type.specification(id, values, &names) else {
            return true;
        };
        let authored = self.members[index].entry.config.clone().unwrap_or_default();
        for (at, message) in refusals(&entry, &authored, &error) {
            // The settings as they are written were accepted, so a reference is the cause,
            // also when the refusal is at another setting.
            let place = at.as_str().strip_prefix(location.as_str());
            let place = place
                .and_then(|rest| rest.strip_prefix('.'))
                .filter(|place| {
                    let mut places = resolved.iter().map(|reference| &reference.place);
                    places.any(|reference| values::touches(reference, place))
                });
            let message = values::naming_references(message, place, &resolved);
            self.issue(&at, message);
        }
        false
    }

    /// Checks the settings with the values of the environment, and records where each
    /// reference in them lands.
    pub(super) fn settle(&mut self) {
        let declarations = self.declarations();
        for index in 0..self.members.len() {
            let member = &self.members[index];
            if !member.valid || member.kept || member.specification.is_none() {
                continue;
            }
            let (configuration, _, sites) = self.convert_config(index);
            if !self.environment_accepted(index, &configuration) {
                self.members[index].valid = false;
                continue;
            }
            if let Some(id) = self.members[index].id.clone() {
                for site in sites {
                    self.record_site(
                        &site.field,
                        site.expression,
                        ReferenceAddress::Configuration {
                            component: id.clone(),
                            pointer: site.pointer,
                            json_type: site.json_type,
                        },
                    );
                }
            }
            let member = &self.members[index];
            let location = member.location.key("config");
            if let (Some(component_type), Some(specification)) =
                (&member.component_type, &member.specification)
            {
                if let Err(error) = component_type.descriptor().configuration.validate_values(
                    &specification.configuration,
                    &declarations,
                    &BTreeMap::new(),
                ) {
                    let message = error.to_string();
                    let authored = member.entry.config.clone().unwrap_or_default();
                    let at = setting_location(&location, &authored, &message);
                    self.issue(&at, message);
                }
            }
        }
    }
}

/// What a component type refuses in the settings of the entry at `entry`: each problem of a
/// refusal that names several, whose places are in the entry, else its one message at
/// the setting that the message names.
pub(super) fn refusals(
    entry: &Location,
    authored: &super::super::PluginConfig,
    error: &anyhow::Error,
) -> Vec<(Location, String)> {
    if let Some(refusal) = error.downcast_ref::<DefinitionError>() {
        let issues = refusal.issues.iter();
        return issues
            .map(|issue| (entry.key(&issue.location), issue.message.clone()))
            .collect();
    }
    let message = format!(
        "{chain_error}",
        chain_error = drasi_contracts::ErrorChain(error)
    );
    let at = setting_location(&entry.key("config"), authored, &message);
    vec![(at, message)]
}

/// The place of the setting a plugin's message names ("configuration field
/// X"), when the author wrote it; otherwise the `config` block.
fn setting_location(
    config: &Location,
    authored: &super::super::PluginConfig,
    message: &str,
) -> Location {
    let named = message
        .split("configuration field ")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .map(|token| token.trim_end_matches([',', ';', ':', ')', '.']))
        .or_else(|| {
            let start = message.rfind('(')?;
            message[start + 1..].strip_suffix(')')
        });
    match named {
        Some(token) => {
            let first = token.split(['.', '[']).next().unwrap_or_default();
            if authored.contains_key(first) || message.contains("missing configuration field") {
                config.key(token)
            } else {
                config.clone()
            }
        }
        None => config.clone(),
    }
}

/// The JSON type a top-level configuration field declares.
pub(super) fn json_type(value_type: g::ConfigurationType) -> Option<&'static str> {
    match value_type {
        g::ConfigurationType::Boolean => Some("boolean"),
        g::ConfigurationType::Integer => Some("integer"),
        g::ConfigurationType::String => Some("string"),
        g::ConfigurationType::Object => Some("object"),
        g::ConfigurationType::Array => Some("array"),
        g::ConfigurationType::Json => None,
    }
}
