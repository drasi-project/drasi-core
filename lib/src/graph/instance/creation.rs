// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::graph::{ComponentId, GraphError, GraphResult};

/// The IDs that DrasiLib gives to the new components of one request. Each is for one of them,
/// and the same request gets the same IDs when it comes again.
pub(crate) struct ComponentIds {
    issued: std::collections::BTreeSet<ComponentId>,
    allocations: Vec<crate::management::ComponentIdAllocation>,
    replay: Option<Vec<crate::management::ComponentIdAllocation>>,
    allow_external: bool,
}

impl ComponentIds {
    pub(crate) fn for_request(
        allow_external: bool,
        replay: Option<Vec<crate::management::ComponentIdAllocation>>,
    ) -> Self {
        Self {
            issued: Default::default(),
            allocations: Vec::new(),
            replay,
            allow_external,
        }
    }

    /// Allocate the identity of one new component in this construction request.
    pub(crate) fn allocate(&mut self) -> GraphResult<ComponentId> {
        self.allocate_requested(None)
    }

    /// Allocate an omitted ID or accept the exact requested UUID when this
    /// instance permits external IDs. This setting cannot be supplied by callers.
    pub(crate) fn allocate_requested(
        &mut self,
        requested: Option<ComponentId>,
    ) -> GraphResult<ComponentId> {
        if let Some(id) = &requested {
            if !self.allow_external {
                return Err(GraphError::ExternalComponentId {
                    component: id.clone(),
                });
            }
        }
        let id = match &self.replay {
            Some(replay) => {
                let allocation = replay.get(self.allocations.len()).ok_or_else(|| {
                    GraphError::topology("creation retry changed its allocation count")
                })?;
                if allocation.requested != requested {
                    return Err(GraphError::topology(
                        "creation retry changed a requested identity",
                    ));
                }
                allocation.assigned.clone()
            }
            None => requested.clone().unwrap_or_else(ComponentId::generate),
        };
        self.allocations
            .push(crate::management::ComponentIdAllocation {
                requested,
                assigned: id.clone(),
            });
        self.issued.insert(id.clone());
        Ok(id)
    }

    /// Allocate the predictable identity DrasiLib derived for one new
    /// component of this construction request (7.2). It is DrasiLib's own
    /// allocation, not a requested ID; a retried request derives the same
    /// one.
    pub(crate) fn allocate_predictable(&mut self, id: ComponentId) -> GraphResult<ComponentId> {
        if let Some(replay) = &self.replay {
            let allocation = replay.get(self.allocations.len()).ok_or_else(|| {
                GraphError::topology("creation retry changed its allocation count")
            })?;
            if allocation.requested.is_some() || allocation.assigned != id {
                return Err(GraphError::topology(
                    "creation retry changed a predictable identity",
                ));
            }
        }
        self.allocations
            .push(crate::management::ComponentIdAllocation {
                requested: None,
                assigned: id.clone(),
            });
        self.issued.insert(id.clone());
        Ok(id)
    }

    pub(crate) fn finish(&self) -> GraphResult<Vec<crate::management::ComponentIdAllocation>> {
        if self
            .replay
            .as_ref()
            .is_some_and(|prior| prior.len() != self.allocations.len())
        {
            return Err(GraphError::topology("creation retry omitted an allocation"));
        }
        Ok(self.allocations.clone())
    }

    pub(crate) fn require_owned(&self, owner: &ComponentId) -> GraphResult<()> {
        if !self.issued.contains(owner) {
            return Err(GraphError::ExternalComponentId {
                component: owner.clone(),
            });
        }
        Ok(())
    }
}
