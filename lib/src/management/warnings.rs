// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a user should know of a change that is allowed and holds nothing back.

use std::{collections::BTreeMap, fmt};

use drasi_contracts::{
    contract::{
        graph_side::{ReadInPort, ReadOutPort, ReadPorts},
        Need, Ports, Schema,
    },
    ComponentId, StartsFrom,
};

use crate::{
    definition::ResourceRole,
    graph::{ComponentConstruction, ComponentRole, DesiredComponent, ResourceHandle, ResourceId},
    management::DesiredInstance,
};

/// Something in a definition that works, and is probably not what its author wants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warning {
    /// The name of the component.
    pub component: String,
    /// What is probably wrong.
    pub concern: Concern,
}

/// What a [`Warning`] is about.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Concern {
    /// The component starts from a bootstrap provider and keeps no state, so nothing
    /// is there of this data after the start.
    KeepsNoState {
        /// The bootstrap provider.
        provider: String,
    },
    /// The component starts from the present state of its inputs, and this one gives
    /// none (B2).
    StartsEmpty {
        /// The sender.
        from: String,
    },
    /// The component asks for a label that the schema of its sender does not have.
    NoSuchLabel {
        /// The input port of the component.
        port: String,
        /// The label.
        label: String,
        /// The sender and its output port, such as `orders/out`.
        from: String,
    },
    /// The component needs something of its store, and it is not known now whether the
    /// store gives that: its plugin opens it only when the graph builds the component. If
    /// the store does not, the component then waits, and the list of what needs fixing says
    /// so.
    NotKnownYet {
        /// The store.
        store: String,
        /// What the component needs: [`Need::Archive`] or [`Need::StateStore`].
        need: Need,
    },
    /// The graph is a logged one, and it is not known now whether its store can keep the log,
    /// for the same reason. If it cannot, every component of the graph waits.
    LogNotKnownYet {
        /// The store.
        store: String,
    },
}

impl fmt::Display for Warning {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let component = &self.component;
        match &self.concern {
            Concern::KeepsNoState { provider } => write!(
                formatter,
                "`{component}` starts from `{provider}` and keeps no state: a component \
                 that reads `{component}` later gets nothing of this data"
            ),
            Concern::StartsEmpty { from } => {
                write!(formatter, "`{component}` starts empty from `{from}`")
            }
            Concern::NoSuchLabel { port, label, from } => write!(
                formatter,
                "`{component}` asks for `{label}` at `{port}`, and the schema of `{from}` \
                 has no `{label}`"
            ),
            Concern::NotKnownYet { store, need } => {
                let (needs, whether) = match need {
                    Need::Archive => ("a store that keeps an archive", "keeps one"),
                    _ => ("a store on disk", "is on disk"),
                };
                write!(
                    formatter,
                    "`{component}` needs {needs}, and whether store `{store}` {whether} is not \
                     known before its plugin has opened it"
                )
            }
            Concern::LogNotKnownYet { store } => write!(
                formatter,
                "`{component}` is in a logged graph, and whether store `{store}` can keep the \
                 log is not known before its plugin has opened it"
            ),
        }
    }
}

/// What `component` needs of a store in `desired` that is not one of the `known`: its own, or
/// the one of the log in a logged graph.
fn not_known(
    desired: &DesiredInstance,
    component: &DesiredComponent,
    ports: &Ports,
    known: &BTreeMap<ResourceId, ResourceHandle>,
) -> Vec<Concern> {
    let ComponentConstruction::Factory(specification) = &component.construction else {
        return Vec::new();
    };
    let log = desired.topology.log.as_ref();
    let bound = specification.dependencies.values().flatten();
    let bound = bound.chain(log.map(|log| &log.store));
    let bound: Vec<_> = bound.filter(|store| !known.contains_key(*store)).collect();
    let stores = desired.providers.iter().filter(|it| {
        it.role == ResourceRole::StateStore
            && super::provider_resource(it.role, &it.name).is_some_and(|id| bound.contains(&&id))
    });
    let needs = [Need::Archive, Need::StateStore].into_iter();
    // The log has the state of each component.
    let needs = needs.filter(|need| log.is_none() || *need != Need::StateStore);
    let needs = needs.filter(|need| ports.needed().contains(need));
    let needs: Vec<_> = needs.collect();
    let concerns = stores.flat_map(|store| {
        let store = store.name.clone();
        let of_the_log = log.map(|_| Concern::LogNotKnownYet {
            store: store.clone(),
        });
        let of_the_component = needs.iter().map(move |need| Concern::NotKnownYet {
            store: store.clone(),
            need: *need,
        });
        of_the_log.into_iter().chain(of_the_component)
    });
    concerns.collect()
}

/// The warnings of `desired`, by the names of the components. `ports` has the ports of each
/// component of the contract, and `known` the stores of which it is known what they give.
pub(crate) fn warnings(
    desired: &DesiredInstance,
    ports: &BTreeMap<ComponentId, Ports>,
    known: &BTreeMap<ResourceId, ResourceHandle>,
) -> Vec<Warning> {
    let components = &desired.topology.components;
    let named: BTreeMap<&ComponentId, &DesiredComponent> = components
        .iter()
        .map(|component| (component.descriptor.id(), component))
        .collect();
    let mut warnings = Vec::new();
    for component in components {
        let id = component.descriptor.id();
        let Some(own) = ports.get(id) else {
            continue;
        };
        let mut warn = |concern| {
            let component = component.name.to_string();
            warnings.push(Warning { component, concern });
        };
        for concern in not_known(desired, component, own, known) {
            warn(concern);
        }
        let provider = match &component.descriptor.flow().starts_from {
            StartsFrom::Provider(Some(provider)) => named.get(provider),
            _ => None,
        };
        // A model without a present state keeps none that a reader could ask for (B2).
        let keeps = own.out_ports().iter().any(ReadOutPort::gives_state);
        if let (Some(provider), ComponentRole::ContinuousModel, false) =
            (provider, component.role, keeps)
        {
            let provider = provider.name.to_string();
            warn(Concern::KeepsNoState { provider });
        }

        let edges = desired.topology.relationships.iter();
        let edges = edges.map(|relationship| &relationship.definition);
        let edges: Vec<_> = edges.filter(|edge| &edge.to.component == id).collect();
        let senders = edges.iter().filter_map(|edge| {
            let sender = ports.get(&edge.from.component)?.out_ports().iter();
            let mut sender = sender.filter(|port| port.name() == edge.from.port.as_str());
            Some((*edge, sender.next()?))
        });
        let senders: Vec<_> = senders.collect();
        let inputs: Vec<_> = senders
            .iter()
            .map(|(edge, _)| edge.to.port.as_str())
            .collect();
        // Ports that do not fit are a problem of the build, which says it.
        let in_ports = own.in_ports_for(&inputs).unwrap_or_default();
        let from_inputs = component.descriptor.flow().starts_from == StartsFrom::Inputs;
        for (edge, sender) in senders {
            if let (true, false, Some(from)) = (
                from_inputs,
                sender.gives_state(),
                named.get(&edge.from.component),
            ) {
                let from = from.name.to_string();
                warn(Concern::StartsEmpty { from });
            }
            let schemas = sender.schemas();
            let in_port = in_ports
                .iter()
                .find(|port| port.name() == edge.to.port.as_str());
            let (Some(in_port), Some(from), false) =
                (in_port, named.get(&edge.from.component), schemas.is_empty())
            else {
                continue;
            };
            let has = |label: &str| {
                schemas.iter().any(|schema| match schema {
                    Schema::Node(node) => node.label == label,
                    Schema::Relation(relation) => relation.label == label,
                    Schema::Row(row) => row.label == label,
                })
            };
            for label in in_port.wanted_labels().iter().filter(|label| !has(label)) {
                warn(Concern::NoSuchLabel {
                    port: in_port.name().to_owned(),
                    label: label.clone(),
                    from: format!("{}/{}", from.name, sender.name()),
                });
            }
        }
    }
    warnings.sort_by_cached_key(|warning| (warning.component.clone(), warning.to_string()));
    warnings
}
