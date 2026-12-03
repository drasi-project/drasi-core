// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::graph::QueryDeclaration;
use anyhow::Context as _;

mod batch;
mod handles;
mod inputs;
mod update;

pub(super) fn bind_inputs(
    config: &mut QueryConfig,
    publication: &GraphRegistrySnapshot,
) -> Vec<DependencyWait> {
    let mut waiting = Vec::new();
    for input in &mut config.inputs {
        if let Some(name) = input.component.as_name() {
            if let Some(node) = publication.desired.component_by_name(name) {
                input.component =
                    crate::config::ComponentReference::by_id(node.descriptor.id().clone());
            } else {
                waiting.push(DependencyWait::ComponentName { name: name.clone() });
            }
        }
    }
    if let Some(provider) = &mut config.bootstrap_provider {
        if let Some(name) = provider.as_name() {
            if let Some(node) = publication.desired.component_by_name(name) {
                *provider = crate::config::ComponentReference::by_id(node.descriptor.id().clone());
            } else {
                waiting.push(DependencyWait::ComponentName { name: name.clone() });
            }
        }
    }
    waiting
}

fn declaration_id(query: &ComponentId) -> anyhow::Result<ResourceId> {
    let encoded: String = query
        .as_str()
        .bytes()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(ResourceId::try_new(format!("query-declaration/{encoded}"))?)
}
