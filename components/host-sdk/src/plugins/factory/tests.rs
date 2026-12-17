// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use anyhow::{Context, Result};
use drasi_core::interface::{FailureMode, StorageDurability};
use drasi_plugin_sdk::{self as sdk, Factory};
use futures::poll;
use std::{
    num::{NonZeroU64, NonZeroUsize},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::Duration,
};

const GRAPH: &str = "plugin-recovery";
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
fn request(factory: &PluginComponentFactory, configuration: serde_json::Value) -> CreateRequest {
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
        "reaction" => 78,
        other => panic!("missing explicit fixture component ID for {other}"),
    })
}

/// The test-only recovery fixture library (`tests/fixtures/recovery_fixture.rs`).
pub(crate) fn recovery_fixture() -> Result<Arc<super::super::PluginLibrary>> {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let path = if let Some(path) = std::env::var_os("DRASI_RECOVERY_PLUGIN") {
        path.into()
    } else {
        let target = match std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from) {
            Some(path) if path.is_absolute() => path,
            Some(path) => workspace.join(path),
            None => workspace.join("target"),
        };
        let directory = std::env::var_os("DRASI_PLUGIN_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| target.join("debug/plugins"));
        directory.join("examples").join(format!(
            "{}recovery_fixture{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        ))
    };
    anyhow::ensure!(
        path.is_file(),
        "missing fixture {}; first run make build-test-plugins",
        path.display()
    );
    Ok(super::super::load(path)?)
}
const REST_TOKEN: &str = "plugin-recovery-rest-token";

/// The separately built standard SQLite source library's replaying factory.
fn sqlite_replay_factory() -> Result<Arc<PluginComponentFactory>> {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let directory = std::env::var_os("DRASI_PLUGIN_DIR")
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
        "{}drasi_source_sqlite{}",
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
                == drasi_source_sqlite::SQLITE_REPLAY_TRANSACTIONS_KIND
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
async fn query(path: &Path, progress: Arc<QuerySourceProgress>) -> Result<PluginComponentProxy> {
    let limits = limits();
    super::super::tests::bootstrap_node::indexed_query_factory()
        .create_component_with_processing_resource(
            id(46),
            serde_json::json!({
                "query": "MATCH (n:items) RETURN n.id AS id, n.value AS value",
                "stream": "results", "outboxCapacity": 8, "recovery": "strict",
                "sourceTransactions": {
                    "maxChanges": limits.max_changes, "maxBytes": limits.max_bytes,
                    "maxDurationMs": limits.max_duration_ms,
                },
            }),
            sdk::wire::Scope {
                instance_id: GRAPH.into(),
                graph_id: GRAPH.into(),
                generation: 1,
            },
            &crate::plugins::PluginProcessingResource::new(Arc::new(
                drasi_state_store_rocksdb::testing::provider(path.join("query")),
            )),
            Some(progress),
        )
}
/// Run one `/api/sql` request through the source's authenticated REST API.
async fn sql(port: u16, request: serde_json::Value) -> Result<()> {
    drasi_http_common::client::builder()?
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
async fn next(source: &mut PluginComponentProxy) -> Result<OutputEnvelope> {
    tokio::time::timeout(TIMEOUT, source.next())
        .await??
        .context("SQLite source ended")
}

#[tokio::test(flavor = "current_thread")]
async fn recovery_sqlite_replays_through_a_separate_binary_and_real_query_commit() -> Result<()> {
    let factory = &sqlite_replay_factory()?;
    let directory = tempfile::tempdir()?;
    let port = drasi_plugin_sdk::testing::network::free_port();
    let progress = owner();
    let mut subscriber = query(directory.path(), progress.clone()).await?;
    subscriber
        .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
        .await?;
    subscriber
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await?;
    let mut source = factory.construct(
        request(factory, sqlite_configuration(directory.path(), Some(port))),
        Bindings {
            source_progress: Some(progress.clone()),
            ..Default::default()
        },
    )?;
    source
        .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
        .await?;
    assert!(Arc::ptr_eq(&source.recovery_progress().unwrap(), &progress));
    assert!(source.admission().is_none());
    source
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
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
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    drop(source);
    subscriber
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    drop(subscriber);
    drop(progress);

    let progress = owner();
    let mut subscriber = query(directory.path(), progress.clone()).await?;
    subscriber
        .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
        .await?;
    subscriber
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await?;
    let mut source = factory.construct(
        request(factory, sqlite_configuration(directory.path(), Some(port))),
        Bindings {
            source_progress: Some(progress.clone()),
            ..Default::default()
        },
    )?;
    source
        .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
        .await?;
    source
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await?;
    let replay = next(&mut source).await?;
    assert_eq!(
        original.envelope.system().source_position(),
        replay.envelope.system().source_position()
    );
    let duplicate = replay.envelope.clone();
    let output = subscriber
        .transform(InputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("in")?,
            envelope: replay.envelope,
        })
        .await?;
    subscriber.delivery_completed(&output).await?;
    assert_eq!(
        output
            .iter()
            .map(|output| output.envelope.changes().operations().len())
            .sum::<usize>(),
        1
    );
    let rows = super::super::tests::bootstrap_node::query_rows(&subscriber).await?;
    assert_eq!(rows, [serde_json::json!({"id":1, "value":"final"})]);
    assert!(subscriber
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
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    drop(source);
    let journal: (u64, u64, u64) = rusqlite::Connection::open(directory.path().join("source.db"))?
        .query_row(
            "SELECT head, retired, bytes FROM __drasi_journal_state_v1 WHERE singleton=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
    assert_eq!(journal, (1, 1, 0));
    subscriber
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    drop(subscriber);
    drop(progress);

    let progress = owner();
    let mut subscriber = query(directory.path(), progress.clone()).await?;
    subscriber
        .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
        .await?;
    subscriber
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await?;
    let mut source = factory.construct(
        request(factory, sqlite_configuration(directory.path(), Some(port))),
        Bindings {
            source_progress: Some(progress),
            ..Default::default()
        },
    )?;
    source
        .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
        .await?;
    source
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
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
    let output = subscriber
        .transform(InputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("in")?,
            envelope: next(&mut source).await?.envelope,
        })
        .await?;
    subscriber.delivery_completed(&output).await?;
    assert!(!output.is_empty());
    source
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    subscriber
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    Ok(())
}

struct TestReaction(ComponentDescriptor);
#[async_trait]
impl Component for TestReaction {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.0
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl Reaction for TestReaction {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, _: InputEnvelope) -> Result<()> {
        Ok(())
    }
}
fn reaction(name: &str, schema: Arc<Schema>) -> Result<TestReaction> {
    Ok(TestReaction(ComponentDescriptor::try_new(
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
async fn recovery_graph_requires_the_sources_own_port_view_not_a_subscribers_progress() -> Result<()>
{
    let factory = &sqlite_replay_factory()?;
    for substitute in [false, true] {
        let directory = tempfile::tempdir()?;
        let progress = owner();
        // The source's progress is its own port view; its subscriber's
        // progress (the old single-owner wiring) is refused by the graph.
        let bound = if substitute {
            progress.clone()
        } else {
            Arc::new(QuerySourceProgress::port_view(GRAPH, id(77), None)?)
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
        let graph = Graph::builder(GRAPH)
            .source(ComponentName::try_new("source")?, Box::new(source))
            .continuous_model(ComponentName::try_new("query")?, Box::new(query))
            .reaction(
                ComponentName::try_new("reaction")?,
                Box::new(reaction("reaction", QueryChangeCodec::schema())?),
            )
            .bind_stream(endpoint("source", "out"), stream("changes"))
            .bind_stream(endpoint("query", "out"), stream("results"))
            .connect(
                EdgeDefinition::new(endpoint("source", "out"), endpoint("query", "in")),
                Box::new(BoundedPipeConfig { capacity: 1 }),
            )
            .connect(
                EdgeDefinition::new(endpoint("query", "out"), endpoint("reaction", "in")),
                Box::new(BoundedPipeConfig { capacity: 1 }),
            )
            .build();
        if substitute {
            let error = graph.err().context("a subscriber's progress is refused")?;
            assert!(format!("{error:#}").contains("own port view"), "{error:#}");
            assert!(!directory.path().join("source.db").exists());
            continue;
        }
        let graph = graph?;
        let report = graph.recovery_report(&RecoveryRequirement {
            subscriber: id(46),
            scope: RecoveryScope::Failure(FailureMode::ProcessRestart),
            guarantees: [RecoveryGuarantee::Replay].into(),
        })?;
        assert!(report.satisfied(), "{report:?}");
        assert!(!directory.path().join("source.db").exists());
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn recovery_cancelled_start_retains_no_sqlite_worker_and_rejects_absent_service() -> Result<()>
{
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
        .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
        .await?;
    let start_context = drasi_lib::test_support::lifecycle_contexts::start();
    let mut starting = Box::pin(source.start(&start_context));
    assert!(poll!(starting.as_mut()).is_pending());
    drop(starting);
    source
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    assert!(!directory.path().join("source.db").exists());
    Ok(())
}

fn captured() -> &'static Mutex<Option<sdk::HostSourceProgress>> {
    static CAPTURE: OnceLock<Mutex<Option<sdk::HostSourceProgress>>> = OnceLock::new();
    CAPTURE.get_or_init(|| Mutex::new(None))
}
/// A source that declares source progress when its flag is set.
pub(crate) struct ProbeFactory(pub(crate) bool);
impl Factory for ProbeFactory {
    fn configuration(&self) -> sdk::config::Schema {
        sdk::config::Schema::from_published(
            <Self as drasi_plugin_sdk::Factory>::metadata(self).configuration,
            super::super::tests::position_policy_fixture::mode_details(),
        )
    }
    fn declare(
        &self,
        _request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        Ok(drasi_plugin_sdk::contracts::InstanceDeclaration::undeclared())
    }
    fn metadata(&self) -> sdk::FactoryMetadata {
        sdk::FactoryMetadata {
            implementation: ImplementationIdentity::try_new("fixture.source/progress", "1")
                .unwrap(),
            role: ComponentRole::Source,
            configuration_version: 1,
            configuration: sdk::config::PublishedSchema {
                fields: [(
                    "mode".into(),
                    sdk::config::PublishedField {
                        constraint: None,
                        properties: None,
                        items: None,
                        derived: None,
                        location: false,
                        change: None,
                        value_type: sdk::config::ValueType::String,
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
            kind_capabilities: Default::default(),
            fingerprint_version: 1,
        }
    }

    fn create(
        &self,
        request: &sdk::wire::CreateRequest,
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
            "substituted" => Some(drasi_contracts::SourceProgressView::new(Arc::new(
                progress.reader(),
            ))),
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
    reader: Option<drasi_contracts::SourceProgressView>,
    mode: String,
    started: bool,
}
#[async_trait]
impl sdk::PluginComponent for Probe {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> Result<serde_json::Value> {
        Ok(serde_json::json!({"mode":self.mode}))
    }
    async fn start(
        &mut self,
        _ctx: &mut drasi_plugin_sdk::lifecycle::StartContext,
    ) -> drasi_plugin_sdk::lifecycle::LifecycleResult {
        let result: anyhow::Result<()> = async {
            self.started = true;
            Ok(())
        }
        .await;
        Ok(result?)
    }
    async fn stop(
        &mut self,
        _ctx: &drasi_plugin_sdk::lifecycle::StopContext,
    ) -> drasi_plugin_sdk::lifecycle::LifecycleResult {
        let result: anyhow::Result<()> = async {
            self.started = false;
            Ok(())
        }
        .await;
        Ok(result?)
    }
    drasi_plugin_sdk::passive_lifecycle!(initialize, pause, resume, dispose);
}
#[async_trait]
impl sdk::PluginSource for Probe {
    fn recovery_reader(&self) -> Option<drasi_contracts::SourceProgressView> {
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
                StorageDurability::LOCAL_PROCESS_RESTART,
                id(if self.mode == "wrong-subscriber" {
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
fn export() -> &'static sdk::__host::ExportedPlugin {
    static EXPORT: OnceLock<sdk::__host::ExportedPlugin> = OnceLock::new();
    EXPORT.get_or_init(|| {
        sdk::__host::ExportedPlugin::new(
            sdk::PluginDefinition::new(
                "fixture.source/progress",
                "1",
                vec![Arc::new(ProbeFactory(true))],
                vec![GraphChangeCodec::schema()],
            )
            .unwrap(),
        )
        .unwrap()
    })
}
unsafe extern "C" fn metadata(out: *mut *const abi::Metadata) -> abi::Status {
    drasi_plugin_sdk::__host::transport::status_boundary(|| unsafe {
        drasi_plugin_sdk::__host::transport::write_out(out, export().metadata())
    })
}
unsafe extern "C" fn entry(out: *mut abi::PluginHandle) -> abi::Status {
    sdk::__host::transport::status_boundary(|| unsafe { export().entry(out) })
}
unsafe extern "C" fn recovery() -> *const abi::recovery::PluginRecovery {
    export().recovery()
}
fn probe_plugin(recovery_enabled: bool) -> Result<Arc<super::super::PluginLibrary>> {
    if !recovery_enabled {
        return Ok(super::super::PluginLibrary::from_definition(
            sdk::PluginDefinition::new(
                "fixture.source/progress",
                "1",
                vec![Arc::new(ProbeFactory(false))],
                vec![GraphChangeCodec::schema()],
            )?,
        )?);
    }
    Ok(unsafe {
        super::super::PluginLibrary::from_entry_points(
            metadata,
            entry,
            super::super::library::EntryPoints {
                recovery: Some(recovery),
                ..crate::plugins::tests::foreign_entry_points()
            },
        )
    }?)
}

#[tokio::test(flavor = "current_thread")]
#[serial_test::serial(graph_progress)]
async fn recovery_negotiation_rejects_forged_pairing_and_activation_changes() -> Result<()> {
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
    for mode in ["ignored", "substituted", "wrong-subscriber"] {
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
            .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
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
                .start(&drasi_lib::test_support::lifecycle_contexts::start())
                .await
                .is_err(),
            mode == "mutate"
        );
        source
            .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
            .await?;
        drop(source);
        assert!(captured.reader().snapshot().is_err());
    }
    let mut fast =
        old.factories()[0].create_component(id(77), serde_json::json!({"mode":"valid"}))?;
    fast.initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
        .await?;
    assert!(fast.recovery_progress().is_none());
    fast.start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await?;
    assert!(fast.next().await?.is_none());
    fast.stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    Ok(())
}

/// In a graph, a source's progress is its own port view: the Host creates
/// it, the plugin reads it (its identity is the source's), and stopping the
/// graph revokes the plugin's reader. A subscriber's progress cannot be
/// substituted for it through the `source_progress` binding, which names only
/// the storage that keeps the view.
#[tokio::test(flavor = "current_thread")]
#[serial_test::serial(graph_progress)]
async fn recovery_graph_source_reads_its_own_port_view_and_revokes_it_after_shutdown() -> Result<()>
{
    let plugin = probe_plugin(true)?;
    for substituted in [false, true] {
        let factory = plugin.factories()[0].clone();
        let mut specification =
            factory.specification(id(77), serde_json::json!({"mode":"retentionless"}))?;
        let resource = ResourceId::try_new("progress")?;
        let mut builder = Graph::builder(GRAPH);
        if substituted {
            specification
                .dependencies
                .insert("source_progress".into(), vec![resource.clone()]);
            builder = builder
                .declare_resource(ResourceSpecification {
                    id: resource.clone(),
                    purpose: ResourcePurpose::Checkpoint,
                    ownership: ResourceOwnership::Borrowed,
                    binding: "progress".into(),
                })?
                .provide_resource(
                    resource,
                    ResourceHandle::new(
                        ResourcePurpose::Checkpoint,
                        Arc::new(QuerySourceProgressResource(owner())),
                    ),
                )?;
        }
        let built = builder
            .component(ComponentName::try_new("source")?, specification, factory)
            .reaction(
                ComponentName::try_new("query")?,
                Box::new(reaction("query", GraphChangeCodec::schema())?),
            )
            .bind_stream(endpoint("source", "out"), stream("changes"))
            .connect(
                EdgeDefinition::new(endpoint("source", "out"), endpoint("query", "in")),
                Box::new(BoundedPipeConfig { capacity: 1 }),
            )
            .build();
        if substituted {
            // The binding names only the store that keeps the view; another
            // component's progress cannot stand in for it.
            assert!(built.is_err(), "a substituted progress is refused");
            assert!(
                captured().lock().unwrap().take().is_none(),
                "a substituted progress never reaches the plugin"
            );
        } else {
            let mut graph = built?;
            tokio::time::timeout(TIMEOUT, graph.start()?).await??;
            let captured = captured()
                .lock()
                .unwrap()
                .take()
                .context("factory did not receive the progress service")?;
            let reader = captured.reader();
            assert_eq!(reader.component_id(), &id(77), "the source's own view");
            assert_eq!(reader.graph_id(), GRAPH);
            assert!(reader.snapshot()?.recovered);
            drop(graph);
            assert!(captured.reader().snapshot().is_err());
        }
    }
    Ok(())
}

#[test]
fn recovery_rejects_malformed_extension_before_plugin_entry() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    static CASE: AtomicUsize = AtomicUsize::new(0);
    static ENTERED: AtomicBool = AtomicBool::new(false);
    unsafe extern "C" fn must_not_enter(_: *mut abi::PluginHandle) -> abi::Status {
        ENTERED.store(true, Ordering::Relaxed);
        sdk::__host::transport::status_boundary(|| {
            Err(sdk::__host::transport::Failure::failed("unexpected entry"))
        })
    }
    unsafe extern "C" fn malformed() -> *const abi::recovery::PluginRecovery {
        static TABLES: OnceLock<[abi::recovery::PluginRecovery; 2]> = OnceLock::new();
        let tables = TABLES.get_or_init(|| {
            let valid = unsafe { *recovery() };
            let mut tables = [valid; 2];
            tables[0].inspect = None;
            tables[1].header.size = 0;
            tables
        });
        tables
            .get(CASE.load(Ordering::Relaxed))
            .map_or(std::ptr::null(), |table| table)
    }
    for index in 0..3 {
        CASE.store(index, Ordering::Relaxed);
        assert!(unsafe {
            super::super::PluginLibrary::from_entry_points(
                metadata,
                must_not_enter,
                super::super::library::EntryPoints {
                    recovery: Some(malformed),
                    ..crate::plugins::tests::foreign_entry_points()
                },
            )
        }
        .is_err());
        assert!(!ENTERED.load(Ordering::Relaxed));
    }
}

/// The class of a change of a configuration that holds a secret reference
/// comes from the plugin's fingerprints, which see the reference as a
/// placeholder instead of refusing it (Source X-04, 7.3).
#[test]
fn update_planning_compares_secret_references_instead_of_refusing_them() -> Result<()> {
    let plugin = super::super::PluginLibrary::from_definition(drasi_reaction_http::plugin()?)?;
    let factory = plugin
        .factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref()
                == drasi_reaction_http::HTTP_DELIVERY_KIND
        })
        .context("delivery reaction factory")?
        .clone();
    let secret = |key: &str| ConfigurationValue::Reference {
        resource: ResourceId::try_new("secrets").expect("fixture resource"),
        key: key.into(),
        secret: true,
    };
    let mut current = factory.specification_from_config(
        component_id(42),
        serde_json::json!({"url": "https://receiver.example/drasi", "timeoutMs": 1000}).into(),
    )?;
    for (slot, requirement) in &ComponentFactory::descriptor(factory.as_ref()).dependencies {
        if requirement.minimum > 0 {
            current
                .dependencies
                .insert(slot.clone(), vec![ResourceId::try_new(slot.as_ref())?]);
        }
    }
    current
        .configuration
        .insert("token".into(), secret("TOKEN"));
    let class = |proposed: &ComponentSpecification| {
        let before = drasi_lib::graph::specification_fingerprints(factory.as_ref(), &current, &[]);
        let after = drasi_lib::graph::specification_fingerprints(factory.as_ref(), proposed, &[]);
        drasi_lib::graph::change_class(
            factory.as_ref(),
            drasi_lib::graph::UpdateSide {
                specification: &current,
                fingerprints: &before,
                inputs: &[],
            },
            drasi_lib::graph::UpdateSide {
                specification: proposed,
                fingerprints: &after,
                inputs: &[],
            },
        )
    };
    assert_eq!(class(&current), drasi_lib::graph::FingerprintChange::None);

    let mut timeout = current.clone();
    timeout
        .configuration
        .insert("timeoutMs".into(), ConfigurationValue::Literal(2000.into()));
    assert_eq!(class(&timeout), drasi_lib::graph::FingerprintChange::None);

    let mut url = current.clone();
    url.configuration.insert(
        "url".into(),
        ConfigurationValue::Literal("https://other.example/drasi".into()),
    );
    assert_eq!(class(&url), drasi_lib::graph::FingerprintChange::Runtime);

    // A different secret never moves a fingerprint (P9).
    let mut token = current.clone();
    token.configuration.insert("token".into(), secret("OTHER"));
    assert_eq!(class(&token), drasi_lib::graph::FingerprintChange::None);
    Ok(())
}
