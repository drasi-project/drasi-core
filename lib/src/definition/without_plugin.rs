// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The connections of a component whose plugin is not installed.
//!
//! A change of another part has no fault for such a component
//! (`lib/spec/rules/computation-graph.md`, T1 and T2), and the compiler cannot compile its
//! entry again. So its inputs are matched against the graph from what the graph has
//! accepted: its entry as it was written, and the ports of its accepted description. An
//! input with a producer that has the port is connected, and any other input waits. The
//! compiler matches the component again when its plugin is back.

use std::collections::BTreeSet;

use drasi_contracts::{FlowSettings, StartsFrom};

use super::{
    compile::{data_port, only_data_port, only_port, CompileContext},
    export_component, BootstrapEntry, ComponentEntry, ComponentExport, InputEntry,
};
use crate::graph::{self as g};
use crate::management::{authored_input, AwaitedInput, Awaiting, DesiredInstance, InputField};

/// Whether no component type of `context` builds `component`.
pub(super) fn has_no_plugin(context: &CompileContext<'_>, component: &g::DesiredComponent) -> bool {
    match &component.construction {
        g::ComponentConstruction::Factory(specification) => context
            .component_types
            .get(&specification.implementation)
            .is_none(),
        g::ComponentConstruction::External { .. } => false,
    }
}

/// Matches the inputs and the bootstrap provider of each component of `desired` whose
/// plugin is not installed. `before` is the graph as it was accepted before the change.
pub(crate) fn connect_without_plugins(
    desired: &mut DesiredInstance,
    before: &DesiredInstance,
    context: &CompileContext<'_>,
) {
    let components = before.topology.components.iter();
    let absent = components.filter(|component| has_no_plugin(context, component));
    for component in absent {
        let id = component.descriptor.id();
        let stays = find(desired, id).is_some();
        let entry = export_component(before, context, id);
        let (true, Ok(ComponentExport::Entry(entry))) = (stays, entry) else {
            continue;
        };
        let reader = Reader {
            before,
            desired,
            component,
        };
        if let Some(matched) = reader.matched(&entry) {
            matched.put(desired, id);
        }
    }
}

fn find<'a>(desired: &'a DesiredInstance, id: &g::ComponentId) -> Option<&'a g::DesiredComponent> {
    let mut components = desired.topology.components.iter();
    components.find(|component| component.descriptor.id() == id)
}

/// The declared component with this name.
fn named<'a>(desired: &'a DesiredInstance, name: &str) -> Option<&'a g::DesiredComponent> {
    let mut components = desired.topology.components.iter();
    components.find(|component| {
        component.name.as_str() == name
            && desired
                .configuration
                .origin(component.descriptor.id())
                .is_none()
    })
}

/// What the entry of a component comes to in the graph as the change leaves it.
struct Matched {
    relationships: Vec<g::DesiredRelationship>,
    /// The connections of the inputs, in the order of the entry.
    order: Vec<g::EdgeDefinition>,
    /// The new connections whose input chooses its port.
    chosen: Vec<g::EdgeDefinition>,
    awaiting: Awaiting,
    starts_from: StartsFrom,
}

impl Matched {
    fn put(self, desired: &mut DesiredInstance, id: &g::ComponentId) {
        let relationships = &mut desired.topology.relationships;
        relationships.retain(|relationship| &relationship.definition.to.component != id);
        relationships.extend(self.relationships);
        let mut components = desired.topology.components.iter_mut();
        let component = components.find(|component| component.descriptor.id() == id);
        if let Some(component) = component {
            let flow = FlowSettings {
                starts_from: self.starts_from,
                ..component.descriptor.flow().clone()
            };
            component.descriptor = component.descriptor.clone().with_flow(flow);
            if let g::ComponentConstruction::Factory(specification) = &mut component.construction {
                specification.descriptor = component.descriptor.clone();
            }
        }
        let records = &mut desired.configuration.components;
        let record = records.entry(id.clone()).or_default();
        record
            .authored_inputs
            .retain(|input| self.order.contains(&input.edge));
        let chosen = self.chosen.iter();
        let chosen = chosen.map(|edge| authored_input(edge, InputField::ToPort));
        record.authored_inputs.extend(chosen);
        record.inputs = match self.order.len() {
            0 | 1 => Vec::new(),
            _ => self.order,
        };
        record.awaiting = self.awaiting;
        if record.is_empty() {
            records.remove(id);
        }
    }
}

/// One component whose plugin is not installed.
struct Reader<'a> {
    before: &'a DesiredInstance,
    desired: &'a DesiredInstance,
    component: &'a g::DesiredComponent,
}

impl Reader<'_> {
    /// None when a connection of the component is not its own: a bridge between two
    /// isolation groups carries it.
    fn matched(&self, entry: &ComponentEntry) -> Option<Matched> {
        let id = self.component.descriptor.id();
        let edges = self.before.topology.relationships.iter();
        let edges: Vec<_> = edges
            .filter(|it| &it.definition.to.component == id)
            .collect();
        let generated = |edge: &g::DesiredRelationship| {
            let from = &edge.definition.from.component;
            self.before.configuration.origin(from).is_some()
        };
        if edges.iter().any(|edge| generated(edge)) {
            return None;
        }
        let record = self.before.configuration.components.get(id);
        let awaiting = record.map(|record| record.awaiting.clone());
        let awaiting = awaiting.unwrap_or_default();
        let mut matched = Matched {
            relationships: Vec::new(),
            order: Vec::new(),
            chosen: Vec::new(),
            awaiting: Awaiting::default(),
            starts_from: self.component.descriptor.flow().starts_from.clone(),
        };
        for (position, input) in entry.inputs.iter().enumerate() {
            let mut waited = awaiting.inputs.iter();
            let waited = waited.find(|waited| waited.position == position);
            let waited = waited.and_then(|waited| waited.producer.as_ref());
            self.input(entry, position, input, waited, &edges, &mut matched);
        }
        if let Some(BootstrapEntry::Provider(provider)) = &entry.bootstrap {
            let known = edges.iter().find(|edge| self.is_bootstrap(edge));
            let supplier = known
                .and_then(|edge| find(self.desired, &edge.definition.from.component))
                .or_else(|| named(self.desired, &provider.provider))
                .filter(|supplier| supplier.role == g::ComponentRole::BootstrapProvider);
            let edge = supplier.and_then(|supplier| self.bootstrap(supplier));
            matched.starts_from = StartsFrom::Provider(None);
            match edge {
                Some(edge) => {
                    matched.starts_from = StartsFrom::Provider(Some(edge.from.component.clone()));
                    matched.relationships.push(g::DesiredRelationship {
                        definition: edge,
                        policy: g::RelationshipPolicy::default(),
                    });
                }
                None => matched.awaiting.bootstrap = Some(provider.clone()),
            }
        }
        Some(matched)
    }

    fn is_bootstrap(&self, edge: &g::DesiredRelationship) -> bool {
        find(self.before, &edge.definition.from.component)
            .is_some_and(|from| from.role == g::ComponentRole::BootstrapProvider)
    }

    fn bootstrap(&self, supplier: &g::DesiredComponent) -> Option<g::EdgeDefinition> {
        let (from, to) = (&supplier.descriptor, &self.component.descriptor);
        let kind = g::PortKind::Bootstrap;
        let output = only_port(from.ports(), g::PortDirection::Output, kind)?;
        let input = only_port(to.ports(), g::PortDirection::Input, kind)?;
        Some(g::EdgeDefinition::new(
            g::Endpoint::new(from.id().clone(), output),
            g::Endpoint::new(to.id().clone(), input),
        ))
    }

    /// Connects the input, or leaves it waiting. `waited` is the producer that it waits at
    /// for a port.
    fn input(
        &self,
        entry: &ComponentEntry,
        position: usize,
        input: &InputEntry,
        waited: Option<&g::ComponentId>,
        edges: &[&g::DesiredRelationship],
        matched: &mut Matched,
    ) {
        let settings = input.settings();
        let read = named(self.before, &settings.from).map(|producer| producer.descriptor.id());
        let read = waited.or(read);
        // Another input of the same producer names its port.
        let of_another = |port: &g::PortId| {
            let mut others = entry.inputs.iter().map(InputEntry::settings);
            others.any(|other| {
                other.from == settings.from && other.port.as_deref() == Some(port.as_str())
            })
        };
        let now = edges.iter().find(|edge| {
            let from = &edge.definition.from;
            read == Some(&from.component)
                && match &settings.port {
                    Some(port) => from.port.as_str() == port,
                    None => !of_another(&from.port),
                }
        });
        let producer = read
            .and_then(|id| find(self.desired, id))
            .or_else(|| named(self.desired, &settings.from));
        let edge = producer.and_then(|producer| {
            let port = settings.port.as_deref();
            let port = port.or(now.map(|edge| edge.definition.from.port.as_str()));
            let port = self.out_port(producer, port)?;
            let from = g::Endpoint::new(producer.descriptor.id().clone(), port);
            let to = match now {
                Some(edge) => edge.definition.to.clone(),
                None => self.in_port(&settings)?,
            };
            let taken = matched
                .order
                .iter()
                .any(|it| it.from == from || it.to == to);
            (!taken).then(|| g::EdgeDefinition::new(from, to))
        });
        let Some(edge) = edge else {
            let mut settings = settings.clone();
            if let Some(producer) = producer {
                // The component was built for what this port carries.
                let port = now.map(|edge| edge.definition.from.port.to_string());
                settings.port = settings.port.or(port);
                settings.from = producer.descriptor.id().to_string();
            }
            matched.awaiting.inputs.push(AwaitedInput {
                position,
                entry: super::compile::input_entry(settings),
                producer: producer.map(|producer| producer.descriptor.id().clone()),
            });
            return;
        };
        let same = now.filter(|now| now.definition == edge);
        if same.is_none()
            && settings
                .to_port
                .as_ref()
                .is_some_and(|to| *to != settings.from)
        {
            matched.chosen.push(edge.clone());
        }
        matched.order.push(edge.clone());
        matched.relationships.push(match same {
            Some(relationship) => (*relationship).clone(),
            None => self.relationship(edge),
        });
    }

    fn out_port(&self, producer: &g::DesiredComponent, port: Option<&str>) -> Option<g::PortId> {
        let gives = [g::ComponentRole::Source, g::ComponentRole::ContinuousModel];
        let group = |id| self.desired.configuration.isolation(id);
        let id = producer.descriptor.id();
        if !gives.contains(&producer.role) || group(id) != group(self.component.descriptor.id()) {
            return None;
        }
        let ports = producer.descriptor.ports();
        if let Some(port) = port {
            return data_port(ports, g::PortDirection::Output, port);
        }
        only_data_port(ports, g::PortDirection::Output).ok()
    }

    /// `toPort`, or the one IN port of the component, or the one with the name of the
    /// producer.
    fn in_port(&self, settings: &super::InputSettings) -> Option<g::Endpoint> {
        let descriptor = &self.component.descriptor;
        let (ports, input) = (descriptor.ports(), g::PortDirection::Input);
        let port = match &settings.to_port {
            Some(port) => data_port(ports, input, port),
            None => only_port(ports, input, g::PortKind::Data)
                .or_else(|| data_port(ports, input, &settings.from)),
        };
        Some(g::Endpoint::new(descriptor.id().clone(), port?))
    }

    /// A new connection, with the policy that the compiler gives it.
    fn relationship(&self, edge: g::EdgeDefinition) -> g::DesiredRelationship {
        let requested = self.component.descriptor.flow().starts_from == StartsFrom::Inputs;
        g::DesiredRelationship {
            definition: edge,
            policy: super::compile::policy(requested),
        }
    }
}

/// The names of the components of `components` whose plugin is not installed.
pub(crate) fn without_plugin(
    desired: &DesiredInstance,
    context: &CompileContext<'_>,
) -> BTreeSet<g::ComponentId> {
    let components = desired.topology.components.iter();
    let absent = components.filter(|component| has_no_plugin(context, component));
    absent
        .map(|component| component.descriptor.id().clone())
        .collect()
}
