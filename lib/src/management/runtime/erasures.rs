// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The erase of what a component has left outside the graph when no object of it is there that
//! can be told (P10): an earlier program accepted the removal, a put-back took the component out
//! with its data, or it was removed before this program had built it.
//!
//! An erase is open as long as the store has its directive, and the graph knows whose data can
//! be there ([`GraphControl::has_left_data`]). Once in each program, when the configuration is
//! carried out, the graph gets such a component beside it, as it was when it was removed. It has
//! no connection, does not start, and has a name of its own, so nothing waits for it. It stays as
//! long as the graph builds it. Then a pass removes it as every other component, and that tells
//! its object. One without an object leaves its erase open for the next program.

use super::*;
use crate::{graph::LifecycleState::Disposing, lib_core::api::state::is_changing};

/// The components that the graph gets only to erase what they have left.
#[derive(Default)]
pub(super) struct Erasures {
    /// Those that the graph has, or gets with this pass. Each is alone, as the configuration had
    /// it last.
    parts: BTreeMap<ComponentId, DesiredTopology>,
    /// The graph has had these once in this program, or has refused them. They come no more.
    pub(super) tried: BTreeSet<ComponentId>,
}

/// What comes next for an erase.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Next {
    /// The graph gets the component.
    Comes,
    /// The graph builds its object, or will try that again by itself.
    IsBuilt,
    /// A pass removes it.
    Leaves,
    /// Its removal has begun and failed, or another one that failed has held it up. It is tried
    /// again as every other one.
    HasFailed,
}

/// Whether nothing of the component is left: the graph does not have it, and an object of it was
/// told, or none has ever had data.
pub(super) fn is_erased(control: &GraphControl, id: &ComponentId) -> bool {
    let graph = control.desired_snapshot();
    graph.component_by_id(id).is_none() && !control.has_left_data(id)
}

impl Driver {
    /// The removed components whose erase the store does not have as done.
    pub(super) fn to_erase(&self) -> BTreeSet<ComponentId> {
        let desired = &self.basis.current.for_the_graph().topology;
        let directives = self.basis.current.pending_directives.iter();
        let erases = directives.filter(|it| it.action == crate::management::DirectiveAction::Erase);
        let ids = erases.map(|it| &it.component_id);
        ids.filter(|id| !desired.has_component(id))
            .cloned()
            .collect()
    }

    fn next_of_each(&self) -> BTreeMap<ComponentId, Next> {
        let Ok(control) = self.basis.runtime.control() else {
            return BTreeMap::new();
        };
        let publication = control.registry_snapshot();
        let next_of = |id: ComponentId| {
            let next = match publication.observed.components.get(&id) {
                None if self.erasures.tried.contains(&id) => None,
                None => control.has_left_data(&id).then_some(Next::Comes),
                // One that this program removes is not here only to erase.
                Some(_) if !self.erasures.parts.contains_key(&id) => None,
                Some(node) if node.clean_up_failed() || node.state() == Disposing => {
                    Some(Next::HasFailed)
                }
                Some(_) if is_changing(&publication, &id) => Some(Next::IsBuilt),
                Some(_) => Some(Next::Leaves),
            };
            next.map(|next| (id, next))
        };
        self.to_erase().into_iter().filter_map(next_of).collect()
    }

    /// The components that the graph has, or gets, only to erase.
    pub(super) fn erasing(&self) -> BTreeSet<ComponentId> {
        self.next_of_each().into_keys().collect()
    }

    /// Whether the configuration is carried out, and no change is in the way of an erase.
    fn can_erase(&self) -> bool {
        let status = self.status.borrow();
        let is_carried_out = status.applied || !status.waiting.is_empty();
        let has_followed = is_carried_out && !status.reconciling && status.error.is_none();
        has_followed
            && self.confirmed.load(Ordering::Acquire)
            && !self.shutdown.load(Ordering::Acquire)
            && self.open.is_none()
            && !self.is_between()
    }

    /// Whether a pass is due for an erase.
    pub(super) fn an_erase_is_due(&self) -> bool {
        let mut next = self.next_of_each().into_values();
        self.can_erase() && next.any(|next| matches!(next, Next::Comes | Next::Leaves))
    }

    /// Whether a publication of the graph can make that pass due.
    pub(super) fn waits_for_an_erase(&self) -> bool {
        !self.erasures.parts.is_empty()
    }

    /// The erases that begin with this pass. The journal says what each component was. None begins
    /// before the configuration is carried out.
    ///
    /// # Errors
    ///
    /// Returns an error when the store does not give its journal.
    pub(super) async fn what_comes(&mut self) -> Result<BTreeSet<ComponentId>> {
        let mut comes = self.next_of_each();
        comes.retain(|_, next| *next == Next::Comes && self.can_erase());
        let comes: BTreeSet<_> = comes.into_keys().collect();
        if comes.is_empty() {
            return Ok(comes);
        }
        let changes = match self.store.configuration_changes(0).await {
            Ok(changes) => changes,
            // The journal keeps the entry of each erase that is open.
            Err(error) => match error.downcast_ref::<ManagementError>() {
                Some(ManagementError::ChangesNotRetained { retained_after, .. }) => {
                    self.store.configuration_changes(*retained_after).await?
                }
                _ => return Err(error),
            },
        };
        let mut sought = comes.clone();
        let mut configuration = self.basis.stored.desired.clone();
        for change in changes.iter().rev() {
            if sought.is_empty() {
                break;
            }
            let back = change.reversed_operations();
            let Ok(earlier) = crate::management::apply_change(&configuration, &back) else {
                break;
            };
            configuration = earlier;
            let (topology, _) = compiled(&configuration, ComponentTypeRegistry::default());
            for id in sought.extract_if(.., |id| topology.has_component(id)) {
                let part = topology.alone(&id);
                self.erasures.parts.insert(id, part);
            }
        }
        Ok(comes)
    }

    /// What the graph gets: `configuration`, and beside it those that come and those that it
    /// builds. While the configuration has a resource of one of these in another form, the graph
    /// does not get it. What the configuration has again leaves first, and the next pass brings
    /// it as any new component.
    pub(super) fn with_erasures(
        &self,
        configuration: &DesiredTopology,
        comes: &BTreeSet<ComponentId>,
    ) -> Result<DesiredTopology> {
        let next = self.next_of_each();
        let mut all = configuration.clone();
        all.holds_back(&self.what_is_back(configuration));
        for (id, part) in &self.erasures.parts {
            let is_built = self.open.is_none() && next.get(id) == Some(&Next::IsBuilt);
            let fits = part
                .resources
                .iter()
                .map(|resource| &resource.id)
                .all(|id| all.has_whole(part, id) || !all.resources.iter().any(|it| it.id == *id));
            if !fits || !(is_built || comes.contains(id)) {
                continue;
            }
            let mut part = part.clone();
            for node in &mut part.components {
                let names = all.components.iter().map(|it| &it.name);
                let mut name = ComponentName::try_new(format!("{}-{id}", node.name))?;
                while names.clone().any(|it| *it == name) {
                    name = ComponentName::try_new(format!("{name}-{id}"))?;
                }
                node.name = name;
            }
            all.keeps(&part, &BTreeSet::from([id.clone()]));
        }
        Ok(all)
    }

    /// The components that the configuration has again while the graph has them only to erase.
    pub(super) fn what_is_back(&self, configuration: &DesiredTopology) -> BTreeSet<ComponentId> {
        let parts = self.erasures.parts.keys();
        let back = parts.filter(|id| configuration.has_component(id));
        back.cloned().collect()
    }

    /// The graph has made the pass in which `comes` were to begin. What has left it and was not
    /// told stays to be erased, and the log says so.
    pub(super) fn has_made_the_pass(
        &mut self,
        comes: &BTreeSet<ComponentId>,
        control: &GraphControl,
    ) {
        for id in self.to_erase() {
            let part = self.erasures.parts.get(&id);
            if (part.is_none() && !comes.contains(&id)) || !control.has_left_data(&id) {
                continue;
            }
            let node = part.and_then(|part| part.components.first());
            let name = node.map_or_else(String::new, |node| format!("`{}` ", node.name));
            log::warn!(
                "What the removed component {name}({id}) has left outside is not erased, and the \
                 next start of the program tries again"
            );
        }
        let (graph, erasures) = (&self.basis.applied, &mut self.erasures);
        let desired = &self.basis.current.for_the_graph().topology;
        erasures.tried.extend(comes.iter().cloned());
        erasures.tried.retain(|id| !desired.has_component(id));
        let is_part = |id: &ComponentId| graph.has_component(id) && !desired.has_component(id);
        erasures.parts.retain(|id, _| is_part(id));
    }
}
