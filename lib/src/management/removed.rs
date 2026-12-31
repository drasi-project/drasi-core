// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A stored configuration that holds a key which a definition has no more is refused, with
//! the text that a definition gets for the same key: nothing drops the key silently. The
//! table of the keys is `drasi_contracts::definition::REMOVED_KEYS`.

use std::{collections::BTreeMap, sync::Arc};

use drasi_contracts::definition::{instead_of_removed_key, KeyPlace};
use serde_json::Value;

use crate::definition::{BRIDGE_REACTION_KIND, BRIDGE_SOURCE_KIND};
use crate::graph::{
    component_type::CONTINUOUS_QUERY, ComponentConstruction, ComponentId, ConfigurationValue,
    DesiredComponent, DesiredTopology,
};

/// The refusal of the key `key` of `owner`, or of its kind.
fn refusal(owner: &str, place: KeyPlace, key: &str) -> Option<String> {
    let what = match place {
        KeyPlace::Kind => "kind",
        _ => "key",
    };
    instead_of_removed_key(place, key).map(|instead| {
        format!(
            "the stored configuration holds `{key}` of {owner}, a {what} that a definition does \
             not have: {instead}"
        )
    })
}

/// The first removed key among the keys of the object `held`.
fn among(owner: &str, place: KeyPlace, held: Option<&Value>) -> Option<String> {
    held?
        .as_object()?
        .keys()
        .find_map(|key| refusal(owner, place, key))
}

/// Why the parts `defaults`, `instance` and `configuration` of a stored desired state, with
/// its `topology`, cannot be read: the first removed key that they hold; `None` when they
/// hold none.
pub(super) fn removed_key(
    topology: &DesiredTopology,
    defaults: Option<&Value>,
    instance: Option<&Value>,
    configuration: Option<&Value>,
) -> Option<String> {
    let names: BTreeMap<String, String> = topology
        .components
        .iter()
        .map(|component| {
            (
                component.descriptor.id().to_string(),
                format!("component `{}`", component.name),
            )
        })
        .collect();
    let named = |id: &str| {
        names
            .get(id)
            .cloned()
            .unwrap_or_else(|| format!("component {id}"))
    };
    among("`defaults`", KeyPlace::Defaults, defaults)
        .or_else(|| among("`instance`", KeyPlace::Instance, instance))
        .or_else(|| {
            let telemetry = instance?.get("telemetry");
            among("`instance.telemetry`", KeyPlace::Telemetry, telemetry)
        })
        .or_else(|| {
            configuration?
                .get("components")?
                .as_object()?
                .iter()
                .find_map(|(id, record)| of_component(&named(id), record))
        })
        .or_else(|| {
            configuration?
                .get("resource_origins")?
                .as_object()?
                .values()
                .find_map(|origin| of_resource(&named, origin))
        })
        .or_else(|| {
            configuration?
                .get("references")?
                .as_array()?
                .iter()
                .find_map(|site| of_reference(&named, site))
        })
        .or_else(|| of_topology(topology, &named))
}

/// The first removed key that only the stored form of a topology kept, with a field that the
/// topology does not have any more.
pub(super) fn of_stored_topology(topology: &Value) -> Option<String> {
    let list = |field: &str| topology.get(field).and_then(Value::as_array);
    let first = |field: &str| list(field)?.first();
    let owner = |id: Option<&Value>| {
        let id = id?.as_str()?;
        let held = list("components")?.iter().find(|each| {
            let own = each.pointer("/descriptor/id");
            own.and_then(Value::as_str) == Some(id)
        });
        let name = held.and_then(|each| each.get("name")?.as_str());
        Some(match name {
            Some(name) => format!("component `{name}`"),
            None => format!("component {id}"),
        })
    };
    let component = |id: Option<&Value>, key: &str| refusal(&owner(id)?, KeyPlace::Component, key);
    let recovery = first("recovery_requirements").and_then(|it| it.get("subscriber"));
    component(recovery, "recovery")
        .or_else(|| component(first("readiness_required"), "waitForSubscribers"))
        .or_else(|| {
            let connections = ["relationships", "boundary_relationships"];
            let mut connections = connections.into_iter().filter_map(list).flatten();
            let connection = connections.find(|each| each.get("pipe").is_some())?;
            let reader = connection.pointer("/definition/to/component");
            refusal(&owner(reader)?, KeyPlace::Input, "pipe")
        })
        .or_else(|| {
            let mut components = list("components")?.iter();
            let merging = components.find(|each| each.get("input_merge").is_some())?;
            component(merging.pointer("/descriptor/id"), "inputMerge")
        })
        .or_else(|| {
            topology.get("requirements")?;
            refusal("`defaults`", KeyPlace::Defaults, "pipeRequirements")
        })
        .or_else(|| {
            let entries = topology.get("resource_configurations")?.as_object()?;
            entries.iter().find_map(|(id, entry)| {
                let (place, key) = match entry.get("kind")?.as_str()? {
                    "qos" | "sharedQos" | "sharedStorage" | "retainedHistory" => {
                        (KeyPlace::Input, "pipe")
                    }
                    "deliveryReaction" => (KeyPlace::Component, "delivery"),
                    _ => return None,
                };
                refusal(&format!("resource `{id}`"), place, key)
            })
        })
}

/// The first removed key in the record of one component.
fn of_component(owner: &str, record: &Value) -> Option<String> {
    let set = |field: &str| record.get(field).and_then(Value::as_array);
    // The one the author's entry held is not on record, only that it held one.
    let connection_setting = || refusal(owner, KeyPlace::Input, "pipe");
    among(owner, KeyPlace::Component, record.get("bindings"))
        .or_else(|| {
            record.get("authored_initial_state")?;
            refusal(owner, KeyPlace::Input, "initialState")
        })
        .or_else(|| {
            set("authored_fields")?.iter().find_map(|field| {
                let key = match field {
                    Value::String(key) => key.as_str(),
                    // `{"stream": {"port": …}}`
                    _ => field.get("stream").map(|_| "streams")?,
                };
                refusal(owner, KeyPlace::Component, key)
            })
        })
        .or_else(|| {
            set("authored_inputs")?
                .iter()
                .find_map(|input| match input.get("field")? {
                    Value::String(field) if field == "label" => {
                        refusal(owner, KeyPlace::Input, "as")
                    }
                    Value::String(field) if field == "stateTransfer" => {
                        refusal(owner, KeyPlace::Input, "policy")
                    }
                    Value::String(field) if field == "pipeKind" || field == "maxEntryBytes" => {
                        connection_setting()
                    }
                    Value::Object(field) if field.contains_key("setting") => connection_setting(),
                    _ => None,
                })
        })
        .or_else(|| {
            let awaiting = record.get("awaiting")?;
            awaiting
                .get("inputs")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find_map(|input| {
                    let entry = input.get("entry");
                    among(owner, KeyPlace::Input, entry)
                        .or_else(|| among(owner, KeyPlace::InputConfig, entry?.get("config")))
                })
                .or_else(|| among(owner, KeyPlace::Bootstrap, awaiting.get("bootstrap")))
        })
}

/// The key that a resource generated for a pipe came from.
fn of_resource(named: &impl Fn(&str) -> String, origin: &Value) -> Option<String> {
    let owner = match origin.pointer("/Pipe/edge/to/component") {
        Some(subscriber) => named(subscriber.as_str()?),
        None => format!(
            "a reader of {}",
            named(origin.pointer("/Channel/component")?.as_str()?)
        ),
    };
    refusal(&owner, KeyPlace::Input, "pipe")
}

/// The key that a reference was written under: its `field` is a place in the definition, or
/// in the entry of its component.
fn of_reference(named: &impl Fn(&str) -> String, site: &Value) -> Option<String> {
    let field = site.get("field")?.as_str()?;
    let mut keys = field.split('.');
    let first = keys.next()?;
    let Some(component) = site.get("component").and_then(Value::as_str) else {
        let (owner, place, key) = match (first, keys.next()?) {
            ("defaults", key) => ("`defaults`", KeyPlace::Defaults, key),
            ("instance", "telemetry") => {
                ("`instance.telemetry`", KeyPlace::Telemetry, keys.next()?)
            }
            ("instance", key) => ("`instance`", KeyPlace::Instance, key),
            _ => return None,
        };
        return refusal(owner, place, key);
    };
    let (place, key) = match first {
        "bootstrap" => (KeyPlace::Bootstrap, keys.next()?),
        _ if first.starts_with("inputs[") => match keys.next()? {
            "config" => (KeyPlace::InputConfig, keys.next()?.split('[').next()?),
            key => (KeyPlace::Input, key),
        },
        key => (KeyPlace::Component, key),
    };
    refusal(&named(component), place, key)
}

/// The key that a fact of the topology came from, where the topology is the only place that
/// kept it.
fn of_topology(topology: &DesiredTopology, named: &impl Fn(&str) -> String) -> Option<String> {
    let component =
        |id: &ComponentId, key: &str| refusal(&named(&id.to_string()), KeyPlace::Component, key);
    let mut components = topology.components.iter();
    components
        .find_map(|each| of_settings(each, named))
        .or_else(|| {
            // A definition names no stream, so each has the name that the compiler gives it.
            // Only the bridge between two isolation groups has another one.
            let bridge = [BRIDGE_SOURCE_KIND, BRIDGE_REACTION_KIND];
            let named = topology.components.iter().find(|each| {
                let id = each.descriptor.id();
                let mut streams = each.streams.iter();
                !bridge.contains(&kind_of(each))
                    && streams.any(|(port, stream)| stream.as_str() != format!("{id}/{port}"))
            })?;
            component(named.descriptor.id(), "streams")
        })
}

fn kind_of(component: &DesiredComponent) -> &str {
    match &component.construction {
        ComponentConstruction::Factory(specification) => &specification.implementation.name,
        ComponentConstruction::External { .. } => "",
    }
}

/// The kind of a component, or a key among its settings.
fn of_settings(component: &DesiredComponent, named: &impl Fn(&str) -> String) -> Option<String> {
    let ComponentConstruction::Factory(specification) = &component.construction else {
        return None;
    };
    let owner = named(&component.descriptor.id().to_string());
    let kind = kind_of(component);
    let settings = &specification.configuration;
    let among = |place, keys: Vec<&Arc<str>>| {
        let mut keys = keys.into_iter();
        keys.find_map(|key| refusal(&owner, place, key))
    };
    // The settings of an input are in the item that the compiler made for it.
    let items = settings.values().filter_map(|value| match value {
        ConfigurationValue::Array(items) => Some(items),
        _ => None,
    });
    let mut inputs = items.flatten().filter_map(|item| match item {
        ConfigurationValue::Object(item) => {
            let is_input = ["component", "port"]
                .iter()
                .all(|key| item.contains_key(*key));
            is_input.then(|| item.keys().collect())
        }
        _ => None,
    });
    let of_query = (kind == CONTINUOUS_QUERY).then(|| settings.keys().collect());
    refusal(&owner, KeyPlace::Kind, kind)
        .or_else(|| among(KeyPlace::QueryConfig, of_query?))
        .or_else(|| inputs.find_map(|keys| among(KeyPlace::InputConfig, keys)))
}

#[cfg(test)]
mod tests;
