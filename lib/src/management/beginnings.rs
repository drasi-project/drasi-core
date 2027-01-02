// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The beginning of the data of each component
//! ([`ComponentRecord::beginning`](super::ComponentRecord::beginning)).
//!
//! The settings and the inputs of a component do not say everything about its data. In three
//! cases they are the same as before, and the data goes all the same (G6, P10): a request names
//! the component in `begin_again`, gives it a store, or brings it into the graph, also when the
//! component had that ID or that store before. So each accepted request that does one of these
//! gives the component a new beginning. A store on disk has the same beginning beside the
//! data, and data with another one is not read (`graph/component_stores/made_with.rs`).
//! It is a state and no open work: nothing waits for it, and a component that has no object
//! finds it when it gets one, in whatever process.
//!
//! A child instance gets the beginnings from its parent, with its share. Each has the name of
//! the group before its ID ([`in_a_group`]), because the child has its data in another place of
//! a store than its parent. Nothing else tells it what it is.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use super::DesiredInstance;
use crate::graph::{
    component_type::store_of, made_with::Beginning, ComponentConstruction, ComponentId,
    DesiredComponent, ResourceId,
};

/// What stands between the name of a group and an ID. Neither of them has it.
const IN: char = '/';

/// The beginning that a component has in the child instance of `group`, when it has this one
/// in the instance.
pub(super) fn in_a_group(group: &str, beginning: Option<&str>) -> String {
    format!("{group}{IN}{}", beginning.unwrap_or_default())
}

/// The beginnings as the graph gets them.
pub(crate) fn of(configuration: &DesiredInstance) -> BTreeMap<ComponentId, Beginning> {
    let read = |beginning: &str| {
        let (group, id) = match beginning.split_once(IN) {
            Some((group, id)) => (Some(group), Some(id).filter(|id| !id.is_empty())),
            None => (None, Some(beginning)),
        };
        Beginning {
            group: group.map(Arc::from),
            id: id.map(Arc::from),
            has_left: false,
        }
    };
    let records = configuration.configuration.components.iter();
    records
        .filter_map(|(id, record)| Some((id.clone(), read(record.beginning.as_deref()?))))
        .collect()
}

/// A beginning that no component has had.
pub(super) fn new() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// `configuration` without the beginnings, as a snapshot has it.
pub(super) fn without(mut configuration: DesiredInstance) -> DesiredInstance {
    for record in configuration.configuration.components.values_mut() {
        record.beginning = None;
    }
    configuration.configuration.canonicalize();
    configuration
}

/// What a request makes of the beginnings.
pub(super) struct Request<'a> {
    /// The configuration before it.
    pub(super) current: &'a DesiredInstance,
    /// The components that it names in `begin_again`.
    pub(super) begin_again: BTreeSet<&'a ComponentId>,
    /// The stores that have another place after it, so that no component finds its data there.
    pub(super) moved: BTreeSet<ResourceId>,
    /// Whether a component that it brings can have data from before. In the first
    /// configuration of one that is in memory nobody knows, and the settings and the inputs
    /// say it alone.
    pub(super) was_here: &'a dyn Fn(&ComponentId) -> bool,
}

impl<'a> Request<'a> {
    /// A request that comes when the configuration is `current`, and that names no component
    /// and moves no store.
    pub(super) fn after(current: &'a DesiredInstance) -> Self {
        Self {
            current,
            begin_again: BTreeSet::new(),
            moved: BTreeSet::new(),
            was_here: &|_| true,
        }
    }

    /// Gives each component of `desired` the beginning that it has after the request.
    /// `new` is the one of the components that begin with it.
    pub(super) fn gives(&self, desired: &mut DesiredInstance, new: &str) {
        let before = &self.current.topology.components;
        let before: BTreeMap<_, _> = { before.iter() }
            .map(|component| (component.descriptor.id(), component))
            .collect();
        let has = |configuration: &DesiredInstance, id: &ComponentId| {
            let record = configuration.configuration.components.get(id);
            record.and_then(|record| record.beginning.clone())
        };
        let begins = |component: &DesiredComponent| {
            let id = component.descriptor.id();
            let Some(before) = before.get(id) else {
                return (self.was_here)(id);
            };
            let store = its_store(component);
            self.begin_again.contains(id)
                || store != its_store(before)
                || store.is_some_and(|store| self.moved.contains(store))
        };
        let mut all = Vec::new();
        for component in &desired.topology.components {
            let id = component.descriptor.id();
            // The parent has given it to its child instance.
            let given = has(desired, id).filter(|it| it.contains(IN));
            let beginning = match given {
                Some(given) => Some(given),
                None if begins(component) => Some(new.to_owned()),
                None => has(self.current, id),
            };
            all.push((id.clone(), beginning));
        }
        let records = &mut desired.configuration.components;
        for (id, beginning) in all {
            if beginning.is_some() || records.contains_key(&id) {
                records.entry(id).or_default().beginning = beginning;
            }
        }
        desired.configuration.canonicalize();
    }
}

fn its_store(component: &DesiredComponent) -> Option<&ResourceId> {
    match &component.construction {
        ComponentConstruction::Factory(specification) => store_of(specification),
        ComponentConstruction::External { .. } => None,
    }
}

#[cfg(test)]
mod tests;
