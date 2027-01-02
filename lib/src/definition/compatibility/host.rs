// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the host contributes to the environment of every scope (§2.7): the
//! configuration store, DrasiLib settings, host facts and the application
//! stores the program supplies. Nothing here is declared by hand: each
//! fact comes from what the program configured.

use std::{collections::BTreeSet, path::PathBuf};

/// The facts a host contributes to the environment, read at configuration
/// (check point 1) and again at each start (check point 2): the
/// configuration store's persistence, the temporary directory, whether child
/// instances can run isolated components, the predictable-ID setting and
/// the application stores the program supplies.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HostFacts {
    /// Whether the configuration store keeps the configuration when the process ends
    /// ([`crate::management::ConfigurationStore::is_persistent`]). It then holds no component that the
    /// configuration cannot build again.
    pub persistent_configuration: bool,
    /// The directory where the instance may create temporary content
    /// ([`crate::DrasiLibBuilder::with_temporary_directory`]); it provides
    /// `temporaryStorage`.
    pub temporary_directory: Option<PathBuf>,
    /// Whether the host runs isolated components in child instances
    /// ([`crate::DrasiLibBuilder::with_isolation_host`]); it provides
    /// `childInstanceIsolation`.
    pub child_instances: bool,
    /// Whether a new component without an authored `id` gets an ID derived
    /// from its entry and graph facts.
    pub predictable_component_ids: bool,
    /// The application stores the program supplies, by name. Each start asks
    /// again whether the program gives the object of each.
    pub application_stores: BTreeSet<String>,
    /// Lets a unit test of this crate build an instance with a logged graph, which no host
    /// can yet. It is the one way past the refusal of `Check::graph`, for this instance only.
    /// Step 16 of stage 7 of the overhaul (`lib/spec/overhaul/plan.md`) takes both out.
    #[cfg(test)]
    pub(crate) runs_a_logged_graph: bool,
    /// Lets such a test have the configuration of a logged graph in a store in memory that it
    /// hands to the next instance. It goes with the permission above.
    #[cfg(test)]
    pub(crate) has_the_ids_in_memory: bool,
}

impl HostFacts {
    /// Facts of a host with a memory configuration store and nothing else.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the configuration store is persistent.
    pub fn with_configuration_store(mut self, persistent: bool) -> Self {
        self.persistent_configuration = persistent;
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

    pub(super) fn may_log(&self) -> bool {
        #[cfg(test)]
        if self.runs_a_logged_graph {
            return true;
        }
        false
    }

    /// Whether the next start of the instance finds the components under the IDs that they have.
    pub(super) fn keeps_the_ids(&self) -> bool {
        #[cfg(test)]
        if self.has_the_ids_in_memory {
            return true;
        }
        self.persistent_configuration
    }

    /// An application store the program supplies.
    pub fn with_application_store(mut self, name: impl Into<String>) -> Self {
        self.application_stores.insert(name.into());
        self
    }
}
