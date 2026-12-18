// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;

/// The kind of the Host's source time-merge storage.
pub const HOST_SOURCE_TIME_MERGE_STORAGE: &str =
    drasi_contracts::resources::SOURCE_TIME_MERGE_STORAGE_KIND;

/// The `sourceTimeMergeStorage` entry of the Host's implementation for one
/// merger's independent persistent storage owner.
///
/// Declare `state_store` as this resource's sole `StateStore` dependency, and bind
/// this graph-owned resource to the merger's `storage` slot. The provider is the
/// actual declared handle, not a second open inferred from a path or name.
pub fn source_time_merge_storage(
    component: ComponentId,
    state_store: ResourceId,
) -> Result<SourceTimeMergeStorageConfig> {
    Ok(SourceTimeMergeStorageConfig {
        implementation: ImplementationIdentity::try_new(HOST_SOURCE_TIME_MERGE_STORAGE, "1")?,
        configuration_version: 1,
        component,
        state_store,
    })
}

pub(super) fn validate(
    config: &SourceTimeMergeStorageConfig,
    specification: &ResourceSpecification,
    dependencies: &BTreeMap<ResourceId, ResourcePurpose>,
) -> Result<()> {
    anyhow::ensure!(
        specification.purpose == ResourcePurpose::StateStore
            && specification.ownership == ResourceOwnership::Graph
            && config.configuration_version > 0
            && config.state_store != specification.id,
        "time merge storage requires a graph-owned state store declaration"
    );
    anyhow::ensure!(
        dependencies
            == &BTreeMap::from([(config.state_store.clone(), ResourcePurpose::StateStore)]),
        "time merge storage must declare exactly its actual state-store dependency"
    );
    Ok(())
}

pub(super) fn validate_owner(
    config: &SourceTimeMergeStorageConfig,
    resource: &ResourceId,
    topology: &DesiredTopology,
) -> Result<()> {
    for component in &topology.components {
        if let ComponentConstruction::Factory(specification) = &component.construction {
            if specification.descriptor.id() == &config.component
                || specification
                    .dependencies
                    .values()
                    .flatten()
                    .any(|id| id == resource)
            {
                anyhow::ensure!(
                    specification.descriptor.id() == &config.component
                        && specification.role == ComponentRole::ContinuousModel
                        && specification
                            .dependencies
                            .get("storage")
                            .is_some_and(|ids| ids.as_slice() == std::slice::from_ref(resource)),
                    "time merge storage may only be bound to its owning merger"
                );
            }
        }
    }
    Ok(())
}

pub(super) fn resolve(
    config: &SourceTimeMergeStorageConfig,
    instance: &str,
    graph: &str,
    specification: &ResourceSpecification,
    dependencies: &BTreeMap<ResourceId, ResourceHandle>,
) -> Result<ResourceHandle> {
    validate(config, specification, &dependency_roles(dependencies))?;
    let supported =
        source_time_merge_storage(config.component.clone(), config.state_store.clone())?;
    anyhow::ensure!(
        config.implementation == supported.implementation
            && config.configuration_version == supported.configuration_version,
        "unsupported time merge storage implementation or configuration version"
    );
    let provider = dependencies
        .get(&config.state_store)
        .context("time merge state store is unavailable")?
        .get::<QueryStateStoreResource>()?;
    Ok(SourceTimeMergeStorage::new(
        instance,
        graph,
        config.component.clone(),
        provider.0.clone(),
    )?
    .resource())
}
