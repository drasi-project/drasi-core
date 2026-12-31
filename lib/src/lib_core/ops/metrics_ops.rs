// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the graph counts at the ports of a component (S4, S7), for
//! [`DrasiLib::component_metrics`] and [`DrasiLib::progress_metrics`].

use std::collections::BTreeMap;

use drasi_contracts::definition::InputEntry;
use drasi_graph_runner::{ComponentPorts, InPortNow};

use crate::error::Result;
use crate::graph::runtime::Runtime;
use crate::graph::{EdgeDefinition, GraphRegistrySnapshot, NodeSnapshot, PortDirection};
use crate::lib_core::DrasiLib;
use crate::management::AwaitedInput;
use crate::status::{ComponentMetrics, InputMetrics, OutputMetrics};
use crate::{ComponentId, ComponentRole};

/// The inputs that have no connection yet, by the component that declares them.
type WaitingInputs = BTreeMap<ComponentId, Vec<AwaitedInput>>;

impl DrasiLib {
    /// The inputs of the accepted definition whose sender, or whose OUT port there, is not
    /// in the graph. Empty when the configuration cannot be read.
    fn waiting_inputs(&self) -> WaitingInputs {
        let Ok(configuration) = self.configuration() else {
            return WaitingInputs::new();
        };
        let records = configuration.desired.configuration.components.into_iter();
        let waiting = records.map(|(id, record)| (id, record.awaiting.inputs));
        waiting.filter(|(_, inputs)| !inputs.is_empty()).collect()
    }

    /// The counts of each public component that `wanted` accepts.
    pub(crate) fn metrics(
        &self,
        wanted: impl Fn(&NodeSnapshot) -> bool,
    ) -> Result<Vec<ComponentMetrics>> {
        self.ready()?;
        let publication = self.graph_runtime.control()?.registry_snapshot();
        let waiting = self.waiting_inputs();
        let desired = &publication.desired;
        let nodes = desired
            .nodes
            .iter()
            .filter(|node| wanted(node) && Runtime::public_role(node).is_some());
        Ok(nodes
            .map(|node| metrics(&publication, &waiting, node))
            .collect())
    }
}

/// The counts of one component.
fn metrics(
    publication: &GraphRegistrySnapshot,
    waiting: &WaitingInputs,
    node: &NodeSnapshot,
) -> ComponentMetrics {
    let id = node.descriptor.id();
    let ports = publication.flow.ports_of(id).unwrap_or_default();
    let mut inputs = connected(publication, id, &ports);
    for input in waiting.get(id).into_iter().flatten() {
        let input = unconnected(publication, node, &inputs, input);
        // While a change is carried out, the graph can still have the connection.
        if inputs.iter().all(|other| other.name != input.name) {
            inputs.push(input);
        }
    }
    inputs.sort_by(|a, b| a.name.cmp(&b.name));
    let outputs = ports.outputs.into_iter().map(|port| OutputMetrics {
        name: port.name,
        sent: port.sent,
        held: port.held,
        size: port.size,
        readers: port.readers,
    });
    ComponentMetrics {
        id: id.clone(),
        name: node.name.to_string(),
        inputs,
        outputs: outputs.collect(),
    }
}

/// The inputs that the graph connects, also those of a component that is not built.
fn connected(
    publication: &GraphRegistrySnapshot,
    id: &ComponentId,
    ports: &ComponentPorts,
) -> Vec<InputMetrics> {
    let desired = &publication.desired;
    let edges = desired.edges.iter().map(|edge| &edge.definition);
    let unbound = desired.unbound_relationships.iter();
    let edges = edges.chain(unbound.map(|edge| &edge.definition));
    let edges = edges.filter(|edge| &edge.to.component == id);
    let input = |edge: &EdgeDefinition| {
        let mut nodes = desired.nodes.iter();
        let sender = nodes.find(|node| node.descriptor.id() == &edge.from.component)?;
        // A provider is no sender (A10).
        if sender.role == ComponentRole::BootstrapProvider {
            return None;
        }
        let is_it = |port: &&InPortNow| {
            port.input.sender == edge.from.component
                && port.input.out_port == edge.from.port.as_str()
                && port.input.in_port == edge.to.port.as_str()
        };
        Some(InputMetrics {
            name: edge.to.port.to_string(),
            from: sender.name.to_string(),
            from_port: Some(edge.from.port.to_string()),
            position: ports.inputs.iter().find(is_it).and_then(|it| it.position),
        })
    };
    edges.filter_map(input).collect()
}

/// An input that waits for its sender, or for the OUT port that it names there.
fn unconnected(
    publication: &GraphRegistrySnapshot,
    node: &NodeSnapshot,
    others: &[InputMetrics],
    input: &AwaitedInput,
) -> InputMetrics {
    let mut nodes = publication.desired.nodes.iter();
    let sender = input.producer.as_ref();
    let sender = sender.and_then(|id| nodes.find(|node| node.descriptor.id() == id));
    // With no such component, this is the name that `needs_fixing` has too.
    let from = sender.map_or(input.entry.from(), |node| node.name.as_str());
    InputMetrics {
        name: in_port(node, others, &input.entry, from),
        from: from.to_owned(),
        from_port: input.entry.settings().port,
        position: None,
    }
}

/// The IN port of an input without a connection: the one that it names, or the one that
/// has the name of its sender, or else the one that no other input feeds.
fn in_port(node: &NodeSnapshot, others: &[InputMetrics], entry: &InputEntry, from: &str) -> String {
    if let Some(port) = entry.settings().to_port {
        return port;
    }
    let ports = node.descriptor.ports().iter();
    let ports =
        ports.filter(|port| port.direction() == PortDirection::Input && port.kind().is_data());
    let ports: Vec<_> = ports.map(|port| port.id().as_str()).collect();
    let of_sender = |port: &&&str| **port == from;
    let is_free = |port: &&&str| others.iter().all(|other| other.name != **port);
    let port = ports.iter().find(of_sender);
    let port = port.or_else(|| ports.iter().find(is_free));
    // The ports of a kind that no plugin provides are not known.
    port.map_or("in", |port| *port).to_owned()
}
