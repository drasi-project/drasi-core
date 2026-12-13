// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Update planning from fingerprints (7.3): one mechanism for every change of
//! a component's configuration.
//!
//! The fingerprints the component's `declare` returned for its current and
//! proposed configuration decide the class of the change, and the class
//! decides what happens to its data:
//!
//! | Class | Default plan | May be lowered to, by the live object |
//! |---|---|---|
//! | State changed (or the fingerprint version) | Recreate, and rebootstrap where the factory rebuilds its state with a consistent handover, else reset | — |
//! | Runtime changed only | Recreate and preserve | Restart and preserve |
//! | Neither changed | Recreate and preserve | Restart or in place, preserving |
//!
//! The live object's assessment may only choose a cheaper boundary within
//! the class; it never changes the data policy. DrasiLib adds the graph facts
//! a plugin cannot see: a change of the resources bound to the component is a
//! change of its state, and a change of its input bindings is one for a
//! component that rebuilds state from its inputs (a runtime change for one
//! that binds its inputs when it is built).

use std::{collections::BTreeMap, sync::Arc};

use drasi_contracts::{FingerprintChange, Fingerprints};

use super::{
    ComponentFactory, ComponentSpecification, ConfigurationValue, DeclareContext, InputBinding,
};
use crate::graph::{
    Assessment, ComponentUpdateData, ComponentUpdateMode, ComponentUpdatePlan, LiveAnswer,
};

/// The version of the fallback fingerprints DrasiLib computes over a stored
/// specification when the factory computes none. A change of what they cover
/// is a change of this version, which is a state change of every such
/// component.
pub const SPECIFICATION_FINGERPRINT_VERSION: u32 = 1;

/// What one side of a change is planned from.
#[derive(Debug, Clone, Copy)]
pub struct UpdateSide<'a> {
    /// The component's specification.
    pub specification: &'a ComponentSpecification,
    /// The fingerprints its declaration returned for it.
    pub fingerprints: &'a Fingerprints,
    /// Its data input bindings.
    pub inputs: &'a [InputBinding],
}

/// The class of the change from `current` to `proposed`: the fingerprints'
/// own class, raised by the graph facts DrasiLib adds (bound resources and
/// input bindings). Inputs that cannot be bound yet (a producer that is not
/// declared) are compared as unchanged by the callers
/// ([`comparable_inputs`]).
pub fn change_class(
    factory: &dyn ComponentFactory,
    current: UpdateSide<'_>,
    proposed: UpdateSide<'_>,
) -> FingerprintChange {
    let mut change = proposed.fingerprints.change_from(current.fingerprints);
    if current.specification.dependencies != proposed.specification.dependencies {
        change = change.max(FingerprintChange::State);
    }
    if current.inputs != proposed.inputs {
        change = change.max(if factory.supports_state_reconstruction() {
            FingerprintChange::State
        } else if factory.binds_inputs() {
            FingerprintChange::Runtime
        } else {
            FingerprintChange::None
        });
    }
    change
}

/// The plan of a change of class `change`. `rebuild` is what a state change
/// does with the data: [`ComponentUpdateData::Rebootstrap`] for a factory
/// that rebuilds its state from a starting state with a consistent handover,
/// else [`ComponentUpdateData::Reset`] ([`state_rebuild`]). Any other change
/// may be lowered within its class (to Restart for a runtime change, to any
/// boundary for a change of neither fingerprint) by `live`, the live
/// object's answer. An answer without an opinion, an unsupported one or one
/// that changes the data policy keeps the Recreate the class gives; an
/// object that could not be asked takes the cheapest of `declared`, the
/// boundaries its kind declares ([`ComponentFactory::live_update_modes`]).
pub fn plan_for_change(
    change: FingerprintChange,
    rebuild: ComponentUpdateData,
    live: &LiveAnswer,
    declared: &[ComponentUpdateMode],
) -> ComponentUpdatePlan {
    let floor = match change {
        FingerprintChange::State => {
            return ComponentUpdatePlan {
                mode: ComponentUpdateMode::Recreate,
                data: rebuild,
            }
        }
        FingerprintChange::Runtime => ComponentUpdateMode::Restart,
        FingerprintChange::None => ComponentUpdateMode::InPlace,
    };
    let mode = match live {
        LiveAnswer::Assessed(Some(Assessment::Supported {
            boundary,
            data: ComponentUpdateData::Preserve,
            ..
        })) => ComponentUpdateMode::from(*boundary).max(floor),
        LiveAnswer::Assessed(_) => ComponentUpdateMode::Recreate,
        LiveAnswer::Unavailable => declared
            .iter()
            .copied()
            .filter(|mode| *mode != ComponentUpdateMode::Recreate)
            .min()
            .map_or(ComponentUpdateMode::Recreate, |mode| mode.max(floor)),
    };
    ComponentUpdatePlan {
        mode,
        data: ComponentUpdateData::Preserve,
    }
}

/// The input bindings of `component` before (`current`) and after
/// (`proposed`) a change, to compare. A side whose inputs cannot all be
/// bound (a producer whose output stream is not declared yet) is taken as
/// the other side: binding a waiting input is not a change of it.
pub(crate) fn comparable_inputs(
    current: &crate::graph::DesiredTopology,
    proposed: &crate::graph::DesiredTopology,
    component: &crate::graph::ComponentId,
) -> (Vec<InputBinding>, Vec<InputBinding>) {
    match (
        current.input_bindings(component),
        proposed.input_bindings(component),
    ) {
        (Ok(current), Ok(proposed)) => (current, proposed),
        (Ok(inputs), Err(_)) | (Err(_), Ok(inputs)) => (inputs.clone(), inputs),
        (Err(_), Err(_)) => (Vec::new(), Vec::new()),
    }
}

/// What a state change does with the data of a component of `factory`
/// built from `proposed`: rebootstrap when the factory rebuilds its state
/// and the component gets a starting state, else reset (the state is erased
/// and the component starts as a new one does). Whether it gets a starting
/// state is the factory's answer ([`ComponentFactory::starting_state`]),
/// else its derived `bootstrap` setting when its configuration has one, else
/// `starting_state`, whether an input gives one.
pub fn state_rebuild(
    factory: &dyn ComponentFactory,
    proposed: &ComponentSpecification,
    starting_state: bool,
) -> ComponentUpdateData {
    let derived = factory
        .descriptor()
        .configuration
        .fields
        .iter()
        .find(|(_, field)| {
            crate::definition::derived_setting(field)
                == Some(drasi_contracts::definition::DerivedSetting::Bootstrap)
        })
        .and_then(|(name, _)| match proposed.configuration.get(name) {
            Some(ConfigurationValue::Literal(serde_json::Value::Bool(bootstrap))) => {
                Some(*bootstrap)
            }
            _ => None,
        });
    let starting_state = factory
        .starting_state(proposed)
        .or(derived)
        .unwrap_or(starting_state);
    if factory.supports_state_reconstruction() && starting_state {
        ComponentUpdateData::Rebootstrap
    } else {
        ComponentUpdateData::Reset
    }
}

/// The fingerprints of a stored specification, when nothing recorded the
/// ones its declaration returned: the factory's declaration with the stored
/// values (references as written, secrets as placeholders, no bound claims),
/// else DrasiLib's
/// fallback over the specification, by which every change is a state change.
pub fn specification_fingerprints(
    factory: &dyn ComponentFactory,
    specification: &ComponentSpecification,
    inputs: &[InputBinding],
) -> Fingerprints {
    let mut unresolved = Vec::new();
    let configuration: BTreeMap<Arc<str>, serde_json::Value> = specification
        .configuration
        .iter()
        .map(|(name, value)| {
            let pointer = format!("/{}", crate::management::references::escape(name));
            (name.clone(), stored_value(value, pointer, &mut unresolved))
        })
        .collect();
    factory
        .declare(&DeclareContext {
            specification,
            component_name: None,
            configuration: &configuration,
            unresolved: &unresolved,
            inputs,
            bound: &drasi_contracts::BoundClaims::new(),
        })
        .ok()
        .and_then(|declaration| declaration.fingerprints)
        .unwrap_or_else(|| specification_fallback(specification))
}

/// DrasiLib's fallback fingerprints of a stored specification: its
/// implementation, configuration as stored (references as written) and
/// bound resources, with the runtime fingerprint equal to the state one.
pub fn specification_fallback(specification: &ComponentSpecification) -> Fingerprints {
    let value = serde_json::json!({
        "implementation": specification.implementation,
        "configurationVersion": specification.configuration_version,
        "configuration": specification.configuration,
        "dependencies": specification.dependencies,
    });
    Fingerprints::fallback(SPECIFICATION_FINGERPRINT_VERSION, &value)
}

fn stored_value(
    value: &ConfigurationValue,
    pointer: String,
    unresolved: &mut Vec<String>,
) -> serde_json::Value {
    match value {
        ConfigurationValue::Literal(value) => value.clone(),
        ConfigurationValue::Object(members) => serde_json::Value::Object(
            members
                .iter()
                .map(|(name, member)| {
                    let child =
                        format!("{pointer}/{}", crate::management::references::escape(name));
                    (name.to_string(), stored_value(member, child, unresolved))
                })
                .collect(),
        ),
        ConfigurationValue::Array(items) => serde_json::Value::Array(
            items
                .iter()
                .enumerate()
                .map(|(index, item)| stored_value(item, format!("{pointer}/{index}"), unresolved))
                .collect(),
        ),
        ConfigurationValue::Reference {
            key, secret: true, ..
        } => {
            unresolved.push(pointer);
            serde_json::Value::String(format!("${{{key}}}"))
        }
        // A reference as written: a different reference is a different value.
        ConfigurationValue::Reference { key, .. } | ConfigurationValue::Fallback { key, .. } => {
            serde_json::Value::String(format!("${{{key}}}"))
        }
    }
}

#[cfg(test)]
mod tests;
