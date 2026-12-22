// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use std::collections::BTreeMap;
use tokio::sync::mpsc;

struct LiveSource {
    descriptor: ComponentDescriptor,
    incoming: Arc<tokio::sync::Mutex<mpsc::Receiver<OutputEnvelope>>>,
}

#[async_trait]
impl Component for LiveSource {
    /// The test numbers its changes the same way in every process, so a
    /// subscriber that kept its position restarts from it (M1.a).
    fn claims(&self) -> drasi_lib::graph::InstanceClaims {
        drasi_lib::graph::InstanceDeclaration::undeclared()
            .providing_on_outputs(
                self.descriptor(),
                drasi_lib::graph::Capability::RestartableOutput,
            )
            .claims()
    }
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl Source for LiveSource {
    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        Ok(self.incoming.lock().await.recv().await)
    }
}

struct LiveSourceFactory {
    descriptor: FactoryDescriptor,
    incoming: Arc<tokio::sync::Mutex<mpsc::Receiver<OutputEnvelope>>>,
}

#[async_trait]
impl ComponentFactory for LiveSourceFactory {
    fn declare(
        &self,
        context: &drasi_lib::graph::DeclareContext<'_>,
    ) -> anyhow::Result<drasi_lib::graph::InstanceDeclaration> {
        Ok(
            drasi_lib::graph::InstanceDeclaration::undeclared().providing_on_outputs(
                &context.specification.descriptor,
                drasi_lib::graph::Capability::RestartableOutput,
            ),
        )
    }
    fn kind_capabilities(&self) -> drasi_lib::graph::KindCapabilities {
        drasi_lib::graph::KindCapabilities::new().with_provides(
            drasi_lib::graph::Claim::any_output(drasi_lib::graph::Capability::RestartableOutput),
        )
    }
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }
    fn validate(&self, _: &ComponentSpecification) -> Result<()> {
        Ok(())
    }
    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        Ok(ConstructedComponent::source(Box::new(LiveSource {
            descriptor: context.specification.descriptor.clone(),
            incoming: self.incoming.clone(),
        })))
    }
}

fn source() -> Result<(
    impl FnOnce(&mut ComponentIds) -> GraphResult<ComponentBatch> + Send + 'static,
    mpsc::Sender<OutputEnvelope>,
)> {
    let (sender, receiver) = mpsc::channel(8);
    let factory = Arc::new(LiveSourceFactory {
        descriptor: FactoryDescriptor {
            implementation: ImplementationIdentity::try_new("test.source/query-plugin-input", "1")?,
            role: ComponentRole::Source,
            configuration_version: 1,
            configuration: ConfigurationSchema::default(),
            dependencies: BTreeMap::new(),
        },
        incoming: Arc::new(tokio::sync::Mutex::new(receiver)),
    });
    let build = move |id: ComponentId| -> Result<ComponentBatch> {
        let batch = ComponentBatch::builder()
            .component(
                ComponentName::try_new("source")?,
                ComponentSpecification {
                    descriptor: ComponentDescriptor::try_new(
                        id.clone(),
                        vec![port("out", PortDirection::Output)?],
                    )?,
                    role: ComponentRole::Source,
                    completion: None,
                    implementation: factory.descriptor.implementation.clone(),
                    configuration_version: 1,
                    configuration: BTreeMap::new(),
                    dependencies: BTreeMap::new(),
                },
                factory,
            )
            .bind_stream(
                Endpoint::new(id.clone(), PortId::try_new("out")?),
                StreamId::try_new("source/out")?,
            )
            .lifecycle_policy(id, LifecyclePolicy { auto_start: true })
            .build()?;
        Ok(batch)
    };
    Ok((
        move |ids: &mut ComponentIds| {
            build(ids.allocate()?).map_err(|source| GraphError::ReferenceResolution { source })
        },
        sender,
    ))
}

async fn emit(sender: &mpsc::Sender<OutputEnvelope>, value: i64, sequence: u64) -> Result<()> {
    sender
        .send(OutputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("out")?,
            envelope: input(
                SourceChange::Replace {
                    element: item(value, sequence),
                },
                sequence,
            )?
            .envelope,
        })
        .await?;
    Ok(())
}

/// A DrasiLib builder whose queries persist through the RocksDB index
/// provider plugin, as a host configures it, unless `volatile`.
/// Waits until the query's one row has the total `expected`.
async fn total(core: &drasi_lib::DrasiLib, expected: f64) -> Result<Vec<serde_json::Value>> {
    total_of(core, component_name()?.as_str(), expected).await
}

/// Waits until the one row of the query named `query` has the total
/// `expected`.
async fn total_of(
    core: &drasi_lib::DrasiLib,
    query: &str,
    expected: f64,
) -> Result<Vec<serde_json::Value>> {
    drasi_lib::test_support::results::wait_query_rows_by_name(
        core,
        query,
        Duration::from_secs(5),
        |rows| rows.len() == 1 && rows[0]["total"].as_f64() == Some(expected),
    )
    .await
}

/// The query's current results, with its progress.
async fn current(
    core: &drasi_lib::DrasiLib,
) -> Result<drasi_lib::test_support::results::QueryResults> {
    drasi_lib::test_support::results::query_results_by_name(
        core,
        component_name()?.as_str(),
        Duration::from_secs(5),
    )
    .await
}

async fn builder(path: &Path, volatile: bool) -> Result<drasi_lib::DrasiLibBuilder> {
    // The host installs the loaded query plugin.
    let mut installed = drasi_host_sdk::PluginRegistry::new();
    installed.register_plugin(plugins::load(library())?)?;
    let builder = drasi_lib::DrasiLib::builder()
        .with_id(GRAPH)
        .with_plugins(&installed);
    if volatile {
        return Ok(builder);
    }
    let mut registry = drasi_host_sdk::PluginRegistry::new();
    registry.register_plugin(drasi_host_sdk::plugins::PluginLibrary::from_definition(
        drasi_state_store_rocksdb::provider::plugin()?,
    )?)?;
    let resources = drasi_host_sdk::management::HostManagementResources::new(
        &registry,
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?
    .with_storage_root(path)
    .with_provider_instance(
        "persistent",
        drasi_host_sdk::management::ProviderSelector::new(
            drasi_state_store_rocksdb::provider::ROCKSDB_KIND,
            1,
        ),
    )
    .await?;
    let provider = resources
        .state_store("persistent")
        .context("the RocksDB provider instance")?
        .clone();
    // The host gives the store and its definition names it the default store
    // of the queries that name none. Data on a persistent store needs stable
    // component IDs: with the memory configuration store, predictable ones.
    Ok(builder
        .with_predictable_component_ids(true)
        .with_state_store("persistent", provider)
        .with_definition_yaml(
            "version: 1\nstateStores:\n  persistent: {kind: drasi.state-store/application}\ndefaults: {stateStore: persistent}\n",
        ))
}

async fn configured_query_factory(volatile: bool) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let query_factory: Arc<dyn ComponentFactory> = factory()?;
    let implementation = query_factory.descriptor().implementation.clone();
    let (source, sender) = source()?;
    let config = drasi_lib::Query::cypher("MATCH (n:PluginItem) RETURN sum(n.value) AS total")
        .input_pipeline("source", ["labels"])
        .middleware([drasi_core::models::SourceMiddlewareConfig::new(
            "relabel",
            "labels",
            json!({"labelMappings": {"Item": "PluginItem"}})
                .as_object()
                .context("middleware object")?
                .clone(),
        )])
        .bootstrap(false)
        .outbox_capacity(8);
    let core = builder(directory.path(), volatile)
        .await?
        .with_component_batch_factory(source)
        .build()
        .await?;
    let run = async {
        crate::management_support::add_continuous_model(&core, COMPONENT, config.clone()).await?;
        let query_id = core
            .graph_control()?
            .component_handle_by_name(&component_name()?)?
            .id()
            .clone();
        anyhow::ensure!(
            core.graph_control()?.desired_snapshot().specifications[&query_id].implementation
                == implementation,
            "configured creation selected a different query factory"
        );
        core.start().await?;
        let query_handle = core
            .graph_control()?
            .component_handle_by_name(&component_name()?)?;
        tokio::time::timeout(Duration::from_secs(5), query_handle.wait_started()).await??;
        emit(&sender, 5, 1).await?;
        total(&core, 5.0)
            .await
            .context("unexpected query results")?;
        core.stop_component(component_name()?.as_str()).await?;
        core.start_component(component_name()?.as_str()).await?;
        emit(&sender, 7, 2).await?;
        total(&core, 7.0)
            .await
            .context("query did not retain its indexed state across restart")?;
        // The plugin's committed row can be visible before the host records its output.
        let name = component_name()?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut metrics = core.component_metrics(name.as_str()).await?;
        while metrics.result_seq_advances < 2 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
            metrics = core.component_metrics(name.as_str()).await?;
        }
        assert_eq!(metrics.result_seq_advances, 2);
        assert_eq!(metrics.live_results_count, 1);
        assert_eq!(metrics.outbox_size, 2);
        assert_eq!(metrics.outbox_earliest_seq, 1);
        assert_eq!(metrics.outbox_latest_seq, 2);
        assert!(metrics.outer_transaction_duration_ns_last > 0);
        assert!(
            metrics.outer_transaction_duration_ns_max >= metrics.outer_transaction_duration_ns_last
        );
        crate::management_support::add_continuous_model(&core, "later-query", config.clone())
            .await?;
        let later_handle = core
            .graph_control()?
            .component_handle_by_name(&ComponentName::try_new("later-query")?)?;
        tokio::time::timeout(Duration::from_secs(5), later_handle.wait_started()).await??;
        let later_id = core
            .graph_control()?
            .component_handle_by_name(&ComponentName::try_new("later-query")?)?
            .id()
            .clone();
        anyhow::ensure!(
            core.graph_control()?.desired_snapshot().specifications[&later_id].implementation
                == implementation,
            "a query added after startup did not use the selected factory"
        );
        emit(&sender, 9, 3).await?;
        total_of(&core, "later-query", 9.0)
            .await
            .context("late query did not process source changes")?;
        total(&core, 9.0).await?;
        let source_generation = core
            .graph_control()?
            .component_handle_by_name(&ComponentName::try_new("source")?)?
            .generation();
        let sibling_generation = core
            .graph_control()?
            .component_handle_by_name(&ComponentName::try_new("later-query")?)?
            .generation();
        let previous = current(&core).await?;
        crate::management_support::update_component(&core, COMPONENT, |entry| {
            entry.setting(
                "query",
                "MATCH (n:PluginItem) WHERE n.value > 8 RETURN sum(n.value) AS total",
            )
        })
        .await?;
        core.graph_control()?
            .component_handle_by_name(&component_name()?)?
            .wait_started()
            .await?;
        let reset = current(&core).await?;
        assert!(reset.is_empty());
        assert!(reset.output_generation > previous.output_generation);
        assert_ne!(reset.config_hash, previous.config_hash);
        assert_eq!(
            core.component_metrics(component_name()?.as_str())
                .await?
                .outbox_latest_seq,
            reset.as_of_sequence
        );
        emit(&sender, 10, 4).await?;
        total(&core, 10.0).await?;
        total_of(&core, "later-query", 10.0).await?;
        assert_eq!(
            core.graph_control()?
                .component_handle_by_name(&ComponentName::try_new("source")?)?
                .generation(),
            source_generation
        );
        assert_eq!(
            core.graph_control()?
                .component_handle_by_name(&ComponentName::try_new("later-query")?)?
                .generation(),
            sibling_generation
        );
        core.stop_component(component_name()?.as_str()).await?;
        const CHANGED: &str =
            "MATCH (n:PluginItem) WHERE n.value > 10 RETURN sum(n.value) AS total";
        crate::management_support::update_component(&core, COMPONENT, |entry| {
            entry.setting("query", CHANGED).auto_start(true)
        })
        .await?;
        assert_eq!(
            core.graph_control()?
                .component_handle_by_name(&component_name()?)?
                .observed()?
                .lifecycle,
            ComponentLifecycle::Stopped
        );
        let pending = core.configuration()?.pending_updates;
        assert!(pending.is_empty(), "{pending:?}");
        core.start_component(component_name()?.as_str()).await?;
        core.graph_control()?
            .component_handle_by_name(&component_name()?)?
            .wait_started()
            .await?;
        assert!(current(&core).await?.is_empty());
        emit(&sender, 11, 5).await?;
        total(&core, 11.0).await?;
        let generation = core
            .graph_control()?
            .component_handle_by_name(&component_name()?)?
            .generation();
        // The same entry again changes nothing.
        crate::management_support::update_component(&core, COMPONENT, |entry| {
            entry.setting("query", CHANGED).auto_start(true)
        })
        .await?;
        assert_eq!(
            core.graph_control()?
                .component_handle_by_name(&component_name()?)?
                .generation(),
            generation
        );
        Ok::<(), anyhow::Error>(())
    }
    .await;
    let shutdown = core.shutdown().await.result;
    run?;
    shutdown?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn configured_queries_transfer_large_results_and_retained_history() -> Result<()> {
    const BATCHES: usize = 1025;
    const ROWS_PER_BATCH: usize = 17;
    let directory = tempfile::tempdir()?;
    let (source, sender) = source()?;
    let core = builder(directory.path(), true)
        .await?
        .with_component_batch_factory(source)
        .build()
        .await?;
    let run = tokio::time::timeout(Duration::from_secs(120), async {
        crate::management_support::add_continuous_model(
            &core,
            COMPONENT,
            drasi_lib::Query::cypher("MATCH (n:Item) RETURN n.value AS id, n.payload AS payload")
                .input("source")
                .bootstrap(false)
                .outbox_capacity(BATCHES as u64),
        )
        .await?;
        core.start().await?;
        let send = async {
            let payload = "x".repeat(1024);
            for batch in 0..BATCHES {
                let sequence = u64::try_from(batch + 1)?;
                let changes: Vec<_> = (0..ROWS_PER_BATCH)
                    .map(|offset| {
                        let id = batch * ROWS_PER_BATCH + offset;
                        SourceChange::Insert {
                            element: Element::Node {
                                metadata: ElementMetadata {
                                    reference: ElementReference::new("source", &id.to_string()),
                                    labels: Arc::from([Arc::from("Item")]),
                                    effective_from: sequence,
                                },
                                properties: ElementPropertyMap::from(json!({
                                    "value": id,
                                    "payload": payload,
                                })),
                            },
                        }
                    })
                    .collect();
                sender
                    .send(OutputEnvelope {
                        execution_context: Default::default(),
                        port: PortId::try_new("out")?,
                        envelope: GraphChangeCodec::encode_changes(
                            &changes,
                            StreamId::try_new("source/out")?,
                            sequence,
                            None,
                        )?,
                    })
                    .await?;
            }
            Ok::<_, anyhow::Error>(())
        };
        send.await?;
        // Wait on the query's output position, not repeated large reads.
        tokio::time::timeout(Duration::from_secs(60), async {
            while core
                .component_metrics(component_name()?.as_str())
                .await?
                .outbox_latest_seq
                < u64::try_from(BATCHES)?
            {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        let rows = drasi_lib::test_support::results::query_rows_by_name(
            &core,
            component_name()?.as_str(),
            Duration::from_secs(60),
        )
        .await?;
        assert_eq!(rows.len(), BATCHES * ROWS_PER_BATCH);
        assert!(rows.len() > drasi_plugin_abi::output_reads::MAX_SNAPSHOT_RECORDS);
        let mut ids = std::collections::BTreeSet::new();
        let mut bytes = 0;
        for row in rows {
            assert!(ids.insert(row["id"].as_u64().context("numeric result id")?));
            let payload = row["payload"].as_str().context("result payload")?;
            assert_eq!(payload, "x".repeat(1024));
            bytes += payload.len();
        }
        assert_eq!(
            ids.into_iter().collect::<Vec<_>>(),
            (0..u64::try_from(BATCHES * ROWS_PER_BATCH)?).collect::<Vec<_>>()
        );
        assert!(bytes > drasi_plugin_abi::output_reads::MAX_READ_BYTES);
        assert_eq!(
            core.component_metrics(component_name()?.as_str())
                .await?
                .outbox_size,
            BATCHES
        );
        Ok::<_, anyhow::Error>(())
    })
    .await;
    let shutdown = core.shutdown().await.result;
    run??;
    shutdown?;
    Ok(())
}

async fn configured_non_atomic_query() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let (source, sender) = source()?;
    let core = builder(directory.path(), true)
        .await?
        .with_component_batch_factory(source)
        .build()
        .await?;
    let work = async {
        let source_id = core
            .graph_control()?
            .component_handle_by_name(&ComponentName::try_new("source")?)?
            .id()
            .clone();
        let query = drasi_lib::builder::QueryConfigBuilder::cypher(component_name()?)
            .query(QUERY)
            .with_input_by_id(source_id.clone())
            .enable_bootstrap(false)
            .build();
        let pipeline = core.pipeline()?;
        let output = Endpoint::new(source_id, PortId::try_new("out")?);
        let provider = Arc::new(super::non_atomic_store::SplitOutputProvider::new(
            directory.path(),
        )?);
        let receipt = core
            .create_components(move |ids| {
                let query_id = ids.allocate()?;
                pipeline
                    .graph_source(output)?
                    .query(query.with_assigned_id(query_id.clone()))
                    .query_provider(&query_id, provider, QueryPublicationMode::NonAtomic)?
                    .build_owned(ids)
            })
            .await?;
        let query_id = receipt
            .creation
            .context("configured pipeline did not assign component identities")?
            .components
            .into_iter()
            .find(|component| component.name.as_str() == COMPONENT)
            .context("configured pipeline did not assign the query")?
            .id;
        core.reconcile_desired_state().await?;
        core.graph_control()?
            .component_handle_by_id(&query_id)?
            .wait_created()
            .await?;
        core.start().await?;
        assert_eq!(
            core.graph_control()?.desired_snapshot().specifications[&query_id]
                .implementation
                .name
                .as_ref(),
            drasi_continuous_model_query::QUERY_KIND,
        );
        emit(&sender, 5, 1).await?;
        total(&core, 5.0).await?;
        core.stop_component(component_name()?.as_str()).await?;
        core.start_component(component_name()?.as_str()).await?;
        emit(&sender, 7, 2).await?;
        total(&core, 7.0).await?;
        Ok::<(), anyhow::Error>(())
    }
    .await;
    let shutdown = core.shutdown().await.result;
    work?;
    shutdown?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn configured_non_atomic_query_uses_the_registered_plugin_current_thread() -> Result<()> {
    configured_non_atomic_query().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn configured_non_atomic_query_uses_the_registered_plugin_multi_thread() -> Result<()> {
    configured_non_atomic_query().await
}

#[tokio::test(flavor = "current_thread")]
async fn configured_queries_use_the_selected_plugin_factory_current_thread() -> Result<()> {
    configured_query_factory(false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn configured_queries_use_the_selected_plugin_factory_multi_thread() -> Result<()> {
    configured_query_factory(false).await
}

#[tokio::test(flavor = "current_thread")]
async fn configured_queries_use_the_plugin_memory_factory_current_thread() -> Result<()> {
    configured_query_factory(true).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn configured_queries_use_the_plugin_memory_factory_multi_thread() -> Result<()> {
    configured_query_factory(true).await
}

#[cfg(feature = "test-support")]
async fn configured_query_clock(volatile: bool) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let (source, sender) = source()?;
    let clock = drasi_lib::test_support::ContinuousModelTestControl::new(1000);
    let core = builder(directory.path(), volatile)
        .await?
        .with_continuous_model_test_control_by_name(component_name()?, clock.clone())
        .with_component_batch_factory(source)
        .build()
        .await?;
    let run = async {
        crate::management_support::add_continuous_model(
            &core,
            COMPONENT,
            drasi_lib::Query::cypher(super::scheduling::TEMPORAL)
                .input("source")
                .bootstrap(false)
                .outbox_capacity(8),
        )
        .await?;
        core.start().await?;
        sender
            .send(OutputEnvelope {
                port: PortId::try_new("out")?,
                envelope: super::scheduling::scheduled_input(1000, 2000)?.envelope,
                execution_context: Default::default(),
            })
            .await?;
        drasi_lib::test_support::results::wait_query_rows_by_name(
            &core,
            component_name()?.as_str(),
            Duration::from_secs(5),
            |rows| !rows.is_empty(),
        )
        .await
        .context("the temporal query did not process its input")?;
        let before = clock.advance_to(1999, Duration::from_secs(5)).await?;
        anyhow::ensure!(
            before.physical_time_ms == 1999
                && before.output_sequence == 1
                && before.output_persistent != volatile
                // The report gives the publication the query runs with, and
                // an entry's default is `atomic` on every store. (On a
                // volatile store a query never runs non-atomic: the Host and
                // the plugin use that mode only on a persistent store.)
                && before.publication == QueryPublicationMode::Atomic,
            "query used the wrong clock or frontier: {before:?}"
        );
        let due = clock.advance_to(2000, Duration::from_secs(5)).await?;
        anyhow::ensure!(
            due.output_sequence == 2 && due.output_generation == before.output_generation,
            "query did not drain its actual due work: {due:?}"
        );
        let rows = drasi_lib::test_support::results::query_rows_by_name(
            &core,
            component_name()?.as_str(),
            Duration::from_secs(5),
        )
        .await?;
        anyhow::ensure!(
            rows.len() == 1 && rows[0]["expired"] == true,
            "missing expiry result: {rows:?}"
        );
        core.stop_component(component_name()?.as_str()).await?;
        core.start_component(component_name()?.as_str()).await?;
        let reopened = clock.wake(Duration::from_secs(5)).await?;
        anyhow::ensure!(
            reopened.physical_time_ms == 2000
                && reopened.output_sequence == 2
                && reopened.output_generation == due.output_generation,
            "clock or output frontier changed across restart: {reopened:?}"
        );
        let removed = core.remove_component(component_name()?.as_str()).await?;
        core.settled(removed.revision()).await?;
        anyhow::ensure!(
            clock.wake(Duration::from_secs(5)).await.is_err(),
            "removed query retained a live test-control endpoint"
        );
        Ok::<(), anyhow::Error>(())
    }
    .await;
    let shutdown = core.shutdown().await.result;
    run?;
    shutdown?;
    Ok(())
}

#[cfg(feature = "test-support")]
#[tokio::test(flavor = "current_thread")]
async fn configured_query_uses_the_existing_test_clock_current_thread() -> Result<()> {
    configured_query_clock(false).await
}

#[cfg(feature = "test-support")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn configured_query_uses_the_existing_test_clock_multi_thread() -> Result<()> {
    configured_query_clock(false).await
}

#[cfg(feature = "test-support")]
#[tokio::test(flavor = "current_thread")]
async fn configured_memory_query_uses_the_existing_test_clock_current_thread() -> Result<()> {
    configured_query_clock(true).await
}

#[cfg(feature = "test-support")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn configured_memory_query_uses_the_existing_test_clock_multi_thread() -> Result<()> {
    configured_query_clock(true).await
}
