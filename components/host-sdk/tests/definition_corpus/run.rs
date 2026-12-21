// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Tier 3: documents that seed an instance and run. Each starts every
//! component; where the document's sources can produce data in a test, the
//! data flows to its end. The Host SDK's resolver resolves the resource
//! entries (DrasiLib its own `inspection`), the test is
//! the program that supplies the application components and stores, and
//! every document runs in its own directory below Cargo's temporary
//! directory.

use std::{
    collections::BTreeMap,
    num::NonZeroUsize,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::Context;
use async_trait::async_trait;
use drasi_core::models::{Element, ElementMetadata, ElementReference, SourceChange};
use drasi_host_sdk::management::{ApplicationProvider, HostManagementResources};
use drasi_lib::application::{
    ApplicationBootstrapProvider, ApplicationContext, ApplicationReaction, ApplicationSource,
    ApplicationSourceHandle, PropertyMapBuilder,
};
use drasi_lib::definition::{
    is_application_kind, GraphDefinition, GraphDefinitionExt, RoleSection,
};
use drasi_lib::graph::*;
use drasi_lib::{DrasiLib, DrasiLibBuilder};
use tokio::sync::mpsc;

use crate::corpus::root;
use crate::host::{host, parameters, temporary_directory};

/// What the application components the program supplied were given.
#[derive(Default)]
pub(crate) struct Program {
    sources: Mutex<Vec<(String, ApplicationSourceHandle)>>,
    /// The journal and stream of each durable source (`admission`).
    admissions: Mutex<Vec<(String, Arc<SourceAdmission>, StreamId)>>,
    reactions: Mutex<Vec<(String, mpsc::Receiver<InputEnvelope>)>>,
    storage: Mutex<Vec<(String, Option<ResourceHandle>)>>,
    /// The records each application bootstrap provider serves.
    snapshots: BTreeMap<String, Vec<SourceChange>>,
}

impl Program {
    fn source(&self, name: &str) -> anyhow::Result<ApplicationSourceHandle> {
        self.sources
            .lock()
            .expect("program")
            .iter()
            .rev()
            .find(|(each, _)| each == name)
            .map(|(_, handle)| handle.clone())
            .with_context(|| format!("the program built no source `{name}`"))
    }

    fn admission(&self, name: &str) -> Option<(Arc<SourceAdmission>, StreamId)> {
        self.admissions
            .lock()
            .expect("program")
            .iter()
            .rev()
            .find(|(each, ..)| each == name)
            .map(|(_, admission, stream)| (admission.clone(), stream.clone()))
    }

    fn reaction(&self, name: &str) -> anyhow::Result<mpsc::Receiver<InputEnvelope>> {
        let mut reactions = self.reactions.lock().expect("program");
        let position = reactions
            .iter()
            .rposition(|(each, _)| each == name)
            .with_context(|| format!("the program built no reaction `{name}`"))?;
        Ok(reactions.remove(position).1)
    }

    fn storage(&self, name: &str) -> Option<ResourceHandle> {
        self.storage
            .lock()
            .expect("program")
            .iter()
            .rev()
            .find(|(each, _)| each == name)
            .and_then(|(_, storage)| storage.clone())
    }
}

/// A corpus document and the program it runs with.
pub(crate) struct Run {
    path: PathBuf,
    pub(crate) definition: GraphDefinition,
    directory: tempfile::TempDir,
    program: Arc<Program>,
    /// The values of the program's own secret stores.
    secrets: BTreeMap<String, String>,
}

impl Run {
    pub(crate) fn new(document: &str) -> Self {
        let path = root().join(document);
        let definition =
            GraphDefinition::from_path(&path).unwrap_or_else(|error| panic!("{document}: {error}"));
        Self {
            path,
            definition,
            directory: temporary_directory(),
            program: Arc::new(Program::default()),
            secrets: BTreeMap::new(),
        }
    }

    fn with_snapshot(mut self, provider: &str, records: Vec<SourceChange>) -> Self {
        Arc::get_mut(&mut self.program)
            .expect("the program is not shared yet")
            .snapshots
            .insert(provider.to_owned(), records);
        self
    }

    fn with_secret(mut self, name: &str, value: &str) -> Self {
        self.secrets.insert(name.to_owned(), value.to_owned());
        self
    }

    /// The instance's builder: the test host's factories and provider
    /// factories, the Host SDK's resolver with the program's stores and
    /// secret stores, and the program's application components.
    pub(crate) fn builder(&self) -> anyhow::Result<DrasiLibBuilder> {
        let host = host();
        let mut resources = HostManagementResources::new(
            &host.plugins,
            drasi_continuous_model_query::default_middleware_registry(),
        )?
        .with_storage_root(self.directory.path().join("storage"));
        for (name, store) in &self.definition.state_stores {
            if is_application_kind(&store.kind) {
                resources = resources.with_application_provider(
                    name,
                    ApplicationProvider::StateStore(Arc::new(
                        drasi_state_store_rocksdb::testing::provider(
                            self.directory.path().join(name),
                        ),
                    )),
                )?;
            }
        }
        for (name, store) in &self.definition.secret_stores {
            if is_application_kind(&store.kind) {
                resources = resources.with_application_provider(
                    name,
                    ApplicationProvider::SecretStore(Arc::new(Secrets(self.secrets.clone()))),
                )?;
            }
        }
        let temporary = self.directory.path().join("temporary");
        std::fs::create_dir_all(&temporary)?;
        // Like a Drasi Server with a `configurationStore`: a persistent
        // configuration store gives the components their stable IDs (5.5).
        let configuration = drasi_config_store_redb::RedbConfigurationStore::new(
            self.directory.path().join("configuration.redb"),
            [7; 32],
        )?;
        let mut builder = DrasiLib::builder()
            .with_component_factories(host.factories.clone())
            .with_provider_registry(host.plugins.provider_registry()?.definition_registry()?)
            .with_management_resources(Arc::new(resources))
            .with_configuration_store(Arc::new(configuration))
            .with_temporary_directory(temporary)
            .with_parameters(parameters(&self.definition));
        builder = builder.with_definition_file(&self.path);
        for section in RoleSection::ALL {
            for (name, entry) in self.definition.section(section) {
                if is_application_kind(&entry.kind) {
                    builder = self.application(builder, section, name);
                }
            }
        }
        Ok(builder)
    }

    fn application(
        &self,
        builder: DrasiLibBuilder,
        section: RoleSection,
        name: &str,
    ) -> DrasiLibBuilder {
        let (program, name) = (self.program.clone(), name.to_owned());
        match section {
            RoleSection::Sources => builder.with_application_component(
                &name.clone(),
                move |context: ApplicationContext| {
                    if let Some(admission) = context.admission.clone() {
                        let stream = context.stream("out").context("the stream")?.clone();
                        let component = ApplicationSource::durable_for(&context)?;
                        program.admissions.lock().expect("program").push((
                            name.clone(),
                            admission,
                            stream,
                        ));
                        return Ok(ConstructedComponent::source(Box::new(component)));
                    }
                    let (component, handle) = ApplicationSource::channel_for(&context, capacity())?;
                    program
                        .sources
                        .lock()
                        .expect("program")
                        .push((name.clone(), handle));
                    Ok(ConstructedComponent::source(Box::new(component)))
                },
            ),
            RoleSection::Reactions => builder.with_application_component(
                &name.clone(),
                move |context: ApplicationContext| {
                    // Each reaction completes an input once it has handled it.
                    let (sender, receiver) = mpsc::channel(64);
                    // A subscriber the test no longer reads drops what it is sent.
                    let component = ApplicationReaction::callback_for(&context, move |input| {
                        let _ = sender.try_send(input);
                        async { Ok(()) }
                    })?;
                    program
                        .storage
                        .lock()
                        .expect("program")
                        .push((name.clone(), context.state_store.clone()));
                    program
                        .reactions
                        .lock()
                        .expect("program")
                        .push((name.clone(), receiver));
                    Ok(ConstructedComponent::reaction(Box::new(component)))
                },
            ),
            RoleSection::BootstrapProviders => builder.with_application_component(
                &name.clone(),
                move |context: ApplicationContext| {
                    let records = Arc::new(tokio::sync::RwLock::new(
                        program.snapshots.get(&name).cloned().unwrap_or_default(),
                    ));
                    let component = BootstrapProviderComponent::with_descriptor(
                        context.descriptor().clone(),
                        Arc::new(move |_| {
                            Ok(Arc::new(ApplicationBootstrapProvider::with_shared_data(
                                records.clone(),
                            ))
                                as Arc<dyn SubscriberBootstrapProvider>)
                        }),
                    )?
                    // DrasiLib declares an application bootstrap provider
                    // undeclared (3.12).
                    .with_description(ComponentDescription::undeclared());
                    Ok(ConstructedComponent::bootstrap_provider(Box::new(
                        component,
                    )))
                },
            ),
            other => panic!("no tier 3 document has an application component in {other:?}"),
        }
    }

    pub(crate) async fn build(&self) -> anyhow::Result<DrasiLib> {
        Ok(self.builder()?.build().await?)
    }

    /// Makes the run's directory the process's working directory, for a
    /// document whose paths are relative to the program's directory, until
    /// the returned guard is dropped. Tests in one process take turns.
    async fn enter(&self) -> anyhow::Result<tokio::sync::MutexGuard<'static, ()>> {
        static WORKING_DIRECTORY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let guard = WORKING_DIRECTORY.lock().await;
        std::env::set_current_dir(self.directory.path())?;
        Ok(guard)
    }
}

/// The program's own secret store.
struct Secrets(BTreeMap<String, String>);

#[async_trait]
impl ConfigurationResolver for Secrets {
    fn validate_reference(&self, _key: &str) -> anyhow::Result<()> {
        Ok(())
    }

    async fn resolve(&self, key: &str) -> anyhow::Result<serde_json::Value> {
        let name = key
            .strip_prefix("secret:")
            .with_context(|| format!("`{key}` is not a secret"))?;
        self.0
            .get(name)
            .map(|value| serde_json::Value::String(value.clone()))
            .with_context(|| format!("no secret `{name}`"))
    }
}

fn capacity() -> NonZeroUsize {
    NonZeroUsize::new(64).expect("capacity")
}

/// Starts the instance and waits until every component of the document has
/// started; one that does not is reported with every component's state.
async fn started(core: &DrasiLib, definition: &GraphDefinition) -> anyhow::Result<()> {
    let names: Vec<&String> = RoleSection::ALL
        .into_iter()
        .flat_map(|section| definition.section(section).keys())
        .collect();
    let states = || -> anyhow::Result<String> {
        let mut states = String::new();
        for name in &names {
            let observed = core
                .graph_control()?
                .component_handle_by_name(&ComponentName::try_new(name.as_str())?)?
                .observed()?;
            states.push_str(&format!(
                "\n  {name}: {:?} {:?} waiting for {:?} failure {:?}",
                observed.lifecycle, observed.health, observed.waiting_for, observed.failure
            ));
        }
        Ok(states)
    };
    match tokio::time::timeout(Duration::from_secs(60), core.start()).await {
        Ok(started) => started?,
        Err(_) => anyhow::bail!("the instance did not start:{}", states()?),
    }
    for name in &names {
        let handle = core
            .graph_control()?
            .component_handle_by_name(&ComponentName::try_new(name.as_str())?)?;
        if tokio::time::timeout(Duration::from_secs(60), handle.wait_started())
            .await
            .is_err()
        {
            anyhow::bail!("`{name}` did not start:{}", states()?);
        }
    }
    Ok(())
}

async fn within<T>(
    what: &str,
    run: impl std::future::Future<Output = anyhow::Result<T>>,
) -> anyhow::Result<T> {
    tokio::time::timeout(Duration::from_secs(180), run)
        .await
        .with_context(|| format!("{what} did not finish in time"))?
}

fn node(source: &str, id: &str, label: &str, properties: PropertyMapBuilder) -> SourceChange {
    SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new(source, id),
                labels: Arc::from([Arc::from(label)]),
                effective_from: 1,
            },
            properties: properties.build(),
        },
    }
}

/// The current results of the query `name`, once there are `count` rows.
async fn results(
    core: &DrasiLib,
    name: &str,
    count: usize,
) -> anyhow::Result<Vec<serde_json::Value>> {
    let name = ComponentName::try_new(name)?;
    loop {
        let rows = drasi_lib::test_support::results::query_rows_by_name(
            core,
            name.as_str(),
            std::time::Duration::from_secs(10),
        )
        .await?;
        if rows.len() >= count {
            return Ok(rows);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Sends one order on each of `sources` and returns what `reaction`
/// receives.
async fn carries(
    program: &Program,
    sources: &[&str],
    reaction: &str,
) -> anyhow::Result<InputEnvelope> {
    let mut receiver = program.reaction(reaction)?;
    for (position, source) in sources.iter().enumerate() {
        let total = 7 + i64::try_from(position)?;
        if let Some((admission, stream)) = program.admission(source) {
            let session = admission
                .register_producer(ComponentId::try_new(
                    "00000000-0000-0000-0000-000000000901",
                )?)
                .await?;
            let envelope = GraphChangeCodec::encode_change(
                node(
                    source,
                    &format!("{source}-1"),
                    "Order",
                    PropertyMapBuilder::new().with_integer("total", total),
                ),
                stream,
                1,
                Some(chrono::Utc::now()),
            )?;
            admission.admit_wait(&session, 1, &envelope).await?;
            continue;
        }
        program
            .source(source)?
            .send_node_insert(
                format!("{source}-1"),
                vec!["Order"],
                PropertyMapBuilder::new()
                    .with_integer("total", total)
                    .build(),
            )
            .await?;
    }
    receiver.recv().await.context("the reaction closed")
}

fn id(core: &DrasiLib, name: &str) -> anyhow::Result<ComponentId> {
    Ok(core
        .graph_control()?
        .component_handle_by_name(&ComponentName::try_new(name)?)?
        .id()
        .clone())
}

/// The stock prices `stock-prices-bootstrap` serves in the two library
/// examples.
fn stock_prices() -> Vec<SourceChange> {
    [("AAPL", 189.5), ("MSFT", 411.2)]
        .into_iter()
        .map(|(symbol, price)| {
            node(
                "stock-prices",
                symbol,
                "stock_prices",
                PropertyMapBuilder::new()
                    .with_string("symbol", symbol)
                    .with_float("price", price)
                    .with_float("previous_close", price)
                    .with_integer("volume", 1000),
            )
        })
        .collect()
}

/// `examples/lib/builder.yaml`: a fixed `id`, an application bootstrap
/// provider, an HTTP source on port 9000 and input labels. The query reads
/// the provider's prices.
#[tokio::test]
async fn the_builder_example_runs() -> anyhow::Result<()> {
    within("the builder example", async {
        let run = Run::new("drasi-core/examples/lib/builder.yaml")
            .with_snapshot("stock-prices-bootstrap", stock_prices());
        let core = run.build().await?;
        started(&core, &run.definition).await?;
        assert_eq!(
            id(&core, "stock-prices")?.to_string(),
            "5704c000-0000-4000-8000-000000000001"
        );
        let rows = results(&core, "all-prices", 2).await?;
        assert_eq!(rows.len(), 2, "{rows:?}");
        core.shutdown().await.result?;
        Ok(())
    })
    .await
}

/// Law 1 through a built instance (8.2): `export_definition` of the
/// instance a document seeds is `normalize_definition` of that document; an
/// exact export carries every stored ID and the instance's own; and the
/// instance's definition schema has a branch for each kind it registers.
#[tokio::test]
async fn a_seeded_instance_exports_the_normal_form_of_its_definition() -> anyhow::Result<()> {
    within("export through the API", async {
        for document in [
            "drasi-core/examples/lib/builder.yaml",
            "built-ins/transaction.yaml",
        ] {
            let run = Run::new(document);
            let core = run.build().await?;
            let exported = core
                .export_definition(drasi_lib::definition::ExportOptions::default())
                .await?;
            let normal = core.normalize_definition(run.definition.clone())?;
            anyhow::ensure!(
                exported == normal,
                "{document}: the export\n{}\nis not the normal form\n{}",
                exported.to_yaml(),
                normal.to_yaml()
            );
            let exact = core
                .export_definition(drasi_lib::definition::ExportOptions::exact())
                .await?;
            let desired = core.configuration()?.desired;
            for component in &desired.topology.components {
                if desired
                    .configuration
                    .origin(component.descriptor.id())
                    .is_some()
                {
                    continue;
                }
                let id = exact
                    .components()
                    .find(|(_, name, _)| name.as_str() == component.name.as_str())
                    .and_then(|(_, _, entry)| entry.id.clone());
                anyhow::ensure!(
                    id.as_ref() == Some(component.descriptor.id()),
                    "{document}: `{}` is exported with ID {id:?}",
                    component.name
                );
            }
            anyhow::ensure!(
                exact
                    .instance
                    .as_ref()
                    .and_then(|instance| instance.id.as_deref())
                    == Some(core.id()),
                "{document}: the exact export names another instance"
            );
            let schema = core.definition_schema();
            anyhow::ensure!(
                schema["definitions"]["ComponentEntry"]["allOf"]
                    .as_array()
                    .is_some_and(|branches| branches.iter().any(|branch| {
                        branch["if"]["properties"]["kind"]["const"]
                            == "drasi.continuous-model/query"
                    })),
                "{document}: the schema has no branch for the query kind"
            );
            core.shutdown().await.result?;
        }
        Ok(())
    })
    .await
}

/// `examples/lib/with-rocksdb-index.yaml`: a durable store, a durable query
/// and an HTTP source on port 9000 whose admission journal, a QoS channel in
/// that store, the query reads. The query reads the provider's prices.
#[tokio::test]
async fn the_rocksdb_example_runs() -> anyhow::Result<()> {
    within("the RocksDB example", async {
        let run = Run::new("drasi-core/examples/lib/with-rocksdb-index.yaml")
            .with_snapshot("stock-prices-bootstrap", stock_prices());
        let _directory = run.enter().await?;
        let core = run.build().await?;
        started(&core, &run.definition).await?;
        let rows = results(&core, "all-prices", 2).await?;
        assert_eq!(rows.len(), 2, "{rows:?}");
        let desired = core.configuration()?.desired;
        anyhow::ensure!(
            desired
                .topology
                .resource_configurations
                .values()
                .any(|entry| entry.kind_name() == "qos"),
            "the source's admission journal has its own entry"
        );
        core.shutdown().await.result?;
        Ok(())
    })
    .await
}

/// `lib/docs/developer-guide/stockroom.state.yaml`: a durable store, an
/// application secret store, a coordinated bootstrap of a SQLite source and
/// an application reaction with `completion` and `delivery`. The query
/// reads the products below their minimum from the source's starting state;
/// its input does not wait for the source to run, as the source's provider
/// is paired with it (3.4). The reaction receives its delivery store. The
/// program's writes go through the source's SQL endpoint on a port it
/// picks, so no change follows.
#[tokio::test]
async fn the_stockroom_state_example_runs() -> anyhow::Result<()> {
    within("the stockroom state example", async {
        let run = Run::new("drasi-core/lib/docs/developer-guide/stockroom.state.yaml")
            .with_secret("inventory-token", "0123456789abcdef0123456789abcdef");
        let _directory = run.enter().await?;
        std::fs::create_dir_all("state/stockroom")?;
        rusqlite::Connection::open("state/stockroom/inventory.sqlite")?.execute_batch(
            "CREATE TABLE Product (
                 sku TEXT PRIMARY KEY, quantity INTEGER NOT NULL,
                 minimum INTEGER NOT NULL, warehouse TEXT NOT NULL
             );
             INSERT INTO Product VALUES ('widget', 2, 5, 'north'), ('bolt', 50, 10, 'south');",
        )?;
        let core = run.build().await?;
        started(&core, &run.definition).await?;
        let rows = results(&core, "low-stock", 1).await?;
        assert_eq!(
            rows,
            vec![serde_json::json!({"sku": "widget", "quantity": 2})]
        );
        anyhow::ensure!(
            run.program.storage("alerts").is_some(),
            "the reaction received its delivery store"
        );
        core.shutdown().await.result?;
        Ok(())
    })
    .await
}

/// The built-in kinds of 4.5, each in a document of its own.
#[tokio::test]
async fn a_topology_source_publishes_the_graph_it_runs_in() -> anyhow::Result<()> {
    within("the topology source", async {
        let run = Run::new("built-ins/topology.yaml");
        let core = run.build().await?;
        started(&core, &run.definition).await?;
        let mut watch = run.program.reaction("watch")?;
        let received = watch.recv().await.context("the reaction closed")?;
        assert_eq!(
            received.envelope.system().stream().as_str(),
            format!("{}/out", id(&core, "graph")?)
        );
        core.shutdown().await.result?;
        Ok(())
    })
    .await
}

/// The query starts from the configuration the source publishes: the one
/// reaction it lists is the one the document declares.
#[tokio::test]
async fn a_configuration_changes_source_publishes_the_configuration() -> anyhow::Result<()> {
    within("the configuration-changes source", async {
        let run = Run::new("built-ins/configuration-changes.yaml");
        let core = run.build().await?;
        started(&core, &run.definition).await?;
        let rows = results(&core, "reactions-in-use", 1).await?;
        assert_eq!(
            rows,
            vec![serde_json::json!({"name": "audit", "kind": "drasi.reaction/application"})]
        );
        core.shutdown().await.result?;
        Ok(())
    })
    .await
}

#[tokio::test]
async fn a_time_merge_orders_its_inputs() -> anyhow::Result<()> {
    within("the time merge", async {
        let run = Run::new("built-ins/source-time-merge.yaml");
        let core = run.build().await?;
        started(&core, &run.definition).await?;
        let received = carries(&run.program, &["orders", "shipments"], "sorted").await?;
        assert_eq!(
            received.envelope.system().stream().as_str(),
            format!("{}/out", id(&core, "ordered")?)
        );
        core.shutdown().await.result?;
        Ok(())
    })
    .await
}

/// A durable time merge's buffer is a `sourceTimeMergeStorage` entry on its
/// store, which the Host SDK resolves, and the merger orders its sources'
/// admitted writes.
#[tokio::test]
async fn a_durable_time_merge_keeps_its_buffer_on_its_store() -> anyhow::Result<()> {
    within("the durable time merge", async {
        let run = Run::new("built-ins/source-time-merge.durable.yaml");
        let core = run.build().await?;
        started(&core, &run.definition).await?;
        let desired = core.configuration()?.desired;
        anyhow::ensure!(
            desired
                .topology
                .resource_configurations
                .values()
                .any(|entry| entry.kind_name() == "sourceTimeMergeStorage"),
            "the buffer has its own entry"
        );
        carries(&run.program, &["orders", "shipments"], "sorted").await?;
        core.shutdown().await.result?;
        Ok(())
    })
    .await
}

#[tokio::test]
async fn a_durable_middleware_model_runs_on_its_store() -> anyhow::Result<()> {
    within("the durable middleware model", async {
        let run = Run::new("built-ins/middleware.yaml");
        let core = run.build().await?;
        started(&core, &run.definition).await?;
        let received = carries(&run.program, &["orders"], "audit").await?;
        assert_eq!(
            received.envelope.system().stream().as_str(),
            format!("{}/out", id(&core, "cleaned")?)
        );
        core.shutdown().await.result?;
        Ok(())
    })
    .await
}

/// Whether a directory whose path ends in `suffix` is somewhere below `root`.
fn directory_below(root: &std::path::Path, suffix: &str) -> std::io::Result<bool> {
    let mut pending = vec![root.to_owned()];
    while let Some(next) = pending.pop() {
        for entry in std::fs::read_dir(&next)? {
            let path = entry?.path();
            if path.is_dir() {
                if path.ends_with(suffix) {
                    return Ok(true);
                }
                pending.push(path);
            }
        }
    }
    Ok(false)
}

/// A store a provider factory builds from a setting the environment holds:
/// its entry depends on the resolver the setting reads, so the store is
/// built after it, from the resolved path, and the components on it run.
#[tokio::test]
async fn a_store_is_built_from_a_path_the_environment_holds() -> anyhow::Result<()> {
    within("the store from the environment", async {
        let run = Run::new("built-ins/store-from-environment.yaml");
        let directory = run.directory.path().to_owned();
        let _directory = run.enter().await?;
        let core = run.build().await?;
        started(&core, &run.definition).await?;
        let desired = core.configuration()?.desired;
        let store = ResourceId::try_new("state-store/main")?;
        let resolver = ResourceId::try_new("configuration")?;
        anyhow::ensure!(
            desired.topology.resource_dependencies.get(&store)
                == Some(&BTreeMap::from([(resolver, ResourcePurpose::SecretStore)])),
            "the store depends on the resolver its path reads: {:?}",
            desired.topology.resource_dependencies.get(&store)
        );
        carries(&run.program, &["orders"], "audit").await?;
        // The Host places a store's relative path under its storage root,
        // below the directories of the instance, graph and resource.
        anyhow::ensure!(
            directory_below(&directory.join("storage"), "data/store-from-environment")?,
            "the store is at the path the environment holds"
        );
        core.shutdown().await.result?;
        Ok(())
    })
    .await
}

#[tokio::test]
async fn a_volatile_middleware_model_runs_in_memory() -> anyhow::Result<()> {
    within("the volatile middleware model", async {
        let run = Run::new("built-ins/middleware.volatile.yaml");
        let core = run.build().await?;
        started(&core, &run.definition).await?;
        carries(&run.program, &["orders"], "audit").await?;
        core.shutdown().await.result?;
        Ok(())
    })
    .await
}

#[tokio::test]
async fn a_transaction_runs_its_steps_in_one_commit() -> anyhow::Result<()> {
    within("the transaction", async {
        let run = Run::new("built-ins/transaction.yaml");
        let core = run.build().await?;
        started(&core, &run.definition).await?;
        let received = carries(&run.program, &["orders"], "audit").await?;
        assert_eq!(
            received.envelope.system().stream().as_str(),
            format!("{}/out", id(&core, "normalize")?)
        );
        core.shutdown().await.result?;
        Ok(())
    })
    .await
}

/// The names of the rows of the query `name`, in order.
fn names(rows: &[serde_json::Value]) -> Vec<&str> {
    let mut names: Vec<&str> = rows.iter().filter_map(|row| row["name"].as_str()).collect();
    names.sort_unstable();
    names
}

/// `coverage/standard-models.yaml`: the Continuous Policy and the
/// Continuous Optimizer start behind a query that already holds rows, and
/// load them as their starting state: no change arrives before the
/// decisions and the solution are read. A later change then updates both,
/// and a change made while they are stopped is in the state they load when
/// they start again.
#[tokio::test]
async fn the_standard_models_start_from_their_inputs_state() -> anyhow::Result<()> {
    within("the standard models", async {
        let item = |name: &str, weight: i64, value: i64| {
            node(
                "items",
                name,
                "Item",
                PropertyMapBuilder::new()
                    .with_string("name", name)
                    .with_integer("weight", weight)
                    .with_integer("value", value),
            )
        };
        let run = Run::new("coverage/standard-models.yaml").with_snapshot(
            "items-held",
            vec![
                item("a", 5, 10),
                item("b", 4, 40),
                item("c", 6, 30),
                item("d", 3, 50),
            ],
        );
        let core = run.build().await?;
        started(&core, &run.definition).await?;
        assert_eq!(names(&results(&core, "light-items", 2).await?), ["b", "d"]);
        assert_eq!(names(&results(&core, "taken-items", 2).await?), ["b", "d"]);
        let source = run.program.source("items")?;
        let send = |name: &'static str, weight: i64, value: i64| {
            source.send_node_insert(
                name,
                vec!["Item"],
                PropertyMapBuilder::new()
                    .with_string("name", name)
                    .with_integer("weight", weight)
                    .with_integer("value", value)
                    .build(),
            )
        };
        send("e", 2, 60).await?;
        assert_eq!(
            names(&results(&core, "light-items", 3).await?),
            ["b", "d", "e"]
        );
        assert_eq!(
            names(&results(&core, "taken-items", 3).await?),
            ["b", "d", "e"]
        );

        // A change the query takes while both are stopped never reaches
        // them as a change: they read it in the state they load at start,
        // and publish what it changes.
        let mut models = Vec::new();
        for name in ["weighed", "packed"] {
            models.push(
                core.graph_control()?
                    .component_handle_by_name(&ComponentName::try_new(name)?)?,
            );
        }
        for model in &models {
            model.stop().await?;
        }
        send("f", 1, 70).await?;
        results(&core, "stocked", 6).await?;
        for model in &models {
            model.start().await?;
        }
        assert_eq!(
            names(&results(&core, "light-items", 4).await?),
            ["b", "d", "e", "f"]
        );
        assert_eq!(
            names(&results(&core, "taken-items", 4).await?),
            ["b", "d", "e", "f"]
        );
        core.shutdown().await.result?;
        Ok(())
    })
    .await
}

/// `drasi-core/examples/lib/gpu-cluster-lab/embedded.yaml`: a relay on a
/// persistent store, policy and optimization models that start from their
/// inputs' state, and a continuous model of the application's own kind.
#[tokio::test]
#[ignore = "its PostgreSQL source and paired provider need a PostgreSQL server"]
async fn the_gpu_cluster_lab_runs() -> anyhow::Result<()> {
    within("the GPU cluster lab", async {
        let run = Run::new("drasi-core/examples/lib/gpu-cluster-lab/embedded.yaml");
        let _directory = run.enter().await?;
        let core = run.build().await?;
        started(&core, &run.definition).await?;
        core.shutdown().await.result?;
        Ok(())
    })
    .await
}
