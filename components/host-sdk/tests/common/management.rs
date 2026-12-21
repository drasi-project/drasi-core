// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Shortcuts over DrasiLib's change API for tests: a desired configuration
//! applied as operations, supplied objects, and waits for the graph.
#![allow(dead_code)]

use drasi_lib::DrasiLib;

/// Applies the desired configuration `desired` as the request `request`
/// at the revision `expected`: the operations from the accepted
/// configuration to `desired`, through [`DrasiLib::apply_operations`].
/// A request ID that was accepted already, with `desired` still the
/// accepted configuration, answers with its receipt.
pub async fn apply_desired(
    core: &DrasiLib,
    expected: u64,
    request: &str,
    desired: drasi_lib::management::DesiredInstance,
) -> drasi_lib::Result<drasi_lib::management::AcceptanceReceipt> {
    let current = core.configuration()?;
    let operations =
        drasi_lib::management::configuration_change(&current, &desired, request, &[], Vec::new())?
            .map(|change| change.operations)
            .unwrap_or_default();
    // A request already accepted, whose result is still the accepted
    // configuration, answers with its receipt.
    if operations.is_empty() {
        if let Some(receipt) = core.receipt(request).await? {
            return Ok(receipt);
        }
    }
    core.apply_operations(expected, request, &operations, Vec::new())
        .await
}

/// Whether the instance has applied its accepted revision, is Settled,
/// has nothing that needs fixing, no resource of the graph failed, and the
/// graph realizes the accepted topology: every resource and component
/// created and every relationship bound, each component running unless it
/// was stopped on request, the instance is not running or it does not
/// start by itself.
pub async fn converged(core: &DrasiLib) -> drasi_lib::Result<bool> {
    use drasi_lib::graph::{
        BindingState, ComponentLifecycle, RealizationState, ResourceRealization,
    };
    let status = core.status().await?;
    // An unconfirmed configuration is not converged.
    let Ok(configuration) = core.configuration() else {
        return Ok(false);
    };
    let desired = &configuration.desired.topology;
    let observed = core.graph_control()?.observed();
    let graph = desired.resources.iter().all(|resource| {
        observed.resources.get(&resource.id).is_some_and(|state| {
            state.realization == ResourceRealization::Created && state.failure.is_none()
        })
    }) && desired.components.iter().all(|node| {
        observed
            .components
            .get(node.descriptor.id())
            .is_some_and(|actual| {
                actual.realization == RealizationState::Created
                    && actual.failure.is_none()
                    && match actual.lifecycle {
                        ComponentLifecycle::Running => true,
                        ComponentLifecycle::Stopped => {
                            actual.lifecycle_requested
                                || !status.running
                                || !node.lifecycle.auto_start
                        }
                        _ => false,
                    }
            })
    }) && desired.relationships.iter().all(|edge| {
        observed
            .relationships
            .get(&edge.definition)
            .is_some_and(|state| state.binding == BindingState::Bound)
    });
    Ok(status.error.is_none()
        && status.applied_revision == Some(status.accepted_revision)
        && status.change == drasi_lib::status::ChangeStatus::Settled
        && status.needs_fixing.is_empty()
        && configuration.pending_updates.is_empty()
        && observed
            .resources
            .values()
            .all(|resource| resource.failure.is_none())
        && graph)
}

/// Supplies the objects of `batch`: `.provide(batch)` on an empty partial
/// definition.
pub async fn provide(
    core: &DrasiLib,
    batch: drasi_lib::graph::ComponentBatch,
) -> drasi_lib::Result<drasi_lib::management::ApplyOutcome> {
    core.apply(drasi_lib::management::Request::merge(
        drasi_lib::definition::GraphDefinition::new(),
    ))
    .provide(batch)
    .await
}

/// Supplies the object of `addition` and returns its handle once the graph
/// declares it.
pub async fn add_component(
    core: &DrasiLib,
    addition: drasi_lib::graph::ComponentAddition,
) -> anyhow::Result<drasi_lib::graph::ComponentHandle> {
    let id = addition.definition.descriptor.id().clone();
    let mut definition = drasi_lib::management::DesiredInstance::default().topology;
    definition.components.push(addition.definition);
    definition.resources = addition.resources;
    provide(
        core,
        drasi_lib::graph::ComponentBatch {
            definition,
            bindings: addition.bindings,
        },
    )
    .await?;
    declared(core, &id).await
}

/// The handle of the component `id`, once the graph declares it.
pub async fn declared(
    core: &DrasiLib,
    id: &drasi_lib::graph::ComponentId,
) -> anyhow::Result<drasi_lib::graph::ComponentHandle> {
    use futures::StreamExt as _;
    let mut updates = Box::pin(core.watch());
    loop {
        if let Ok(handle) = core.graph_control()?.component_handle_by_id(id) {
            return Ok(handle);
        }
        if updates.next().await.is_none() {
            anyhow::bail!("the instance stopped reporting its status before {id} was declared");
        }
    }
}

/// Adds the continuous model `name` with `add_continuous_model`, and waits
/// until the graph settles on the change.
pub async fn add_continuous_model(
    core: &DrasiLib,
    name: &str,
    model: impl drasi_lib::IntoEntry,
) -> drasi_lib::Result<drasi_lib::management::ApplyOutcome> {
    let outcome = core.add_continuous_model(name, model).await?;
    core.settled(outcome.revision()).await?;
    Ok(outcome)
}

/// Updates the component `name` with `update_component`, and waits until
/// the graph settles on the change.
pub async fn update_component(
    core: &DrasiLib,
    name: &str,
    edit: impl FnOnce(drasi_lib::Entry) -> drasi_lib::Entry + Send + 'static,
) -> drasi_lib::Result<drasi_lib::status::Settled> {
    let outcome = core.update_component(name, edit).await?;
    core.settled(outcome.revision()).await
}

/// Applies `request` and waits until the graph settles on it.
pub async fn apply_settled(
    core: &DrasiLib,
    request: impl Into<drasi_lib::management::Request>,
) -> drasi_lib::Result<drasi_lib::management::ApplyOutcome> {
    let outcome = core.apply(request).await?;
    core.settled(outcome.revision()).await?;
    Ok(outcome)
}

/// The standard component factories and `query`, the query plugin's
/// factory, as one registry for `with_component_factories`.
pub fn query_factories(
    query: std::sync::Arc<dyn drasi_lib::graph::ComponentFactory>,
) -> drasi_lib::graph::GraphResult<drasi_lib::graph::FactoryRegistry> {
    with_query_factory(drasi_lib::graph::FactoryRegistry::standard(), query)
}

/// `factories` with `query`, the query plugin's factory, unless it already
/// has a factory of the same implementation.
pub fn with_query_factory(
    mut factories: drasi_lib::graph::FactoryRegistry,
    query: std::sync::Arc<dyn drasi_lib::graph::ComponentFactory>,
) -> drasi_lib::graph::GraphResult<drasi_lib::graph::FactoryRegistry> {
    if factories.get(&query.descriptor().implementation).is_none() {
        factories.register(query)?;
    }
    Ok(factories)
}

/// Allocates the IDs of the components a test supplies: fresh UUIDs, which
/// the instance accepts when it allows external component IDs.
pub struct Ids;

impl Ids {
    /// A fresh component ID.
    pub fn allocate(&mut self) -> drasi_lib::graph::GraphResult<drasi_lib::graph::ComponentId> {
        Ok(drasi_lib::graph::ComponentId::generate())
    }
}

/// Supplies the batch `construct` builds, its IDs from [`Ids`], and returns
/// the receipt.
pub async fn create_components<E>(
    core: &DrasiLib,
    construct: impl FnOnce(&mut Ids) -> Result<drasi_lib::graph::ComponentBatch, E>,
) -> anyhow::Result<drasi_lib::management::AcceptanceReceipt>
where
    anyhow::Error: From<E>,
{
    let batch = construct(&mut Ids)?;
    Ok(provide(core, batch).await?.receipt)
}
