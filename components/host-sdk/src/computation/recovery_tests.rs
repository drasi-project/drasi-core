// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use anyhow::{Context, Result};
use drasi_computation_plugin_sdk::{self as sdk, Factory};
use drasi_core::interface::{FailureMode, StorageDurability};
use drasi_index_rocksdb::{
    computation::RocksDbComputationProvider, RocksDbMemoryBudget, RocksIndexOptions,
};
use futures_util::poll;
use std::{
    num::{NonZeroU64, NonZeroUsize},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::Duration,
};

const GRAPH: &str = "native-recovery";
const TIMEOUT: Duration = Duration::from_secs(10);

fn component_id(value: u128) -> ComponentId {
    ComponentId::try_new(format!("{value:032x}")).expect("numeric fixture UUID")
}

fn id(value: u128) -> ComponentId {
    component_id(value)
}
fn stream(value: &str) -> StreamId {
    StreamId::try_new(value).unwrap()
}
fn size(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).unwrap()
}
fn owner() -> Arc<QuerySourceProgress> {
    Arc::new(QuerySourceProgress::new(GRAPH, id(46)).unwrap())
}
fn limits() -> SourceTransactionLimits {
    SourceTransactionLimits {
        max_changes: size(64),
        max_bytes: size(1 << 20),
        max_duration_ms: NonZeroU64::new(5000).unwrap(),
    }
}
fn request(factory: &NativeFactory, configuration: serde_json::Value) -> CreateRequest {
    CreateRequest {
        inputs: Vec::new(),
        activation_credentials_bound: false,
        update_directive: None,
        id: id(77),
        implementation: factory.metadata.implementation.clone(),
        configuration_version: factory.metadata.configuration_version,
        configuration,
        scope: Some(Scope {
            instance_id: GRAPH.into(),
            graph_id: GRAPH.into(),
            generation: 1,
        }),
    }
}

fn named_id(value: &str) -> ComponentId {
    id(match value {
        "source" => 77,
        "query" => 46,
        "sink" => 78,
        other => panic!("missing explicit fixture component ID for {other}"),
    })
}

/// The test-only recovery fixture library (`tests/fixtures/native_recovery.rs`).
pub(crate) fn recovery_fixture() -> Result<Arc<super::super::NativePlugin>> {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let path = if let Some(path) = std::env::var_os("DRASI_NATIVE_RECOVERY_PLUGIN") {
        path.into()
    } else {
        let target = match std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from) {
            Some(path) if path.is_absolute() => path,
            Some(path) => workspace.join(path),
            None => workspace.join("target"),
        };
        let directory = std::env::var_os("DRASI_NATIVE_PLUGIN_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| target.join("debug/plugins"));
        directory.join("examples").join(format!(
            "{}native_recovery{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        ))
    };
    anyhow::ensure!(
        path.is_file(),
        "missing fixture {}; first run make build-test-plugins",
        path.display()
    );
    super::super::load(path)
}
const REST_TOKEN: &str = "native-recovery-rest-token";

/// The separately built standard SQLite source library's replaying factory.
fn sqlite_replay_factory() -> Result<Arc<NativeFactory>> {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let directory = std::env::var_os("DRASI_NATIVE_PLUGIN_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            match std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from) {
                Some(path) if path.is_absolute() => path,
                Some(path) => workspace.join(path),
                None => workspace.join("target"),
            }
            .join("debug/plugins")
        });
    let path = directory.join(format!(
        "{}drasi_computation_source_sqlite{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    ));
    anyhow::ensure!(
        path.is_file(),
        "missing {}; first run make build-test-plugins",
        path.display()
    );
    super::super::load(path)?
        .factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref()
                == drasi_computation_source_sqlite::SQLITE_REPLAY
        })
        .cloned()
        .context("missing replaying SQLite source factory")
}
fn sqlite_configuration(path: &Path, rest_port: Option<u16>) -> serde_json::Value {
    let mut configuration = serde_json::json!({
        "stream": "changes", "path": path.join("source.db"), "tables": [],
        "maxJournalTransactions": 8, "maxJournalBytes": 8 << 20,
        "maxTransactionChanges": 64, "maxTransactionBytes": 1 << 20,
        "maxTransactionDurationMs": 5000, "maxSqlBytes": 65536,
        "commandCapacity": 4, "outputCapacity": 2, "shutdownTimeoutMs": 5000,
        "pageSize": 64,
    });
    if let Some(port) = rest_port {
        configuration["restApi"] = true.into();
        configuration["restPort"] = port.into();
        configuration["authToken"] = REST_TOKEN.into();
        configuration["sqlApi"] = true.into();
    }
    configuration
}
/// A plugin query on persistent indexes under `path` whose committed input
/// owner is `progress`.
async fn query(path: &Path, progress: Arc<QuerySourceProgress>) -> Result<NativeComponentProxy> {
    let limits = limits();
    super::super::tests::bootstrap_node_tests::indexed_query_factory()
        .create_component_with_processing_owner(
            id(46),
            serde_json::json!({
                "query": "MATCH (n:items) RETURN n.id AS id, n.value AS value",
                "stream": "results", "outboxCapacity": 8, "recovery": "strict",
                "sourceTransactions": {
                    "maxChanges": limits.max_changes, "maxBytes": limits.max_bytes,
                    "maxDurationMs": limits.max_duration_ms,
                },
            }),
            sdk::Scope {
                instance_id: GRAPH.into(),
                graph_id: GRAPH.into(),
                generation: 1,
            },
            Arc::new(RocksDbComputationProvider::new(
                path.join("query"),
                RocksIndexOptions::new(
                    false,
                    false,
                    RocksDbMemoryBudget::from_total_budget_bytes(32 << 20)?,
                ),
            )),
            Some(progress),
        )
}
/// Run one `/api/sql` request through the source's authenticated REST API.
async fn sql(port: u16, request: serde_json::Value) -> Result<()> {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(TIMEOUT)
        .build()?
        .post(format!("http://127.0.0.1:{port}/api/sql"))
        .bearer_auth(REST_TOKEN)
        .json(&request)
        .send()
        .await?
        .error_for_status()?;
    Ok(())
}
async fn execute(port: u16, statements: &[&str]) -> Result<()> {
    let statements = statements
        .iter()
        .map(|sql| serde_json::json!({ "sql": sql }))
        .collect::<Vec<_>>();
    sql(port, serde_json::json!({ "execute": statements })).await
}
async fn next(source: &mut NativeComponentProxy) -> Result<OutputEnvelope> {
    tokio::time::timeout(TIMEOUT, source.next())
        .await??
        .context("SQLite source ended")
}

#[tokio::test(flavor = "current_thread")]
async fn native_recovery_sqlite_replays_through_a_separate_binary_and_real_query_commit(
) -> Result<()> {
    let factory = &sqlite_replay_factory()?;
    let directory = tempfile::tempdir()?;
    let port = std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port();
    let progress = owner();
    let mut consumer = query(directory.path(), progress.clone()).await?;
    consumer
        .initialize(&crate::computation::test_hooks::initialize_ctx())
        .await?;
    consumer
        .start(&crate::computation::test_hooks::start_ctx())
        .await?;
    let mut source = factory.construct(
        request(factory, sqlite_configuration(directory.path(), Some(port))),
        Bindings {
            source_progress: Some(progress.clone()),
            ..Default::default()
        },
    )?;
    source
        .initialize(&crate::computation::test_hooks::initialize_ctx())
        .await?;
    assert!(Arc::ptr_eq(&source.recovery_progress().unwrap(), &progress));
    assert!(source.admission().is_none());
    source
        .start(&crate::computation::test_hooks::start_ctx())
        .await?;
    execute(
        port,
        &["CREATE TABLE items(id INTEGER PRIMARY KEY, value TEXT)"],
    )
    .await?;
    execute(
        port,
        &[
            "INSERT INTO items VALUES(1,'first')",
            "UPDATE items SET value='final'",
            "INSERT INTO items VALUES(2,'temporary')",
            "DELETE FROM items WHERE id=2",
        ],
    )
    .await?;
    let original = next(&mut source).await?;
    assert_eq!(
        SourceTransactionCodec::decode(&original.envelope, limits())?
            .into_changes()
            .len(),
        4
    );
    assert!(progress.snapshot().checkpoints.is_empty());
    source
        .stop(&crate::computation::test_hooks::stop_ctx())
        .await?;
    drop(source);
    consumer
        .stop(&crate::computation::test_hooks::stop_ctx())
        .await?;
    drop(consumer);
    drop(progress);

    let progress = owner();
    let mut consumer = query(directory.path(), progress.clone()).await?;
    consumer
        .initialize(&crate::computation::test_hooks::initialize_ctx())
        .await?;
    consumer
        .start(&crate::computation::test_hooks::start_ctx())
        .await?;
    let mut source = factory.construct(
        request(factory, sqlite_configuration(directory.path(), Some(port))),
        Bindings {
            source_progress: Some(progress.clone()),
            ..Default::default()
        },
    )?;
    source
        .initialize(&crate::computation::test_hooks::initialize_ctx())
        .await?;
    source
        .start(&crate::computation::test_hooks::start_ctx())
        .await?;
    let replay = next(&mut source).await?;
    assert_eq!(
        original.envelope.system().source_position(),
        replay.envelope.system().source_position()
    );
    let duplicate = replay.envelope.clone();
    let output = consumer
        .transform(InputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("in")?,
            envelope: replay.envelope,
        })
        .await?;
    consumer.delivery_completed(&output).await?;
    assert_eq!(
        output
            .iter()
            .map(|output| output.envelope.changes().operations().len())
            .sum::<usize>(),
        1
    );
    let rows = super::super::tests::bootstrap_node_tests::query_rows(&consumer).await?;
    assert_eq!(rows, [serde_json::json!({"id":1, "value":"final"})]);
    assert!(consumer
        .transform(InputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("in")?,
            envelope: duplicate
        })
        .await?
        .is_empty());
    sql(
        port,
        serde_json::json!({ "query": { "sql": "SELECT id FROM items" } }),
    )
    .await?;
    source
        .stop(&crate::computation::test_hooks::stop_ctx())
        .await?;
    drop(source);
    let journal: (u64, u64, u64) = rusqlite::Connection::open(directory.path().join("source.db"))?
        .query_row(
            "SELECT head, retired, bytes FROM __drasi_native_state_v1 WHERE singleton=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
    assert_eq!(journal, (1, 1, 0));
    consumer
        .stop(&crate::computation::test_hooks::stop_ctx())
        .await?;
    drop(consumer);
    drop(progress);

    let progress = owner();
    let mut consumer = query(directory.path(), progress.clone()).await?;
    consumer
        .initialize(&crate::computation::test_hooks::initialize_ctx())
        .await?;
    consumer
        .start(&crate::computation::test_hooks::start_ctx())
        .await?;
    let mut source = factory.construct(
        request(factory, sqlite_configuration(directory.path(), Some(port))),
        Bindings {
            source_progress: Some(progress),
            ..Default::default()
        },
    )?;
    source
        .initialize(&crate::computation::test_hooks::initialize_ctx())
        .await?;
    source
        .start(&crate::computation::test_hooks::start_ctx())
        .await?;
    assert!(
        tokio::time::timeout(Duration::from_millis(50), source.next())
            .await
            .is_err()
    );
    execute(
        port,
        &["UPDATE items SET value='after-recovery' WHERE id=1"],
    )
    .await?;
    let output = consumer
        .transform(InputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("in")?,
            envelope: next(&mut source).await?.envelope,
        })
        .await?;
    consumer.delivery_completed(&output).await?;
    assert!(!output.is_empty());
    source
        .stop(&crate::computation::test_hooks::stop_ctx())
        .await?;
    consumer
        .stop(&crate::computation::test_hooks::stop_ctx())
        .await?;
    Ok(())
}

struct Sink(ComponentDescriptor);
#[async_trait]
impl ComputationComponent for Sink {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.0
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl EnvelopeSink for Sink {
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Handled
    }
    async fn handle(&mut self, _: InputEnvelope) -> Result<()> {
        Ok(())
    }
}
fn sink(name: &str, schema: Arc<Schema>) -> Result<Sink> {
    Ok(Sink(ComponentDescriptor::try_new(
        named_id(name),
        vec![PortDescriptor::new(
            PortId::try_new("in")?,
            PortDirection::Input,
            schema.descriptor().clone(),
            PipeRequirements::default(),
        )],
    )?))
}
fn endpoint(component: &str, port: &str) -> Endpoint {
    Endpoint::new(named_id(component), PortId::try_new(port).unwrap())
}

#[tokio::test(flavor = "current_thread")]
async fn native_recovery_graph_requires_the_actual_host_owner_not_matching_names() -> Result<()> {
    let factory = &sqlite_replay_factory()?;
    for substitute in [false, true] {
        let directory = tempfile::tempdir()?;
        let progress = owner();
        let bound = if substitute {
            owner()
        } else {
            progress.clone()
        };
        let source = factory.construct(
            request(factory, sqlite_configuration(directory.path(), None)),
            Bindings {
                source_progress: Some(bound),
                ..Default::default()
            },
        )?;
        // Graph wiring prepares processing before capturing the recovery contract.
        let mut query = query(directory.path(), progress).await?;
        query.prepare_processing().await?;
        let graph = ComputationGraph::builder(GRAPH)
            .source(ComponentName::try_new("source")?, Box::new(source))
            .transformer(ComponentName::try_new("query")?, Box::new(query))
            .sink(
                ComponentName::try_new("sink")?,
                Box::new(sink("sink", QueryChangeCodec::schema())?),
            )
            .bind_stream(endpoint("source", "out"), stream("changes"))
            .bind_stream(endpoint("query", "out"), stream("results"))
            .connect(
                EdgeDefinition::new(endpoint("source", "out"), endpoint("query", "in")),
                Box::new(BoundedPipeConfig { capacity: 1 }),
            )
            .connect(
                EdgeDefinition::new(endpoint("query", "out"), endpoint("sink", "in")),
                Box::new(BoundedPipeConfig { capacity: 1 }),
            )
            .build()?;
        let report = graph.recovery_report(&RecoveryRequirement {
            consumer: id(46),
            scope: RecoveryScope::Failure(FailureMode::ProcessRestart),
            guarantees: [RecoveryGuarantee::Replay].into(),
        })?;
        assert_eq!(report.satisfied(), !substitute, "{report:?}");
        assert_eq!(
            report
                .issues
                .iter()
                .any(|issue| issue.reason == RecoveryIncompatibility::MismatchedProgressResource),
            substitute
        );
        assert!(!directory.path().join("source.db").exists());
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn native_recovery_cancelled_start_retains_no_sqlite_worker_and_rejects_absent_service(
) -> Result<()> {
    let factory = &sqlite_replay_factory()?;
    let directory = tempfile::tempdir()?;
    assert!(factory
        .create_component(id(77), sqlite_configuration(directory.path(), None))
        .is_err());
    let mut source = factory.construct(
        request(factory, sqlite_configuration(directory.path(), None)),
        Bindings {
            source_progress: Some(owner()),
            ..Default::default()
        },
    )?;
    source
        .initialize(&crate::computation::test_hooks::initialize_ctx())
        .await?;
    let start_context = crate::computation::test_hooks::start_ctx();
    let mut starting = Box::pin(source.start(&start_context));
    assert!(poll!(starting.as_mut()).is_pending());
    drop(starting);
    source
        .stop(&crate::computation::test_hooks::stop_ctx())
        .await?;
    assert!(!directory.path().join("source.db").exists());
    Ok(())
}

fn captured() -> &'static Mutex<Option<sdk::NativeSourceProgress>> {
    static CAPTURE: OnceLock<Mutex<Option<sdk::NativeSourceProgress>>> = OnceLock::new();
    CAPTURE.get_or_init(|| Mutex::new(None))
}
/// A source that declares source progress when its flag is set.
struct ProbeFactory(bool);
impl Factory for ProbeFactory {
    fn configuration_details(&self) -> sdk::ConfigDetails {
        super::super::tests::consumer_progress_fixture::mode_details()
    }
    fn describe(
        &self,
        _request: &drasi_computation_plugin_sdk::wire::DescribeRequest,
    ) -> anyhow::Result<drasi_computation_plugin_sdk::ComponentDescription> {
        Ok(drasi_computation_plugin_sdk::ComponentDescription::undeclared())
    }
    fn metadata(&self) -> sdk::FactoryMetadata {
        sdk::FactoryMetadata {
            implementation: ImplementationIdentity::try_new("fixture/progress", "1").unwrap(),
            role: ComponentRole::Source,
            configuration_version: 1,
            configuration: sdk::ConfigSchema {
                fields: [(
                    "mode".into(),
                    sdk::ConfigField {
                        constraint: None,
                        properties: None,
                        items: None,
                        value_type: sdk::ConfigType::String,
                        required: true,
                        secret: false,
                    },
                )]
                .into(),
                allow_additional: false,
                conditions: Vec::new(),
            },
            ports: vec![PortDescriptor::new(
                PortId::try_new("out").unwrap(),
                PortDirection::Output,
                GraphChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
            completion: None,
            capabilities: sdk::Capabilities {
                services: sdk::HostServices {
                    source_progress: self.0,
                    ..Default::default()
                },
                ..sdk::Capabilities::default()
            },
        }
    }

    fn create(
        &self,
        request: &sdk::CreateRequest,
        _: sdk::ControlSender,
        services: sdk::ServiceBindings,
    ) -> Result<sdk::CreatedComponent> {
        let mode = request.configuration["mode"].as_str().unwrap().to_owned();
        let Some(progress) = services.source_progress else {
            return Ok(sdk::Component::Source(Box::new(Probe {
                descriptor: self.metadata().descriptor(request.id.clone())?,
                reader: None,
                mode,
                started: false,
            }))
            .into());
        };
        let reader = match mode.as_str() {
            "ignored" => None,
            "substituted" => Some(drasi_computation_contracts::SourceProgressView::new(
                Arc::new(progress.reader()),
            )),
            _ => Some(progress.reader()),
        };
        *captured().lock().unwrap() = Some(progress);
        Ok(sdk::Component::Source(Box::new(Probe {
            descriptor: self.metadata().descriptor(request.id.clone())?,
            reader,
            mode,
            started: false,
        }))
        .into())
    }
}
struct Probe {
    descriptor: ComponentDescriptor,
    reader: Option<drasi_computation_contracts::SourceProgressView>,
    mode: String,
    started: bool,
}
#[async_trait]
impl sdk::NativeComponent for Probe {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> Result<serde_json::Value> {
        Ok(serde_json::json!({"mode":self.mode}))
    }
    async fn start(
        &mut self,
        _ctx: &mut drasi_computation_plugin_sdk::lifecycle::StartContext,
    ) -> drasi_computation_plugin_sdk::lifecycle::LifecycleResult {
        let result: anyhow::Result<()> = async {
            self.started = true;
            Ok(())
        }
        .await;
        Ok(result?)
    }
    async fn stop(
        &mut self,
        _ctx: &drasi_computation_plugin_sdk::lifecycle::StopContext,
    ) -> drasi_computation_plugin_sdk::lifecycle::LifecycleResult {
        let result: anyhow::Result<()> = async {
            self.started = false;
            Ok(())
        }
        .await;
        Ok(result?)
    }
    async fn initialize(
        &mut self,
        _: &drasi_computation_plugin_sdk::lifecycle::InitializeContext,
    ) -> drasi_computation_plugin_sdk::lifecycle::LifecycleResult {
        Ok(())
    }
    async fn pause(
        &mut self,
        _: &drasi_computation_plugin_sdk::lifecycle::PauseContext,
    ) -> drasi_computation_plugin_sdk::lifecycle::LifecycleResult {
        Ok(())
    }
    async fn resume(
        &mut self,
        _: &drasi_computation_plugin_sdk::lifecycle::ResumeContext,
    ) -> drasi_computation_plugin_sdk::lifecycle::LifecycleResult {
        Ok(())
    }
    async fn dispose(
        &mut self,
        _: &drasi_computation_plugin_sdk::lifecycle::DisposeContext,
    ) -> drasi_computation_plugin_sdk::lifecycle::LifecycleResult {
        Ok(())
    }
}
#[async_trait]
impl sdk::NativeSource for Probe {
    fn recovery_reader(&self) -> Option<drasi_computation_contracts::SourceProgressView> {
        self.reader.clone()
    }
    fn replay_retention(&self) -> Option<(StorageDurability, ComponentId)> {
        if self.reader.is_none()
            || self.mode == "retentionless"
            || (self.mode == "mutate" && self.started)
        {
            None
        } else {
            Some((
                StorageDurability::LOCAL_POWER_LOSS,
                id(if self.mode == "wrong-consumer" {
                    1091
                } else {
                    46
                }),
            ))
        }
    }
    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        Ok(None)
    }
}
fn export() -> &'static sdk::ExportedPlugin {
    static EXPORT: OnceLock<sdk::ExportedPlugin> = OnceLock::new();
    EXPORT.get_or_init(|| {
        sdk::ExportedPlugin::new(
            sdk::PluginDefinition::new(
                "fixture/progress",
                "1",
                vec![Arc::new(ProbeFactory(true))],
                vec![GraphChangeCodec::schema()],
            )
            .unwrap(),
        )
        .unwrap()
    })
}
unsafe extern "C" fn metadata() -> *const abi::Metadata {
    export().metadata()
}
unsafe extern "C" fn entry(out: *mut abi::PluginHandle) -> abi::Status {
    sdk::transport::status_boundary(|| unsafe { export().entry(out) })
}
unsafe extern "C" fn recovery() -> *const abi::recovery::PluginRecoveryV1 {
    export().recovery()
}
fn probe_plugin(recovery_enabled: bool) -> Result<Arc<super::super::NativePlugin>> {
    if !recovery_enabled {
        return super::super::NativePlugin::from_definition(sdk::PluginDefinition::new(
            "fixture/progress",
            "1",
            vec![Arc::new(ProbeFactory(false))],
            vec![GraphChangeCodec::schema()],
        )?);
    }
    unsafe {
        super::super::NativePlugin::from_entry_points_with(
            metadata,
            entry,
            super::super::loader::EntryPoints {
                recovery: Some(recovery),
                ..Default::default()
            },
        )
    }
}

#[tokio::test(flavor = "current_thread")]
#[serial_test::serial(native_progress)]
async fn native_recovery_negotiation_rejects_forged_pairing_and_activation_changes() -> Result<()> {
    let old = probe_plugin(false)?;
    let new = probe_plugin(true)?;
    assert!(
        !old.metadata().factories[0]
            .capabilities
            .services
            .source_progress
    );
    assert!(
        new.metadata().factories[0]
            .capabilities
            .services
            .source_progress
    );
    assert!(!old.factories()[0]
        .descriptor
        .dependencies
        .contains_key("source_progress"));
    let factory = &new.factories()[0];
    assert_eq!(
        factory.descriptor.dependencies["source_progress"].minimum,
        0
    );
    assert_eq!(
        factory.descriptor.dependencies["source_progress"].maximum,
        Some(1)
    );
    let mut specification = factory.specification(id(77), serde_json::json!({"mode":"valid"}))?;
    specification.dependencies.insert(
        "source_progress".into(),
        vec![ResourceId::try_new("owner")?],
    );
    assert!(old.factories()[0].validate(&specification).is_err());
    factory.validate(&specification)?;
    specification
        .dependencies
        .insert("admission".into(), vec![ResourceId::try_new("journal")?]);
    assert!(factory.validate(&specification).is_err());
    for mode in ["ignored", "substituted", "wrong-consumer"] {
        assert!(
            factory
                .construct(
                    request(factory, serde_json::json!({"mode":mode})),
                    Bindings {
                        source_progress: Some(owner()),
                        ..Default::default()
                    },
                )
                .is_err(),
            "{mode}"
        );
        assert!(captured()
            .lock()
            .unwrap()
            .take()
            .unwrap()
            .reader()
            .snapshot()
            .is_err());
    }
    let mut request = request(factory, serde_json::json!({"mode":"valid"}));
    request.scope.as_mut().unwrap().graph_id = "wrong".into();
    assert!(factory
        .construct(
            request,
            Bindings {
                source_progress: Some(owner()),
                ..Default::default()
            },
        )
        .is_err());
    for mode in ["valid", "retentionless", "mutate"] {
        let mut source = factory.construct(
            self::request(factory, serde_json::json!({"mode":mode})),
            Bindings {
                source_progress: Some(owner()),
                ..Default::default()
            },
        )?;
        source
            .initialize(&crate::computation::test_hooks::initialize_ctx())
            .await?;
        let captured = captured().lock().unwrap().take().unwrap();
        assert_eq!(captured.reader().component_id(), &id(46));
        assert!(captured.reader().snapshot().is_ok());
        assert_eq!(
            source.recovery_contract().replay_retention().is_some(),
            mode != "retentionless"
        );
        assert_eq!(
            source
                .start(&crate::computation::test_hooks::start_ctx())
                .await
                .is_err(),
            mode == "mutate"
        );
        source
            .stop(&crate::computation::test_hooks::stop_ctx())
            .await?;
        drop(source);
        assert!(captured.reader().snapshot().is_err());
    }
    let mut fast =
        old.factories()[0].create_component(id(77), serde_json::json!({"mode":"valid"}))?;
    fast.initialize(&crate::computation::test_hooks::initialize_ctx())
        .await?;
    assert!(fast.recovery_progress().is_none());
    fast.start(&crate::computation::test_hooks::start_ctx())
        .await?;
    assert!(fast.next().await?.is_none());
    fast.stop(&crate::computation::test_hooks::stop_ctx())
        .await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[serial_test::serial(native_progress)]
async fn native_recovery_graph_factory_resolves_typed_resources_and_revokes_after_shutdown(
) -> Result<()> {
    let plugin = probe_plugin(true)?;
    for graph_id in [GRAPH, "wrong-graph"] {
        let factory = plugin.factories()[0].clone();
        let mut specification =
            factory.specification(id(77), serde_json::json!({"mode":"retentionless"}))?;
        let resource = ResourceId::try_new("progress")?;
        specification
            .dependencies
            .insert("source_progress".into(), vec![resource.clone()]);
        let progress = owner();
        let mut graph = ComputationGraph::builder(graph_id)
            .declare_resource(ResourceSpecification {
                id: resource.clone(),
                role: ResourceRole::Checkpoint,
                ownership: ResourceOwnership::Borrowed,
                binding: "progress".into(),
            })?
            .provide_resource(
                resource,
                ResourceHandle::new(
                    ResourceRole::Checkpoint,
                    Arc::new(QuerySourceProgressResource(progress.clone())),
                ),
            )?
            .component(ComponentName::try_new("source")?, specification, factory)
            .sink(
                ComponentName::try_new("query")?,
                Box::new(sink("query", GraphChangeCodec::schema())?),
            )
            .bind_stream(endpoint("source", "out"), stream("changes"))
            .connect(
                EdgeDefinition::new(endpoint("source", "out"), endpoint("query", "in")),
                Box::new(BoundedPipeConfig { capacity: 1 }),
            )
            .build()?;
        if graph_id == GRAPH {
            tokio::time::timeout(TIMEOUT, graph.start()?).await??;
            let captured = captured()
                .lock()
                .unwrap()
                .take()
                .context("factory did not receive the progress service")?;
            drop(graph);
            assert!(captured.reader().snapshot().is_err());
        } else {
            let run = graph.start()?;
            let control = run.control();
            let (result, ()) = tokio::time::timeout(TIMEOUT, async {
                tokio::join!(run, async {
                    let report = control.startup_report().await.unwrap();
                    assert_eq!(report.summary, OperationSummary::CompletedWithFailures);
                    let observed = control.observed();
                    let failure = observed.components[&id(77)].failure.as_ref().unwrap();
                    assert_eq!(failure.disposition, FailureDisposition::Terminal);
                    assert_eq!(failure.phase, FailurePhase::Creation);
                    assert_eq!(control.state(), GraphState::Running);
                    assert!(control
                        .desired_snapshot()
                        .nodes
                        .iter()
                        .any(|node| node.descriptor.id() == &id(77)));
                    control.cancel();
                })
            })
            .await?;
            assert!(matches!(result, Err(GraphError::Cancelled)));
            assert!(
                captured().lock().unwrap().take().is_none(),
                "foreign constructor must not receive wrong-scope progress"
            );
        }
    }
    Ok(())
}

#[test]
fn native_recovery_rejects_malformed_extension_before_plugin_entry() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    static CASE: AtomicUsize = AtomicUsize::new(0);
    static ENTERED: AtomicBool = AtomicBool::new(false);
    unsafe extern "C" fn must_not_enter(_: *mut abi::PluginHandle) -> abi::Status {
        ENTERED.store(true, Ordering::Relaxed);
        sdk::transport::status_boundary(|| Err(sdk::transport::Failure::failed("unexpected entry")))
    }
    unsafe extern "C" fn malformed() -> *const abi::recovery::PluginRecoveryV1 {
        static TABLES: OnceLock<[abi::recovery::PluginRecoveryV1; 4]> = OnceLock::new();
        let tables = TABLES.get_or_init(|| {
            let valid = unsafe { *recovery() };
            let mut tables = [valid; 4];
            tables[0].version += 1;
            tables[1].reserved = 1;
            tables[2].inspect = None;
            tables[3].header.size = 0;
            tables
        });
        tables
            .get(CASE.load(Ordering::Relaxed))
            .map_or(std::ptr::null(), |table| table)
    }
    for index in 0..5 {
        CASE.store(index, Ordering::Relaxed);
        assert!(unsafe {
            super::super::NativePlugin::from_entry_points_with(
                metadata,
                must_not_enter,
                super::super::loader::EntryPoints {
                    recovery: Some(malformed),
                    ..Default::default()
                },
            )
        }
        .is_err());
        assert!(!ENTERED.load(Ordering::Relaxed));
    }
}
