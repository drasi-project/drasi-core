// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the host contributes to the environment of every scope (§2.7): the
//! configuration store, DrasiLib settings, host facts and the application
//! objects the program supplies. Nothing here is declared by hand: each
//! fact comes from what the program configured.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use drasi_contracts::{Capability, Claim, InstanceClaims};

/// The facts a host contributes to the environment, read at configuration
/// (check point 1) and again at each start (check point 2): the
/// configuration store's claims, the temporary directory, whether child
/// instances can run isolated components, the predictable-ID setting and
/// the application objects the program supplies.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HostFacts {
    /// What the configuration store provides and requires
    /// ([`crate::ConfigurationStore::capabilities`]): a persistent store
    /// provides `configurationPersistence` (and so `stableComponentIds`) and
    /// requires `reconstructible` of every component.
    pub configuration_store: InstanceClaims,
    /// The directory where the instance may create temporary content
    /// ([`crate::DrasiLibBuilder::with_temporary_directory`]); it provides
    /// `temporaryStorage`.
    pub temporary_directory: Option<PathBuf>,
    /// Whether the host runs isolated components in child instances
    /// ([`crate::DrasiLibBuilder::with_isolation_host`]); it provides
    /// `childInstanceIsolation`.
    pub child_instances: bool,
    /// Whether a new component without an authored `id` gets an ID derived
    /// from its state fingerprint and graph facts
    /// ([`crate::DrasiLibBuilder::with_predictable_component_ids`]), which
    /// provides `stableComponentIds` to every component.
    pub predictable_component_ids: bool,
    /// The names under which the program supplies application components.
    pub application_components: BTreeSet<String>,
    /// The application reactions whose constructor declares a snapshot
    /// input.
    pub application_snapshot_inputs: BTreeSet<String>,
    /// The application stores the program supplies, by name, with what each
    /// provides (a store's durability mapped to `persistence`). A store whose
    /// object is not supplied yet is matched when the instance starts.
    pub application_stores: BTreeMap<String, Vec<Claim>>,
}

impl HostFacts {
    /// Facts of a host with a memory configuration store and nothing else.
    pub fn new() -> Self {
        Self::default()
    }

    /// The configuration store's claims.
    pub fn with_configuration_store(mut self, claims: InstanceClaims) -> Self {
        self.configuration_store = claims;
        self
    }

    /// The instance's temporary directory.
    pub fn with_temporary_directory(mut self, directory: impl Into<PathBuf>) -> Self {
        self.temporary_directory = Some(directory.into());
        self
    }

    /// Whether the host runs isolated components in child instances.
    pub fn with_child_instances(mut self, available: bool) -> Self {
        self.child_instances = available;
        self
    }

    /// Whether new components get predictable IDs.
    pub fn with_predictable_component_ids(mut self, predictable: bool) -> Self {
        self.predictable_component_ids = predictable;
        self
    }

    /// The application components the program supplies.
    pub fn with_application_components<S: Into<String>>(
        mut self,
        names: impl IntoIterator<Item = S>,
    ) -> Self {
        self.application_components = names.into_iter().map(Into::into).collect();
        self
    }

    /// The application reactions whose input is a snapshot input.
    pub fn with_application_snapshot_inputs<S: Into<String>>(
        mut self,
        names: impl IntoIterator<Item = S>,
    ) -> Self {
        self.application_snapshot_inputs = names.into_iter().map(Into::into).collect();
        self
    }

    /// An application store the program supplies, with what it provides.
    pub fn with_application_store(mut self, name: impl Into<String>, claims: Vec<Claim>) -> Self {
        self.application_stores.insert(name.into(), claims);
        self
    }

    /// The temporary directory, when the program gave one.
    pub fn temporary_directory(&self) -> Option<&Path> {
        self.temporary_directory.as_deref()
    }

    /// What DrasiLib's settings and the host facts provide, at the scope:
    /// `temporaryStorage` with a temporary directory,
    /// `childInstanceIsolation` with child instances and
    /// `stableComponentIds` with predictable component IDs.
    pub fn provided(&self) -> InstanceClaims {
        let mut claims = InstanceClaims::new();
        if self.temporary_directory.is_some() {
            claims = claims.providing(Claim::component(Capability::TemporaryStorage));
        }
        if self.child_instances {
            claims = claims.providing(Claim::component(Capability::ChildInstanceIsolation));
        }
        if self.predictable_component_ids {
            claims = claims.providing(Claim::component(Capability::StableComponentIds));
        }
        claims
    }

    /// Whether the configuration store provides `configurationPersistence`.
    pub fn persistent_configuration(&self) -> bool {
        self.configuration_store.with_laws().provides(
            Capability::ConfigurationPersistence,
            &drasi_contracts::Site::Component,
        )
    }
}
