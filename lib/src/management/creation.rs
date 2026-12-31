// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Check point 2 (creation, 5.5): the stored configuration matched again
//! with this run's values and this process's facts, at each start and at
//! each build of a component.

use std::sync::Arc;

use tokio::sync::watch;

use super::{CommittedConfiguration, DesiredInstance};
use crate::definition::{CheckContext, DefinitionIssue, HostFacts, ProviderRegistry};
use crate::graph::{ComponentId, ComponentTypeRegistry};

/// Matches the stored state `desired` at a start, after its references
/// resolved with this run's values and before it is reconciled. A problem of
/// no component in particular refuses the start: an application store the
/// program does not supply (R3), a temporary store without a temporary
/// directory (M1.m).
/// A component that does not match is not created when it is built, and the
/// rest start.
///
/// # Errors
///
/// Returns the problems that refuse the start, each at its place.
pub(crate) fn check_start(
    desired: &DesiredInstance,
    component_types: &ComponentTypeRegistry,
    providers: &ProviderRegistry,
    host: &HostFacts,
) -> anyhow::Result<()> {
    let mut problems = application_stores(desired, host);
    match crate::definition::check_creation(
        desired,
        &CheckContext::new(component_types, providers, host),
    ) {
        Ok(failed) => {
            for (component, issues) in failed {
                for issue in issues {
                    log::warn!("component {component} will not be created: {issue}");
                }
            }
        }
        Err(error) => problems.extend(error.issues),
    }
    anyhow::ensure!(
        problems.is_empty(),
        "{}",
        problems
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ")
    );
    Ok(())
}

/// The stores of the program that the configuration declares and the program does
/// not supply (R3).
fn application_stores(desired: &DesiredInstance, host: &HostFacts) -> Vec<DefinitionIssue> {
    let mut problems = Vec::new();
    for provider in &desired.providers {
        if provider.role == crate::definition::ResourceRole::StateStore
            && crate::definition::is_application_kind(&provider.kind)
            && !host.application_stores.contains(&provider.name)
        {
            problems.push(DefinitionIssue::new(
                format!("{}.{}.kind", provider.role.section(), provider.name),
                format!(
                    "store `{0}` requires a store of the program [R3]; the program supplies no \
                     store `{0}`: supply one (`DrasiLibBuilder::with_state_store`, or the \
                     host's resolver), or remove `{0}`",
                    provider.name
                ),
            ));
        }
    }
    problems
}

/// Check point 2 at each build of a component.
pub(crate) struct ManagedCreationCheck {
    pub(crate) component_types: watch::Receiver<ComponentTypeRegistry>,
    pub(crate) providers: ProviderRegistry,
    pub(crate) host: HostFacts,
    pub(crate) desired: watch::Receiver<CommittedConfiguration>,
}

impl crate::graph::CreationCheck for ManagedCreationCheck {
    fn check(&self, component: &ComponentId, of_the_change: bool) -> anyhow::Result<()> {
        let component_types = self.component_types.borrow().clone();
        let committed = self.desired.borrow().clone();
        // What the change removes is in the graph until its end, with its own settings.
        let has_it = |desired: &DesiredInstance| {
            let mut components = desired.topology.components.iter();
            components.any(|it| it.descriptor.id() == component)
        };
        let desired = match of_the_change && has_it(&committed.desired) {
            true => committed.desired,
            false => committed.for_the_graph().clone(),
        };
        crate::definition::check_build(
            &desired,
            &CheckContext::new(&component_types, &self.providers, &self.host),
            component,
        )
    }
}

/// Installs check point 2 for every build of `runtime`'s graph.
pub(crate) fn install(
    runtime: &crate::graph::runtime::Runtime,
    check: ManagedCreationCheck,
) -> anyhow::Result<()> {
    runtime.set_creation_check(Arc::new(check))?;
    Ok(())
}
