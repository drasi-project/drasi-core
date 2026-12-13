// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Seeding an instance from a graph definition when it is built (8.1).

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Arc,
};

use sha2::{Digest, Sha256};

use super::{
    AcceptedComponentCreation, AcceptedComponentIdentity, CommittedConfiguration,
    ConfigurationSession, ConfigurationStore, DesiredInstance, InitialConfiguration,
};
use crate::definition::{CompileContext, GraphDefinition, ProviderRegistry};
use crate::graph::{ComponentConstruction, ComponentIds, FactoryRegistry};

/// What [`crate::DrasiLibBuilder::build`] did with the instance's
/// configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeedOutcome {
    /// The builder's definition seeded the instance, whose store held no
    /// configuration for it.
    Seeded {
        /// The revision the seed was stored as.
        revision: u64,
    },
    /// The store already held the instance's configuration, which the
    /// instance uses; the builder's definition, `instance` included, was
    /// ignored.
    Stored {
        /// The stored revision.
        revision: u64,
    },
    /// The builder had no definition.
    NoDefinition,
}

/// What a definition is seeded with.
pub(crate) struct Seed<'a> {
    pub(crate) definition: Option<&'a GraphDefinition>,
    pub(crate) factories: &'a FactoryRegistry,
    pub(crate) providers: &'a ProviderRegistry,
    pub(crate) parameters: &'a BTreeMap<String, serde_json::Value>,
    pub(crate) temporary_directory: Option<&'a Path>,
    pub(crate) applications: &'a BTreeSet<String>,
    /// The application reactions whose input is a snapshot input.
    pub(crate) snapshot_inputs: &'a BTreeSet<String>,
    /// The names under which the program supplies application stores.
    pub(crate) stores: &'a BTreeSet<String>,
    /// Whether this process accepts component IDs DrasiLib did not allocate.
    pub(crate) allow_external_ids: bool,
    /// Whether the host runs isolated components in child instances.
    pub(crate) isolation: bool,
    /// The hosts that add components of their own (4.7).
    pub(crate) host_owners: &'a BTreeSet<String>,
}

/// An opened configuration session and what it holds.
pub(crate) struct Opened {
    pub(crate) session: Arc<dyn ConfigurationSession>,
    pub(crate) committed: CommittedConfiguration,
    pub(crate) outcome: SeedOutcome,
}

/// Opens the instance's configuration and seeds it from the definition when
/// the store holds none. The definition is compiled only then, with the
/// provider registry, the parameters and the temporary directory of this
/// run and IDs DrasiLib allocates, and the whole desired state is committed
/// in one request.
pub(crate) async fn open(
    store: &Arc<dyn ConfigurationStore>,
    instance_id: &str,
    seed: Seed<'_>,
) -> anyhow::Result<Opened> {
    let guarantees = store.guarantees();
    guarantees.validate()?;
    let session = store.open(instance_id).await?;
    match seeded(&session, instance_id, guarantees, seed).await {
        Ok(opened) => Ok(opened),
        Err(error) => Err(super::runtime::close_failed_open(session.as_ref(), error).await),
    }
}

async fn seeded(
    session: &Arc<dyn ConfigurationSession>,
    instance_id: &str,
    guarantees: super::ConfigurationStoreGuarantees,
    seed: Seed<'_>,
) -> anyhow::Result<Opened> {
    let outcome = match seed.definition {
        None => SeedOutcome::NoDefinition,
        Some(definition) => {
            let request = session.new_request_id().await?;
            let compile = || -> anyhow::Result<InitialConfiguration> {
                let mut context = CompileContext::new(seed.factories, instance_id)
                    .with_provider_registry(seed.providers)
                    .with_parameters(seed.parameters)
                    .with_application_components(seed.applications)
                    .with_application_snapshot_inputs(seed.snapshot_inputs)
                    .with_isolation(seed.isolation)
                    .with_host_owners(seed.host_owners);
                if let Some(directory) = seed.temporary_directory {
                    context = context.with_temporary_directory(directory);
                }
                let mut ids = ComponentIds::for_request(seed.allow_external_ids, None);
                let desired = crate::definition::compile_with_ids(definition, &context, &mut ids)?;
                // Seeding adds every component: a plugin's own rules (3.10).
                let issues =
                    crate::definition::plugin_refusals(seed.factories, None, &desired, None);
                if !issues.is_empty() {
                    return Err(crate::definition::DefinitionError { issues }.into());
                }
                let desired = super::runtime::normalize_for_store(desired, guarantees)?;
                let creation = AcceptedComponentCreation {
                    components: super::declarations::identities(&desired)
                        .into_iter()
                        .map(|component| AcceptedComponentIdentity {
                            id: component.id,
                            name: component.name,
                        })
                        .collect(),
                    allocations: ids.finish()?,
                    request_digest: digest(&desired)?,
                };
                InitialConfiguration::new(&request, desired, Some(creation))
            };
            match session
                .initialize_if_absent(&request, Box::new(compile))
                .await?
            {
                Some(receipt) => SeedOutcome::Seeded {
                    revision: receipt.revision,
                },
                None => SeedOutcome::Stored { revision: 0 },
            }
        }
    };
    let committed = session.load().await?;
    let outcome = match outcome {
        SeedOutcome::Stored { .. } => SeedOutcome::Stored {
            revision: committed.revision,
        },
        other => other,
    };
    check_run(&committed.desired, &seed)?;
    Ok(Opened {
        session: session.clone(),
        committed,
        outcome,
    })
}

fn digest(desired: &DesiredInstance) -> anyhow::Result<[u8; 32]> {
    let mut digest = Sha256::new();
    digest.update(b"drasi/configuration-authoring/1\0seed\0");
    digest.update(serde_json::to_vec(desired)?);
    Ok(digest.finalize().into())
}

/// Refuses a stored configuration this run cannot give what it needs: a
/// constructor for each application component, the object of each
/// application store, and the temporary directory of a temporary store.
fn check_run(desired: &DesiredInstance, seed: &Seed<'_>) -> anyhow::Result<()> {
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
    let missing: Vec<_> = declared.difference(seed.applications).cloned().collect();
    let extra: Vec<_> = seed.applications.difference(&declared).cloned().collect();
    let mut problems = Vec::new();
    if !missing.is_empty() {
        problems.push(format!(
            "the configuration declares application components the program supplies no constructor for: {}",
            missing.join(", ")
        ));
    }
    if !extra.is_empty() {
        problems.push(format!(
            "the program supplies constructors for application components the configuration does not declare: {}",
            extra.join(", ")
        ));
    }
    for provider in &desired.providers {
        if provider.section == crate::definition::ProviderSection::Storage
            && provider.kind == crate::definition::APPLICATION_KIND
            && !seed.stores.contains(&provider.name)
        {
            problems.push(format!(
                "{}.{}.kind: the program supplies no store `{}`; an application store is supplied with `DrasiLibBuilder::with_index_provider` or by the host's resolver",
                provider.section.key(),
                provider.name,
                provider.name
            ));
        }
    }
    if seed.temporary_directory.is_none() {
        for provider in &desired.providers {
            if provider.temporary == Some(true) {
                problems.push(format!(
                    "{}.{}.temporary: a temporary store needs the instance's temporary directory, and the program gave none (`with_temporary_directory`)",
                    provider.section.key(),
                    provider.name
                ));
            }
        }
    }
    anyhow::ensure!(problems.is_empty(), "{}", problems.join("; "));
    Ok(())
}
