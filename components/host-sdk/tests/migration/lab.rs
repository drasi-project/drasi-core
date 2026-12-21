// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! An instance of a [`Spec`] in a test host that registers the test
//! components and the RocksDB store, with its configuration in memory or in
//! a redb store, and the calls a test makes on it.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::Duration,
};

use anyhow::Context;
use drasi_config_store_redb::RedbConfigurationStore;
use drasi_contracts::configuration_change::{ConfigurationChange, Directive};
use drasi_host_sdk::{management::HostManagementResources, plugins::PluginLibrary, PluginRegistry};
use drasi_lib::definition::GraphDefinition;
use drasi_lib::graph::{ComponentName, FactoryRegistry};
use drasi_lib::management::{ApplyMode, ApplyOptions, ConfigurationStore};
use drasi_lib::test_support::reconciliation::harness;
use drasi_lib::DrasiLib;
use drasi_test_components::control::{self, Published, Recording, ResultsView};

use crate::spec::Spec;

/// How long a source or recorder may take to reach what a test waits for.
pub const WAIT: Duration = Duration::from_secs(10);

pub struct Host {
    pub plugins: PluginRegistry,
    pub factories: FactoryRegistry,
}

pub fn host() -> &'static Host {
    static HOST: OnceLock<Host> = OnceLock::new();
    HOST.get_or_init(|| {
        let mut plugins = PluginRegistry::new();
        for definition in [
            drasi_test_components::plugin(),
            drasi_state_store_rocksdb::provider::plugin(),
        ] {
            plugins
                .register_plugin(
                    PluginLibrary::from_definition(definition.expect("plugin definition"))
                        .expect("plugin library"),
                )
                .expect("plugin registration");
        }
        let factories = plugins.factory_registry().expect("factory registry");
        Host { plugins, factories }
    })
}

const KEY: [u8; 32] = [17; 32];

/// Where the instance's configuration is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Configuration {
    Memory,
    Redb,
}

impl Configuration {
    /// The configuration store a spec runs with: a graph that keeps its data
    /// in a durable store needs stable component IDs, which the redb store
    /// gives (5.5, M1.i); the memory store gives none.
    pub fn for_spec(spec: &crate::spec::Spec) -> Self {
        if spec.store == crate::spec::Store::Durable {
            Self::Redb
        } else {
            Self::Memory
        }
    }
}

/// One instance and the directory it keeps its stores in.
pub struct Lab {
    pub core: DrasiLib,
    pub directory: PathBuf,
    pub configuration: Configuration,
    pub owned: Option<tempfile::TempDir>,
}

pub fn directory() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("migration")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("temporary directory")
}

/// The redb configuration store of `directory`.
pub fn redb(directory: &Path) -> anyhow::Result<Arc<RedbConfigurationStore>> {
    Ok(Arc::new(RedbConfigurationStore::new(
        directory.join("configuration.redb"),
        KEY,
    )?))
}

/// The builder of an instance on `directory`, seeded from `definition`
/// when its configuration store is empty.
pub fn builder(
    directory: &Path,
    configuration: Configuration,
    definition: &GraphDefinition,
) -> anyhow::Result<drasi_lib::DrasiLibBuilder> {
    let store: Option<Arc<dyn ConfigurationStore>> = match configuration {
        Configuration::Redb => Some(redb(directory)?),
        Configuration::Memory => None,
    };
    builder_on(directory, store, definition)
}

/// The builder of an instance on `directory` with the configuration store
/// `store` (the memory store when none).
pub fn builder_on(
    directory: &Path,
    store: Option<Arc<dyn ConfigurationStore>>,
    definition: &GraphDefinition,
) -> anyhow::Result<drasi_lib::DrasiLibBuilder> {
    let host = host();
    let resources = HostManagementResources::new(
        &host.plugins,
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?
    .with_storage_root(directory.join("storage"));
    let mut builder = DrasiLib::builder()
        .with_id("migration")
        .with_component_factories(host.factories.clone())
        .with_provider_registry(host.plugins.provider_registry()?.definition_registry()?)
        .with_management_resources(Arc::new(resources))
        .with_definition(definition.clone());
    if let Some(store) = store {
        builder = builder.with_configuration_store(store);
    }
    Ok(builder)
}

impl Lab {
    /// Seeds an instance from `spec` and starts it.
    pub async fn seed(spec: &Spec, configuration: Configuration) -> anyhow::Result<Self> {
        let owned = directory();
        let mut lab = Self::open(owned.path(), configuration, spec).await?;
        lab.owned = Some(owned);
        lab.start().await?;
        Ok(lab)
    }

    /// Builds the instance on `directory`; it is not started.
    pub async fn open(
        directory: &Path,
        configuration: Configuration,
        spec: &Spec,
    ) -> anyhow::Result<Self> {
        let core = builder(directory, configuration, &spec.definition())?
            .build()
            .await?;
        Ok(Self {
            core,
            directory: directory.to_path_buf(),
            configuration,
            owned: None,
        })
    }

    pub async fn start(&self) -> anyhow::Result<()> {
        tokio::time::timeout(Duration::from_secs(60), self.core.start())
            .await
            .context("the instance did not start")??;
        harness::settle(&self.core).await
    }

    pub async fn stop(&self) -> anyhow::Result<()> {
        tokio::time::timeout(Duration::from_secs(60), self.core.stop())
            .await
            .context("the instance did not stop")??;
        Ok(())
    }

    /// Shuts the instance down and builds it again on the same stores,
    /// started.
    pub async fn reopen(&mut self, spec: &Spec) -> anyhow::Result<()> {
        self.core.shutdown().await.result?;
        let core = builder(&self.directory, self.configuration, &spec.definition())?
            .build()
            .await?;
        self.core = core;
        self.start().await
    }

    pub fn id(&self, name: &str) -> anyhow::Result<String> {
        Ok(self
            .core
            .graph_control()?
            .component_handle_by_name(&ComponentName::try_new(name)?)?
            .id()
            .to_string())
    }

    pub fn recording(&self, name: &str) -> anyhow::Result<Arc<Recording>> {
        control::recording(&self.id(name)?)
    }

    pub fn view(&self, name: &str) -> anyhow::Result<Arc<ResultsView>> {
        control::results_view(&self.id(name)?)
    }

    pub async fn emit(&self, source: &str, steps: u64) -> anyhow::Result<Published> {
        let emitted = control::source(&self.id(source)?)?.emit(steps, WAIT).await;
        emitted.with_context(|| self.states())
    }

    /// Every component's observed state, for a failure's message.
    pub fn states(&self) -> String {
        let Ok(configuration) = self.core.configuration() else {
            return "no configuration".into();
        };
        let mut states = String::from("components:");
        for node in &configuration.desired.topology.components {
            match self
                .core
                .graph_control()
                .map_err(anyhow::Error::from)
                .and_then(|control| Ok(control.component_handle_by_name(&node.name)?))
                .and_then(|handle| Ok(handle.observed()?))
            {
                Ok(observed) => states.push_str(&format!(
                    "\n  {} {:?} {:?} {:?} waiting for {:?} failure {:?}",
                    node.name,
                    observed.realization,
                    observed.lifecycle,
                    observed.health,
                    observed.waiting_for,
                    observed.failure
                )),
                Err(error) => states.push_str(&format!("\n  {}: {error}", node.name)),
            }
        }
        states
    }

    /// Asks `source` for `steps` steps without waiting; returns the position
    /// it is to reach.
    pub fn request(&self, source: &str, steps: u64) -> anyhow::Result<u64> {
        Ok(control::source(&self.id(source)?)?.request(steps))
    }

    /// How many starting states the bootstrap provider of `source` has
    /// served.
    pub fn served(&self, source: &str) -> anyhow::Result<u64> {
        Ok(control::source(&self.id(source)?)?.served())
    }

    /// Waits until the bootstrap provider of `source` has served more than
    /// `count` starting states.
    pub async fn served_after(&self, source: &str, count: u64) -> anyhow::Result<()> {
        let served = control::source(&self.id(source)?)?
            .served_after(count, WAIT)
            .await;
        served.with_context(|| self.states())
    }

    pub async fn reached(&self, source: &str, target: u64) -> anyhow::Result<Published> {
        let reached = control::source(&self.id(source)?)?
            .reached(target, WAIT)
            .await;
        reached.with_context(|| self.states())
    }

    /// Applies `definition` and waits until the instance settles.
    pub async fn apply(
        &self,
        definition: &GraphDefinition,
        mode: ApplyMode,
        directives: Vec<Directive>,
    ) -> anyhow::Result<ConfigurationChange> {
        let outcome = self
            .core
            .apply(definition.clone())
            .options(ApplyOptions {
                mode,
                directives,
                ..ApplyOptions::default()
            })
            .await?;
        harness::settle(&self.core).await?;
        Ok(outcome.change)
    }
}
