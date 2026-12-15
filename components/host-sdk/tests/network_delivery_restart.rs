// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A durable graph delivers each result once through a crash and restart of
//! its process, through `drasi.reaction/grpc-delivery` (the gRPC reaction
//! with the host's delivery tracking).
//!
//! A worker process (`grpc_delivery_crash_worker`, ignored by default and
//! run only by the test here) seeds a durable graph from a definition: a
//! sequence source with an admission journal, an indexed query and the
//! delivery-tracked gRPC reaction, which sends to a receiver in this
//! process. Once the receiver holds the worker's results, the worker is
//! killed. This process then opens the same stores, drives the source
//! further and checks that the receiver got every result once: no delivery
//! ID and no result sequence twice, and the results fold to the source's
//! rows. The ledger keeps fewer receipts than the worker delivered, so the
//! restarted graph must resume after the delivered results rather than
//! replay them.

use std::{
    collections::{BTreeMap, BTreeSet},
    net::SocketAddr,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result};
use drasi_config_store_redb::RedbConfigurationStore;
use drasi_host_sdk::{management::HostManagementResources, plugins::PluginLibrary, PluginRegistry};
use drasi_lib::definition::GraphDefinition;
use drasi_lib::test_support::reconciliation::harness;
use drasi_lib::DrasiLib;
use drasi_network_common::proto::reaction::{
    self,
    change_service_server::{ChangeService, ChangeServiceServer},
};
use drasi_test_components::{control, script};

const SOURCE_ID: &str = "40000000-0000-4000-8000-000000000001";
const QUERY_ID: &str = "40000000-0000-4000-8000-000000000002";
const REACTION_ID: &str = "40000000-0000-4000-8000-000000000003";
const SETTINGS: script::ScriptSettings = script::ScriptSettings {
    seed: 29,
    keys: 40,
    groups: 3,
};
/// Steps before the crash and after the restart.
const BEFORE: u64 = 150;
const AFTER: u64 = 25;
const WAIT: Duration = Duration::from_secs(30);

fn definition(port: u16) -> Result<GraphDefinition> {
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
        "reactions": {
            "items-out": {
                "kind": "drasi.reaction/grpc-delivery",
                "id": REACTION_ID,
                "inputs": ["items"],
                "delivery": {"maxStreams": 4, "receiptsPerStream": 8},
                "config": {
                    "endpoint": format!("grpc://127.0.0.1:{port}"),
                    "outputFormat": "proto",
                    "metadata": {"x-query-sequence": "items"},
                },
            },
        },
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
    ] {
        plugins.register_plugin(PluginLibrary::from_definition(definition?)?)?;
    }
    Ok(plugins)
}

/// The instance on `directory`, with its configuration in a redb store as
/// Drasi Server keeps it: the first start seeds it from the definition, a
/// later one applies the definition to the stored configuration. It is
/// started and settled.
async fn open(directory: &Path, port: u16) -> Result<DrasiLib> {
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
        .with_definition(definition(port)?)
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

/// One change the receiver acknowledged.
#[derive(Debug, Clone)]
struct Delivered {
    delivery_id: String,
    sequence: u64,
    operation: i32,
    identity: String,
    row: Option<(String, i64)>,
}

#[derive(Default)]
struct Received(Mutex<Vec<Delivered>>);

struct Receiver(Arc<Received>);

fn row(after: Option<&prost_types::Struct>) -> Option<(String, i64)> {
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
impl ChangeService for Receiver {
    async fn process_changes(
        &self,
        request: tonic::Request<reaction::ProcessChangesRequest>,
    ) -> Result<tonic::Response<reaction::ProcessResultsResponse>, tonic::Status> {
        let delivery_id = request
            .metadata()
            .get("x-drasi-delivery-id")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let changes = request
            .into_inner()
            .changes
            .map(|batch| batch.changes)
            .unwrap_or_default();
        let count = changes.len() as u32;
        let mut received = self.0 .0.lock().expect("received");
        for change in changes {
            received.push(Delivered {
                delivery_id: delivery_id.clone(),
                sequence: change.sequence,
                operation: change.operation,
                identity: change
                    .identity
                    .map(|identity| identity.id)
                    .unwrap_or_default(),
                row: row(change.after.as_ref()),
            });
        }
        Ok(tonic::Response::new(reaction::ProcessResultsResponse {
            success: true,
            message: String::new(),
            error: String::new(),
            items_processed: count,
        }))
    }
}

async fn receiver(received: Arc<Received>) -> Result<(SocketAddr, tokio::task::JoinHandle<()>)> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let router = tonic::transport::Server::builder()
        .add_service(ChangeServiceServer::new(Receiver(received)));
    let task = tokio::spawn(async move {
        let _ = router
            .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
            .await;
    });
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

/// The rows the delivered changes leave, applied in order.
fn folded(delivered: &[Delivered]) -> BTreeSet<(String, i64)> {
    let delete = reaction::ChangeOperation::Delete as i32;
    let mut rows = BTreeMap::new();
    for change in delivered {
        if change.operation == delete {
            rows.remove(&change.identity);
        } else if let Some(row) = &change.row {
            rows.insert(change.identity.clone(), row.clone());
        }
    }
    rows.into_values().collect()
}

/// Waits until the receiver's changes fold to the rows after `steps` steps.
async fn wait_for(received: &Received, steps: u64) -> Result<()> {
    let expected = expected(steps);
    tokio::time::timeout(WAIT, async {
        loop {
            if folded(&received.0.lock().expect("received")) == expected {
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
#[ignore = "the subprocess crash worker, run only by grpc_delivery_delivers_each_result_once_across_a_crash"]
async fn grpc_delivery_crash_worker() -> Result<()> {
    let directory = std::env::var_os("DRASI_DELIVERY_RESTART_DIRECTORY").context("directory")?;
    let port: u16 = std::env::var("DRASI_DELIVERY_RESTART_PORT")?.parse()?;
    let _core = open(Path::new(&directory), port).await?;
    control::source(SOURCE_ID)?.emit(BEFORE, WAIT).await?;
    tokio::time::sleep(Duration::from_secs(3600)).await;
    anyhow::bail!("the worker was not killed")
}

#[tokio::test(flavor = "multi_thread")]
async fn grpc_delivery_delivers_each_result_once_across_a_crash() -> Result<()> {
    let directory = tempfile::Builder::new()
        .prefix("delivery-restart")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))?;
    let received = Arc::new(Received::default());
    let (address, server) = receiver(received.clone()).await?;
    let mut worker = tokio::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "grpc_delivery_crash_worker",
            "--ignored",
            "--nocapture",
        ])
        .env("DRASI_DELIVERY_RESTART_DIRECTORY", directory.path())
        .env("DRASI_DELIVERY_RESTART_PORT", address.port().to_string())
        .kill_on_drop(true)
        .spawn()?;
    let caught_up = tokio::select! {
        caught_up = wait_for(&received, BEFORE) => caught_up,
        exited = worker.wait() => Err(anyhow::anyhow!("the worker exited early: {:?}", exited?)),
    };
    caught_up?;
    // Nothing is in flight: the worker has delivered everything it was given.
    worker.kill().await?;
    let before = received.0.lock().expect("received").len();

    let core = open(directory.path(), address.port()).await?;
    let published = control::source(SOURCE_ID)?.emit(AFTER, WAIT).await?;
    assert_eq!(published.position, BEFORE + AFTER, "the source resumed");
    wait_for(&received, BEFORE + AFTER).await?;
    harness::settle(&core).await?;
    core.shutdown().await?;
    server.abort();

    let delivered = received.0.lock().expect("received").clone();
    assert!(delivered.len() > before, "the restarted graph delivered");
    let mut ids = BTreeSet::new();
    let mut sequences = BTreeSet::new();
    for change in &delivered {
        assert!(
            ids.insert(change.delivery_id.clone()),
            "delivery {} was repeated after the restart: {change:?}",
            change.delivery_id
        );
        assert!(
            sequences.insert(change.sequence),
            "result sequence {} was repeated: {change:?}",
            change.sequence
        );
    }
    let last = *sequences.last().context("results")?;
    assert_eq!(
        sequences,
        (1..=last).collect::<BTreeSet<_>>(),
        "no result was lost"
    );
    Ok(())
}
