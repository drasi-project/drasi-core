// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a request is planned against: the configuration that is used, and what this process
//! gives. It plans and commits nothing, so a preview reads a copy of it while the driver
//! carries out a change.

use super::*;
use crate::application::supplied::SuppliedObject;
use crate::definition::losing_a_store_in_memory;
use crate::graph::component_type::Given;
use drasi_contracts::{
    configuration_change::{ChangeRecord, ConfigurationOperation},
    contract::Loss,
};

/// The configuration that is used, with what this process gives.
#[derive(Clone)]
pub(super) struct Basis {
    pub(super) instance_id: String,
    pub(super) graph: Arc<InstanceGraph>,
    pub(super) component_types: ComponentTypeRegistry,
    pub(super) resolver: Arc<dyn ManagementResourceResolver>,
    pub(super) runtime: Arc<crate::graph::runtime::Runtime>,
    /// Where the configuration is kept: that of the driver's store
    /// ([`super::super::keeping::KeepingSession::persistence`]).
    pub(super) persistence: Persistence,
    /// What the store holds, as it was read last. The next accepted change leads from its
    /// form to the new one, so that the journal folds to the stored configuration.
    pub(super) stored: Arc<CommittedConfiguration>,
    /// The same configuration in the form that this program uses: in normal form, and
    /// matched with the plugins that are installed. An open makes this form and stores
    /// nothing (`lib/spec/drasilib_unit.qnt`, U1). Everything but the store and the journal
    /// works with it: the graph, each request and what a host reads. While a change is open,
    /// this is the configuration after the change, and `open` has the one from before it, in
    /// the form that is used too. The pending updates and directives are always what the graph
    /// has still to do for the configuration that it is given to run, so those of an open
    /// change are in [`Self::stored`] only: the graph has them with the change.
    pub(super) current: Arc<CommittedConfiguration>,
    pub(super) applied: Arc<DesiredTopology>,
    /// The objects that the program supplied, whose types are among
    /// [`Self::component_types`]. From the acceptance until the graph builds the component the
    /// object itself is here.
    pub(super) supplied: Vec<SuppliedObject>,
    /// The parameter values of this run; never stored.
    pub(super) parameters: BTreeMap<String, serde_json::Value>,
    pub(super) temporary: super::super::temporary::TemporaryStores,
    pub(super) application_stores: super::ApplicationStores,
    /// The host that runs the child instances of isolation groups (4.6).
    pub(super) isolation: Option<Arc<dyn crate::management::isolation::IsolationHost>>,
    /// The hosts the builder declared that add components of their own
    /// (4.7).
    pub(super) host_owners: BTreeSet<String>,
    /// The components that have left a configuration in memory in this process.
    pub(super) left: BTreeSet<ComponentId>,
    /// The components of an accepted update whose store in memory the same change takes
    /// away ([`losing_a_store_in_memory`]).
    pub(super) losing_their_store: BTreeSet<ComponentId>,
    /// Whether the form that is used has values of references that a start found while a
    /// change was open. The next start stores them.
    pub(super) has_values_to_store: bool,
    /// The updates that such values made, by operation, which only this process knows, each
    /// with the update in the store whose place it takes.
    pub(super) value_updates:
        BTreeMap<String, Option<crate::management::ComponentUpdateCompletion>>,
}

impl Basis {
    /// Whether the configuration survives a restart of the process.
    pub(super) fn keeps(&self) -> bool {
        self.persistence == Persistence::Kept
    }

    /// Whether the acceptance of `request` ends the keeping of the configuration on disk: it
    /// brings an object of the program, which no store can keep (rule 47). A logged graph
    /// keeps it for good: it refuses the object (L5).
    ///
    /// # Errors
    ///
    /// Returns [`ManagementError::WouldEndPersistence`] when it does and the request does not
    /// say that it may.
    pub(super) fn ends_the_keeping(
        &self,
        request: &super::super::DefinitionRequest,
        mode: RequestMode,
    ) -> Result<bool> {
        let may_end = self.keeps() && self.current.desired.topology.log.is_none();
        let Some(component) = request.supplied_component().filter(|_| may_end) else {
            return Ok(false);
        };
        anyhow::ensure!(
            mode.ending_persistence,
            ManagementError::WouldEndPersistence(component.to_owned())
        );
        Ok(true)
    }

    /// Takes the object of a request, so that everything that asks for the type of its
    /// component finds it.
    pub(super) fn take_object(&mut self, object: &SuppliedObject) -> Result<()> {
        self.component_types
            .insert(object.component_type().clone())?;
        self.supplied.push(object.clone());
        Ok(())
    }

    /// The names of the components with an object that the program supplied, also of one that
    /// leaves and is still in the graph.
    pub(super) fn held_supplied(&self) -> Result<Vec<String>> {
        let graph = self.runtime.control()?.registry_snapshot();
        let accepted = &self.current.desired;
        Ok(crate::management::apply::held_supplied(
            accepted,
            &graph.desired,
        ))
    }

    /// Releases each object whose type is not `used`. Returns whether there was one.
    pub(super) fn release_other_objects(
        &mut self,
        used: &BTreeSet<ImplementationIdentity>,
    ) -> bool {
        let before = self.supplied.len();
        let component_types = &mut self.component_types;
        self.supplied.retain(|object| {
            let is_used = used.contains(object.implementation());
            if !is_used {
                component_types.remove(object.implementation());
                object.release();
            }
            is_used
        });
        self.supplied.len() < before
    }

    /// What waits in the graph once `desired` is carried out
    /// (`lib/spec/graph_topology.qnt`, V1).
    pub(super) fn waits_of(&self, desired: &DesiredInstance) -> Vec<crate::status::Cause> {
        let go_on = self.go_on_with_their_objects(desired);
        crate::management::findings(desired, &self.unmet_needs(desired), &go_on)
    }

    /// The components whose object goes on while the settings of `desired` wait for what is
    /// absent: the graph builds the new object beside it when that is there (unit rules 43,
    /// 50 and 59). The object of the others goes first: a resource of it leaves (P6).
    fn go_on_with_their_objects(&self, desired: &DesiredInstance) -> BTreeSet<ComponentId> {
        let Ok(control) = self.runtime.control() else {
            return BTreeSet::new();
        };
        let publication = control.registry_snapshot();
        let (before, after) = (&*self.applied, &desired.topology);
        let stays = |resource: &ResourceId| after.resources.iter().any(|it| &it.id == resource);
        let mut gone = super::update_planning::changed_resource_recipes(before, after);
        let had = before.resources.iter().map(|it| &it.id);
        gone.extend(had.filter(|resource| !stays(resource)).cloned());
        before.include_resource_dependents(&mut gone);
        let losing = losing_a_store_in_memory(self.current.for_the_graph(), desired);
        let loses_its_store =
            |id: &ComponentId| self.losing_their_store.contains(id) || losing.contains(id);
        let components = after.components.iter();
        let go_on = components.filter(|component| {
            let id = component.descriptor.id();
            let node = publication.observed.components.get(id);
            let is_built = publication.is_constructed(id)
                && node.is_some_and(|node| {
                    matches!(
                        node.realization,
                        RealizationState::Created | RealizationState::Blocked
                    )
                });
            let mut earlier = before.components.iter();
            let earlier = earlier.find(|it| it.descriptor.id() == id);
            if !is_built || earlier.is_none_or(|it| it.role != component.role) {
                return false;
            }
            let switch = publication.new_objects.get(id);
            let switch = switch.filter(|object| object.switches_to.is_some());
            let loses_a_resource = match switch {
                Some(object) => !object.active_resources.is_disjoint(&gone),
                None => gone
                    .iter()
                    .any(|resource| before.component_resource_users(resource).contains(id)),
            };
            !loses_a_resource && !loses_its_store(id)
        });
        go_on
            .map(|component| component.descriptor.id().clone())
            .collect()
    }

    /// What a user should know of `desired` that holds nothing back.
    pub(super) fn warnings_of(&self, desired: &DesiredInstance) -> Vec<crate::management::Warning> {
        let components = desired.topology.components.iter();
        let ports = components.filter_map(|component| {
            let ComponentConstruction::Factory(specification) = &component.construction else {
                return None;
            };
            let component_type = self.component_types.get(&specification.implementation)?;
            let ports = component_type.ports(specification).ok()?;
            Some((component.descriptor.id().clone(), ports))
        });
        crate::management::warnings(desired, &ports.collect(), &self.known_stores(desired))
    }

    /// The stores of `desired` of which it is known now what they give: a store in memory, one
    /// that the program gives, and one that is open. A plugin has still to open the others.
    fn known_stores(&self, desired: &DesiredInstance) -> BTreeMap<ResourceId, ResourceHandle> {
        use crate::graph::{QueryStateStoreResource, ResourceEntry};
        let topology = &desired.topology;
        let live = self.runtime.control().ok();
        let live = live.map(|control| control.registry_snapshot());
        let mut stores = BTreeMap::new();
        for resource in &topology.resources {
            let entry = topology.resource_configurations.get(&resource.id);
            let store = match entry {
                Some(ResourceEntry::StateStore {
                    provider: drasi_contracts::resources::ProviderReference::Instance(name),
                    ..
                }) => self.application_stores.get(name).cloned(),
                Some(ResourceEntry::MemoryStateStore { enable_archive }) => {
                    Some(crate::graph::StoreInMemory::shared(*enable_archive))
                }
                _ => None,
            };
            let handle = store.map(|it| QueryStateStoreResource::handle(resource.purpose, it));
            let unchanged = || entry == self.applied.resource_configurations.get(&resource.id);
            let handle = handle.or_else(|| {
                let live = live.as_ref().filter(|_| unchanged())?;
                live.resource(&resource.id).ok()
            });
            if let Some(handle) = handle {
                stores.insert(resource.id.clone(), handle);
            }
        }
        stores
    }

    /// What the components of `desired` need and do not get, and the plugins that are not
    /// installed. A store that a plugin has
    /// still to open is not asked: whether it has an archive is known when it is open.
    fn unmet_needs(&self, desired: &DesiredInstance) -> crate::management::UnmetNeeds {
        let topology = &desired.topology;
        let stores = self.known_stores(desired);
        let given = Given {
            resources: &stores,
            log: topology.log.as_ref().map(|log| &log.store),
        };
        let mut unmet = crate::management::UnmetNeeds::new();
        for component in &topology.components {
            let ComponentConstruction::Factory(specification) = &component.construction else {
                continue;
            };
            let implementation = &specification.implementation;
            let Some(component_type) = self.component_types.get(implementation) else {
                let kind = implementation.name.to_string();
                let missing = crate::status::Problem::PluginMissing { kind };
                unmet.insert(component.descriptor.id().clone(), vec![missing]);
                continue;
            };
            let waits = component_type.unmet_needs(&component.name, specification, given);
            let needs: Vec<_> = waits
                .iter()
                .filter_map(crate::status::Problem::of_need)
                .collect();
            if !needs.is_empty() {
                unmet.insert(component.descriptor.id().clone(), needs);
            }
        }
        unmet
    }

    /// What this process contributes to the environment (5.5): its
    /// configuration store, temporary directory, child instances and the
    /// stores the program supplies.
    pub(super) fn host_facts(&self) -> crate::definition::HostFacts {
        let mut host = crate::definition::HostFacts::new()
            .with_configuration_store(self.keeps())
            .with_child_instances(self.isolation.is_some());
        if let Some(area) = &self.temporary.area {
            host = host.with_temporary_directory(area.directory());
        }
        for name in self.resolver.application_stores() {
            host = host.with_application_store(name);
        }
        for name in self.application_stores.keys() {
            host = host.with_application_store(name.clone());
        }
        #[cfg(test)]
        {
            host.has_the_ids_in_memory = self.runtime.has_the_ids_in_memory();
        }
        host
    }

    /// Gives the components of `desired` their beginnings: those that they have, and a new one
    /// to each whose data has to go with the request. One that was accepted already makes
    /// no new ones.
    pub(super) fn gives_the_beginnings(
        &mut self,
        desired: &mut DesiredInstance,
        directives: &[ChangeDirective],
        is_accepted: bool,
    ) {
        let current = self.current.clone();
        let (before, after) = (&current.desired.topology, &desired.topology);
        let stays = |id: &ComponentId| after.components.iter().any(|it| it.descriptor.id() == id);
        let ids = before.components.iter().map(|it| it.descriptor.id());
        self.left.extend(ids.filter(|id| !stays(id)).cloned());
        let is_in_memory = self.persistence == Persistence::Memory;
        let was_here = |id: &ComponentId| !is_in_memory || self.left.contains(id);
        let begin_again = directives.iter().filter_map(|directive| match directive {
            ChangeDirective::BeginAgain(components) => Some(components),
            _ => None,
        });
        let mut request = beginnings::Request {
            was_here: &|_| false,
            ..beginnings::Request::after(&current.desired)
        };
        if !is_accepted {
            request.begin_again = begin_again.flatten().collect();
            request.moved = self.moved_stores(after);
            request.was_here = &was_here;
        }
        request.gives(desired, &beginnings::new());
    }

    /// The stores that the components do not find again in `after` with what they have there:
    /// each that is not in it, and each whose settings name another place.
    fn moved_stores(&self, after: &DesiredTopology) -> BTreeSet<ResourceId> {
        let before = &self.current.desired.topology;
        let changed = update_planning::changed_resource_recipes(before, after);
        let stays = |id: &ResourceId| {
            after.resources.iter().any(|resource| resource.id == *id)
                && (!changed.contains(id)
                    || matches!(
                        self.resolver.plan_update(id, before, after),
                        Ok(Loss::None | Loss::Object)
                    ))
        };
        let stores = before.resources.iter();
        let stores = stores.filter(|it| it.purpose == crate::graph::ResourcePurpose::StateStore);
        stores
            .map(|it| it.id.clone())
            .filter(|id| !stays(id))
            .collect()
    }

    /// What a proposed configuration is checked against, with these facts ([`Self::host_facts`]).
    /// An instance that was built without a definition has no configuration before its first
    /// one.
    pub(super) fn check_context<'a>(
        &'a self,
        host: &'a crate::definition::HostFacts,
    ) -> crate::definition::CheckContext<'a> {
        let context = crate::definition::CheckContext::new(
            &self.component_types,
            &self.temporary.providers,
            host,
        );
        match self.current.revision {
            0 => context,
            _ => context.with_current(&self.current.desired),
        }
    }

    /// The change that a request makes when the configuration becomes `desired`; None when
    /// `desired` is the form that is used and the request asks for nothing else. The change
    /// leads from the stored form.
    pub(super) fn change_to(
        &self,
        desired: &DesiredInstance,
        request: &str,
        updates: &[AcceptedComponentUpdate],
        directives: Vec<ChangeDirective>,
    ) -> Result<Option<ConfigurationChange>> {
        if self.current.desired == *desired && directives.is_empty() && updates.is_empty() {
            return Ok(None);
        }
        let change = crate::management::journal::change_between(
            &self.stored,
            desired,
            request,
            updates,
            directives,
        )?;
        Ok(Some(change))
    }

    /// Whether the change that is being carried out has still to do with one of
    /// `components`, or with a store: what the graph says of them now is neither the state
    /// before the change nor the state after it.
    pub(super) fn is_at_work_on(&self, components: &BTreeSet<ComponentId>) -> bool {
        if components.is_empty() {
            return false;
        }
        let (applied, topology) = (&*self.applied, &self.current.desired.topology);
        if applied.resource_configurations != topology.resource_configurations {
            return true;
        }
        let Ok(control) = self.runtime.control() else {
            return true;
        };
        let publication = control.registry_snapshot();
        let node = |of: &DesiredTopology, id: &ComponentId| {
            let mut nodes = of.components.iter();
            nodes.find(|node| node.descriptor.id() == id).cloned()
        };
        let connections = |of: &DesiredTopology, id: &ComponentId| -> BTreeSet<EdgeDefinition> {
            let edges = of.relationships.iter().chain(&of.boundary_relationships);
            let edges = edges.map(|edge| &edge.definition);
            edges
                .filter(|edge| &edge.from.component == id || &edge.to.component == id)
                .cloned()
                .collect()
        };
        let updates = self.current.pending_updates.iter();
        let directives = self.current.pending_directives.iter();
        let unfinished: BTreeSet<&ComponentId> = updates
            .map(|update| &update.component_id)
            .chain(directives.map(|directive| &directive.component_id))
            .collect();
        components.iter().any(|id| {
            let used = node(topology, id);
            used.is_some()
                && (unfinished.contains(id)
                    || node(applied, id) != used
                    || connections(applied, id) != connections(topology, id)
                    || crate::lib_core::api::is_changing(&publication, id))
        })
    }

    /// The components that `change` changes, with those at a connection or on a resource
    /// that it changes.
    pub(super) fn touched_by(&self, change: &ConfigurationChange) -> BTreeSet<ComponentId> {
        let mut touched = BTreeSet::new();
        let mut touch = |record: &ChangeRecord| match record {
            ChangeRecord::Component(component) => {
                touched.insert(component.id.clone());
            }
            ChangeRecord::Connection(connection) => {
                touched.insert(connection.producer.clone());
                touched.insert(connection.subscriber.clone());
            }
            ChangeRecord::Resource(resource) => {
                let topology = &self.current.desired.topology;
                touched.extend(topology.component_resource_users(&resource.id));
            }
            ChangeRecord::Instance(_) | ChangeRecord::Graph(_) => {}
        };
        for operation in &change.operations {
            match operation {
                ConfigurationOperation::Added { record } => touch(record),
                ConfigurationOperation::Updated { before, after, .. } => {
                    touch(before);
                    touch(after);
                }
                ConfigurationOperation::Deleted { before } => touch(before),
            }
        }
        for directive in &change.directives {
            touched.extend(directive.components().iter().cloned());
        }
        touched
    }

    /// The components that `change` can stop by what it says of them: it adds, changes or
    /// removes their entry, asks something for them once, or changes or removes a resource that
    /// they use. A connection is in the entry of its reader, so it says nothing of the sender.
    pub(super) fn changed_by(&self, change: &ConfigurationChange) -> BTreeSet<ComponentId> {
        let topology = &self.current.desired.topology;
        let records = change.operations.iter().flat_map(|operation| {
            let (one, other) = match operation {
                ConfigurationOperation::Added { record } => (record, None),
                ConfigurationOperation::Updated { before, after, .. } => (before, Some(after)),
                ConfigurationOperation::Deleted { before } => (before, None),
            };
            std::iter::once(one).chain(other)
        });
        let components = records.flat_map(|record| match record {
            ChangeRecord::Component(component) => BTreeSet::from([component.id.clone()]),
            ChangeRecord::Connection(connection) => BTreeSet::from([connection.subscriber.clone()]),
            ChangeRecord::Resource(resource) => topology.component_resource_users(&resource.id),
            ChangeRecord::Instance(_) | ChangeRecord::Graph(_) => BTreeSet::new(),
        });
        let directives = change.directives.iter();
        let named = directives.flat_map(|directive| directive.components().iter().cloned());
        components.chain(named).collect()
    }
}
