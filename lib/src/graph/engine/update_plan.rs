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
    DesiredComponent, PortId,
};

/// What a change of a component loses (G6): with nothing lost the object that it has gets
/// the settings, with the object lost a new one goes on with the data, and with the data
/// lost it begins again.
///
/// The type is asked for its settings only. Other ports, another resource or another
/// input lose the data whatever it answers: an object with another place in the flow
/// begins again. Ports that the type cannot say, because it refuses one of the two settings,
/// are not known to be other ones, and then its answer counts.
///
/// # Errors
///
/// Returns why the component refuses the change.
pub(crate) fn plan_by_loss(
    component_type: &dyn TypeDescription,
    change: &PlannedChange<'_>,
) -> anyhow::Result<Loss> {
    let loss = component_type.loss_of(change)?;
    let ports = |specification| component_type.ports(specification).ok();
    let has_other_ports = ports(change.old)
        .zip(ports(change.new))
        .is_some_and(|(old, new)| old != new);
    let same_place = !has_other_ports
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

    /// Whether the component waits for this OUT port of the component of this name, or without a
    /// port for its bootstrap provider of this name ([`super::Awaited`]).
    pub(crate) fn waits_for(&self, id: &ComponentId, name: &str, port: Option<&str>) -> bool {
        let name_of = |id: &ComponentId| self.component(id).map(|it| &it.name);
        let mut parts = self.awaiting.get(id).into_iter().flatten();
        parts.any(|part| part.by_name(name_of).is_some_and(|it| it.is(name, port)))
    }

    /// The IN ports of the component that have a sender, each with the name of that and with its
    /// OUT port; None while such a port has no declared stream.
    fn inputs_of(&self, id: &ComponentId) -> Option<BTreeSet<(&PortId, &ComponentName, &PortId)>> {
        let inputs = self.topology.inputs_of(id)?.into_iter();
        let named = inputs.filter_map(|(port, from, _)| {
            let sender = self.component(&from.component)?;
            Some((port, &sender.name, &from.port))
        });
        Some(named.collect())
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
                    None => after.waits_for(id, name.as_str(), None),
                })
        }
        (StartsFrom::Provider(None), StartsFrom::Provider(Some(back))) => {
            named(after, back).is_some_and(|name| before.waits_for(id, name.as_str(), None))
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

/// Whether the component reads the same senders before and after the change: each by its name, at
/// the same two ports. One that the component names and that is not there is the same as one that
/// is (P5, T4). A sender of other ports is another one, and only the graph knows that.
pub(crate) fn same_inputs(
    before: GraphOfChange<'_>,
    after: GraphOfChange<'_>,
    component: &ComponentId,
) -> bool {
    let (Some(was), Some(is)) = (before.inputs_of(component), after.inputs_of(component)) else {
        // To connect an input that waits is no change of the component.
        return true;
    };
    let mut gone = was.difference(&is);
    let mut new = is.difference(&was);
    let waits = |side: GraphOfChange<'_>, sender: &ComponentName, port: &PortId| {
        side.waits_for(component, sender.as_str(), Some(port.as_str()))
    };
    gone.all(|(_, sender, port)| waits(after, sender, port))
        && new.all(|(_, sender, port)| waits(before, sender, port))
}
