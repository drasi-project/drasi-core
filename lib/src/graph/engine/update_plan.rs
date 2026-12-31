// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a change of a component loses, as its type says it (G6). That answer is the plan of
//! the update ([`crate::management::UpdatePlan`]).

use std::collections::{BTreeMap, BTreeSet};

use drasi_contracts::{contract::Loss, FlowSettings, StartsFrom};

use super::{ComponentSpecification, DesiredTopology};
use crate::graph::component_type::{PlannedChange, TypeDescription};
use crate::graph::{
    AwaitedPart, ComponentConstruction, ComponentDescriptor, ComponentId, ComponentName,
    DesiredComponent,
};

/// What a change of a component loses (G6): with nothing lost the object that it has gets
/// the settings, with the object lost a new one goes on with the data, and with the data
/// lost it begins again.
///
/// The type is asked for its settings only. Other ports, another resource or another
/// input lose the data whatever it answers: an object with another place in the flow
/// begins again.
///
/// # Errors
///
/// Returns why the component refuses the change.
pub(crate) fn plan_by_loss(
    component_type: &dyn TypeDescription,
    change: &PlannedChange<'_>,
) -> anyhow::Result<Loss> {
    let loss = component_type.loss_of(change)?;
    let same_place = !ports_change(component_type, change.old, change.new)
        && change.old.descriptor == change.new.descriptor
        && change.old.dependencies == change.new.dependencies
        && !change.inputs_changed;
    Ok(if same_place { loss } else { Loss::Data })
}

/// Whether the ports of a component are other ones with the new
/// settings, or its way to start or the sizes of its flow. The new object gets another place
/// in the flow then, and begins again (G6). Its readers keep their objects (B7).
pub(crate) fn ports_change(
    component_type: &dyn TypeDescription,
    old: &ComponentSpecification,
    new: &ComponentSpecification,
) -> bool {
    let other_flow = old.descriptor.flow() != new.descriptor.flow();
    other_ports(component_type, old, new) || other_flow
}

/// Whether the ports alone are other ones with the new settings.
pub(crate) fn other_ports(
    component_type: &dyn TypeDescription,
    old: &ComponentSpecification,
    new: &ComponentSpecification,
) -> bool {
    let ports = |specification| component_type.ports(specification).ok();
    ports(old) != ports(new)
}

/// A graph before or after a change, with the parts that each component waits for.
#[derive(Clone, Copy)]
pub(crate) struct GraphOfChange<'a> {
    pub(crate) topology: &'a DesiredTopology,
    pub(crate) awaiting: &'a BTreeMap<ComponentId, BTreeSet<AwaitedPart>>,
}

impl GraphOfChange<'_> {
    fn component(&self, id: &ComponentId) -> Option<&DesiredComponent> {
        let mut components = self.topology.components.iter();
        components.find(|node| node.descriptor.id() == id)
    }

    fn awaits(&self, id: &ComponentId, name: &ComponentName) -> bool {
        let mut parts = self.awaiting.get(id).into_iter().flatten();
        parts.any(|part| matches!(part, AwaitedPart::Component(awaited) if awaited == name))
    }
}

/// Whether nothing changes at a component but that the bootstrap provider that it names has
/// left the graph, or is there again (P5, T3, T4). A provider is no sender (K2), so the
/// component keeps its object and its data. Another name in its definition is a change of its
/// own.
pub(crate) fn follows_its_provider(
    before: GraphOfChange<'_>,
    after: GraphOfChange<'_>,
    id: &ComponentId,
) -> bool {
    let (Some(old), Some(new)) = (before.component(id), after.component(id)) else {
        return false;
    };
    let (old_flow, new_flow) = (old.descriptor.flow(), new.descriptor.flow());
    let named =
        |side: GraphOfChange<'_>, provider| side.component(provider).map(|it| it.name.clone());
    let follows = match (&old_flow.starts_from, &new_flow.starts_from) {
        (StartsFrom::Provider(Some(gone)), StartsFrom::Provider(now)) => {
            let name = named(before, gone);
            after.component(gone).is_none()
                && name.is_some_and(|name| match now {
                    Some(back) => named(after, back).as_ref() == Some(&name),
                    None => after.awaits(id, &name),
                })
        }
        (StartsFrom::Provider(None), StartsFrom::Provider(Some(back))) => {
            named(after, back).is_some_and(|name| before.awaits(id, &name))
        }
        _ => false,
    };
    if !follows {
        return false;
    }
    let mut same = old.clone();
    let flow = |descriptor: &ComponentDescriptor| {
        descriptor.clone().with_flow(FlowSettings {
            starts_from: new_flow.starts_from.clone(),
            ..descriptor.flow().clone()
        })
    };
    same.descriptor = flow(&same.descriptor);
    if let ComponentConstruction::Factory(specification) = &mut same.construction {
        specification.descriptor = flow(&specification.descriptor);
    }
    same.descriptor == new.descriptor
        && same.construction == new.construction
        && same.role == new.role
        && same.completion == new.completion
        && same.streams == new.streams
}

/// Whether `component` reads the same outputs, with the same streams, at the same ports in
/// both topologies. A side with a producer whose output has no declared stream counts as the
/// other side: to connect an input that waits is no change of the component.
pub(crate) fn same_inputs(
    current: &DesiredTopology,
    proposed: &DesiredTopology,
    component: &ComponentId,
) -> bool {
    match (current.inputs_of(component), proposed.inputs_of(component)) {
        (Some(current), Some(proposed)) => current == proposed,
        _ => true,
    }
}
