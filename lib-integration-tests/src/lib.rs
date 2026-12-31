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
        .graph_control()?
        .component_handle_by_name(&drasi_lib::ComponentName::try_new(name)?)?
        .id()
        .clone())
}

/// Reconciles `core`, waits until its graph has settled, and says whether it
/// converged. A reconciliation answers with the status at that moment, and a
/// component can still be under construction then.
pub async fn reconciled(core: &DrasiLib) -> drasi_lib::Result<bool> {
    core.reconcile_desired_state().await?;
    core.settled(core.configuration()?.revision).await?;
    Ok(core.reconcile_desired_state().await?.converged())
}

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

/// Supplies the object of `addition` (`.provide` on an empty partial
/// definition) and returns its handle once the graph declares it.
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

/// The failure on record of the resource `id` of the graph, if any.
pub fn resource_error(
    core: &DrasiLib,
    id: &drasi_lib::graph::ResourceId,
) -> drasi_lib::Result<Option<String>> {
    Ok(core
        .graph_control()?
        .observed()
        .resources
        .get(id)
        .and_then(|resource| resource.failure.as_ref())
        .map(|failure| failure.cause.to_string()))
}

/// Waits on the instance's status stream until the component `name` is in
/// one of the states `expected`, and returns that state. Fails after
/// `deadline`, naming the last state seen.
pub async fn wait_state(
    core: &DrasiLib,
    name: &str,
    expected: &[drasi_lib::graph::LifecycleState],
    deadline: Duration,
) -> anyhow::Result<drasi_lib::graph::LifecycleState> {
    use futures::StreamExt as _;
    let mut updates = Box::pin(core.watch());
    let mut last = None;
    let waited = tokio::time::timeout(deadline, async {
        loop {
            if let Ok(component) = core.component(name).await {
                if expected.contains(&component.state) {
                    return Ok(component.state);
                }
                last = Some(component.state);
            }
            if updates.next().await.is_none() {
                anyhow::bail!("the instance stopped reporting its status");
            }
        }
    })
    .await;
    match waited {
        Ok(state) => state,
        Err(_) => anyhow::bail!("{name} did not reach {expected:?}; last {last:?}"),
    }
}

/// Adds an application results view named `name` reading the outputs of
/// `inputs` to a running instance, and returns it once started
/// ([`drasi_lib::test_support::results::add`]).
pub async fn add_results_view(
    core: &DrasiLib,
    name: &str,
    inputs: &[&str],
) -> anyhow::Result<drasi_lib::application::ResultsView> {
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

/// The plugins a host of these tests installs: the query plugin and the
/// test components.
pub fn plugins() -> &'static drasi_host_sdk::PluginRegistry {
    static PLUGINS: OnceLock<drasi_host_sdk::PluginRegistry> = OnceLock::new();
    PLUGINS.get_or_init(|| {
        let mut plugins = drasi_host_sdk::PluginRegistry::new();
        for plugin in [query_plugin(), test_components()] {
            plugins
                .register_plugin(plugin.clone())
                .expect("plugin registration");
        }
        plugins
    })
}

/// A builder for an instance whose queries `DrasiLib::add_continuous_model` declares,
/// and to which [`add_results_view`] can add results views: the plugins of
/// [`plugins`], installed with `with_plugins` as a host installs them.
pub fn query_builder() -> drasi_lib::DrasiLibBuilder {
    // Integration fixtures deliberately assemble preconstructed components with fixed IDs.
    drasi_lib::DrasiLib::builder()
        .with_allow_external_component_ids(true)
        .with_plugins(plugins())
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
            drasi_state_store_rocksdb::provider::ROCKSDB_KIND,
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
