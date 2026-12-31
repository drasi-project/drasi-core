// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The graph as one picture ([`crate::DrasiLib::graph`]): the accepted definition joined
//! with one publication of the running graph (`lib/spec/rules/computation-graph.md`, K1).

use std::collections::{BTreeMap, BTreeSet};

use drasi_contracts::contract::graph_side::{ReadOutPort, ReadPorts};
use drasi_contracts::contract::Schemas;

use super::state::graph_state;
use crate::definition::{
    default_store, error::Location, InputEntry, PortSchemaEntry, ResourceRole, RoleSection,
    MEMORY_STATE_STORE_KIND, MEMORY_STORE, NO_IDENTITY,
};
use crate::graph::{
    AwaitedPart, ComponentConstruction, ComponentId, ComponentSpecification, ComponentTypeRegistry,
    ConfigurationValue, DesiredComponent, GraphRegistrySnapshot, LifecycleState, ObservedComponent,
    ResourceId,
};
use crate::management::{
    awaited_parts, provider_resource, scope_role, AwaitedInput, ComponentRecord, DesiredInstance,
    IdentityBinding,
};
use crate::status::{
    Cause, Connection, ConnectionState, Graph, GraphComponent, Port, PortDirection, Problem,
    Resource, Slot,
};

/// The picture of `desired`, the accepted configuration, while the graph runs as
/// `publication` says.
pub(super) fn picture(
    desired: &DesiredInstance,
    publication: &GraphRegistrySnapshot,
    component_types: &ComponentTypeRegistry,
) -> Graph {
    let picture = Picture::of(desired, publication, component_types);
    let mut components: Vec<_> = picture
        .declared
        .values()
        .map(|component| picture.component(component))
        .collect();
    components.sort_by(|a, b| a.name.cmp(&b.name));
    let resources = picture.resources(&components);
    Graph {
        connections: picture.connections(),
        components,
        resources,
    }
}

/// The schema of each OUT port that declares one, for the component `name`. `None` when the
/// definition has no such component.
pub(super) fn schemas(
    desired: &DesiredInstance,
    publication: &GraphRegistrySnapshot,
    component_types: &ComponentTypeRegistry,
    name: &str,
) -> Option<BTreeMap<String, PortSchemaEntry>> {
    let picture = Picture::of(desired, publication, component_types);
    let mut declared = picture.declared.values();
    let component = declared.find(|component| component.name.as_str() == name)?;
    let ports = picture.ports(component).into_iter();
    Some(
        ports
            .filter_map(|port| Some((port.name, port.schema?)))
            .collect(),
    )
}

struct Picture<'a> {
    desired: &'a DesiredInstance,
    publication: &'a GraphRegistrySnapshot,
    component_types: &'a ComponentTypeRegistry,
    /// The components that the definition declares.
    declared: BTreeMap<&'a ComponentId, &'a DesiredComponent>,
}

fn specification(component: &DesiredComponent) -> Option<&ComponentSpecification> {
    match &component.construction {
        ComponentConstruction::Factory(specification) => Some(specification),
        ComponentConstruction::External { .. } => None,
    }
}

impl<'a> Picture<'a> {
    fn of(
        desired: &'a DesiredInstance,
        publication: &'a GraphRegistrySnapshot,
        component_types: &'a ComponentTypeRegistry,
    ) -> Self {
        Self {
            desired,
            publication,
            component_types,
            // What DrasiLib makes for a component is a part of that component.
            declared: desired
                .topology
                .components
                .iter()
                .filter(|component| {
                    let id = component.descriptor.id();
                    desired.configuration.origin(id).is_none()
                })
                .map(|component| (component.descriptor.id(), component))
                .collect(),
        }
    }

    fn record(&self, id: &ComponentId) -> Option<&ComponentRecord> {
        self.desired.configuration.components.get(id)
    }

    fn component(&self, component: &DesiredComponent) -> GraphComponent {
        let id = component.descriptor.id();
        let observed = self.publication.observed.components.get(id);
        GraphComponent {
            id: id.clone(),
            name: component.name.to_string(),
            role: component.role,
            kind: specification(component).map(|it| it.implementation.name.to_string()),
            state: observed.map_or(LifecycleState::Pending, ObservedComponent::state),
            ports: self.ports(component),
            slots: self.slots(component),
        }
    }

    fn ports(&self, component: &DesiredComponent) -> Vec<Port> {
        let declared = specification(component).and_then(|specification| {
            let component_type = self.component_types.get(&specification.implementation)?;
            component_type.ports(specification).ok()
        });
        let schema = |name: &str| match &declared {
            Some(ports) => {
                let port = ports.out_ports().iter().find(|port| port.name() == name)?;
                let schemas: Schemas = port.schemas().iter().cloned().collect();
                (!schemas.as_slice().is_empty()).then(|| PortSchemaEntry::from(schemas))
            }
            // Without the plugin, only the definition says it.
            None => {
                let mut written = component.descriptor.flow().schemas.iter();
                let (_, schema) = written.find(|(port, _)| port.as_str() == name)?;
                Some(schema.clone())
            }
        };
        let ports = component.descriptor.ports().iter();
        ports
            .map(|port| {
                let out = port.direction() == PortDirection::Output && port.kind().is_data();
                Port {
                    name: port.id().to_string(),
                    direction: port.direction(),
                    kind: port.kind(),
                    schema: out.then(|| schema(port.id().as_str())).flatten(),
                }
            })
            .collect()
    }

    fn slots(&self, component: &DesiredComponent) -> Vec<Slot> {
        let Some(specification) = specification(component) else {
            return Vec::new();
        };
        let bindings = self.record(component.descriptor.id());
        let bindings = bindings.map(|record| &record.bindings);
        let component_type = self.component_types.get(&specification.implementation);
        let uses = |slot: &str| {
            component_type
                .is_some_and(|component_type| component_type.uses_slot(specification, slot))
        };
        let defaults = self.desired.defaults.as_ref();
        let mut slots = Vec::new();

        // A component of a logged graph has no store of its own: its data is in the log.
        let is_logged = self.desired.topology.log.is_some();
        let named = bindings.and_then(|bindings| bindings.state_store.clone());
        if !is_logged && (named.is_some() || uses("state")) {
            let store =
                named.unwrap_or_else(|| default_store(defaults, RoleSection::of(component.role)));
            slots.push(Slot {
                name: "stateStore".to_owned(),
                role: ResourceRole::StateStore,
                resource: Some(store),
            });
        }
        let named = bindings.and_then(|bindings| bindings.identity.as_ref());
        if named.is_some() || uses("identity") {
            slots.push(Slot {
                name: "identity".to_owned(),
                role: ResourceRole::IdentityProvider,
                resource: match named {
                    Some(IdentityBinding::Provider(name)) => Some(name.clone()),
                    Some(IdentityBinding::None) => None,
                    None => defaults
                        .and_then(|defaults| defaults.identity.clone())
                        .filter(|name| name != NO_IDENTITY),
                },
            });
        }
        let settings = Location::root().key("config");
        for (key, value) in &specification.configuration {
            secrets(&settings.key(key), value, &mut slots);
        }
        slots.sort_by(|a, b| a.name.cmp(&b.name));
        slots
    }

    fn resources(&self, components: &[GraphComponent]) -> Vec<Resource> {
        let mut used_by: BTreeMap<ResourceId, BTreeSet<String>> = BTreeMap::new();
        let mut uses = |resource: ResourceId, user: &str| {
            let users = used_by.entry(resource).or_default();
            users.insert(user.to_owned());
        };
        for component in components {
            for slot in &component.slots {
                let resource = slot.resource.as_ref();
                let resource = resource.and_then(|name| provider_resource(slot.role, name));
                if let Some(resource) = resource {
                    uses(resource, &component.name);
                }
            }
        }
        if let Some(log) = &self.desired.topology.log {
            for component in components {
                uses(log.store.clone(), &component.name);
            }
        }
        let under = &self.desired.topology.resource_dependencies;
        for provider in &self.desired.providers {
            let own = provider_resource(provider.role, &provider.name);
            let read = own.and_then(|own| under.get(&own));
            for resource in read.into_iter().flat_map(BTreeMap::keys) {
                uses(resource.clone(), &provider.name);
            }
        }
        let mut users = |role, name: &str| -> Vec<String> {
            let users = provider_resource(role, name).and_then(|it| used_by.remove(&it));
            users.into_iter().flatten().collect()
        };
        let mut resources: Vec<_> = self
            .desired
            .providers
            .iter()
            .map(|provider| Resource {
                name: provider.name.clone(),
                role: provider.role,
                kind: provider.kind.clone(),
                used_by: users(provider.role, &provider.name),
            })
            .collect();
        let in_memory = users(ResourceRole::StateStore, MEMORY_STORE);
        if !in_memory.is_empty() {
            resources.push(Resource {
                name: MEMORY_STORE.to_owned(),
                role: ResourceRole::StateStore,
                kind: MEMORY_STATE_STORE_KIND.to_owned(),
                used_by: in_memory,
            });
        }
        resources.sort_by(|a, b| a.name.cmp(&b.name));
        resources
    }

    fn connections(&self) -> Vec<Connection> {
        let causes = graph_state(self.publication).needs_fixing;
        let mut connections = self.made(&causes);
        let parts = awaited_parts(self.desired);
        for (id, component) in &self.declared {
            let Some(record) = self.record(id) else {
                continue;
            };
            let parts: Vec<_> = parts.get(id).into_iter().flatten().collect();
            for input in &record.awaiting.inputs {
                connections.extend(self.waiting(component, input, &parts));
            }
            if let Some(provider) = &record.awaiting.bootstrap {
                let mut ports = component.descriptor.ports().iter();
                let port = ports.find(|port| {
                    port.direction() == PortDirection::Input && !port.kind().is_data()
                });
                connections.push(Connection {
                    from: provider.provider.clone(),
                    from_port: None,
                    to: component.name.to_string(),
                    to_port: port.map(|port| port.id().to_string()),
                    state: ConnectionState::Waits(Problem::NotInGraph),
                });
            }
        }
        let key = |it: &Connection| {
            let to = (it.to.clone(), it.to_port.clone());
            (to, it.from.clone(), it.from_port.clone())
        };
        connections.sort_by_cached_key(key);
        connections
    }

    /// The connections whose two components are in the graph. One waits when the graph found
    /// that its two ports do not fit.
    fn made(&self, causes: &[Cause]) -> Vec<Connection> {
        let edges = self.desired.topology.relationships.iter();
        edges
            .filter_map(|edge| {
                let (from, to) = (&edge.definition.from, &edge.definition.to);
                let reader = self.declared.get(&to.component)?;
                let producer = self.declared.get(&from.component)?.name.to_string();
                let port = from.port.to_string();
                let problem = causes.iter().find(|cause| {
                    cause.component == reader.name.as_str()
                        && matches!(
                            &cause.problem,
                            Problem::DoesNotFit { producer: of, port: Some(at), .. }
                                if *of == producer && *at == port
                        )
                });
                Some(Connection {
                    from: producer,
                    from_port: Some(port),
                    to: reader.name.to_string(),
                    to_port: Some(to.port.to_string()),
                    state: problem.map_or(ConnectionState::Connected, |cause| {
                        ConnectionState::Waits(cause.problem.clone())
                    }),
                })
            })
            .collect()
    }

    /// The connection of an input that waits. `parts` are what its component waits for.
    fn waiting(
        &self,
        reader: &DesiredComponent,
        input: &AwaitedInput,
        parts: &[&AwaitedPart],
    ) -> Option<Connection> {
        let producer = match &input.producer {
            Some(id) => Some(*self.declared.get(id)?),
            None => None,
        };
        let from = match producer {
            Some(producer) => producer.name.as_str(),
            None => input.entry.from(),
        };
        let from_port = input.entry.settings().port;
        let problem = match producer {
            None => Problem::NotInGraph,
            Some(producer) => Problem::DoesNotFit {
                producer: from.to_owned(),
                port: from_port.clone(),
                cause: parts.iter().find_map(|part| match part {
                    AwaitedPart::Port {
                        producer: of,
                        port,
                        reason,
                    } if of == producer.descriptor.id() && *port == from_port => {
                        Some(reason.clone())
                    }
                    _ => None,
                })?,
            },
        };
        Some(Connection {
            to: reader.name.to_string(),
            to_port: in_port(reader, &input.entry, from),
            from: from.to_owned(),
            from_port,
            state: ConnectionState::Waits(problem),
        })
    }
}

/// The IN port that a waiting input goes to: the one that it names, the one with the name of
/// its producer, or the only one.
fn in_port(reader: &DesiredComponent, entry: &InputEntry, from: &str) -> Option<String> {
    if let InputEntry::Map(settings) = entry {
        if settings.to_port.is_some() {
            return settings.to_port.clone();
        }
    }
    let ports = reader.descriptor.ports().iter();
    let ports: Vec<_> = ports
        .filter(|port| port.direction() == PortDirection::Input && port.kind().is_data())
        .map(|port| port.id().as_str())
        .collect();
    let port = match ports.as_slice() {
        [port] => Some(*port),
        ports => ports.iter().copied().find(|port| *port == from),
    };
    port.map(str::to_owned)
}

/// Adds a slot for each secret that the setting `value` at `location` reads.
fn secrets(location: &Location, value: &ConfigurationValue, slots: &mut Vec<Slot>) {
    match value {
        ConfigurationValue::Literal(_) => {}
        ConfigurationValue::Reference { resource, .. }
        | ConfigurationValue::Fallback { resource, .. } => {
            let store = resource
                .as_str()
                .strip_prefix(ResourceRole::SecretStore.kebab())
                .and_then(|name| name.strip_prefix('/'));
            // The resolver of the environment is no resource of the definition.
            if let Some(store) = store {
                slots.push(Slot {
                    name: location.to_string(),
                    role: ResourceRole::SecretStore,
                    resource: scope_role(resource).is_none().then(|| store.to_owned()),
                });
            }
        }
        ConfigurationValue::Object(members) => {
            for (key, value) in members {
                secrets(&location.key(key), value, slots);
            }
        }
        ConfigurationValue::Array(items) => {
            for (at, value) in items.iter().enumerate() {
                secrets(&location.index(at), value, slots);
            }
        }
    }
}

#[cfg(test)]
mod tests;
