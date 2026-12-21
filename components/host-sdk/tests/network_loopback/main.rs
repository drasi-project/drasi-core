// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Requires the five separately built network libraries:
//! make build-test-plugins
//! cargo test --offline -p drasi-host-sdk --test network_loopback

#[path = "../common/management.rs"]
mod management_support;

#[path = "../common/hooks.rs"]
mod hooks;
use anyhow::{Context, Result};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::post,
    Json, Router,
};
use drasi_contracts::{InputBinding, OutputAliases};
use drasi_core::{
    evaluation::{context::QueryPartEvaluationContext, variable_value::VariableValue},
    graph::InMemoryStateStore,
    models::{Element, SourceChange},
};
use drasi_host_sdk::plugins::{self, PluginComponentProxy, PluginLibrary};
use drasi_lib::graph::*;
use drasi_network_common::proto::{reaction, source};
use drasi_plugin_sdk::testing::network::free_port;
use drasi_reaction_grpc::GRPC_DELIVERY_KIND;
use drasi_reaction_http::HTTP_DELIVERY_KIND;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{mpsc, Notify},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

const DEADLINE: Duration = Duration::from_secs(10);
/// The incarnation of the outputs the tests hand to reactions as the graph
/// would: the graph stamps it on every output.
const INCARNATION: u64 = 1_765_000_000_000_000;

/// `envelope` stamped as the graph stamps every output: `producer`'s output
/// in the numbering that began at [`INCARNATION`].
fn stamped(mut envelope: ChangeEnvelope, producer: &str) -> Result<ChangeEnvelope> {
    let identity = GraphProducerIdentity::volatile(
        "instance".into(),
        "graph".into(),
        ComponentId::try_new(producer)?,
        envelope.system().stream().clone(),
        INCARNATION,
    )?;
    let sequence = envelope.system().sequence();
    GraphProducerProgress::stamp(&mut envelope, &identity, sequence)?;
    Ok(envelope)
}
const NETWORK_SOURCE_ID: &str = "8e13c492-7d52-5d87-9353-6576206a6bb4";
const NETWORK_REACTION_ID: &str = "0fa195af-476d-55ba-9a4a-8690b19f61cf";
const RESULT_QUERY_ID: &str = "148802ca-c82a-5a87-9bfe-b3a01e4674d8";
const RESULT_SOURCE_ID: &str = "5c3e49cc-32f8-5b75-888d-30b75b572221";
mod durable_tests;
mod grpc_family;
mod http_family;
mod reaction_crash;
#[path = "../fixtures/reaction_inputs.rs"]
mod reaction_inputs;
mod sse_tests;
/// The statically linked continuous query plugin's `QueryConfig` factory.
fn query_factory() -> Arc<dyn ComponentFactory> {
    static FACTORY: OnceLock<Arc<dyn ComponentFactory>> = OnceLock::new();
    FACTORY
        .get_or_init(|| {
            PluginLibrary::from_definition(
                drasi_continuous_model_query::plugin().expect("query plugin definition"),
            )
            .expect("query plugin")
            .query_factory()
            .expect("query factory")
        })
        .clone()
}
fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("workspace")
        .to_owned()
}
fn plugin(kind: &str) -> Result<Arc<PluginLibrary>> {
    let package = match kind {
        drasi_source_http::HTTP_KIND => "drasi-source-http",
        drasi_source_grpc::GRPC_KIND => "drasi-source-grpc",
        drasi_reaction_http::HTTP_KIND => "drasi-reaction-http",
        drasi_reaction_grpc::GRPC_KIND => "drasi-reaction-grpc",
        drasi_reaction_sse::SSE_KIND => "drasi-reaction-sse",
        "drasi.reaction/log" => "drasi-reaction-log",
        _ => anyhow::bail!("unknown component {kind}"),
    };
    static PLUGINS: OnceLock<Mutex<HashMap<String, Arc<PluginLibrary>>>> = OnceLock::new();
    let mut plugins = PLUGINS
        .get_or_init(Mutex::default)
        .lock()
        .map_err(|_| anyhow::anyhow!("plugin cache lock poisoned"))?;
    if let Some(plugin) = plugins.get(package) {
        return Ok(plugin.clone());
    }
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| workspace().join("target"));
    let target = if target.is_absolute() {
        target
    } else {
        workspace().join(target)
    };
    let directory = std::env::var_os("DRASI_PLUGIN_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| target.join("debug/plugins"));
    let path = directory.join(format!(
        "{}{}{}",
        std::env::consts::DLL_PREFIX,
        package.replace('-', "_"),
        std::env::consts::DLL_SUFFIX,
    ));
    anyhow::ensure!(
        path.is_file(),
        "missing {}; first run make build-plugin-network-plugins",
        path.display()
    );
    let plugin = plugins::load(path)?;
    // The HTTP and gRPC reaction packages also export their delivery
    // reaction factories after the ordinary reaction.
    let expected: &[&str] = match kind {
        drasi_reaction_http::HTTP_KIND => &[drasi_reaction_http::HTTP_KIND, HTTP_DELIVERY_KIND],
        drasi_reaction_grpc::GRPC_KIND => &[drasi_reaction_grpc::GRPC_KIND, GRPC_DELIVERY_KIND],
        _ => &[kind],
    };
    let exported: Vec<String> = plugin
        .factories()
        .iter()
        .map(|factory| factory.metadata().implementation.name.as_ref().to_owned())
        .collect();
    anyhow::ensure!(
        exported == expected && plugin.metadata().plugin.id.as_ref() == package,
        "{package} must expose exactly {expected:?} under its own plugin identity, not {exported:?}"
    );
    plugins.insert(package.to_owned(), plugin.clone());
    Ok(plugin)
}
fn network_component(
    factory: &drasi_host_sdk::plugins::PluginComponentFactory,
    id: ComponentId,
    configuration: Value,
) -> Result<PluginComponentProxy> {
    let mut inputs = Vec::new();
    if factory.metadata().capabilities.binds_inputs {
        if let Some(outputs) = configuration.get("outputs") {
            let aliases: OutputAliases = serde_json::from_value(outputs.clone())?;
            for (alias, output) in aliases.iter() {
                let port = output.port.clone().context("fixture output port")?;
                inputs.push(InputBinding {
                    input_port: PortId::try_new("in")?,
                    output: OutputEndpoint::new(output.component.clone(), port.clone()),
                    // These fixtures choose alias-based data streams, independent of UUIDs.
                    stream: stream(&format!("{alias}/{port}")),
                });
            }
        }
    }
    factory.create_component_with_inputs(id, configuration, inputs)
}

fn component(kind: &str, id: &str, config: Value) -> Result<PluginComponentProxy> {
    let plugin = plugin(kind)?;
    network_component(
        plugin
            .factories()
            .iter()
            .find(|factory| factory.metadata().implementation.name.as_ref() == kind)
            .context("factory")?,
        ComponentId::try_new(id)?,
        config,
    )
}

#[test]
fn configuration_descriptions_match_the_loaded_network_components() -> Result<()> {
    for kind in [
        drasi_source_http::HTTP_KIND,
        drasi_source_grpc::GRPC_KIND,
        drasi_reaction_http::HTTP_KIND,
        drasi_reaction_grpc::GRPC_KIND,
        drasi_reaction_sse::SSE_KIND,
    ] {
        let plugin = plugin(kind)?;
        let factory = &plugin.factories()[0];
        let details = factory
            .configuration_details()
            .context("missing configuration descriptions")?;
        assert_eq!(
            details.fields.len(),
            factory.metadata().configuration.fields.len(),
            "{kind}"
        );
        let schema = factory.configuration_schema();
        if kind == drasi_source_http::HTTP_KIND || kind == drasi_source_grpc::GRPC_KIND {
            assert_eq!(schema["properties"]["timeoutMs"]["default"], 60000);
            assert_eq!(schema["properties"]["port"]["maximum"], 65535);
            let adaptive = factory.specification(
                ComponentId::try_new("28e5dd97-73d7-560f-825e-f9e6ee799a3f")?,
                json!({"stream":"metadata/out","adaptive":{}}),
            );
            assert_eq!(schema["properties"]["host"]["default"], "127.0.0.1");
            for secret in ["authToken", "authTokenSecondary", "tlsPrivateKeyPem"] {
                assert!(
                    factory.metadata().configuration.fields[secret].secret,
                    "{kind} {secret} must be a secret field"
                );
            }
            if kind == drasi_source_grpc::GRPC_KIND {
                assert!(schema["properties"].get("adaptive").is_none());
                assert!(adaptive.is_err(), "gRPC has no adaptive ingress option");
            } else {
                assert_eq!(schema["properties"]["adaptive"]["type"], "object");
                assert!(adaptive.is_ok());
            }
        }
        if kind == drasi_reaction_grpc::GRPC_KIND {
            assert_eq!(schema["properties"]["maxBatchSize"]["minimum"], 1);
            assert_eq!(schema["properties"]["maxBatchSize"]["maximum"], 65536);
            assert_ne!(
                schema["properties"]["batchFlushTimeoutMs"]["deprecated"],
                true
            );
            assert!(schema["properties"].get("maxRetries").is_none());
            assert!(factory
                .specification(
                    ComponentId::try_new("28e5dd97-73d7-560f-825e-f9e6ee799a3f")?,
                    json!({"outputs":{"q":{"component":RESULT_QUERY_ID,"port":"out"}},"maxBatchSize":2})
                )
                .is_ok());
        }
        if kind == drasi_reaction_sse::SSE_KIND {
            assert_eq!(
                schema["properties"]["heartbeatIntervalMs"]["default"],
                30000
            );
            assert_eq!(
                schema["properties"]["broadcastCapacity"]["maximum"],
                1048576
            );
        }
    }
    Ok(())
}
fn stream(name: &str) -> StreamId {
    StreamId::try_new(name).expect("stream")
}
fn http_event(value: i64) -> Value {
    json!({"operation":"insert","timestamp":1234567890000u64,"element":{
        "type":"node","id":format!("row-{value}"),"labels":["Room"],"properties":{"value":value}
    }})
}
fn proto_event(value: i64) -> source::SourceChange {
    proto_event_for(
        &ComponentId::try_new(NETWORK_SOURCE_ID).expect("network source UUID"),
        value,
    )
}

fn proto_event_for(source_id: &ComponentId, value: i64) -> source::SourceChange {
    source::SourceChange {
        r#type: source::ChangeType::Insert as i32,
        source_id: source_id.to_string(),
        timestamp: None,
        change: Some(source::source_change::Change::Element(source::Element {
            element: Some(source::element::Element::Node(source::Node {
                metadata: Some(source::ElementMetadata {
                    reference: Some(source::ElementReference {
                        namespace: "facilities-db".into(),
                        element_id: format!("row-{value}"),
                    }),
                    labels: vec!["Room".into()],
                    effective_from: 1234567890000,
                }),
                properties: Some(drasi_grpc_common::convert_json_to_proto_struct(
                    &json!({"value":value}),
                )),
            })),
        })),
    }
}
fn source_value(envelope: &ChangeEnvelope) -> Result<i64> {
    let changes = GraphChangeCodec::decode_changes(envelope)?;
    let [SourceChange::Insert {
        element: Element::Node {
            metadata,
            properties,
        },
    }] = changes.as_slice()
    else {
        anyhow::bail!("expected one inserted node per graph envelope");
    };
    assert_eq!(metadata.effective_from, 1234567);
    match properties.get("value") {
        Some(drasi_core::models::ElementValue::Integer(value)) => Ok(*value),
        _ => anyhow::bail!("missing integer value"),
    }
}
async fn next_output(source: &mut PluginComponentProxy) -> Result<OutputEnvelope> {
    let output = tokio::time::timeout(DEADLINE, source.next())
        .await??
        .context("unexpected EOF")?;
    assert_eq!(output.port.as_str(), "out");
    let progress = GraphProducerProgress::from_envelope(&output.envelope)?
        .context("real producer identity")?;
    assert!(!progress.identity().persistent());
    assert_eq!(progress.sequence(), output.envelope.system().sequence());
    Ok(output)
}
async fn next(source: &mut PluginComponentProxy) -> Result<ChangeEnvelope> {
    Ok(next_output(source).await?.envelope)
}

#[tokio::test(flavor = "current_thread")]
async fn http_source_order_batch_backpressure_cancel_and_awaited_stop() -> Result<()> {
    let port = free_port();
    let config = json!({"stream":"facilities-db/out","host":"127.0.0.1","port":port,
        "ingressCapacity":1,"timeoutMs":500,"maxMessageBytes":4096,"maxBatchSize":4});
    let mut source = component(drasi_source_http::HTTP_KIND, NETWORK_SOURCE_ID, config)?;
    let before = source.configuration()?;
    assert!(
        TcpListener::bind(("127.0.0.1", port)).await.is_ok(),
        "factory must not bind"
    );
    source.initialize(&crate::hooks::initialize()).await?;
    source.start(&crate::hooks::start()).await?;
    assert_eq!(source.configuration()?, before);
    let client = drasi_http_common::client::builder()?
        .timeout(DEADLINE)
        .build()?;
    let base = format!("http://127.0.0.1:{port}");
    assert_eq!(
        client.get(format!("{base}/health")).send().await?.status(),
        StatusCode::OK
    );
    let mut occupied = component(
        drasi_source_http::HTTP_KIND,
        "00000000-0000-0000-0000-000000000605",
        before.clone(),
    )?;
    occupied.initialize(&crate::hooks::initialize()).await?;
    assert!(
        occupied.start(&crate::hooks::start()).await.is_err(),
        "bind conflict must reach the host"
    );
    occupied.stop(&crate::hooks::stop()).await?;
    occupied.dispose(&crate::hooks::dispose()).await?;
    let url = format!("{base}/sources/{NETWORK_SOURCE_ID}/events");
    let bad = client
        .post(format!(
            "{base}/sources/00000000-0000-0000-0000-000000000607/events"
        ))
        .json(&http_event(0))
        .send()
        .await?;
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
    let bad = bad.json::<Value>().await?;
    assert_eq!(bad["success"], false);
    assert_eq!(bad["error"], "source ID mismatch");
    assert!(!client
        .post(&url)
        .json(&json!({"operation":"bad"}))
        .send()
        .await?
        .status()
        .is_success());
    assert_eq!(
        client
            .post(&url)
            .body("x".repeat(5000))
            .send()
            .await?
            .status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
    let send = client
        .post(format!("{url}/batch"))
        .json(&json!({"events":[http_event(1),http_event(2),http_event(3),http_event(4)]}))
        .send();
    let receive = async {
        let mut values = Vec::new();
        for sequence in 1..=4 {
            let envelope = next(&mut source).await?;
            assert_eq!(envelope.system().sequence(), sequence);
            values.push(source_value(&envelope)?);
        }
        Result::<_>::Ok(values)
    };
    let (response, received) =
        tokio::time::timeout(DEADLINE, async { tokio::join!(send, receive) }).await?;
    assert_eq!(response?.json::<Value>().await?["events_processed"], 4);
    assert_eq!(received?, [1, 2, 3, 4]);
    assert!(
        tokio::time::timeout(Duration::from_millis(20), source.next())
            .await
            .is_err()
    );
    assert_eq!(
        client
            .post(&url)
            .json(&http_event(5))
            .send()
            .await?
            .json::<Value>()
            .await?["success"],
        true
    );
    let waiting = client.post(&url).json(&http_event(6)).send();
    tokio::pin!(waiting);
    assert!(
        tokio::time::timeout(Duration::from_millis(30), &mut waiting)
            .await
            .is_err(),
        "full ingress must backpressure"
    );
    assert_eq!(
        client.get(format!("{base}/health")).send().await?.status(),
        StatusCode::OK
    );
    assert_eq!(source_value(&next(&mut source).await?)?, 5);
    assert_eq!(waiting.await?.json::<Value>().await?["success"], true);
    assert_eq!(source_value(&next(&mut source).await?)?, 6);

    let invalid_batch = client
        .post(format!("{url}/batch"))
        .json(&json!({
            "events":[http_event(7), {"operation":"delete","id":""}]
        }))
        .send()
        .await?;
    assert_eq!(invalid_batch.status(), StatusCode::BAD_REQUEST);
    assert_eq!(invalid_batch.json::<Value>().await?["events_processed"], 0);
    assert!(
        tokio::time::timeout(Duration::from_millis(20), source.next())
            .await
            .is_err(),
        "prevalidation must reject the entire invalid batch"
    );
    let partial = client
        .post(format!("{url}/batch"))
        .json(&json!({"events":[http_event(7),http_event(8)]}))
        .send()
        .await?;
    assert_eq!(partial.status(), StatusCode::SERVICE_UNAVAILABLE);
    let partial = partial.json::<Value>().await?;
    assert_eq!(partial["success"], false);
    assert_eq!(
        partial["events_processed"], 1,
        "partial admission must report the accepted prefix"
    );
    let admitted = next(&mut source).await?;
    assert_eq!(source_value(&admitted)?, 7);
    assert_eq!(admitted.system().sequence(), 7);
    client
        .post(&url)
        .json(&http_event(8))
        .send()
        .await?
        .error_for_status()?;
    let rejected = client.post(&url).json(&http_event(9)).send().await?;
    assert_eq!(rejected.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        rejected.json::<Value>().await?["events_processed"],
        0,
        "timeout cannot claim acceptance"
    );
    let blocked = client.post(&url).json(&http_event(10)).send();
    tokio::pin!(blocked);
    assert!(
        tokio::time::timeout(Duration::from_millis(20), &mut blocked)
            .await
            .is_err()
    );
    let (stop, response) = {
        let stop_ctx = crate::hooks::stop();
        tokio::time::timeout(DEADLINE, async {
            tokio::join!(source.stop(&stop_ctx), blocked)
        })
        .await?
    };
    stop?;
    assert_eq!(response?.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(source.next().await.is_err());
    source.dispose(&crate::hooks::dispose()).await?;
    let rebound = TcpListener::bind(("127.0.0.1", port)).await?;
    drop(rebound);
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn grpc_source_unary_stream_cumulative_accounting_and_stop_own_open_streams() -> Result<()> {
    let port = free_port();
    let mut source = component(
        drasi_source_grpc::GRPC_KIND,
        NETWORK_SOURCE_ID,
        json!({
            "stream":"facilities-db/out","host":"127.0.0.1","port":port,"ingressCapacity":2,"timeoutMs":1000,"maxMessageBytes":1024
        }),
    )?;
    source.initialize(&crate::hooks::initialize()).await?;
    source.start(&crate::hooks::start()).await?;
    let mut client = source::source_service_client::SourceServiceClient::connect(format!(
        "http://127.0.0.1:{port}"
    ))
    .await?;
    assert_eq!(
        client.health_check(()).await?.into_inner().status,
        source::health_check_response::Status::Healthy as i32
    );
    let error = client
        .request_bootstrap(source::BootstrapRequest {
            query_id: RESULT_QUERY_ID.into(),
            node_labels: vec![],
            relation_labels: vec![],
        })
        .await
        .err()
        .context("bootstrap must fail")?;
    assert_eq!(error.code(), tonic::Code::Unimplemented);
    let invalid = client
        .submit_event(source::SubmitEventRequest { event: None })
        .await?
        .into_inner();
    assert!(!invalid.success && !invalid.error.is_empty());
    let mut wrong = proto_event(0);
    wrong.source_id = "00000000-0000-0000-0000-000000000607".into();
    assert!(
        !client
            .submit_event(source::SubmitEventRequest { event: Some(wrong) })
            .await?
            .into_inner()
            .success
    );
    assert!(
        client
            .submit_event(source::SubmitEventRequest {
                event: Some(proto_event(0))
            })
            .await?
            .into_inner()
            .success
    );
    assert_eq!(source_value(&next(&mut source).await?)?, 0);
    let producer = async {
        let mut response = client
            .stream_events(tokio_stream::iter((1..=150).map(proto_event)))
            .await?
            .into_inner();
        let mut total = 0;
        while let Some(response) = response.message().await? {
            assert!(response.success, "{}", response.error);
            assert_eq!(response.events_processed, total + 1);
            total = response.events_processed;
        }
        Result::<_>::Ok(total)
    };
    let subscriber = async {
        for value in 1..=150 {
            let envelope = next(&mut source).await?;
            assert_eq!(source_value(&envelope)?, value);
            assert_eq!(envelope.system().sequence(), value as u64 + 1);
        }
        Result::<()>::Ok(())
    };
    let (count, drained) =
        tokio::time::timeout(DEADLINE, async { tokio::join!(producer, subscriber) }).await?;
    assert_eq!(count?, 150);
    drained?;
    assert!(
        tokio::time::timeout(Duration::from_millis(20), source.next())
            .await
            .is_err()
    );
    let mut invalid = proto_event(152);
    invalid.source_id = "00000000-0000-0000-0000-000000000607".into();
    let mut failed_stream = client
        .stream_events(tokio_stream::iter([proto_event(151), invalid]))
        .await?
        .into_inner();
    let first = failed_stream
        .message()
        .await?
        .context("accepted stream event")?;
    assert!(first.success);
    assert_eq!(first.events_processed, 1);
    let second = failed_stream
        .message()
        .await?
        .context("failed stream event")?;
    assert!(!second.success && !second.error.is_empty());
    assert_eq!(second.events_processed, 1);
    assert!(
        failed_stream.message().await?.is_none(),
        "failure must not be followed by final success"
    );
    assert_eq!(source_value(&next(&mut source).await?)?, 151);
    for value in [152, 153] {
        assert!(
            client
                .submit_event(source::SubmitEventRequest {
                    event: Some(proto_event(value))
                })
                .await?
                .into_inner()
                .success
        );
    }
    {
        let mut health_client = client.clone();
        let pending = client.submit_event(source::SubmitEventRequest {
            event: Some(proto_event(154)),
        });
        tokio::pin!(pending);
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut pending)
                .await
                .is_err(),
            "full gRPC ingress must backpressure unary admission"
        );
        assert_eq!(
            health_client.health_check(()).await?.into_inner().status,
            source::health_check_response::Status::Healthy as i32
        );
        assert_eq!(source_value(&next(&mut source).await?)?, 152);
        assert!(pending.await?.into_inner().success);
    }
    assert_eq!(source_value(&next(&mut source).await?)?, 153);
    assert_eq!(source_value(&next(&mut source).await?)?, 154);
    let mut oversized = proto_event(151);
    oversized.source_id = "x".repeat(2000);
    assert_eq!(
        client
            .submit_event(source::SubmitEventRequest {
                event: Some(oversized)
            })
            .await
            .err()
            .context("size rejection")?
            .code(),
        tonic::Code::OutOfRange
    );
    let (send, receive) = mpsc::channel(1);
    let mut response = client
        .stream_events(tokio_stream::wrappers::ReceiverStream::new(receive))
        .await?
        .into_inner();
    let pending = response.message();
    tokio::pin!(pending);
    assert!(
        tokio::time::timeout(Duration::from_millis(20), &mut pending)
            .await
            .is_err()
    );
    let (stop, message) = {
        let stop_ctx = crate::hooks::stop();
        tokio::time::timeout(DEADLINE, async {
            tokio::join!(source.stop(&stop_ctx), pending)
        })
        .await?
    };
    stop?;
    assert!(message.is_err(), "stopped stream must not report success");
    drop(send);
    drop(client);
    assert!(source.next().await.is_err());
    source.dispose(&crate::hooks::dispose()).await?;
    drop(TcpListener::bind(("127.0.0.1", port)).await?);
    Ok(())
}

fn result_input(sequence: u64) -> Result<InputEnvelope> {
    result_inputs(sequence, &[42])
}

fn result_inputs(sequence: u64, values: &[i64]) -> Result<InputEnvelope> {
    let changes = values
        .iter()
        .enumerate()
        .map(|(index, value)| QueryPartEvaluationContext::Adding {
            after: [("value".into(), VariableValue::Integer((*value).into()))].into(),
            row_signature: index as u64 + 11,
        })
        .collect::<Vec<_>>();
    Ok(InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in")?,
        envelope: stamped(
            QueryChangeCodec::encode_evaluation(
                None,
                &ComponentId::try_new(RESULT_QUERY_ID)?,
                SystemMetadata::new(stream("q/out"), sequence),
                &ResultNodeProjector::try_new("test/plugin-network-loopback/q/out", None)?,
                &changes,
                QueryOutputMetadata {
                    query_id: drasi_core_types::ComponentId::try_new(RESULT_QUERY_ID)
                        .expect("fixture UUID"),
                    input_origin: Some(drasi_contracts::QueryInputOrigin::Source(
                        drasi_core_types::ComponentId::try_new(
                            "5c3e49cc-32f8-5b75-888d-30b75b572221",
                        )
                        .expect("fixture UUID"),
                    )),
                    timestamp: chrono::DateTime::from_timestamp(1_700_000_000, 123)
                        .context("timestamp")?,
                    metadata: HashMap::from([("source".into(), json!(RESULT_SOURCE_ID))]),
                    profiling: None,
                },
            )?
            .context("output")?,
            RESULT_QUERY_ID,
        )?,
    })
}

struct ReceiverState {
    http: Mutex<Vec<(HeaderMap, Value)>>,
    grpc: Mutex<
        Vec<(
            tonic::metadata::MetadataMap,
            reaction::ProcessChangesRequest,
        )>,
    >,
    failures: AtomicUsize,
    delay: AtomicUsize,
    entered: Notify,
    cancel: CancellationToken,
}
impl ReceiverState {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            http: Mutex::new(Vec::new()),
            grpc: Mutex::new(Vec::new()),
            failures: AtomicUsize::new(0),
            delay: AtomicUsize::new(0),
            entered: Notify::new(),
            cancel: CancellationToken::new(),
        })
    }
    fn fail(&self) -> bool {
        self.failures
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |value| {
                value.checked_sub(1)
            })
            .is_ok()
    }
    async fn wait(&self) {
        self.entered.notify_one();
        if self.delay.load(Ordering::Acquire) > 0 {
            tokio::select! {
                _ = self.cancel.cancelled() => {},
                _ = tokio::time::sleep(Duration::from_secs(60)) => {},
            }
        }
    }
}
struct ReceiverServer {
    address: SocketAddr,
    state: Arc<ReceiverState>,
    task: Option<JoinHandle<Result<()>>>,
}
impl Drop for ReceiverServer {
    fn drop(&mut self) {
        self.state.cancel.cancel();
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}
impl ReceiverServer {
    async fn stop(&mut self) -> Result<()> {
        self.state.cancel.cancel();
        if let Some(task) = &mut self.task {
            tokio::time::timeout(DEADLINE, task).await???;
        }
        self.task = None;
        Ok(())
    }
}
async fn receive_http(
    State(state): State<Arc<ReceiverState>>,
    headers: HeaderMap,
    Json(value): Json<Value>,
) -> (StatusCode, Json<Value>) {
    state
        .http
        .lock()
        .expect("HTTP capture")
        .push((headers, value));
    state.wait().await;
    (
        if state.fail() {
            StatusCode::SERVICE_UNAVAILABLE
        } else {
            StatusCode::OK
        },
        Json(json!({"ok":true})),
    )
}
async fn http_receiver() -> Result<ReceiverServer> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let state = ReceiverState::new();
    let router = Router::new()
        .route("/reaction", post(receive_http))
        .with_state(state.clone());
    let cancel = state.cancel.clone();
    let task = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(cancel.cancelled_owned())
            .await?;
        Ok(())
    });
    Ok(ReceiverServer {
        address,
        state,
        task: Some(task),
    })
}
struct ReactionReceiver(Arc<ReceiverState>);
#[tonic::async_trait]
impl reaction::change_service_server::ChangeService for ReactionReceiver {
    async fn process_changes(
        &self,
        request: tonic::Request<reaction::ProcessChangesRequest>,
    ) -> std::result::Result<tonic::Response<reaction::ProcessResultsResponse>, tonic::Status> {
        let items_processed = request
            .get_ref()
            .changes
            .as_ref()
            .map_or(0, |batch| batch.changes.len());
        let headers = request.metadata().clone();
        self.0
            .grpc
            .lock()
            .expect("gRPC capture")
            .push((headers, request.into_inner()));
        self.0.wait().await;
        // A deliberate failure is transient (UNAVAILABLE), which the reaction
        // retries; `success: false` is a permanent rejection it does not retry.
        if self.0.fail() {
            return Err(tonic::Status::unavailable("deliberate receiver failure"));
        }
        Ok(tonic::Response::new(reaction::ProcessResultsResponse {
            success: true,
            message: String::new(),
            error: String::new(),
            items_processed: items_processed
                .try_into()
                .map_err(|_| tonic::Status::out_of_range("too many result items"))?,
        }))
    }
}
async fn grpc_receiver() -> Result<ReceiverServer> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let state = ReceiverState::new();
    let cancel = state.cancel.clone();
    let server =
        reaction::change_service_server::ChangeServiceServer::new(ReactionReceiver(state.clone()));
    let task = tokio::spawn(async move {
        tonic::transport::Server::builder()
            .add_service(server)
            .serve_with_incoming_shutdown(
                tokio_stream::wrappers::TcpListenerStream::new(listener),
                cancel.cancelled_owned(),
            )
            .await?;
        Ok(())
    });
    Ok(ReceiverServer {
        address,
        state,
        task: Some(task),
    })
}

#[tokio::test(flavor = "current_thread")]
async fn http_reaction_awaits_delivery_retries_exact_body_and_reports_explicit_skip() -> Result<()>
{
    let mut receiver = http_receiver().await?;
    let base = json!({"outputs":{"q":{"component":RESULT_QUERY_ID,"port":"out"}},"url":format!("http://{}/reaction", receiver.address),"timeoutMs":1000});
    let mut reaction = component(
        drasi_reaction_http::HTTP_KIND,
        NETWORK_REACTION_ID,
        base.clone(),
    )?;
    assert!(reaction.handle(result_input(1)?).await.is_err());
    reaction.initialize(&crate::hooks::initialize()).await?;
    reaction.start(&crate::hooks::start()).await?;
    let transient = |error: &anyhow::Error| {
        matches!(
            drasi_contracts::delivery_failure_class(error),
            Some(drasi_contracts::DeliveryFailureClass::Transient { .. })
        )
    };
    // One attempt per delivery: the graph retries the same input.
    receiver.state.failures.store(1, Ordering::Release);
    let error = reaction.handle(result_input(1)?).await.unwrap_err();
    assert!(transient(&error), "{error:#}");
    reaction.handle(result_input(1)?).await?;
    {
        let delivered = receiver.state.http.lock().expect("capture");
        assert_eq!(delivered.len(), 2);
        assert_eq!(
            delivered[0].1, delivered[1].1,
            "retry preserves logical delivery"
        );
        assert_eq!(delivered[0].0["x-drasi-component"], RESULT_QUERY_ID);
        assert_eq!(delivered[0].0["x-drasi-port"], "out");
        assert_eq!(delivered[0].0["content-type"], "application/json");
        assert_eq!(
            delivered[0].1,
            json!({"operation":"ADD","output":{"alias":"q","component":RESULT_QUERY_ID,"port":"out"},"sequence":1,
            "timestamp":"2023-11-14T22:13:20.000000123+00:00","after":{"value":42},
            "identity":{"namespace":"test/plugin-network-loopback/q/out","id":"000000000000000b"},
            "element":{"kind":"node","labels":["Result"]},
            "effectiveFrom":1_700_000_000_000u64})
        );
    }
    receiver.state.failures.store(10, Ordering::Release);
    let error = reaction.handle(result_input(2)?).await.unwrap_err();
    assert!(transient(&error), "an outage is transient: {error:#}");
    reaction.stop(&crate::hooks::stop()).await?;
    // `skip` applies only to permanent failures: an outage is never skipped.
    let mut config = base;
    config["onPermanentFailure"] = json!("skip");
    let mut skip = component(
        drasi_reaction_http::HTTP_KIND,
        "00000000-0000-0000-0000-000000000604",
        config,
    )?;
    skip.initialize(&crate::hooks::initialize()).await?;
    skip.start(&crate::hooks::start()).await?;
    let error = skip.handle(result_input(3)?).await.unwrap_err();
    assert!(transient(&error), "{error:#}");
    skip.stop(&crate::hooks::stop()).await?;
    skip.dispose(&crate::hooks::dispose()).await?;
    receiver.state.failures.store(0, Ordering::Release);
    receiver.state.delay.store(1, Ordering::Release);
    reaction.start(&crate::hooks::start()).await?;
    assert!(
        tokio::time::timeout(Duration::from_millis(50), reaction.handle(result_input(4)?))
            .await
            .is_err(),
        "pending delivery cannot be early Handled success"
    );
    reaction.stop(&crate::hooks::stop()).await?;
    assert!(reaction.handle(result_input(5)?).await.is_err());
    reaction.dispose(&crate::hooks::dispose()).await?;
    receiver.stop().await?;
    Ok(())
}

/// Standard graph changes straight from a source: no query, projection or
/// annotation exists anywhere on this envelope.
fn source_graph_input(sequence: u64) -> Result<InputEnvelope> {
    use drasi_core::models::{ElementMetadata, ElementPropertyMap, ElementReference, ElementValue};
    let metadata = ElementMetadata {
        reference: ElementReference::new("facilities-db", "room-1"),
        labels: Arc::from([Arc::<str>::from("Room")]),
        effective_from: 1_700_000_000_000,
    };
    let element = |name: &str| {
        let mut properties = ElementPropertyMap::new();
        properties.insert("name", ElementValue::String(name.into()));
        Element::Node {
            metadata: metadata.clone(),
            properties,
        }
    };
    let envelope = GraphChangeCodec::encode_changes(
        &[
            SourceChange::Insert {
                element: element("one"),
            },
            SourceChange::Update {
                element: element("two"),
                removed_properties: ["colour".to_owned()].into(),
            },
            SourceChange::Delete { metadata },
        ],
        stream("facilities-db/out"),
        sequence,
        chrono::DateTime::from_timestamp(1_700_000_000, 0),
    )?;
    anyhow::ensure!(
        !QueryChangeCodec::is_query_output(&envelope),
        "a source envelope has no query annotation"
    );
    Ok(InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in")?,
        envelope: stamped(envelope, NETWORK_SOURCE_ID)?,
    })
}

#[tokio::test(flavor = "current_thread")]
async fn http_and_grpc_reactions_accept_source_graph_changes_without_query_metadata() -> Result<()>
{
    let mut http = http_receiver().await?;
    let mut reaction = component(
        drasi_reaction_http::HTTP_KIND,
        NETWORK_REACTION_ID,
        json!({"outputs":{"facilities-db":{"component":NETWORK_SOURCE_ID,"port":"out"}},"url":format!("http://{}/reaction", http.address),
            "timeoutMs":1000}),
    )?;
    reaction.initialize(&crate::hooks::initialize()).await?;
    reaction.start(&crate::hooks::start()).await?;
    reaction.handle(source_graph_input(7)?).await?;
    {
        let delivered = http.state.http.lock().expect("capture");
        assert_eq!(delivered.len(), 3, "one request per ordered change");
        assert_eq!(delivered[0].0["x-drasi-component"], NETWORK_SOURCE_ID);
        assert_eq!(delivered[0].0["x-drasi-port"], "out");
        let operations: Vec<_> = delivered
            .iter()
            .map(|(_, body)| body["operation"].clone())
            .collect();
        assert_eq!(operations, [json!("ADD"), json!("PATCH"), json!("DELETE")]);
        assert_eq!(delivered[0].1["after"], json!({"name":"one"}));
        assert_eq!(
            delivered[0].1["output"],
            json!({"alias":"facilities-db","component":NETWORK_SOURCE_ID,"port":"out"})
        );
        assert_eq!(delivered[0].1["sequence"], 7);
        assert!(delivered
            .iter()
            .all(|(_, body)| body.get("queryId").is_none()
                && body.get("producer").is_none()
                && body.get("metadata").is_none()
                && body.get("rowSignature").is_none()));
        assert_eq!(delivered[1].1["after"], json!({"name":"two"}));
        assert_eq!(delivered[1].1["removedProperties"], json!(["colour"]));
        assert!(delivered[1].1.get("before").is_none());
        // An identity-only delete carries neither image.
        assert!(delivered[2].1.get("before").is_none() && delivered[2].1.get("after").is_none());
        for (_, body) in delivered.iter() {
            assert_eq!(
                body["identity"],
                json!({"namespace":"facilities-db","id":"room-1"})
            );
            assert_eq!(body["element"]["labels"], json!(["Room"]));
        }
    }
    // A scheduling control is not data and fails instead of being dropped.
    let due = InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in")?,
        envelope: GraphChangeCodec::encode_futures_due(
            stream("facilities-db/out"),
            8,
            chrono::Utc::now(),
        )?,
    };
    assert!(reaction.handle(due).await.is_err());
    reaction.stop(&crate::hooks::stop()).await?;
    reaction.dispose(&crate::hooks::dispose()).await?;
    http.stop().await?;

    let mut grpc = grpc_receiver().await?;
    let mut reaction = component(
        drasi_reaction_grpc::GRPC_KIND,
        NETWORK_REACTION_ID,
        json!({"outputs":{"facilities-db":{"component":NETWORK_SOURCE_ID,"port":"out"}},"endpoint":format!("grpc://{}", grpc.address),
            "timeoutMs":1000,"connectTimeoutMs":1000}),
    )?;
    reaction.initialize(&crate::hooks::initialize()).await?;
    reaction.start(&crate::hooks::start()).await?;
    reaction.handle(source_graph_input(7)?).await?;
    {
        let delivered = grpc.state.grpc.lock().expect("capture");
        let items: Vec<_> = delivered
            .iter()
            .flat_map(|(_, request)| request.changes.as_ref().expect("changes").changes.clone())
            .collect();
        assert_eq!(items.len(), 3);
        assert!(delivered.iter().all(|(_, request)| {
            let output = request.changes.as_ref().unwrap().output.as_ref().unwrap();
            (
                output.alias.as_str(),
                output.component.as_str(),
                output.port.as_str(),
            ) == ("facilities-db", NETWORK_SOURCE_ID, "out")
        }));
        let operations: Vec<_> = items.iter().map(|item| item.operation).collect();
        assert_eq!(
            operations,
            [
                reaction::ChangeOperation::Add as i32,
                reaction::ChangeOperation::Patch as i32,
                reaction::ChangeOperation::Delete as i32
            ]
        );
        for item in &items {
            assert_eq!(item.sequence, 7);
            let identity = item.identity.as_ref().unwrap();
            assert_eq!(
                (identity.namespace.as_str(), identity.id.as_str()),
                ("facilities-db", "room-1")
            );
        }
        // A patch states what it sets and what it removes; no before image is known.
        assert!(items[1].before.is_none() && items[1].after.is_some());
        assert_eq!(items[1].removed_properties, ["colour"]);
        assert!(items[0].removed_properties.is_empty());
        // An identity-only delete carries neither image.
        assert!(items[2].before.is_none() && items[2].after.is_none());
    }
    reaction.stop(&crate::hooks::stop()).await?;
    reaction.dispose(&crate::hooks::dispose()).await?;
    grpc.stop().await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn grpc_reaction_delivers_item_metadata_headers_retries_and_never_early_success() -> Result<()>
{
    let mut receiver = grpc_receiver().await?;
    let config = json!({"outputs":{"q":{"component":RESULT_QUERY_ID,"port":"out"}},"endpoint":format!("grpc://{}", receiver.address),
        "timeoutMs":1000,"connectTimeoutMs":1000,
        "metadata":{"x-custom":"custom"}});
    let mut reaction = component(drasi_reaction_grpc::GRPC_KIND, NETWORK_REACTION_ID, config)?;
    reaction.initialize(&crate::hooks::initialize()).await?;
    reaction.start(&crate::hooks::start()).await?;
    // One attempt per delivery: the graph retries the same input.
    receiver.state.failures.store(1, Ordering::Release);
    assert!(reaction.handle(result_input(1)?).await.is_err());
    reaction.handle(result_input(1)?).await?;
    {
        let delivered = receiver.state.grpc.lock().expect("capture");
        assert_eq!(delivered.len(), 2);
        assert_eq!(delivered[0].1, delivered[1].1);
        let (headers, request) = &delivered[0];
        for (name, expected) in [
            ("x-drasi-component", RESULT_QUERY_ID),
            ("x-drasi-port", "out"),
        ] {
            assert_eq!(
                headers.get(name).context("identity header")?.to_str()?,
                expected
            );
        }
        assert_eq!(
            headers.get("x-custom").context("custom header")?.to_str()?,
            "custom"
        );
        assert_eq!(request.metadata["x-custom"], "custom");
        let output = request.changes.as_ref().context("changes")?;
        let identity = output.output.as_ref().context("output identity")?;
        assert_eq!(
            (
                identity.alias.as_str(),
                identity.component.as_str(),
                identity.port.as_str()
            ),
            ("q", RESULT_QUERY_ID, "out")
        );
        assert_eq!(output.changes.len(), 1);
        let item = &output.changes[0];
        assert_eq!(item.operation, reaction::ChangeOperation::Add as i32);
        assert_eq!(item.sequence, 1);
        assert_eq!(item.timestamp, output.timestamp);
        assert_eq!(item.identity.as_ref().unwrap().id, "000000000000000b");
        assert!(item.payload.is_some() && item.after.is_some() && item.before.is_none());
    }
    receiver.state.failures.store(10, Ordering::Release);
    assert!(reaction.handle(result_input(2)?).await.is_err());
    receiver.state.failures.store(0, Ordering::Release);
    receiver.state.delay.store(1, Ordering::Release);
    assert!(
        tokio::time::timeout(Duration::from_millis(50), reaction.handle(result_input(3)?))
            .await
            .is_err()
    );
    reaction.stop(&crate::hooks::stop()).await?;
    assert!(reaction.handle(result_input(4)?).await.is_err());
    reaction.dispose(&crate::hooks::dispose()).await?;
    receiver.stop().await?;
    let mut failed = component(
        drasi_reaction_grpc::GRPC_KIND,
        "00000000-0000-0000-0000-000000000606",
        json!({
            "outputs":{"q":{"component":RESULT_QUERY_ID,"port":"out"}},"endpoint":format!("grpc://127.0.0.1:{}", free_port()),
            "requireConnectedAtStart":true,"connectTimeoutMs":50,"timeoutMs":50
        }),
    )?;
    failed.initialize(&crate::hooks::initialize()).await?;
    assert!(
        failed.start(&crate::hooks::start()).await.is_err(),
        "a required connection that fails must fail start"
    );
    failed.stop(&crate::hooks::stop()).await?;
    failed.dispose(&crate::hooks::dispose()).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn both_network_paths_use_one_host_query_evaluation_per_input() -> Result<()> {
    for grpc in [false, true] {
        let mut receiver = if grpc {
            grpc_receiver().await?
        } else {
            http_receiver().await?
        };
        let port = free_port();
        let source_plugin = plugin(if grpc {
            drasi_source_grpc::GRPC_KIND
        } else {
            drasi_source_http::HTTP_KIND
        })?;
        let reaction_plugin = plugin(if grpc {
            drasi_reaction_grpc::GRPC_KIND
        } else {
            drasi_reaction_http::HTTP_KIND
        })?;
        let source_factory = source_plugin
            .factories()
            .iter()
            .find(|factory| {
                factory.metadata().implementation.name.as_ref()
                    == if grpc {
                        drasi_source_grpc::GRPC_KIND
                    } else {
                        drasi_source_http::HTTP_KIND
                    }
            })
            .context("source factory")?
            .clone();
        let reaction_factory = reaction_plugin
            .factories()
            .iter()
            .find(|factory| {
                factory.metadata().implementation.name.as_ref()
                    == if grpc {
                        drasi_reaction_grpc::GRPC_KIND
                    } else {
                        drasi_reaction_http::HTTP_KIND
                    }
            })
            .context("reaction factory")?
            .clone();
        let reaction_config = if grpc {
            json!({"outputs":{"q":{"component":RESULT_QUERY_ID,"port":"out"}},"endpoint":format!("grpc://{}", receiver.address)})
        } else {
            json!({"outputs":{"q":{"component":RESULT_QUERY_ID,"port":"out"}},"url":format!("http://{}/reaction",receiver.address)})
        };
        let indexes = ResourceId::try_new("memory-indexes")?;
        let mut spec = query_factory().specification_from_config(
            ComponentId::try_new(RESULT_QUERY_ID)?,
            json!({
                "query": "MATCH (r:Room) RETURN r.value AS value", "stream": "q/out",
                "outboxCapacity": 32,
                "inputs": [{"component": NETWORK_SOURCE_ID, "port": "out"}],
            })
            .into(),
        )?;
        spec.dependencies
            .insert("indexes".into(), vec![indexes.clone()]);
        let endpoint = |id: &str, port: &str| -> Result<Endpoint> {
            Ok(Endpoint::new(
                ComponentId::try_new(id)?,
                PortId::try_new(port)?,
            ))
        };
        let live = EdgeDefinition::new(
            endpoint(NETWORK_SOURCE_ID, "out")?,
            endpoint(RESULT_QUERY_ID, "in")?,
        );
        let mut graph = Graph::builder("network-evaluator")
            .declare_resource(ResourceSpecification {
                id: indexes.clone(),
                purpose: ResourcePurpose::StateStore,
                ownership: ResourceOwnership::Borrowed,
                binding: "memory".into(),
            })?
            .provide_resource(
                indexes,
                drasi_lib::graph::QueryStateStoreResource::handle(
                    ResourcePurpose::StateStore,
                    Arc::new(InMemoryStateStore),
                ),
            )?
            .component(
                drasi_lib::graph::ComponentName::try_new("facilities-db")?,
                source_factory.specification(
                    ComponentId::try_new(NETWORK_SOURCE_ID)?,
                    json!({
                        "stream":"facilities-db","host":"127.0.0.1","port":port,"timeoutMs":1000
                    }),
                )?,
                source_factory,
            )
            .component(
                drasi_lib::graph::ComponentName::try_new("fixture-component-1")
                    .expect("fixture component name"),
                spec,
                query_factory(),
            )
            .component(
                drasi_lib::graph::ComponentName::try_new("reaction")?,
                reaction_factory
                    .specification(ComponentId::try_new(NETWORK_REACTION_ID)?, reaction_config)?,
                reaction_factory,
            )
            .connect(live.clone(), Box::new(BoundedPipeConfig { capacity: 1 }))
            .relationship_policy(live, RelationshipPolicy::live_only())
            .connect(
                EdgeDefinition::new(
                    endpoint(RESULT_QUERY_ID, "out")?,
                    endpoint(NETWORK_REACTION_ID, "in")?,
                ),
                Box::new(BoundedPipeConfig { capacity: 1 }),
            )
            .bind_stream(endpoint(NETWORK_SOURCE_ID, "out")?, stream("facilities-db"))
            .bind_stream(endpoint(RESULT_QUERY_ID, "out")?, stream("q/out"))
            .build()?;
        let run = graph.start()?;
        let control = run.control();
        let drive = async {
            let result = async {
                assert_eq!(
                    control.startup_report().await?.summary,
                    OperationSummary::Completed
                );
                let http = drasi_http_common::client::builder()?.build()?;
                let mut grpc_client = if grpc {
                    Some(
                        source::source_service_client::SourceServiceClient::connect(format!(
                            "http://127.0.0.1:{port}"
                        ))
                        .await?,
                    )
                } else {
                    None
                };
                for value in 1..=10 {
                    if let Some(client) = &mut grpc_client {
                        assert!(
                            client
                                .submit_event(source::SubmitEventRequest {
                                    event: Some(proto_event(value))
                                })
                                .await?
                                .into_inner()
                                .success
                        );
                    } else {
                        http.post(format!(
                            "http://127.0.0.1:{port}/sources/{NETWORK_SOURCE_ID}/events"
                        ))
                        .json(&http_event(value))
                        .send()
                        .await?
                        .error_for_status()?;
                    }
                }
                loop {
                    let arrived = receiver.state.entered.notified();
                    let count = if grpc {
                        receiver.state.grpc.lock().unwrap().len()
                    } else {
                        receiver.state.http.lock().unwrap().len()
                    };
                    if count == 10 {
                        break;
                    }
                    arrived.await;
                }
                Result::<()>::Ok(())
            }
            .await;
            control.cancel();
            result
        };
        let (run, driven) =
            tokio::time::timeout(DEADLINE, async { tokio::join!(run, drive) }).await?;
        driven?;
        assert!(matches!(run, Err(GraphError::Cancelled)));
        if grpc {
            let values = receiver.state.grpc.lock().unwrap();
            assert_eq!(values.len(), 10);
            for (index, (_, request)) in values.iter().enumerate() {
                let item = &request.changes.as_ref().context("changes")?.changes[0];
                assert_eq!(item.sequence, index as u64 + 1);
                // Query output carries no query annotations: the change states its
                // operation and the result node's canonical identity.
                assert_eq!(item.operation, reaction::ChangeOperation::Add as i32);
                assert_eq!(item.element.as_ref().unwrap().labels, ["Result"]);
                assert_eq!(
                    item.after,
                    Some(drasi_grpc_common::convert_json_to_proto_struct(
                        &json!({"value":index+1})
                    ))
                );
            }
        } else {
            let values = receiver.state.http.lock().unwrap();
            assert_eq!(values.len(), 10);
            for (index, (_, item)) in values.iter().enumerate() {
                assert_eq!(item["sequence"], index as u64 + 1);
                assert_eq!(item["after"], json!({"value":index+1}));
                assert_eq!(item["operation"], "ADD");
                assert_eq!(item["element"]["kind"], "node");
                assert_eq!(item["element"]["labels"], json!(["Result"]));
                assert!(item.get("queryId").is_none() && item.get("metadata").is_none());
            }
        }
        graph.shutdown().await?;
        receiver.stop().await?;
    }
    Ok(())
}
