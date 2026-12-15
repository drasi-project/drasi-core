// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use drasi_lib::graph::{ComponentFactory, FactoryRegistry};
use drasi_lib::DrasiLib;
use drasi_test_components::control::ResultsView;

fn query_plugin() -> &'static Arc<drasi_host_sdk::plugins::PluginLibrary> {
    static PLUGIN: OnceLock<Arc<drasi_host_sdk::plugins::PluginLibrary>> = OnceLock::new();
    PLUGIN.get_or_init(|| {
        drasi_host_sdk::plugins::PluginLibrary::from_definition(
            drasi_continuous_model_query::plugin().expect("query definition"),
        )
        .expect("query ABI")
    })
}

pub fn query_factory() -> Arc<dyn ComponentFactory> {
    static FACTORY: OnceLock<Arc<dyn ComponentFactory>> = OnceLock::new();
    FACTORY
        .get_or_init(|| query_plugin().query_factory().expect("query factory"))
        .clone()
}

fn test_components() -> &'static Arc<drasi_host_sdk::plugins::PluginLibrary> {
    static PLUGIN: OnceLock<Arc<drasi_host_sdk::plugins::PluginLibrary>> = OnceLock::new();
    PLUGIN.get_or_init(|| {
        drasi_host_sdk::plugins::PluginLibrary::from_definition(
            drasi_test_components::plugin().expect("test components definition"),
        )
        .expect("test components ABI")
    })
}

/// The standard kinds plus the query plugin's kinds and the test
/// components' kinds (among them `drasi.reaction/test-results-view`).
pub fn query_registry() -> FactoryRegistry {
    let mut registry = FactoryRegistry::standard();
    for plugin in [query_plugin(), test_components()] {
        plugin
            .register_factories(&mut registry)
            .expect("plugin factories");
    }
    registry
}

/// The host's resolver of resource entries, with no provider plugins.
pub fn host_resources() -> Arc<drasi_host_sdk::management::HostManagementResources> {
    Arc::new(
        drasi_host_sdk::management::HostManagementResources::new(
            &drasi_host_sdk::PluginRegistry::new(),
            Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
        )
        .expect("host resources"),
    )
}

/// How long a results view may take to reach what a test waits for.
pub const RESULTS: Duration = Duration::from_secs(10);

/// The results view (`drasi.reaction/test-results-view`) named `name` in `core`.
pub fn results_view(core: &DrasiLib, name: &str) -> anyhow::Result<Arc<ResultsView>> {
    let id = component_id(core, name)?;
    drasi_test_components::control::results_view(id.as_str())
}

/// The ID of the component named `name` in `core`.
pub fn component_id(core: &DrasiLib, name: &str) -> anyhow::Result<drasi_lib::graph::ComponentId> {
    Ok(core
        .component_by_name(&drasi_lib::ComponentName::try_new(name)?)?
        .id()
        .clone())
}

/// Adds an application results view named `name` reading the outputs of
/// `inputs` to a running instance, and returns it once started
/// ([`drasi_lib::test_support::results::add`]).
pub async fn add_results_view(
    core: &DrasiLib,
    name: &str,
    inputs: &[&str],
) -> anyhow::Result<drasi_lib::test_support::results::ResultsView> {
    drasi_lib::test_support::results::add(core, name, inputs).await
}

pub use drasi_lib::test_support::BuildWithQueries;

/// The changes of a query, as an application reaction receives them.
pub struct Subscription(tokio::sync::mpsc::Receiver<drasi_lib::graph::InputEnvelope>);

impl Subscription {
    /// The next result change; none once the reaction stops.
    pub async fn next(&mut self) -> Option<anyhow::Result<drasi_lib::channels::QueryResult>> {
        let input = self.0.recv().await?;
        Some(
            drasi_lib::graph::QueryChangeCodec::to_query_result(&input.envelope)
                .map_err(Into::into),
        )
    }

    /// The next result change, within [`RESULTS`].
    pub async fn receive(&mut self) -> anyhow::Result<drasi_lib::channels::QueryResult> {
        tokio::time::timeout(RESULTS, self.next())
            .await?
            .ok_or_else(|| anyhow::anyhow!("the query result stream ended"))?
    }
}

/// Adds an application reaction that receives the changes of the query
/// named `query` from when it starts
/// ([`drasi_lib::test_support::results::add_output`]).
pub async fn subscribe(core: &DrasiLib, query: &str) -> anyhow::Result<Subscription> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let name = format!(
        "{query}-subscriber-{}",
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    Ok(Subscription(
        drasi_lib::test_support::results::add_output(core, &name, &[query]).await?,
    ))
}

/// The current rows of the query named `query`, read from its output
/// ([`drasi_lib::test_support::results::query_rows_by_name`]).
pub async fn query_rows(core: &DrasiLib, query: &str) -> anyhow::Result<Vec<serde_json::Value>> {
    drasi_lib::test_support::results::query_rows_by_name(core, query, RESULTS).await
}

/// A builder for an instance seeded from the graph definition `yaml`, whose
/// queries are `drasi.continuous-model/query` continuous models; the host's resolver
/// resolves the definition's resource entries.
pub fn definition_builder(yaml: &str) -> drasi_lib::DrasiLibBuilder {
    drasi_lib::DrasiLib::builder()
        .with_component_factories(query_registry())
        .with_management_resources(host_resources())
        .with_definition_yaml(yaml)
}

/// A builder for an instance whose queries `DrasiLib::add_continuous_model` declares,
/// and to which [`add_results_view`] can add results views.
pub fn query_builder() -> drasi_lib::DrasiLibBuilder {
    // Integration fixtures deliberately assemble preconstructed components with fixed IDs.
    drasi_lib::DrasiLib::builder()
        .with_allow_external_component_ids(true)
        .with_query_factory(query_factory())
        .with_component_factories(query_registry())
}

/// A RocksDB state store at `path`: the provider the `drasi.state-store/rocksdb`
/// plugin factory creates.
pub fn rocksdb_indexes(
    path: impl Into<std::path::PathBuf>,
) -> Arc<drasi_state_store_rocksdb::provider::RocksDbGraphStateStore> {
    Arc::new(
        drasi_state_store_rocksdb::provider::RocksDbGraphStateStore::new(
            path,
            drasi_state_store_rocksdb::RocksIndexOptions::new(false, false, Default::default()),
        ),
    )
}

/// A RocksDB state store under `root`, constructed as a host does: from
/// the `drasi.state-store/rocksdb` provider plugin, through the Host SDK.
pub async fn rocksdb_provider_instance(
    root: impl Into<std::path::PathBuf>,
) -> anyhow::Result<Arc<dyn drasi_core::graph::StateStore>> {
    let mut registry = drasi_host_sdk::PluginRegistry::new();
    registry.register_plugin(drasi_host_sdk::plugins::PluginLibrary::from_definition(
        drasi_state_store_rocksdb::provider::plugin()?,
    )?)?;
    let resources = drasi_host_sdk::management::HostManagementResources::new(
        &registry,
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?
    .with_storage_root(root)
    .with_provider_instance(
        "indexes",
        drasi_host_sdk::management::ProviderSelector::new(
            drasi_state_store_rocksdb::provider::ROCKSDB_STATE_STORE,
            drasi_state_store_rocksdb::provider::CONFIGURATION_VERSION,
        ),
    )
    .await?;
    resources
        .state_store("indexes")
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("the RocksDB provider instance is not a state store"))
}

/// The resource handle binding `provider` as a graph's state store.
pub fn index_resource(
    provider: Arc<dyn drasi_core::graph::StateStore>,
) -> drasi_lib::graph::ResourceHandle {
    drasi_lib::graph::QueryStateStoreResource::handle(
        drasi_lib::graph::ResourcePurpose::StateStore,
        provider.clone(),
    )
    .with_shared_identity(provider)
}
