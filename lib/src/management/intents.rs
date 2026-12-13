// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The controller mutations a configuration change asks for (7.7): a test
//! oracle. The controller does not consume it; it derives its own plan from
//! the desired and the observed graph, and tests compare that plan with
//! this one.
//!
//! - An added component is put and a deleted one removed; an updated one is
//!   renamed, updated or replaced by its plan. An update without a plan
//!   that changes what builds the component is a component that was never
//!   built, so it is put again (replaced); one that changes only its name
//!   or the metadata the graph holds for it (lifecycle, input merge,
//!   readiness, control inputs, subscriptions, provided resources, plugin
//!   identity, recovery) is a [`MutationIntent::RenameComponent`], the
//!   mutation that changes graph-owned metadata only. A field only the
//!   configuration keeps (description, bindings, origin, references, input
//!   order) asks the graph for nothing.
//! - A connection is bound when it is added or its pipe or policy changes,
//!   and unbound when it is deleted. A connection waiting for an undeclared
//!   endpoint asks for nothing until the endpoint appears.
//! - A resource the graph declares (its record has a specification) is put,
//!   rebuilt (`RebindResource`) when its specification, entry or
//!   dependencies change, and removed. A declared store nothing uses is
//!   configuration only.
//! - The `instance` and `graph` records ask the graph for nothing: a change
//!   of `defaults` reaches the graph through the records it changes.
//! - The directives run after the commit, in the order of
//!   [`super::journal::accepted_directives`]: `replace` replaces and
//!   `restart` restarts. A deleted component is removed with everything it
//!   holds erased.

use super::journal::accepted_directives;
use super::DirectiveAction;
use crate::graph::ComponentUpdateMode;
use crate::graph::{ComponentId, EdgeDefinition, Endpoint, ResourceId};
use drasi_contracts::configuration_change::{
    ChangeRecord, ComponentRecord, ConfigurationChange, ConfigurationOperation, ConnectionRecord,
    ResourceRecord,
};

/// A controller mutation, by the component, connection or resource it
/// changes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum MutationIntent {
    /// `PutComponent`: build a new component.
    PutComponent(ComponentId),
    /// `RenameComponent`: change graph-owned metadata only.
    RenameComponent(ComponentId),
    /// `UpdateComponent`: apply an update to the existing object.
    UpdateComponent(ComponentId),
    /// `ReplaceComponent`: build the component again as a new object.
    ReplaceComponent(ComponentId),
    /// `RemoveComponents`: remove the component, erasing its owned state
    /// when `erase`.
    RemoveComponents {
        /// The component.
        component: ComponentId,
        /// Whether its owned state is erased.
        erase: bool,
    },
    /// `Restart`: stop and start the component without reconstruction.
    Restart(ComponentId),
    /// `Bind`: bind the connection, or bind it again with its new pipe or
    /// policy.
    Bind(EdgeDefinition),
    /// `Unbind`: unbind the connection.
    Unbind(EdgeDefinition),
    /// `PutResource`: declare and construct a resource.
    PutResource(ResourceId),
    /// `RebindResource`: construct the resource again.
    RebindResource(ResourceId),
    /// `RemoveResource`: release and remove the resource.
    RemoveResource(ResourceId),
}

/// Every mutation `change` asks for: those of its operations, which its
/// commit carries, then those of its directives
/// ([`directive_mutations`]), which run after it.
pub fn expected_mutations(change: &ConfigurationChange) -> Vec<MutationIntent> {
    let mut intents = commit_mutations(change);
    intents.extend(directive_mutations(change));
    intents
}

/// The mutations of `change`'s operations.
pub fn commit_mutations(change: &ConfigurationChange) -> Vec<MutationIntent> {
    let erased: Vec<ComponentId> = accepted_directives(change)
        .into_iter()
        .filter(|directive| directive.action == DirectiveAction::Erase)
        .map(|directive| directive.component_id)
        .collect();
    let mut intents = Vec::new();
    for operation in &change.operations {
        match operation {
            ConfigurationOperation::Added { record } => added(record, &mut intents),
            ConfigurationOperation::Deleted { before } => deleted(before, &erased, &mut intents),
            ConfigurationOperation::Updated {
                before,
                after,
                plan,
            } => match (before, after) {
                (ChangeRecord::Component(before), ChangeRecord::Component(after)) => {
                    let id = after.id.clone();
                    match plan.as_ref().map(|plan| plan.mode) {
                        Some(ComponentUpdateMode::InPlace) => {
                            intents.push(MutationIntent::UpdateComponent(id.clone()))
                        }
                        Some(ComponentUpdateMode::Restart) => {
                            intents.push(MutationIntent::UpdateComponent(id.clone()));
                            intents.push(MutationIntent::Restart(id.clone()));
                        }
                        Some(ComponentUpdateMode::Recreate) => {
                            intents.push(MutationIntent::ReplaceComponent(id.clone()))
                        }
                        None if builds_differently(before, after) => {
                            intents.push(MutationIntent::ReplaceComponent(id.clone()))
                        }
                        None => {}
                    }
                    let rebuilt = plan.is_some() || builds_differently(before, after);
                    if before.name != after.name || (!rebuilt && graph_metadata(before, after)) {
                        intents.push(MutationIntent::RenameComponent(id));
                    }
                }
                (ChangeRecord::Connection(before), ChangeRecord::Connection(after)) => {
                    match (before.unbound, after.unbound) {
                        // A change of what the author wrote alone (3.13
                        // rule 5) binds nothing.
                        (false, false)
                            if before.pipe == after.pipe && before.policy == after.policy => {}
                        (_, false) => intents.push(MutationIntent::Bind(edge(after))),
                        (false, true) => intents.push(MutationIntent::Unbind(edge(before))),
                        (true, true) => {}
                    }
                }
                (ChangeRecord::Resource(before), ChangeRecord::Resource(after)) => {
                    match (&before.specification, &after.specification) {
                        (None, Some(_)) => {
                            intents.push(MutationIntent::PutResource(after.id.clone()))
                        }
                        (Some(_), None) => {
                            intents.push(MutationIntent::RemoveResource(after.id.clone()))
                        }
                        (Some(_), Some(_)) if builds_resource_differently(before, after) => {
                            intents.push(MutationIntent::RebindResource(after.id.clone()))
                        }
                        _ => {}
                    }
                }
                _ => {}
            },
        }
    }
    intents
}

/// The mutations of `change`'s directives that run after its commit, in
/// the order they run.
pub fn directive_mutations(change: &ConfigurationChange) -> Vec<MutationIntent> {
    accepted_directives(change)
        .into_iter()
        .filter_map(|directive| match directive.action {
            DirectiveAction::Replace => {
                Some(MutationIntent::ReplaceComponent(directive.component_id))
            }
            DirectiveAction::Restart => Some(MutationIntent::Restart(directive.component_id)),
            DirectiveAction::Erase => None,
        })
        .collect()
}

fn added(record: &ChangeRecord, intents: &mut Vec<MutationIntent>) {
    match record {
        ChangeRecord::Component(component) => {
            intents.push(MutationIntent::PutComponent(component.id.clone()))
        }
        ChangeRecord::Connection(connection) if !connection.unbound => {
            intents.push(MutationIntent::Bind(edge(connection)))
        }
        ChangeRecord::Resource(resource) if resource.specification.is_some() => {
            intents.push(MutationIntent::PutResource(resource.id.clone()))
        }
        _ => {}
    }
}

fn deleted(record: &ChangeRecord, erased: &[ComponentId], intents: &mut Vec<MutationIntent>) {
    match record {
        ChangeRecord::Component(component) => intents.push(MutationIntent::RemoveComponents {
            component: component.id.clone(),
            erase: erased.contains(&component.id),
        }),
        ChangeRecord::Connection(connection) if !connection.unbound => {
            intents.push(MutationIntent::Unbind(edge(connection)))
        }
        ChangeRecord::Resource(resource) if resource.specification.is_some() => {
            intents.push(MutationIntent::RemoveResource(resource.id.clone()))
        }
        _ => {}
    }
}

/// The connection a record keys.
pub fn edge(record: &ConnectionRecord) -> EdgeDefinition {
    EdgeDefinition::new(
        Endpoint::new(record.producer.clone(), record.output_port.clone()),
        Endpoint::new(record.subscriber.clone(), record.input_port.clone()),
    )
}

/// Whether the facts the component is built from differ.
fn builds_differently(before: &ComponentRecord, after: &ComponentRecord) -> bool {
    before.role != after.role
        || before.kind != after.kind
        || before.version != after.version
        || before.plugin != after.plugin
        || before.configuration_version != after.configuration_version
        || before.config != after.config
        || before.dependencies != after.dependencies
        || before.binding != after.binding
        || before.descriptor != after.descriptor
        || before.completion != after.completion
        || before.streams != after.streams
}

/// Whether the metadata the graph holds for the component differs.
fn graph_metadata(before: &ComponentRecord, after: &ComponentRecord) -> bool {
    before.auto_start != after.auto_start
        || before.input_merge != after.input_merge
        || before.recovery != after.recovery
        || before.wait_for_subscribers != after.wait_for_subscribers
        || before.control_inputs != after.control_inputs
        || before.subscriptions != after.subscriptions
        || before.resources != after.resources
        || before.host_plugin != after.host_plugin
}

/// Whether the facts a declared resource is built from differ.
fn builds_resource_differently(before: &ResourceRecord, after: &ResourceRecord) -> bool {
    before.specification != after.specification
        || before.entry != after.entry
        || before.dependencies != after.dependencies
}
