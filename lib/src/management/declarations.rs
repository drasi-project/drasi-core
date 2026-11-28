// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Identities and normalization shared by graph components and query records.

use std::collections::{BTreeMap, BTreeSet};

use crate::computation::v1::{ComponentConflict, GraphError};

pub(super) fn identities(desired: &super::DesiredInstance) -> Vec<ComponentConflict> {
    desired
        .topology
        .components
        .iter()
        .map(ComponentConflict::from_desired)
        .chain(desired.queries.iter().map(super::QueryRecord::conflict))
        .collect()
}

pub(super) fn validate_transition(
    previous: &super::DesiredInstance,
    desired: &super::DesiredInstance,
) -> anyhow::Result<()> {
    let remaining: BTreeSet<_> = identities(desired)
        .into_iter()
        .map(|component| component.id)
        .collect();
    let removed: BTreeSet<_> = identities(previous)
        .into_iter()
        .map(|component| component.id)
        .filter(|id| !remaining.contains(id))
        .collect();
    for consumer in &desired.queries {
        for reference in consumer.references() {
            if let Some(id) = reference.as_id().filter(|id| removed.contains(*id)) {
                anyhow::bail!("component {id} is depended on by {}; remove its reference before removing the component", consumer.id);
            }
        }
    }
    Ok(())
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
    let bindings = names
        .into_iter()
        .map(|(name, identity)| (name, identity.id))
        .collect();
    for record in &mut desired.queries {
        record.validate()?;
        record.bind_names(&bindings);
        record.validate()?;
    }
    desired
        .queries
        .sort_by(|left, right| left.id.cmp(&right.id));
    Ok(())
}
