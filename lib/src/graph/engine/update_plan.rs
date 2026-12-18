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

/// What a state change does with the data of a component of `factory`:
/// rebootstrap when the factory rebuilds its state and the component takes
/// a starting state (`starting_state`, [`takes_starting_state`]), else reset
/// (the state is erased and the component starts as a new one does).
pub fn state_rebuild(factory: &dyn ComponentFactory, starting_state: bool) -> ComponentUpdateData {
    if factory.supports_state_reconstruction() && starting_state {
        ComponentUpdateData::Rebootstrap
    } else {
        ComponentUpdateData::Reset
    }
}

/// What the object an update replaces does with the state it owns when it
/// is disposed (7.3): a reset of a factory that cannot rebuild state erases
/// it (`StateIntent::Erase` with `DisposeReason::Replacement`), so the new
/// object starts from none of it, while the graph keeps the component's
/// input positions, output numbering and source progress; every other
/// replacement, a rebootstrap and a reset the factory carries out itself
/// included, keeps it.
pub(crate) fn replaced_state(
    plan: Option<&crate::graph::ComponentUpdatePlan>,
    factory: &dyn ComponentFactory,
) -> crate::graph::StateIntent {
    match plan {
        Some(plan)
            if plan.mode == ComponentUpdateMode::Recreate
                && plan.data == ComponentUpdateData::Reset
                && !factory.supports_state_reconstruction() =>
        {
            crate::graph::StateIntent::Erase
        }
        _ => crate::graph::StateIntent::Preserve,
    }
}

/// Whether `component` takes a starting state in `topology`, as its build
/// finds it: from a bound bootstrap provider (its `bootstrap` dependency),
/// a seed on a bootstrap input, or an input that asks its producer for one
/// (`initialState: true`, or by default on an output with a state lane).
/// The compile derives a component's `bootstrap` setting from the same
/// facts, and checks along a relay chain that the producer gives it (M1.d).
pub fn takes_starting_state(
    topology: &crate::graph::DesiredTopology,
    component: &crate::graph::ComponentId,
) -> bool {
    use crate::graph::{ComponentConstruction, PortDirection, PortKind};
    let node = |id: &crate::graph::ComponentId| {
        topology
            .components
            .iter()
            .find(|node| node.descriptor.id() == id)
    };
    let Some(subscriber) = node(component) else {
        return false;
    };
    if let ComponentConstruction::Factory(specification) = &subscriber.construction {
        if specification
            .dependencies
            .get("bootstrap")
            .is_some_and(|resources| !resources.is_empty())
        {
            return true;
        }
    }
    let lane = |descriptor: &crate::graph::ComponentDescriptor,
                port: &crate::graph::PortId,
                direction: PortDirection| {
        descriptor
            .state_port_for(port)
            .is_some_and(|state| state.direction() == direction)
    };
    topology
        .relationships
        .iter()
        .chain(&topology.boundary_relationships)
        .filter(|edge| &edge.definition.to.component == component)
        .any(|edge| {
            let seed = subscriber.descriptor.ports().iter().any(|port| {
                port.id() == &edge.definition.to.port && port.kind() == PortKind::Bootstrap
            });
            seed || edge.policy.initial_state == Some(true)
                || edge.policy.initial_state.is_none()
                    && node(&edge.definition.from.component).is_some_and(|producer| {
                        lane(
                            &producer.descriptor,
                            &edge.definition.from.port,
                            PortDirection::Output,
                        )
                    })
                    && lane(
                        &subscriber.descriptor,
                        &edge.definition.to.port,
                        PortDirection::Input,
                    )
        })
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
    let (configuration, unresolved) = stored_configuration(&specification.configuration);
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

/// A stored configuration as its fingerprints see it: each value as stored,
/// a reference as written (so a different reference is a different value),
/// with the JSON pointers of its secret references, whose placeholders never
/// enter a fingerprint.
pub fn stored_configuration(
    configuration: &BTreeMap<Arc<str>, ConfigurationValue>,
) -> (BTreeMap<Arc<str>, serde_json::Value>, Vec<String>) {
    let mut unresolved = Vec::new();
    let values = configuration
        .iter()
        .map(|(name, value)| {
            let pointer = format!("/{}", crate::management::references::escape(name));
            (name.clone(), stored_value(value, pointer, &mut unresolved))
        })
        .collect();
    (values, unresolved)
}

/// The plan of a change of class `change` to a resource built from a
/// provider entry (a state store, secret store or identity provider). A
/// resource has no operation that takes a change in place, so every change
/// builds it again and rebuilds the components that use it over it, keeping
/// their state: a runtime change, a change no fingerprint sees (a setting
/// marked `live`, a different secret reference), and a state change of a
/// resource that keeps no data. A state change of one that keeps data
/// (`keeps_data`, a state store) means that data no longer applies
/// ([`ComponentUpdateData::Reset`]): its users' state goes with it, which
/// changes their recovery domain.
pub fn resource_update_plan(change: FingerprintChange, keeps_data: bool) -> ComponentUpdatePlan {
    ComponentUpdatePlan {
        mode: ComponentUpdateMode::Recreate,
        data: if keeps_data && change == FingerprintChange::State {
            ComponentUpdateData::Reset
        } else {
            ComponentUpdateData::Preserve
        },
    }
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
