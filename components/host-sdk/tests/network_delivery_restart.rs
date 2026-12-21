// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A durable graph delivers each result once through a crash and restart of
//! its process, through the delivery reactions `drasi.reaction/grpc-delivery`
//! and `drasi.reaction/http-delivery` (the gRPC and HTTP reactions with the
//! host's delivery tracking).
//!
//! A worker process (`delivery_crash_worker`, ignored by default and run
//! only by the tests here) seeds a durable graph from a definition: a
//! sequence source with an admission journal, an indexed query and a
//! delivery reaction, which sends to a receiver in this process. The worker
//! is killed at one of two points:
//!
//! - once the receiver holds every result the worker was given;
//! - inside the receiver's handling of one result, after the receiver has
//!   taken it and before the worker hears the acknowledgement, so the
//!   reaction's ledger never records that result complete.
//!
//! This process then opens the same stores, drives the source further and
//! checks that the receiver applied every result once. As the delivery
//! reactions document, the receiver deduplicates by `x-drasi-delivery-id`: a
//! result the worker delivered but never recorded complete is offered again
//! with the same delivery ID and content, and nothing else is repeated. The
//! ledger keeps fewer receipts than the worker delivered, so the restarted
//! graph must resume after the recorded results rather than replay them.

use std::{
    collections::{BTreeMap, BTreeSet},
    net::SocketAddr,
    num::NonZeroUsize,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result};
use drasi_config_store_redb::RedbConfigurationStore;
use drasi_contracts::{ChangeOperation, GraphChangeCodec};
use drasi_core_types::data_value::DataValue;
use drasi_host_sdk::{management::HostManagementResources, plugins::PluginLibrary, PluginRegistry};
use drasi_lib::definition::GraphDefinition;
use drasi_lib::graph::EnvelopeCodec;
use drasi_lib::test_support::reconciliation::harness;
use drasi_lib::DrasiLib;
use drasi_network_common::proto::reaction::{
    self,
    change_service_server::{ChangeService, ChangeServiceServer},
};
use drasi_reaction_http::delivery::{DeliveryRequest, DELIVERY_PATH};
use drasi_test_components::{control, script};

const SOURCE_ID: &str = "40000000-0000-4000-8000-000000000001";
const QUERY_ID: &str = "40000000-0000-4000-8000-000000000002";
const REACTION_ID: &str = "40000000-0000-4000-8000-000000000003";
const SETTINGS: script::ScriptSettings = script::ScriptSettings {
    seed: 29,
    keys: 40,
    groups: 3,
};
/// Steps before the crash, and the steps the source reaches after the restart.
const BEFORE: u64 = 150;
const TOTAL: u64 = 175;
/// The result inside whose handling the receiver kills the worker.
const CRASH_AT: u64 = 60;
const WAIT: Duration = Duration::from_secs(30);
const DELIVERY_ID: &str = "x-drasi-delivery-id";

/// The delivery reaction under test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transport {
    Grpc,
    Http,
}

impl Transport {
    fn name(self) -> &'static str {
        match self {
            Self::Grpc => "grpc",
            Self::Http => "http",
        }
    }

    fn parse(name: &str) -> Result<Self> {
        match name {
            "grpc" => Ok(Self::Grpc),
            "http" => Ok(Self::Http),
            other => anyhow::bail!("unknown transport {other}"),
        }
    }

    fn reaction(self, port: u16) -> serde_json::Value {
        let (kind, config) = match self {
            Self::Grpc => (
                "drasi.reaction/grpc-delivery",
                serde_json::json!({
                    "endpoint": format!("grpc://127.0.0.1:{port}"),
                    "outputFormat": "proto",
                    "metadata": {"x-query-sequence": "items"},
                }),
            ),
            Self::Http => (
                "drasi.reaction/http-delivery",
                serde_json::json!({"url": format!("http://127.0.0.1:{port}{DELIVERY_PATH}")}),
            ),
        };
        serde_json::json!({
            "kind": kind,
            "id": REACTION_ID,
            "inputs": ["items"],
            "delivery": {"maxStreams": 4, "receiptsPerStream": 8},
            "config": config,
        })
    }
}

fn definition(transport: Transport, port: u16) -> Result<GraphDefinition> {
    let document = serde_json::json!({
        "version": 1,
        "instance": {"id": "delivery-restart", "allowExternalComponentIds": true},
        "stateStores": {"durable": {"kind": "drasi.state-store/rocksdb", "config": {"path": "durable"}}},
        "defaults": {"stateStore": "durable"},
        "sources": {
            "rows": {
                "kind": "drasi.source/test-sequence",
                "id": SOURCE_ID,
                "admission": {"stateStore": "durable", "capacity": 10000},
                "config": {"seed": SETTINGS.seed, "keys": SETTINGS.keys, "groups": SETTINGS.groups, "label": "Row"},
            },
        },
        "continuousModels": {
            "items": {
                "kind": "drasi.continuous-model/query",
                "id": QUERY_ID,
                "bootstrap": "none",
                "inputs": ["rows"],
                "config": {"query": "MATCH (r:Row) RETURN r.key AS key, r.value AS value"},
            },
        },
        "reactions": {"items-out": transport.reaction(port)},
    });
    Ok(serde_json::from_value(document)?)
}

fn registry() -> Result<PluginRegistry> {
    let mut plugins = PluginRegistry::new();
    for definition in [
        drasi_test_components::plugin(),
        drasi_state_store_rocksdb::provider::plugin(),
        drasi_continuous_model_query::plugin(),
        drasi_reaction_grpc::plugin(),
        drasi_reaction_http::plugin(),
    ] {
        plugins.register_plugin(PluginLibrary::from_definition(definition?)?)?;
    }
    Ok(plugins)
}

/// The instance on `directory`, with its configuration in a redb store as
/// Drasi Server keeps it: the first start seeds it from the definition, a
/// later one applies the definition to the stored configuration. It is
/// started and settled.
async fn open(directory: &Path, transport: Transport, port: u16) -> Result<DrasiLib> {
    let plugins = registry()?;
    let resources = HostManagementResources::new(
        &plugins,
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?
    .with_storage_root(directory.join("storage"));
    let core = DrasiLib::builder()
        .with_id("delivery-restart")
        .with_component_factories(plugins.factory_registry()?)
        .with_provider_registry(plugins.provider_registry()?.definition_registry()?)
        .with_management_resources(Arc::new(resources))
        .with_definition(definition(transport, port)?)
        .with_configuration_store(Arc::new(RedbConfigurationStore::new(
            directory.join("configuration.redb"),
            [17; 32],
        )?))
        .build()
        .await?;
    tokio::time::timeout(WAIT, core.start())
        .await
        .context("the instance did not start")??;
    harness::settle(&core).await?;
    Ok(core)
}

/// One change the receiver took.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Delivered {
    delivery_id: String,
    /// The HTTP request's result sequence, or the gRPC change's stream
    /// sequence, which a result offered again after a restart takes anew.
    sequence: u64,
    delete: bool,
    identity: String,
    row: Option<(String, i64)>,
}

impl Delivered {
    fn content(&self) -> (bool, &str, Option<&(String, i64)>) {
        (self.delete, &self.identity, self.row.as_ref())
    }
}

/// What the receiver took, in order, and the worker it kills inside the
/// handling of result [`CRASH_AT`] when one is set.
#[derive(Default)]
struct Received {
    delivered: Mutex<Vec<Delivered>>,
    worker: tokio::sync::Mutex<Option<tokio::process::Child>>,
    crash: bool,
    crashed: tokio::sync::Notify,
}

impl Received {
    fn crashing() -> Self {
        Self {
            crash: true,
            ..Self::default()
        }
    }

    /// Takes the changes of one request. When they hold result
    /// [`CRASH_AT`] for the first time, the worker is killed, and has exited,
    /// half a second later, before the request is answered. The kill runs in
    /// its own task: the server drops the request's handler once the
    /// worker's connection closes.
    async fn take(self: &Arc<Self>, changes: Vec<Delivered>) {
        let crash = {
            let mut delivered = self.delivered.lock().expect("received");
            let first = !delivered.iter().any(|change| change.sequence == CRASH_AT);
            let crash =
                self.crash && first && changes.iter().any(|change| change.sequence == CRASH_AT);
            delivered.extend(changes);
            crash
        };
        if crash {
            let received = self.clone();
            let _ = tokio::spawn(async move {
                // The worker's query goes on meanwhile: whatever it may
                // record of this result before the receiver answers, it has.
                tokio::time::sleep(Duration::from_millis(500)).await;
                if let Some(worker) = received.worker.lock().await.as_mut() {
                    let _ = worker.start_kill();
                    let _ = worker.wait().await;
                }
                received.crashed.notify_one();
            })
            .await;
        }
    }

    fn all(&self) -> Vec<Delivered> {
        self.delivered.lock().expect("received").clone()
    }
}

/// The changes a receiver that deduplicates by delivery ID applies, in
/// order. A repeated delivery ID must carry the same change.
fn applied(delivered: &[Delivered]) -> Vec<Delivered> {
    let mut seen: BTreeMap<&str, &Delivered> = BTreeMap::new();
    let mut applied = Vec::new();
    for change in delivered {
        match seen.get(change.delivery_id.as_str()) {
            Some(first) => assert_eq!(
                first.content(),
                change.content(),
                "delivery {} was repeated with other content",
                change.delivery_id
            ),
            None => {
                seen.insert(&change.delivery_id, change);
                applied.push(change.clone());
            }
        }
    }
    applied
}

/// The first delivery of each delivery ID the receiver took again.
fn repeated(delivered: &[Delivered]) -> Vec<Delivered> {
    let mut first: BTreeMap<&str, &Delivered> = BTreeMap::new();
    let mut repeated = Vec::new();
    for change in delivered {
        match first.get(change.delivery_id.as_str()) {
            Some(original) => repeated.push((*original).clone()),
            None => {
                first.insert(&change.delivery_id, change);
            }
        }
    }
    repeated
}

struct GrpcReceiver(Arc<Received>);

fn grpc_row(after: Option<&prost_types::Struct>) -> Option<(String, i64)> {
    use prost_types::value::Kind;
    let fields = &after?.fields;
    let key = match fields.get("key")?.kind.as_ref()? {
        Kind::StringValue(key) => key.clone(),
        _ => return None,
    };
    let value = match fields.get("value")?.kind.as_ref()? {
        Kind::NumberValue(value) => *value as i64,
        _ => return None,
    };
    Some((key, value))
}

#[tonic::async_trait]
impl ChangeService for GrpcReceiver {
    async fn process_changes(
        &self,
        request: tonic::Request<reaction::ProcessChangesRequest>,
    ) -> Result<tonic::Response<reaction::ProcessResultsResponse>, tonic::Status> {
        let delivery_id = request
            .metadata()
            .get(DELIVERY_ID)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let changes = request
            .into_inner()
            .changes
            .map(|batch| batch.changes)
            .unwrap_or_default();
        let count = changes.len() as u32;
        let delete = reaction::ChangeOperation::Delete as i32;
        self.0
            .take(
                changes
                    .into_iter()
                    .map(|change| Delivered {
                        delivery_id: delivery_id.clone(),
                        sequence: change.sequence,
                        delete: change.operation == delete,
                        identity: change
                            .identity
                            .map(|identity| identity.id)
                            .unwrap_or_default(),
                        row: grpc_row(change.after.as_ref()),
                    })
                    .collect(),
            )
            .await;
        Ok(tonic::Response::new(reaction::ProcessResultsResponse {
            success: true,
            message: String::new(),
            error: String::new(),
            items_processed: count,
        }))
    }
}

fn http_row(after: &drasi_contracts::Record) -> Option<(String, i64)> {
    let image = GraphChangeCodec::decode_element(after).ok()?;
    let key = match image.properties().get("key")? {
        DataValue::String(key) => key.clone(),
        _ => return None,
    };
    let value = match image.properties().get("value")? {
        DataValue::Unsigned(value) => i64::try_from(*value).ok()?,
        DataValue::Signed(value) => *value,
        DataValue::Float(bits) => f64::from_bits(*bits) as i64,
        _ => return None,
    };
    Some((key, value))
}

/// The HTTP delivery endpoint: it takes the batch's changes and confirms
/// the batch with its exact identity.
async fn http_receive(
    axum::extract::State(received): axum::extract::State<Arc<Received>>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let decoded = (|| -> Result<_> {
        let delivery_id = headers
            .get(DELIVERY_ID)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let request: DeliveryRequest = serde_json::from_slice(&body)?;
        let mut codec = EnvelopeCodec::new(NonZeroUsize::new(1 << 24).context("limit")?);
        codec.register_schema(GraphChangeCodec::schema())?;
        let envelope = codec.decode(request.envelope.get().as_bytes())?;
        let sequence = request.identity.sequence();
        let changes = envelope
            .changes()
            .operations()
            .iter()
            .map(|operation| match operation {
                ChangeOperation::Added { after, .. } | ChangeOperation::Updated { after, .. } => {
                    Delivered {
                        delivery_id: delivery_id.clone(),
                        sequence,
                        delete: false,
                        identity: format!("{:?}", after.identity()),
                        row: http_row(after),
                    }
                }
                ChangeOperation::Deleted { identity, .. } => Delivered {
                    delivery_id: delivery_id.clone(),
                    sequence,
                    delete: true,
                    identity: format!("{:?}", identity.identity()),
                    row: None,
                },
            })
            .collect::<Vec<_>>();
        Ok((request.identity, changes))
    })();
    match decoded {
        Ok((identity, changes)) => {
            received.take(changes).await;
            axum::Json(identity).into_response()
        }
        Err(error) => (axum::http::StatusCode::BAD_REQUEST, format!("{error:#}")).into_response(),
    }
}

async fn receiver(
    transport: Transport,
    received: Arc<Received>,
) -> Result<(SocketAddr, tokio::task::JoinHandle<()>)> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let task = match transport {
        Transport::Grpc => {
            let router = tonic::transport::Server::builder()
                .add_service(ChangeServiceServer::new(GrpcReceiver(received)));
            tokio::spawn(async move {
                let _ = router
                    .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
                    .await;
            })
        }
        Transport::Http => {
            let router = axum::Router::new()
                .route(DELIVERY_PATH, axum::routing::post(http_receive))
                .with_state(received);
            tokio::spawn(async move {
                let _ = axum::serve(listener, router).await;
            })
        }
    };
    Ok((address, task))
}

/// The source's rows after `steps` steps, as the query returns them.
fn expected(steps: u64) -> BTreeSet<(String, i64)> {
    let mut rows = script::Rows::new();
    for position in 1..=steps {
        let step = script::step(&SETTINGS, position, &rows);
        script::apply(&mut rows, &step);
    }
    rows.iter()
        .map(|(key, row)| (script::element_id(*key), row.value))
        .collect()
}

/// The results the query emits for the source's first `steps` steps: one
/// for each step that changes its rows.
fn results(steps: u64) -> usize {
    let mut rows = script::Rows::new();
    let mut previous = BTreeSet::new();
    let mut results = 0;
    for position in 1..=steps {
        let step = script::step(&SETTINGS, position, &rows);
        script::apply(&mut rows, &step);
        let current: BTreeSet<_> = rows.iter().map(|(key, row)| (*key, row.value)).collect();
        if current != previous {
            results += 1;
        }
        previous = current;
    }
    results
}

/// The rows the applied changes leave, in order.
fn folded(delivered: &[Delivered]) -> BTreeSet<(String, i64)> {
    let mut rows = BTreeMap::new();
    for change in applied(delivered) {
        if change.delete {
            rows.remove(&change.identity);
        } else if let Some(row) = &change.row {
            rows.insert(change.identity.clone(), row.clone());
        }
    }
    rows.into_values().collect()
}

/// Waits until the receiver's applied changes fold to the rows after
/// `steps` steps.
async fn wait_for(received: &Received, steps: u64) -> Result<()> {
    let expected = expected(steps);
    tokio::time::timeout(WAIT, async {
        loop {
            if folded(&received.all()) == expected {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .with_context(|| format!("the receiver did not reach the rows of step {steps}"))
}

/// The worker: seeds the graph, drives the source and waits to be killed.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "the subprocess crash worker, run only by the delivery restart tests"]
async fn delivery_crash_worker() -> Result<()> {
    let directory = std::env::var_os("DRASI_DELIVERY_RESTART_DIRECTORY").context("directory")?;
    let port: u16 = std::env::var("DRASI_DELIVERY_RESTART_PORT")?.parse()?;
    let transport = Transport::parse(&std::env::var("DRASI_DELIVERY_RESTART_TRANSPORT")?)?;
    let _core = open(Path::new(&directory), transport, port).await?;
    control::source(SOURCE_ID)?.emit(BEFORE, WAIT).await?;
    tokio::time::sleep(Duration::from_secs(3600)).await;
    anyhow::bail!("the worker was not killed")
}

/// Where the worker is killed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Crash {
    /// Once the receiver holds every result of the first [`BEFORE`] steps.
    CaughtUp,
    /// Inside the receiver's handling of result [`CRASH_AT`], before the
    /// worker hears its acknowledgement.
    BeforeCompletion,
}

async fn delivers_each_result_once_across_a_crash(
    transport: Transport,
    crash: Crash,
) -> Result<()> {
    let directory = tempfile::Builder::new()
        .prefix("delivery-restart")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))?;
    let received = Arc::new(match crash {
        Crash::CaughtUp => Received::default(),
        Crash::BeforeCompletion => Received::crashing(),
    });
    let (address, server) = receiver(transport, received.clone()).await?;
    let worker = tokio::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "delivery_crash_worker",
            "--ignored",
            "--nocapture",
        ])
        .env("DRASI_DELIVERY_RESTART_DIRECTORY", directory.path())
        .env("DRASI_DELIVERY_RESTART_PORT", address.port().to_string())
        .env("DRASI_DELIVERY_RESTART_TRANSPORT", transport.name())
        .kill_on_drop(true)
        .spawn()?;
    *received.worker.lock().await = Some(worker);
    let killed = async {
        match crash {
            Crash::CaughtUp => {
                wait_for(&received, BEFORE).await?;
                // Nothing is in flight: the worker has delivered everything
                // it was given, though it may not have recorded the last
                // delivery complete.
                let mut worker = received.worker.lock().await;
                let worker = worker.as_mut().context("worker")?;
                worker.kill().await?;
            }
            Crash::BeforeCompletion => {
                tokio::time::timeout(WAIT, received.crashed.notified())
                    .await
                    .with_context(|| {
                        let sequences: BTreeSet<u64> = received
                            .all()
                            .iter()
                            .map(|change| change.sequence)
                            .collect();
                        format!("the receiver did not get result {CRASH_AT}; it got {sequences:?}")
                    })?;
            }
        }
        anyhow::Ok(())
    };
    let exited = async {
        loop {
            if let Some(worker) = received.worker.lock().await.as_mut() {
                if let Some(status) = worker.try_wait()? {
                    return anyhow::Ok(status);
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::select! {
        killed = killed => killed?,
        status = exited, if crash == Crash::CaughtUp => {
            anyhow::bail!("the worker exited early: {:?}", status?)
        }
    }
    let before = received.all();
    let last = before
        .iter()
        .map(|change| change.sequence)
        .max()
        .context("the worker delivered nothing")?;
    if crash == Crash::BeforeCompletion {
        assert_eq!(
            last, CRASH_AT,
            "the worker was killed inside result {CRASH_AT}"
        );
    }

    let core = open(directory.path(), transport, address.port()).await?;
    let control = control::source(SOURCE_ID)?;
    let published = control
        .emit(TOTAL - control.published().position, WAIT)
        .await?;
    assert_eq!(published.position, TOTAL, "the source resumed");
    wait_for(&received, TOTAL).await?;
    harness::settle(&core).await?;
    core.shutdown().await.result?;
    server.abort();

    let delivered = received.all();
    assert!(
        delivered.len() > before.len(),
        "the restarted graph delivered"
    );
    // No result was lost or applied twice, and they came in order: the HTTP
    // endpoint numbers results by their sequence; the gRPC changes carry
    // their stream's sequence, which a result offered again after the
    // restart takes anew (and loses, unseen, when the worker had recorded
    // it complete).
    let applied = applied(&delivered);
    assert_eq!(
        applied.len(),
        results(TOTAL),
        "every result was applied once"
    );
    let numbered = match transport {
        Transport::Http => applied.clone(),
        Transport::Grpc => delivered.clone(),
    };
    assert!(
        numbered
            .windows(2)
            .all(|pair| pair[0].sequence < pair[1].sequence),
        "the results came in order"
    );
    // Only the delivery in flight at the crash is offered again.
    let repeated: Vec<u64> = repeated(&delivered)
        .iter()
        .map(|change| change.sequence)
        .collect();
    match crash {
        Crash::CaughtUp => assert!(
            repeated.iter().all(|sequence| *sequence == last) && repeated.len() <= 1,
            "only the last delivery before the crash may be offered again: {repeated:?}"
        ),
        Crash::BeforeCompletion => assert_eq!(
            repeated,
            vec![CRASH_AT],
            "the delivery the worker never recorded complete is offered again, once"
        ),
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn grpc_delivery_delivers_each_result_once_across_a_crash() -> Result<()> {
    delivers_each_result_once_across_a_crash(Transport::Grpc, Crash::CaughtUp).await
}

#[tokio::test(flavor = "multi_thread")]
async fn grpc_delivery_redelivers_a_result_whose_completion_was_not_recorded() -> Result<()> {
    delivers_each_result_once_across_a_crash(Transport::Grpc, Crash::BeforeCompletion).await
}

#[tokio::test(flavor = "multi_thread")]
async fn http_delivery_delivers_each_result_once_across_a_crash() -> Result<()> {
    delivers_each_result_once_across_a_crash(Transport::Http, Crash::CaughtUp).await
}

#[tokio::test(flavor = "multi_thread")]
async fn http_delivery_redelivers_a_result_whose_completion_was_not_recorded() -> Result<()> {
    delivers_each_result_once_across_a_crash(Transport::Http, Crash::BeforeCompletion).await
}
