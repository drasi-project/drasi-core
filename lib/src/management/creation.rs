// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Check point 2 (creation, 5.5): the stored configuration matched again
//! with this run's values and this process's facts, at each start and at
//! each build of a component.

use std::collections::BTreeSet;
use std::sync::Arc;

use tokio::sync::watch;

use super::{CommittedConfiguration, DesiredInstance};
use crate::definition::{CheckContext, DefinitionIssue, HostFacts, ProviderRegistry};
use crate::graph::{ComponentConstruction, ComponentId, FactoryRegistry};

/// Matches the stored state `desired` at a start, after its references
/// resolved with this run's values and before it is reconciled. A problem of
/// no component in particular refuses the start: an application component
/// the program supplies no constructor for, or a constructor for one the
/// configuration does not declare, an application store the program does
/// not supply (R3), a temporary store without a temporary directory (M1.m).
/// A component that does not match is not created when it is built, and the
/// rest start.
///
/// # Errors
///
/// Returns the problems that refuse the start, each at its place.
pub(crate) fn check_start(
    desired: &DesiredInstance,
    factories: &FactoryRegistry,
    providers: &ProviderRegistry,
    host: &HostFacts,
) -> anyhow::Result<()> {
    let mut problems = application_objects(desired, host);
    match crate::definition::check_creation(desired, &CheckContext::new(factories, providers, host))
    {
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

/// The application objects the configuration declares and the program does
/// not supply, or the program supplies and the configuration does not
/// declare (R3).
fn application_objects(desired: &DesiredInstance, host: &HostFacts) -> Vec<DefinitionIssue> {
    let declared: BTreeSet<String> = desired
        .topology
        .components
        .iter()
        .filter_map(|component| match &component.construction {
            ComponentConstruction::Factory(specification)
                if crate::application::kinds::is_application(&specification.implementation) =>
            {
                Some(component.name.to_string())
            }
            _ => None,
        })
        .collect();
    let mut problems = Vec::new();
    let missing: Vec<_> = declared
        .difference(&host.application_components)
        .cloned()
        .collect();
    if !missing.is_empty() {
        problems.push(DefinitionIssue::new(
            "",
            format!(
                "the configuration declares application components the program supplies no \
                 constructor for: {} [R3]",
                missing.join(", ")
            ),
        ));
    }
    let extra: Vec<_> = host
        .application_components
        .difference(&declared)
        .cloned()
        .collect();
    if !extra.is_empty() {
        problems.push(DefinitionIssue::new(
            "",
            format!(
                "the program supplies constructors for application components the configuration \
                 does not declare: {} [R3]",
                extra.join(", ")
            ),
        ));
    }
    for provider in &desired.providers {
        if provider.section == crate::definition::ProviderSection::Storage
            && provider.kind == crate::definition::APPLICATION_KIND
            && !host.application_stores.contains_key(&provider.name)
        {
            problems.push(DefinitionIssue::new(
                format!("{}.{}.kind", provider.section.key(), provider.name),
                format!(
                    "the program supplies no store `{}` [R3]; an application store is supplied \
                     with `DrasiLibBuilder::with_index_provider` or by the host's resolver",
                    provider.name
                ),
            ));
        }
    }
    problems
}

/// Check point 2 at each build of a component, which the graph makes after
/// the factory declares the instance with this build's values.
pub(crate) struct ManagedCreationCheck {
    pub(crate) factories: FactoryRegistry,
    pub(crate) providers: ProviderRegistry,
    pub(crate) host: HostFacts,
    pub(crate) desired: watch::Receiver<CommittedConfiguration>,
}

impl crate::graph::CreationCheck for ManagedCreationCheck {
    fn check(
        &self,
        component: &ComponentId,
        declared: &drasi_contracts::InstanceDeclaration,
    ) -> anyhow::Result<()> {
        let desired = self.desired.borrow().desired.clone();
        crate::definition::check_build(
            &desired,
            &CheckContext::new(&self.factories, &self.providers, &self.host),
            component,
            declared,
        )
    }
}

/// Installs check point 2 for every build of `runtime`'s graph.
pub(crate) fn install(runtime: &crate::graph::runtime::Runtime, check: ManagedCreationCheck) {
    runtime.set_creation_check(Arc::new(check));
}
