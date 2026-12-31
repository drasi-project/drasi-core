// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The store and the identity provider of a component (5.3). Its component type says
//! which of the two it uses (`TypeDescription::uses_slot`).

use std::sync::Arc;

use drasi_contracts::contract::{graph_side::ReadPorts, Need, Ports};

use super::super::{ResourceRole, MEMORY_STORE, NO_IDENTITY};
use super::Compiler;
use crate::graph as g;

/// The slot of a component for its store.
pub(super) const STATE: &str = "state";
/// The slot of a component for its identity provider.
const IDENTITY: &str = "identity";

/// Whether the store in memory with the name `store` gives a component with these ports what
/// it needs.
pub(super) fn memory_fits(ports: &Ports, store: &str, no_archive: bool) -> bool {
    let needs = |need| ports.needed().contains(&need);
    let lacks = needs(Need::StateStore) || no_archive && needs(Need::Archive);
    store == MEMORY_STORE || !lacks
}

impl Compiler<'_, '_> {
    /// Binds every component to its store and its identity provider (5.3), and refuses the
    /// fields that do not apply to it (3.3).
    ///
    /// The store of the log of a logged graph is in no slot. It is used by the graph, so it
    /// has an entry whatever the components are.
    pub(super) fn bind(&mut self) {
        if let Some(store) = self.store_of_the_log().map(str::to_owned) {
            self.use_store(&store);
        }
        for index in 0..self.members.len() {
            let member = &self.members[index];
            if member.valid && !member.kept && member.specification.is_some() {
                self.bind_slots(index);
            }
        }
    }

    fn bind_slots(&mut self, index: usize) {
        let member = &self.members[index];
        let component_type = member
            .component_type
            .clone()
            .zip(member.specification.as_ref());
        let Some((component_type, specification)) = component_type else {
            return;
        };
        let uses_store = component_type.uses_slot(specification, STATE);
        let uses_identity = component_type.uses_slot(specification, IDENTITY);
        self.fields_that_do_not_apply(index, uses_store, uses_identity);
        let has_its_own = uses_store && !self.is_logged();
        let store = has_its_own.then(|| self.store_of(index)).flatten();
        let identity = uses_identity.then(|| self.identity_of(index)).flatten();
        let Some(specification) = self.members[index].specification.as_mut() else {
            return;
        };
        for (slot, resource) in [(STATE, store), (IDENTITY, identity)] {
            if let Some(resource) = resource {
                let slot = Arc::from(slot);
                specification.dependencies.insert(slot, vec![resource]);
            }
        }
    }

    /// Whether `store` is in memory and gives the component what it needs. One that does not
    /// is bound to the component, which then waits, and the graph can say what the store
    /// lacks (T2, D2). The store that always exists is in no definition, so it has no
    /// resource.
    fn fits_in_memory(&self, index: usize, store: &str) -> bool {
        let Some(given) = self.stores.get(store) else {
            return false;
        };
        if !matches!(given.entry, g::ResourceEntry::MemoryStateStore { .. }) {
            return false;
        }
        let member = &self.members[index];
        let ports = member
            .component_type
            .as_ref()
            .zip(member.specification.as_ref());
        let ports = ports.and_then(|(component_type, it)| component_type.ports(it).ok());
        let ports = ports.unwrap_or_default();
        memory_fits(&ports, store, given.no_archive)
    }

    /// The store of a component, generating its entry; none when its indexes are in memory.
    /// A store that no entry declares is bound by its ID, and waited for.
    fn store_of(&mut self, index: usize) -> Option<g::ResourceId> {
        let store = self.members[index].store.clone();
        if self.fits_in_memory(index, &store) {
            return None;
        }
        // A store in memory that says nothing of an archive gives one.
        if let Some(given) = self.stores.get_mut(&store) {
            if let g::ResourceEntry::MemoryStateStore { enable_archive } = &mut given.entry {
                *enable_archive = !given.no_archive;
            }
        }
        self.use_store(&store)
    }

    /// The identity provider that the entry of a component names, or `defaults`. One that no
    /// entry declares is bound by its ID, and waited for (`graph_topology.qnt`, T2).
    fn identity_of(&self, index: usize) -> Option<g::ResourceId> {
        let defaults = self.definition.defaults.as_ref();
        let own = self.members[index].entry.identity.as_ref();
        let name = own.or_else(|| defaults?.identity.as_ref());
        let name = name.filter(|name| *name != NO_IDENTITY)?;
        self.identity_providers
            .get(name)
            .cloned()
            .or_else(|| crate::management::provider_resource(ResourceRole::IdentityProvider, name))
    }

    /// The authored fields that do not apply to a component (3.3).
    fn fields_that_do_not_apply(&mut self, index: usize, uses_store: bool, uses_identity: bool) {
        let member = &self.members[index];
        let entry = member.entry;
        let location = member.location.clone();
        let kind = &entry.kind;
        let identity = entry.identity.as_deref();
        if identity.is_some_and(|identity| identity != NO_IDENTITY) && !uses_identity {
            let message = format!("kind `{kind}` takes no credentials");
            self.issue(&location.key("identity"), message);
        }
        // A logged graph refuses the key on every component ([`Compiler::graph`]).
        if entry.state_store.is_some() && !uses_store && !self.is_logged() {
            let message = format!("kind `{kind}` keeps no state");
            self.issue(&location.key("stateStore"), message);
        }
    }
}
