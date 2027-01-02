// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Seeding an instance from a graph definition when it is built (8.1).

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use sha2::{Digest, Sha256};

use super::{
    AcceptedComponentCreation, AcceptedComponentIdentity, CommittedConfiguration,
    ConfigurationSession, ConfigurationStore, DesiredInstance, InitialConfiguration,
};
use crate::definition::{CompileContext, GraphDefinition, ProviderRegistry};
use crate::graph::{ComponentIds, ComponentTypeRegistry};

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
    /// ignored. It named no other kind of `graph`: that is refused.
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
    pub(crate) component_types: &'a ComponentTypeRegistry,
    pub(crate) providers: &'a ProviderRegistry,
    pub(crate) parameters: &'a BTreeMap<String, serde_json::Value>,
    /// What this process contributes to the environment (5.5): the
    /// configuration store, the temporary directory, child instances and
    /// the application components and stores the program supplies.
    pub(crate) host: &'a crate::definition::HostFacts,
    /// Whether this process accepts component IDs DrasiLib did not allocate.
    pub(crate) allow_external_ids: bool,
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
    let persistent = store.is_persistent();
    let session = store.open(instance_id).await?;
    match seeded(&session, instance_id, persistent, seed).await {
        Ok(opened) => Ok(opened),
        Err(error) => Err(super::runtime::close_failed_open(session.as_ref(), error).await),
    }
}

async fn seeded(
    session: &Arc<dyn ConfigurationSession>,
    instance_id: &str,
    persistent: bool,
    seed: Seed<'_>,
) -> anyhow::Result<Opened> {
    let outcome = match seed.definition {
        None => SeedOutcome::NoDefinition,
        Some(definition) => {
            let request = session.new_request_id().await?;
            let compile = || -> anyhow::Result<InitialConfiguration> {
                let context = CompileContext::new(seed.component_types, instance_id)
                    .with_provider_registry(seed.providers)
                    .with_parameters(seed.parameters)
                    .with_host_facts(seed.host)
                    .with_host_owners(seed.host_owners)
                    .with_external_ids(seed.allow_external_ids);
                let mut ids = ComponentIds::for_request(seed.allow_external_ids, None);
                let desired = crate::definition::compile_with_ids(definition, &context, &mut ids)?;
                // Check point 1: seeding adds every component (5.5).
                crate::definition::check_configuration(
                    &desired,
                    &crate::definition::CheckContext::new(
                        seed.component_types,
                        seed.providers,
                        seed.host,
                    ),
                )?;
                let mut desired = super::runtime::normalize_for_store(desired, persistent)?;
                let request_digest = digest(&desired)?;
                if persistent {
                    super::beginnings::Request::after(&DesiredInstance::default())
                        .gives(&mut desired, &super::beginnings::new());
                }
                let creation = AcceptedComponentCreation {
                    components: super::declarations::identities(&desired)
                        .into_iter()
                        .map(|component| AcceptedComponentIdentity {
                            id: component.id,
                            name: component.name,
                        })
                        .collect(),
                    allocations: ids.finish()?,
                    request_digest,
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
    if let (SeedOutcome::Stored { .. }, Some(definition)) = (outcome, seed.definition) {
        crate::definition::fits_what_is_kept(definition, &committed.desired)?;
    }
    let committed = super::put_back_what_is_open(session.as_ref(), committed).await?;
    let outcome = match outcome {
        SeedOutcome::Stored { .. } => SeedOutcome::Stored {
            revision: committed.revision,
        },
        other => other,
    };
    // Check point 2 runs when the driver opens the committed state, before
    // it is reconciled (`creation::check_start`).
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
