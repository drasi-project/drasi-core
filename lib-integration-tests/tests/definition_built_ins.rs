// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The built-in kinds (4.5) from a definition, run end to end: the example
//! of each kind seeds an instance, which resolves every entry the compiler
//! bound (DrasiLib its own `inspection` and `queryRecovery`, the Host SDK
//! the stores, registries, buffer and progress), starts and carries data.

use std::{
    num::NonZeroUsize,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::Context;
use drasi_host_sdk::management::{ApplicationProvider, HostManagementResources};
use drasi_lib::application::{
    ApplicationContext, ApplicationReaction, ApplicationSource, ApplicationSourceHandle,
    PropertyMapBuilder,
};
use drasi_lib::graph::*;
use drasi_lib::{DrasiLib, DrasiLibBuilder};
use tokio::sync::mpsc;

/// What the application components the program supplies were given.
#[derive(Default)]
struct Program {
    sources: Mutex<Vec<(String, ApplicationSourceHandle)>>,
    /// The journal and stream of each durable source (`admission`).
    admissions: Mutex<Vec<(String, Arc<SourceAdmission>, StreamId)>>,
    reactions: Mutex<Vec<(String, mpsc::Receiver<InputEnvelope>)>>,
    storage: Mutex<Vec<(String, Option<ResourceHandle>)>>,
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
}

/// The instance's builder: the built-in kinds and the query plugin, the
/// Host SDK's resolver with the program's durable store `main`, and the
/// program's application components.
fn builder(
    directory: &Path,
    program: &Arc<Program>,
    sources: &[&str],
    reactions: &[&str],
) -> anyhow::Result<DrasiLibBuilder> {
    let mut factories = FactoryRegistry::standard();
    factories.register(lib_integration_tests::query_factory())?;
    let resources = HostManagementResources::new(
        &drasi_host_sdk::PluginRegistry::new(),
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?
    .with_application_provider(
        "main",
        ApplicationProvider::Indexes(Arc::new(drasi_index_rocksdb::testing::provider(directory))),
    )?;
    let mut builder = DrasiLib::builder()
        .with_component_factories(factories)
        .with_management_resources(Arc::new(resources));
    for name in sources {
        let (program, name) = (program.clone(), name.to_string());
        builder = builder.with_application_component(
            &name.clone(),
            move |context: ApplicationContext| {
                if let Some(admission) = context.admission.clone() {
                    let stream = context
                        .stream("out")
                        .context("the source's stream")?
                        .clone();
                    let component = ApplicationSource::durable(
                        context.component_id.clone(),
                        admission.clone(),
                    )?;
                    program.admissions.lock().expect("program").push((
                        name.clone(),
                        admission,
                        stream,
                    ));
                    return Ok(ConstructedComponent::source(Box::new(component)));
                }
                let (component, handle) = ApplicationSource::channel_for(
                    &context,
                    NonZeroUsize::new(8).context("capacity")?,
                )?;
                program
                    .sources
                    .lock()
                    .expect("program")
                    .push((name.clone(), handle));
                Ok(ConstructedComponent::source(Box::new(component)))
            },
        );
    }
    for name in reactions {
        let (program, name) = (program.clone(), name.to_string());
        builder = builder.with_application_component(
            &name.clone(),
            move |context: ApplicationContext| {
                // Each reaction completes an input once it has handled it.
                let (sender, receiver) = mpsc::channel(8);
                // A reader the test no longer reads drops what it is sent.
                let component = ApplicationReaction::callback_for(&context, move |input| {
                    let _ = sender.try_send(input);
                    async { Ok(()) }
                })?;
                program
                    .storage
                    .lock()
                    .expect("program")
                    .push((name.clone(), context.storage.clone()));
                program
                    .reactions
                    .lock()
                    .expect("program")
                    .push((name.clone(), receiver));
                Ok(ConstructedComponent::reaction(Box::new(component)))
            },
        );
    }
    Ok(builder)
}

async fn started(core: &DrasiLib, names: &[&str]) -> anyhow::Result<()> {
    core.start().await?;
    for name in names {
        core.component_by_name(&ComponentName::try_new(*name)?)?
            .wait_started()
            .await
            .with_context(|| format!("`{name}` did not start"))?;
    }
    Ok(())
}

/// Sends one order and returns what `reaction` receives.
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
            let mut properties = drasi_core::models::ElementPropertyMap::new();
            properties.insert("total", drasi_core::models::ElementValue::Integer(total));
            let envelope = GraphChangeCodec::encode_change(
                drasi_core::models::SourceChange::Insert {
                    element: drasi_core::models::Element::Node {
                        metadata: drasi_core::models::ElementMetadata {
                            reference: drasi_core::models::ElementReference::new(
                                source,
                                &format!("{source}-1"),
                            ),
                            labels: Arc::from([Arc::from("Order")]),
                            effective_from: 1,
                        },
                        properties,
                    },
                },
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

async fn within<T>(
    what: &str,
    run: impl std::future::Future<Output = anyhow::Result<T>>,
) -> anyhow::Result<T> {
    tokio::time::timeout(Duration::from_secs(60), run)
        .await
        .with_context(|| format!("{what} did not finish in time"))?
}

const TOPOLOGY: &str = "
version: 1
sources:
  graph:
    kind: drasi.lib/topology
reactions:
  watch: {kind: application, completion: handled, inputs: [graph]}
";

#[tokio::test]
async fn a_topology_source_publishes_the_graph_it_runs_in() -> anyhow::Result<()> {
    within("the topology source", async {
        let directory = tempfile::tempdir()?;
        let program = Arc::new(Program::default());
        let core = builder(directory.path(), &program, &[], &["watch"])?
            .with_definition_yaml(TOPOLOGY)
            .build()
            .await?;
        started(&core, &["graph", "watch"]).await?;
        let mut watch = program.reaction("watch")?;
        let received = watch.recv().await.context("the reaction closed")?;
        let graph = core
            .component_by_name(&ComponentName::try_new("graph")?)?
            .id()
            .clone();
        assert_eq!(
            received.envelope.system().stream().as_str(),
            format!("{graph}/out")
        );
        core.shutdown().await?;
        Ok(())
    })
    .await
}

const TIME_MERGE: &str = "
version: 1
sources:
  orders: {kind: application}
  shipments: {kind: application}
transformers:
  ordered:
    kind: drasi.lib/source-time-merge
    inputs: [orders, shipments]
    config:
      reorderWindowMs: 5000
      maxWaitMs: 50
      maxBufferedEvents: 100
      maxBufferedBytes: 1048576
reactions:
  sorted: {kind: application, completion: handled, inputs: [ordered]}
";

#[tokio::test]
async fn a_time_merge_orders_its_inputs() -> anyhow::Result<()> {
    within("the time merge", async {
        let directory = tempfile::tempdir()?;
        let program = Arc::new(Program::default());
        let core = builder(
            directory.path(),
            &program,
            &["orders", "shipments"],
            &["sorted"],
        )?
        .with_definition_yaml(TIME_MERGE)
        .build()
        .await?;
        started(&core, &["orders", "shipments", "ordered", "sorted"]).await?;
        let received = carries(&program, &["orders", "shipments"], "sorted").await?;
        let ordered = core
            .component_by_name(&ComponentName::try_new("ordered")?)?
            .id()
            .clone();
        assert_eq!(
            received.envelope.system().stream().as_str(),
            format!("{ordered}/out")
        );
        core.shutdown().await?;
        Ok(())
    })
    .await
}

/// A durable time merge's buffer is a `sourceTimeMergeStorage` entry on its
/// store, which the Host SDK resolves, and the merger starts over it. Data
/// is not sent: a durable merger refuses input admitted through a source's
/// journal ("persistent graph processing cannot recover through volatile
/// middleware"), which is outside the definition.
#[tokio::test]
async fn a_durable_time_merge_keeps_its_buffer_on_its_store() -> anyhow::Result<()> {
    within("the durable time merge", async {
        let directory = tempfile::tempdir()?;
        let program = Arc::new(Program::default());
        let durable = TIME_MERGE
            .replace(
                "version: 1\n",
                "version: 1\nstorage:\n  main: {kind: application}\n",
            )
            .replace(
                "    inputs: [orders, shipments]\n",
                "    inputs: [orders, shipments]\n    storage: main\n",
            )
            .replace(
                "inputs: [ordered]",
                "inputs: [{from: ordered, pipe: {kind: qos, storage: main, capacity: 16}}]",
            );
        let core = builder(
            directory.path(),
            &program,
            &["orders", "shipments"],
            &["sorted"],
        )?
        .with_definition_yaml(durable)
        .build()
        .await?;
        started(&core, &["orders", "shipments", "ordered", "sorted"]).await?;
        let desired = core.desired_configuration()?.desired;
        let storage = desired
            .topology
            .resource_configurations
            .values()
            .find(|entry| entry.kind_name() == "sourceTimeMergeStorage");
        anyhow::ensure!(storage.is_some(), "the buffer has its own entry");
        core.shutdown().await?;
        Ok(())
    })
    .await
}

const MIDDLEWARE: &str = "
version: 1
storage:
  main: {kind: application}
sources:
  orders: {kind: application, admission: {storage: main}}
transformers:
  cleaned:
    kind: drasi.lib/middleware-transformer
    inputs: [orders]
    storage: main
    config:
      middleware: []
      pipeline: []
      outboxCapacity: 16
reactions:
  audit:
    kind: application
    completion: handled
    inputs: [{from: cleaned, pipe: {kind: qos, storage: main, capacity: 16}}]
";

#[tokio::test]
async fn a_durable_middleware_transformer_runs_on_its_store() -> anyhow::Result<()> {
    within("the durable middleware transformer", async {
        let directory = tempfile::tempdir()?;
        let program = Arc::new(Program::default());
        let core = builder(directory.path(), &program, &["orders"], &["audit"])?
            .with_definition_yaml(MIDDLEWARE)
            .build()
            .await?;
        started(&core, &["orders", "cleaned", "audit"]).await?;
        let received = carries(&program, &["orders"], "audit").await?;
        let cleaned = core
            .component_by_name(&ComponentName::try_new("cleaned")?)?
            .id()
            .clone();
        assert_eq!(
            received.envelope.system().stream().as_str(),
            format!("{cleaned}/out")
        );
        core.shutdown().await?;
        Ok(())
    })
    .await
}

#[tokio::test]
async fn a_volatile_middleware_transformer_runs_in_memory() -> anyhow::Result<()> {
    within("the volatile middleware transformer", async {
        let directory = tempfile::tempdir()?;
        let program = Arc::new(Program::default());
        let volatile = MIDDLEWARE
            .replace(", admission: {storage: main}", "")
            .replace("    storage: main\n", "")
            .replace("      outboxCapacity: 16\n", "")
            .replace(
                "[{from: cleaned, pipe: {kind: qos, storage: main, capacity: 16}}]",
                "[cleaned]",
            );
        let core = builder(directory.path(), &program, &["orders"], &["audit"])?
            .with_definition_yaml(volatile)
            .build()
            .await?;
        started(&core, &["orders", "cleaned", "audit"]).await?;
        carries(&program, &["orders"], "audit").await?;
        core.shutdown().await?;
        Ok(())
    })
    .await
}

const TRANSACTION: &str = "
version: 1
storage:
  main: {kind: application}
sources:
  orders: {kind: application, admission: {storage: main}}
transformers:
  normalize:
    kind: drasi.lib/transaction-transformer
    inputs: [orders]
    storage: main
    config:
      outboxCapacity: 16
      steps:
        - name: clean
          kind: drasi.lib/middleware-transformer
          config: {middleware: [], pipeline: []}
        - name: again
          kind: drasi.lib/middleware-transformer
          config: {middleware: [], pipeline: []}
reactions:
  audit:
    kind: application
    completion: handled
    inputs: [{from: normalize, pipe: {kind: qos, storage: main, capacity: 16}}]
";

#[tokio::test]
async fn a_transaction_runs_its_steps_in_one_commit() -> anyhow::Result<()> {
    within("the transaction", async {
        let directory = tempfile::tempdir()?;
        let program = Arc::new(Program::default());
        let core = builder(directory.path(), &program, &["orders"], &["audit"])?
            .with_definition_yaml(TRANSACTION)
            .build()
            .await?;
        started(&core, &["orders", "normalize", "audit"]).await?;
        let received = carries(&program, &["orders"], "audit").await?;
        let normalize = core
            .component_by_name(&ComponentName::try_new("normalize")?)?
            .id()
            .clone();
        assert_eq!(
            received.envelope.system().stream().as_str(),
            format!("{normalize}/out")
        );
        core.shutdown().await?;
        Ok(())
    })
    .await
}

const REPLAY: &str = r#"
version: 1
storage:
  main: {kind: application}
sources:
  orders: {kind: application}
transformers:
  alerts:
    kind: drasi.query/indexed
    storage: main
    inputs: [orders]
    config: {query: "MATCH (o:Order) WHERE o.total > 5 RETURN o.total AS total"}
  alerts-replay:
    kind: drasi.lib/query-replay
    inputs: [alerts]
    config: {recovery: strict}
reactions:
  saved-view:
    kind: application
    completion: handled
    inputs: [alerts-replay]
    storage: main
"#;

/// The replay's two resources are built: the producer's results, which
/// DrasiLib reads from the producer the graph publishes, and the progress
/// the reaction records in its own store. Results do not flow yet: a
/// definition does not fill the query plugin's inputs (its declared-query
/// face publishes them without the derived marker).
#[tokio::test]
async fn a_replay_and_its_reaction_share_the_reactions_progress() -> anyhow::Result<()> {
    within("the query replay", async {
        let directory = tempfile::tempdir()?;
        let program = Arc::new(Program::default());
        let core = builder(directory.path(), &program, &["orders"], &["saved-view"])?
            .with_definition_yaml(REPLAY)
            .build()
            .await?;
        started(&core, &["orders", "alerts", "alerts-replay", "saved-view"]).await?;
        let storage = program
            .storage
            .lock()
            .expect("program")
            .iter()
            .rev()
            .find(|(name, _)| name == "saved-view")
            .and_then(|(_, storage)| storage.clone())
            .context("the reaction received its progress")?;
        storage.get::<DeliveryProgressResource>()?;
        core.shutdown().await?;
        Ok(())
    })
    .await
}
