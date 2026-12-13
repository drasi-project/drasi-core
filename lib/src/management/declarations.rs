// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Identities and normalization of the stored components.

use std::collections::BTreeMap;

use crate::graph::{ComponentConflict, GraphError};

pub(super) fn identities(desired: &super::DesiredInstance) -> Vec<ComponentConflict> {
    desired
        .topology
        .components
        .iter()
        .map(ComponentConflict::from_desired)
        .collect()
}

pub(super) fn normalize(desired: &mut super::DesiredInstance) -> anyhow::Result<()> {
    let mut ids = BTreeMap::new();
    let mut names = BTreeMap::new();
    for identity in identities(desired) {
        if let Some(existing) = ids.insert(identity.id.clone(), identity.clone()) {
            return Err(GraphError::DuplicateComponentId {
                existing: Box::new(existing),
            }
            .into());
        }
        if let Some(existing) = names.insert(identity.name.clone(), identity.clone()) {
            return Err(GraphError::DuplicateComponentName {
                existing: Box::new(existing),
            }
            .into());
        }
    }
    Ok(())
}
