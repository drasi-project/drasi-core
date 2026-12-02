// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! One SQL Server source with several subscribers, wired as the graph wires
//! them: the paired `drasi.mssql/coordinated-bootstrap` provider node feeds the source's
//! bootstrap input, and every query bootstraps through the source's relay, so
//! a returning query catches up from CDC history through that provider. A
//! query bound to a provider of its own instead cannot catch up, and the
//! graph refuses it at bind (`CatchUpUnavailable`), alone.

use super::*;
use drasi_core::computation::ComputationIndexProvider;
use drasi_host_sdk::computation::PluginBootstrapNodeFactory;

/// One subscriber of the `items` source: a query over `Items` reading its
/// own input progress (`progress-<name>`) and published through its own
/// results outlet (`results-<name>`).
#[derive(Clone, Copy)]
pub(crate) struct Subscriber {
    pub name: &'static str,
    pub query: &'static str,
    /// `strict` or `auto_reset`: what the query does when its history is
    /// gone.
    pub recovery: &'static str,
}

impl Subscriber {
    pub(crate) const fn new(name: &'static str, query: &'static str) -> Self {
        Self {
            name,
            query,
            recovery: "strict",
        }
    }
    pub(crate) const fn auto_reset(mut self) -> Self {
        self.recovery = "auto_reset";
        self
    }
}

/// The graph, with each subscriber's input progress.
pub(crate) struct Subscribed {
    pub core: Arc<DrasiLib>,
    pub owners: BTreeMap<&'static str, Arc<QuerySourceProgress>>,
}

impl Subscribed {
    pub(crate) fn owner(&self, name: &str) -> Result<Arc<QuerySourceProgress>> {
        self.owners
            .get(name)
            .cloned()
            .with_context(|| format!("no subscriber {name}"))
    }

    /// The query's committed result rows, read in the background.
    pub(crate) fn rows(&self, name: &str) -> QueryRows {
        QueryRows::results(&self.core, name)
    }
}

pub(crate) fn component_name(name: &str) -> drasi_lib::computation::v1::ComponentName {
    drasi_lib::computation::v1::ComponentName::try_new(name).expect("fixture component name")
}

fn provide(
    builder: ComponentBatchBuilder,
    name: &str,
    role: ResourceRole,
    ownership: ResourceOwnership,
    handle: ResourceHandle,
) -> Result<ComponentBatchBuilder> {
    Ok(builder
        .declare_resource(ResourceSpecification {
            id: resource(name),
            role,
            ownership,
            binding: name.into(),
        })?
        .provide_resource(resource(name), handle)?)
}

/// Builds the graph: the `items` source over `settings`, its paired provider
/// node, and one query per subscriber with its results outlet, all keeping
/// their indexes in `indexes`. `extend` adds further components and edges.
pub(crate) async fn graph(
    dynamic: bool,
    instance: &str,
    settings: &Value,
    indexes: Arc<dyn ComputationIndexProvider>,
    subscribers: &[Subscriber],
    extend: impl FnOnce(ComponentBatchBuilder) -> Result<ComponentBatchBuilder>,
) -> Result<Subscribed> {
    let plugins = plugins(dynamic)?;
    let source_factory = plugins[0].factories()[0].clone();
    let bootstrap = plugins[1]
        .bootstrap_factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref()
                == drasi_bootstrap_mssql::MSSQL_COORDINATED_BOOTSTRAP
        })
        .cloned()
        .context("paired SQL Server bootstrap factory")?;
    let (source, secrets) = source_specification(&source_factory, settings)?;
    let mut builder = provide(
        ComponentBatch::builder(),
        "settings",
        ResourceRole::SecretStore,
        ResourceOwnership::Borrowed,
        ResourceHandle::new(
            ResourceRole::SecretStore,
            Arc::new(ConfigurationResolverResource(Arc::new(Settings(secrets)))),
        ),
    )?;
    let durability = if indexes.is_volatile() {
        ResourceCapabilities::VOLATILE
    } else {
        ResourceCapabilities::DURABLE
    };
    builder = provide(
        builder,
        "indexes",
        ResourceRole::IndexBackend,
        ResourceOwnership::Borrowed,
        QueryIndexProviderResource::handle(ResourceRole::IndexBackend, indexes),
    )?;
    builder = provide(
        builder,
        "catalog",
        ResourceRole::QueryCatalog,
        ResourceOwnership::Graph,
        ResourceHandle::new(
            ResourceRole::QueryCatalog,
            Arc::new(QueryResultsCatalog::new(ComponentBatch::GRAPH_ID)?),
        ),
    )?;
    let provider = Arc::new(PluginBootstrapNodeFactory::new(bootstrap));
    let provider_specification = provider.specification_from_config(id("provider"), json!({}))?;
    builder = builder
        .component(component_name("provider"), provider_specification, provider)
        .component(component_name("items"), source, source_factory)
        .bind_stream(endpoint("items", "out"), stream("items"))
        .connect(
            EdgeDefinition::new(
                endpoint("provider", "snapshot"),
                endpoint("items", "bootstrap"),
            ),
            Box::new(BoundedPipeConfig { capacity: 8 }),
        );
    let outlet_factory = FactoryRegistry::standard()
        .get(
            &QueryResultsOutletFactory::default()
                .descriptor()
                .implementation,
        )
        .context("query results outlet factory")?
        .clone();
    let mut owners = BTreeMap::new();
    for subscriber in subscribers {
        let owner = Arc::new(QuerySourceProgress::new(
            ComponentBatch::GRAPH_ID,
            id(subscriber.name),
        )?);
        let progress = format!("progress-{}", subscriber.name);
        builder = provide(
            builder,
            &progress,
            ResourceRole::Checkpoint,
            ResourceOwnership::Borrowed,
            ResourceHandle::new(
                ResourceRole::Checkpoint,
                Arc::new(QuerySourceProgressResource(owner.clone())),
            )
            .with_capabilities(durability),
        )?;
        let mut query = query_factory().specification_from_config(
            id(subscriber.name),
            json!({
                "query": subscriber.query,
                "stream": stream(subscriber.name),
                "outbox_capacity": 32,
                "recovery": subscriber.recovery,
            }),
        )?;
        query.dependencies = BTreeMap::from([
            ("indexes".into(), vec![resource("indexes")]),
            ("catalog".into(), vec![resource("catalog")]),
            ("source_progress".into(), vec![resource(&progress)]),
        ]);
        let results = format!("results-{}", subscriber.name);
        let outlet = ComponentSpecification {
            descriptor: QueryResultsOutlet::new(
                id(&results),
                QueryResultsCatalog::new(ComponentBatch::GRAPH_ID)?,
            )
            .descriptor()
            .clone(),
            role: ComponentRole::Sink,
            completion: Some(SinkCompletion::Handled),
            implementation: outlet_factory.descriptor().implementation.clone(),
            configuration_version: 1,
            configuration: BTreeMap::new(),
            dependencies: BTreeMap::from([("catalog".into(), vec![resource("catalog")])]),
        };
        builder = builder
            .component(component_name(subscriber.name), query, query_factory())
            .component(component_name(&results), outlet, outlet_factory.clone())
            .bind_stream(endpoint(subscriber.name, "out"), stream(subscriber.name))
            .connect(
                EdgeDefinition::new(endpoint("items", "out"), endpoint(subscriber.name, "in")),
                Box::new(BoundedPipeConfig { capacity: 8 }),
            )
            .connect(
                EdgeDefinition::new(endpoint(subscriber.name, "out"), endpoint(&results, "in")),
                Box::new(BoundedPipeConfig { capacity: 8 }),
            );
        owners.insert(subscriber.name, owner);
    }
    let core = DrasiLib::builder()
        .with_query_factory(query_factory())
        .with_id(instance)
        .with_allow_external_component_ids(true)
        .with_components(extend(builder)?.build()?)
        .build()
        .await?;
    Ok(Subscribed {
        core: Arc::new(core),
        owners,
    })
}

/// The observed failure of component `name`, as text.
pub(crate) fn failure(core: &DrasiLib, name: &str) -> Result<String> {
    Ok(format!(
        "{:?}",
        core.component_by_name(&drasi_core_types::ComponentName::try_new(name)?)?
            .observed()?
            .failure
    ))
}

/// Waits until query `name` runs.
pub(crate) async fn wait_started(core: &DrasiLib, name: &str) -> Result<()> {
    let name = drasi_core_types::ComponentName::try_new(name)?;
    tokio::time::timeout(
        Duration::from_secs(30),
        core.component_by_name(&name)?.wait_started(),
    )
    .await??;
    Ok(())
}

/// Starts query `name` and waits until it runs.
pub(crate) async fn start_query(core: &DrasiLib, name: &str) -> Result<()> {
    core.start_query_by_name(&drasi_core_types::ComponentName::try_new(name)?)
        .await?;
    wait_started(core, name).await
}

/// Stops query `name`.
pub(crate) async fn stop_query(core: &DrasiLib, name: &str) -> Result<()> {
    core.stop_query_by_name(&drasi_core_types::ComponentName::try_new(name)?)
        .await?;
    Ok(())
}

/// The source's construction generation and lifecycle operation: unchanged
/// while it runs without a stop or restart.
pub(crate) fn activation(core: &DrasiLib) -> Result<String> {
    let observed = core
        .component_by_name(&drasi_core_types::ComponentName::try_new("items")?)?
        .observed()?;
    ensure!(
        observed.lifecycle == ComponentLifecycle::Running,
        "the source is not running: {:?}",
        observed.failure
    );
    Ok(format!(
        "{:?}/{:?}",
        observed.generation, observed.operation
    ))
}
