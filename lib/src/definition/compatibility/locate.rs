// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Where a requirement of the stored state is written in its definition:
//! a component's inputs in the order its entry writes them, and the
//! settings that hold secret references.

use serde_json::Value;

use super::super::error::Location;
use super::super::DerivedSetting;
use crate::graph::{self as g, ConfigurationValue, FactoryRegistry};
use crate::management::DesiredInstance;

/// The relationships into `component`, each at the place of its entry's
/// `inputs` that writes it (`<entry>.inputs[i]`), in the order the entry
/// writes them: the order of its derived `inputs` or `inputStreams`
/// setting, else the order its configuration record keeps, else the stored
/// order. A generated component's inputs are at its own place.
pub(super) fn inputs<'d>(
    desired: &'d DesiredInstance,
    factories: &FactoryRegistry,
    component: &g::DesiredComponent,
    location: &Location,
) -> Vec<(&'d g::DesiredRelationship, Location)> {
    let id = component.descriptor.id();
    let topology = &desired.topology;
    let mut incoming: Vec<&g::DesiredRelationship> = topology
        .relationships
        .iter()
        .filter(|relationship| {
            &relationship.definition.to.component == id
                && !matches!(relationship.pipe, g::DesiredPipe::External { .. })
        })
        .collect();
    if desired.configuration.origin(id).is_some() {
        return incoming
            .into_iter()
            .map(|relationship| (relationship, location.clone()))
            .collect();
    }
    let bridged = super::super::export::bridged(desired);
    let from = |edge: &g::EdgeDefinition| -> g::Endpoint {
        bridged
            .get(&edge.from.component)
            .map_or_else(|| edge.from.clone(), |endpoint| (*endpoint).clone())
    };
    let derived = |setting: DerivedSetting| -> Option<Value> {
        let g::ComponentConstruction::Factory(specification) = &component.construction else {
            return None;
        };
        let factory = factories.get(&specification.implementation)?;
        let (field, _) = factory
            .descriptor()
            .configuration
            .fields
            .iter()
            .find(|(_, field)| super::super::compile::derived_setting(field) == Some(setting))?;
        specification
            .configuration
            .get(field)
            .and_then(ConfigurationValue::literal)
    };
    let stream_of = |endpoint: &g::Endpoint| {
        topology
            .components
            .iter()
            .find(|candidate| candidate.descriptor.id() == &endpoint.component)
            .and_then(|candidate| candidate.streams.get(&endpoint.port))
            .map(|stream| stream.to_string())
    };
    let keys: Vec<Box<dyn Fn(&g::EdgeDefinition) -> bool + '_>> = match (
        derived(DerivedSetting::Inputs),
        derived(DerivedSetting::InputStreams),
    ) {
        (Some(Value::Array(items)), _) => items
            .into_iter()
            .map(|item| {
                let component = item
                    .get("component")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let port = item.get("port").and_then(Value::as_str).map(str::to_owned);
                let from = &from;
                Box::new(move |edge: &g::EdgeDefinition| {
                    let endpoint = from(edge);
                    Some(endpoint.component.as_str()) == component.as_deref()
                        && (port.is_none() || Some(endpoint.port.as_str()) == port.as_deref())
                }) as Box<dyn Fn(&g::EdgeDefinition) -> bool + '_>
            })
            .collect(),
        (_, Some(Value::Array(streams))) => streams
            .into_iter()
            .map(|stream| {
                let stream = stream.as_str().map(str::to_owned);
                let stream_of = &stream_of;
                let from = &from;
                Box::new(move |edge: &g::EdgeDefinition| {
                    stream.is_some() && stream_of(&from(edge)) == stream
                }) as Box<dyn Fn(&g::EdgeDefinition) -> bool + '_>
            })
            .collect(),
        _ => desired
            .configuration
            .components
            .get(id)
            .map(|record| record.inputs.clone())
            .unwrap_or_default()
            .into_iter()
            .map(|recorded| {
                Box::new(move |edge: &g::EdgeDefinition| *edge == recorded)
                    as Box<dyn Fn(&g::EdgeDefinition) -> bool + '_>
            })
            .collect(),
    };
    // A bootstrap provider's connection is written in `bootstrap`, not in
    // `inputs`.
    let provider = |relationship: &g::DesiredRelationship| {
        topology.components.iter().any(|candidate| {
            candidate.descriptor.id() == &relationship.definition.from.component
                && candidate.role == g::ComponentRole::BootstrapProvider
        })
    };
    let mut located = Vec::new();
    for relationship in incoming
        .iter()
        .filter(|relationship| provider(relationship))
    {
        located.push((*relationship, location.key("bootstrap")));
    }
    incoming.retain(|relationship| !provider(relationship));
    let mut ranked = Vec::new();
    for matches in &keys {
        if let Some(position) = incoming
            .iter()
            .position(|relationship| matches(&relationship.definition))
        {
            ranked.push(incoming.remove(position));
        }
    }
    ranked.append(&mut incoming);
    located.extend(
        ranked
            .into_iter()
            .enumerate()
            .map(|(position, relationship)| (relationship, location.key("inputs").index(position))),
    );
    located
}

/// Each secret reference in `component`'s configuration, at the setting
/// that holds it (`<entry>.config.<field>`), with the secret store it names.
pub(super) fn secret_references(
    component: &g::DesiredComponent,
    location: &Location,
) -> Vec<(Location, g::ResourceId)> {
    fn walk(value: &ConfigurationValue, at: Location, found: &mut Vec<(Location, g::ResourceId)>) {
        match value {
            // An environment reference at a secret setting is resolved by
            // the instance's `configuration` resolver, not a secret store.
            ConfigurationValue::Reference {
                resource,
                secret: true,
                ..
            } if resource.as_str() != super::super::CONFIGURATION_RESOURCE => {
                found.push((at, resource.clone()))
            }
            ConfigurationValue::Object(members) => {
                for (name, member) in members {
                    walk(member, at.key(name), found);
                }
            }
            ConfigurationValue::Array(items) => {
                for (index, item) in items.iter().enumerate() {
                    walk(item, at.index(index), found);
                }
            }
            _ => {}
        }
    }
    let g::ComponentConstruction::Factory(specification) = &component.construction else {
        return Vec::new();
    };
    let config = location.key("config");
    let mut found = Vec::new();
    for (name, value) in &specification.configuration {
        walk(value, config.key(name), &mut found);
    }
    found
}
