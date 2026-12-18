// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{
    ComponentId, InputBinding, InputEnvelope, OutputEndpoint, PortId, StreamId,
};
use drasi_plugin_sdk::lifecycle::{
    CancellationToken, FailureKind, OperationScope, StartContext, StopMode, UpdateBoundary,
};
use drasi_plugin_sdk::testing::network::{free_port, self_signed, TestCa, Usage};
use drasi_plugin_sdk::testing::{
    contexts, create_reaction, update_request, ReactionConformance, ReactionProbe,
};
use drasi_plugin_sdk::types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use drasi_plugin_sdk::PluginReaction;
use proto::reaction::{
    self, change_service_server::ChangeService, change_service_server::ChangeServiceServer,
};
use serde_json::{json, Value};
use std::{
    net::SocketAddr,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::Notify;
use tonic::{
    metadata::MetadataMap,
    transport::{Certificate, Identity, ServerTlsConfig},
    Code,
};

const ID: &str = "8f0c2d1e-3b4a-4c5d-9e6f-7a8b9c0d1e2f";
const Q: &str = "1b2c3d4e-5f60-4a7b-8c9d-0e1f2a3b4c5d";

// ----- receiver -------------------------------------------------------------

#[derive(Default)]
struct State {
    requests: Mutex<Vec<(MetadataMap, reaction::ProcessChangesRequest)>>,
    /// Successfully acknowledged requests.
    delivered: AtomicUsize,
    /// Fail the next `failures` calls with `code`; `usize::MAX` fails all.
    failure: Mutex<Option<(Code, usize)>>,
    /// `grpc-retry-pushback-ms` sent with an injected failure; 0 sends none.
    pushback_ms: AtomicU64,
    partial: AtomicBool,
    reject: AtomicBool,
    stall: AtomicBool,
    changed: Notify,
}

impl State {
    fn fail(&self, code: Code, times: usize) {
        *self.failure.lock().expect("lock") = Some((code, times));
    }
    fn heal(&self) {
        *self.failure.lock().expect("lock") = None;
    }
    fn calls(&self) -> usize {
        self.requests.lock().expect("lock").len()
    }
    fn header(&self, index: usize, name: &str) -> Option<String> {
        self.requests.lock().expect("lock")[index]
            .0
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    }
    fn request(&self, index: usize) -> reaction::ProcessChangesRequest {
        self.requests.lock().expect("lock")[index].1.clone()
    }
}

struct Recorder(Arc<State>);

#[tonic::async_trait]
impl ChangeService for Recorder {
    async fn process_changes(
        &self,
        request: tonic::Request<reaction::ProcessChangesRequest>,
    ) -> std::result::Result<tonic::Response<reaction::ProcessResultsResponse>, tonic::Status> {
        let count = request
            .get_ref()
            .changes
            .as_ref()
            .map_or(0, |batch| batch.changes.len());
        self.0
            .requests
            .lock()
            .expect("lock")
            .push((request.metadata().clone(), request.into_inner()));
        self.0.changed.notify_waiters();
        if self.0.stall.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
        {
            let mut failure = self.0.failure.lock().expect("lock");
            if let Some((code, remaining)) = failure.as_mut() {
                let code = *code;
                if *remaining != usize::MAX {
                    *remaining -= 1;
                }
                if *remaining == 0 {
                    *failure = None;
                }
                let mut metadata = MetadataMap::new();
                let pushback = self.0.pushback_ms.load(Ordering::SeqCst);
                if pushback > 0 {
                    metadata.insert(
                        "grpc-retry-pushback-ms",
                        pushback.to_string().parse().expect("ascii"),
                    );
                }
                return Err(tonic::Status::with_metadata(
                    code,
                    "injected failure",
                    metadata,
                ));
            }
        }
        if self.0.reject.load(Ordering::SeqCst) {
            return Ok(tonic::Response::new(reaction::ProcessResultsResponse {
                success: false,
                message: String::new(),
                error: "rejected by receiver".into(),
                items_processed: 0,
            }));
        }
        let processed = if self.0.partial.load(Ordering::SeqCst) {
            count.saturating_sub(1)
        } else {
            self.0.delivered.fetch_add(1, Ordering::SeqCst);
            count
        };
        self.0.changed.notify_waiters();
        Ok(tonic::Response::new(reaction::ProcessResultsResponse {
            success: true,
            message: String::new(),
            error: String::new(),
            items_processed: processed as u32,
        }))
    }
}

struct Receiver {
    address: SocketAddr,
    state: Arc<State>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Receiver {
    async fn start(address: &str, tls: Option<ServerTlsConfig>) -> Result<Self> {
        Self::with_state(address, tls, Arc::default()).await
    }

    async fn with_state(
        address: &str,
        tls: Option<ServerTlsConfig>,
        state: Arc<State>,
    ) -> Result<Self> {
        let listener = tokio::net::TcpListener::bind(address).await?;
        let address = listener.local_addr()?;
        let mut builder = tonic::transport::Server::builder();
        if let Some(tls) = tls {
            builder = builder.tls_config(tls)?;
        }
        let router = builder.add_service(
            ChangeServiceServer::new(Recorder(state.clone()))
                .accept_compressed(tonic::codec::CompressionEncoding::Gzip),
        );
        let task = tokio::spawn(async move {
            let _ = router
                .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
                .await;
        });
        Ok(Self {
            address,
            state,
            task,
        })
    }

    fn endpoint(&self) -> String {
        format!("grpc://{}", self.address)
    }
}

// ----- inputs and configuration ----------------------------------------------

fn inputs() -> Vec<InputBinding> {
    vec![InputBinding {
        input_port: PortId::try_new("in").expect("port"),
        output: OutputEndpoint::new(
            ComponentId::try_new(Q).expect("id"),
            PortId::try_new("out").expect("port"),
        ),
        stream: StreamId::try_new("q/out").expect("stream"),
    }]
}

fn room(id: &str, name: &str) -> SourceChange {
    let mut properties = ElementPropertyMap::new();
    properties.insert("name", ElementValue::String(name.into()));
    SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new(Q, id),
                labels: Arc::from([Arc::<str>::from("Room")]),
                effective_from: 1_000,
            },
            properties,
        },
    }
}

/// The incarnation of the query output the tests read: the graph stamps it
/// on every output.
const INCARNATION: u64 = 1_765_000_000_000_000;

fn input_of(sequence: u64, rooms: usize) -> Result<InputEnvelope> {
    let changes: Vec<_> = (0..rooms)
        .map(|n| room(&format!("r{n}"), &format!("room {n}")))
        .collect();
    let mut envelope = drasi_plugin_sdk::contracts::GraphChangeCodec::encode_changes(
        &changes,
        StreamId::try_new("q/out")?,
        sequence,
        chrono::DateTime::from_timestamp(1_700_000_000, 0),
    )?;
    let producer = drasi_plugin_sdk::contracts::GraphProducerIdentity::volatile(
        "instance".into(),
        "graph".into(),
        ComponentId::try_new(Q)?,
        StreamId::try_new("q/out")?,
        INCARNATION,
    )?;
    drasi_plugin_sdk::contracts::GraphProducerProgress::stamp(&mut envelope, &producer, sequence)?;
    Ok(InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in")?,
        envelope,
    })
}

fn input(sequence: u64) -> Result<InputEnvelope> {
    input_of(sequence, 1)
}

fn base(endpoint: &str) -> Value {
    json!({
        "outputs": {"q": {"component": Q, "port": "out"}},
        "endpoint": endpoint,
        "connectTimeoutMs": 2000,
        "timeoutMs": 5000,
    })
}

fn with(mut value: Value, extra: Value) -> Value {
    if let (Some(value), Some(extra)) = (value.as_object_mut(), extra.as_object()) {
        value.extend(extra.clone());
    }
    value
}

fn reaction(configuration: Value) -> Result<Box<dyn PluginReaction>> {
    create_reaction(
        &GrpcReactionFactory,
        &ComponentId::try_new(ID)?,
        configuration,
        &inputs(),
    )
}

async fn started(configuration: Value) -> Result<Box<dyn PluginReaction>> {
    let mut reaction = reaction(configuration)?;
    reaction.initialize(&contexts::initialize()).await?;
    reaction.start(&mut contexts::start()).await?;
    Ok(reaction)
}

struct Probe(Arc<State>);

#[async_trait]
impl ReactionProbe for Probe {
    fn input(&self, sequence: u64) -> Result<InputEnvelope> {
        input(sequence)
    }
    async fn expect_delivered(&self, _configuration: &Value, count: usize) -> Result<()> {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let changed = self.0.changed.notified();
                if self.0.delivered.load(Ordering::SeqCst) >= count {
                    return;
                }
                changed.await;
            }
        })
        .await
        .context("delivery not observed")
    }
    async fn set_available(&self, available: bool) -> Result<bool> {
        if available {
            self.0.heal();
        } else {
            self.0.fail(Code::Unavailable, usize::MAX);
        }
        Ok(true)
    }
}

fn conformance() -> ReactionConformance<'static> {
    ReactionConformance::new(&GrpcReactionFactory, ID, inputs()).expect("conformance")
}

// ----- conformance -------------------------------------------------------------

#[test]
fn metadata_is_valid() -> Result<()> {
    plugin()?;
    let metadata = GrpcReactionFactory.metadata();
    assert!(metadata.capabilities.management && !metadata.capabilities.erases_owned_state);
    let fields = &metadata.configuration.fields;
    assert!(fields["tlsClientPrivateKeyPem"].secret);
    assert!(fields["secretMetadata"]
        .items
        .as_ref()
        .is_some_and(|value| value.secret));
    assert!(!fields["metadata"].secret);
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn lifecycle_conformance_current_thread() -> Result<()> {
    let receiver = Receiver::start("127.0.0.1:0", None).await?;
    conformance()
        .lifecycle(base(&receiver.endpoint()), &Probe(receiver.state.clone()))
        .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lifecycle_conformance_multi_thread() -> Result<()> {
    let receiver = Receiver::start("127.0.0.1:0", None).await?;
    let configuration = with(
        base(&receiver.endpoint()),
        json!({"requireConnectedAtStart": true, "compression": "gzip"}),
    );
    conformance()
        .lifecycle(configuration, &Probe(receiver.state.clone()))
        .await
}

#[tokio::test(flavor = "current_thread")]
async fn failed_input_is_retried_without_restart() -> Result<()> {
    let receiver = Receiver::start("127.0.0.1:0", None).await?;
    conformance()
        .retry_after_failure(base(&receiver.endpoint()), &Probe(receiver.state.clone()))
        .await
}

#[tokio::test(flavor = "current_thread")]
async fn pre_cancelled_start_leaves_the_reaction_startable() -> Result<()> {
    let receiver = Receiver::start("127.0.0.1:0", None).await?;
    conformance()
        .cancelled_start(base(&receiver.endpoint()), &Probe(receiver.state.clone()))
        .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_collected_batch_is_delivered_in_one_request() -> Result<()> {
    let receiver = Receiver::start("127.0.0.1:0", None).await?;
    for batched in [
        json!({"maxBatchSize": 10}),
        json!({"adaptive": {"minBatchSize": 5, "maxBatchSize": 10}}),
    ] {
        conformance()
            .batching(
                with(base(&receiver.endpoint()), batched),
                &Probe(receiver.state.clone()),
                3,
                receiver.state.delivered.load(Ordering::SeqCst) + 1,
            )
            .await?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn an_erasing_dispose_owns_nothing_and_succeeds_twice() -> Result<()> {
    let receiver = Receiver::start("127.0.0.1:0", None).await?;
    conformance().erase(base(&receiver.endpoint())).await
}

// Not run: `dispose_after_failed_initialize` (Initialize checks nothing and
// cannot fail).

#[tokio::test(flavor = "current_thread")]
async fn every_dispose_reason_ends_an_initialized_reaction() -> Result<()> {
    let receiver = Receiver::start("127.0.0.1:0", None).await?;
    conformance()
        .dispose_matrix(base(&receiver.endpoint()))
        .await
}

#[test]
fn configuration_round_trips() -> Result<()> {
    let server = self_signed(&["localhost"]);
    conformance().configuration_round_trip(&[
        json!({}),
        base("grpc://127.0.0.1:50052"),
        with(
            base("grpcs://receiver.example:443"),
            json!({
                "tlsCaPem": server.certificate,
                "tlsClientCertificatePem": server.certificate,
                "tlsClientPrivateKeyPem": server.private_key,
                "tlsDomainName": "receiver.example",
                "metadata": {"x-tenant": "a"},
                "secretMetadata": {"authorization": "Bearer token"},
                "requireConnectedAtStart": true,
                "keepAliveIntervalMs": 0,
                "compression": "gzip",
                "adaptive": {"minBatchSize": 1, "maxBatchSize": 50, "minWaitMs": 1, "maxWaitMs": 1000, "windowMs": 1000},
                "outputTemplates": {"routes": {"q": {"added": {"template": "{\"n\":{{sequence}}}", "metadata": {"x-op": "{{operation}}"}}}}},
                "outputFormat": "proto",
            }),
        ),
    ])
}

#[test]
fn change_matrix() -> Result<()> {
    // Each configuration's change class; `None` where it is refused.
    let current = base("grpc://127.0.0.1:50052");
    let pause = Some(drasi_plugin_sdk::contracts::FingerprintChange::None);
    let stop = Some(drasi_plugin_sdk::contracts::FingerprintChange::Runtime);
    let case = |extra: Value, boundary| (with(current.clone(), extra), boundary);
    conformance().change_matrix(
        &current,
        &[
            (current.clone(), pause),
            case(json!({"metadata": {"x-a": "b"}}), pause),
            case(json!({"secretMetadata": {"authorization": "x"}}), pause),
            case(json!({"timeoutMs": 10}), pause),
            case(json!({"maxRetries": 0}), None),
            case(json!({"retryBudgetMs": 10}), None),
            case(
                json!({"onPermanentFailure": "skip"}),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::Runtime),
            ),
            case(json!({"requireConnectedAtStart": true}), pause),
            case(json!({"maxBatchSize": 10}), pause),
            case(json!({"batchFlushTimeoutMs": 10}), pause),
            case(json!({"maxBatchBytes": 1024}), pause),
            case(
                json!({"outputTemplates": {"defaultTemplate": {"added": {"template": "{}"}}}}),
                pause,
            ),
            case(json!({"outputFormat": "proto"}), pause),
            case(json!({"endpoint": "grpc://127.0.0.1:50053"}), stop),
            case(json!({"connectTimeoutMs": 10}), stop),
            case(json!({"keepAliveIntervalMs": 0}), stop),
            case(json!({"keepAliveTimeoutMs": 10}), stop),
            case(json!({"compression": "gzip"}), stop),
            case(json!({"maxRequestBytes": 1024}), stop),
            // The live reaction takes an output's new alias as it is; the
            // assessment of its live object decides the boundary.
            case(json!({"outputs": {"other": {"component": Q}}}), pause),
            case(json!({"maxBatchSize": 0}), None),
            case(json!({"metadata": {"x-drasi-port": "x"}}), None),
            case(
                json!({"outputTemplates": {"routes": {"missing": {"added": {"template": "{}"}}}}}),
                None,
            ),
        ],
    )
}

#[tokio::test(flavor = "current_thread")]
async fn in_place_and_restart_updates_apply_to_a_running_reaction() -> Result<()> {
    let receiver = Receiver::start("127.0.0.1:0", None).await?;
    let probe = Probe(receiver.state.clone());
    let current = base(&receiver.endpoint());
    conformance()
        .apply(
            current.clone(),
            with(current.clone(), json!({"metadata": {"x-tenant": "b"}})),
            &probe,
        )
        .await?;
    let receiver = Receiver::start("127.0.0.1:0", None).await?;
    let probe = Probe(receiver.state.clone());
    let current = base(&receiver.endpoint());
    conformance()
        .apply(
            current.clone(),
            with(current, json!({"connectTimeoutMs": 1000})),
            &probe,
        )
        .await?;
    // A Restart change on a running reaction is refused without effect.
    let mut reaction = started(base(&receiver.endpoint())).await?;
    let mut request = update_request(
        &GrpcReactionFactory,
        &ComponentId::try_new(ID)?,
        base(&receiver.endpoint()),
        with(base(&receiver.endpoint()), json!({"connectTimeoutMs": 10})),
    );
    request.current.inputs = inputs();
    request.proposed.inputs = inputs();
    let management = reaction.management().context("management")?;
    let assessment = management.assess(&request)?;
    let update = drasi_plugin_sdk::wire::ApplyUpdateRequest {
        operation_id: "restart-while-running".into(),
        request,
        plan: assessment.plan().context("plan")?,
        live_facts: None,
    };
    assert!(management
        .apply(&contexts::apply(UpdateBoundary::Stop), &update)
        .await
        .is_err());
    assert_eq!(reaction.configuration()?["connectTimeoutMs"], 2000);
    Ok(())
}

// ----- connection policy ---------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn lazy_start_succeeds_while_the_receiver_is_down_and_delivers_once_it_is_up() -> Result<()> {
    let port = free_port();
    let endpoint = format!("grpc://127.0.0.1:{port}");
    let mut reaction = started(base(&endpoint)).await?;
    assert!(
        reaction.handle(input(1)?).await.is_err(),
        "delivery to an absent receiver fails under strict"
    );
    let receiver = Receiver::start(&format!("127.0.0.1:{port}"), None).await?;
    reaction.handle(input(1)?).await?;
    assert_eq!(receiver.state.delivered.load(Ordering::SeqCst), 1);
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    Ok(())
}

fn start_context(deadline: Option<Duration>, token: CancellationToken) -> StartContext {
    StartContext::new(
        OperationScope::new(
            "start",
            "test",
            1,
            deadline.map(|deadline| tokio::time::Instant::now() + deadline),
            token,
        ),
        None,
    )
}

#[tokio::test(flavor = "current_thread")]
async fn required_connection_honours_start_cancellation_and_deadline() -> Result<()> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    // A peer that accepts TCP but never answers the TLS handshake keeps the
    // one connection attempt open until Start is cancelled or its deadline
    // passes.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = silent.local_addr()?.port();
    let silent = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = silent.accept().await {
            held.push(stream);
        }
    });
    let server = self_signed(&["localhost"]);
    let configuration = with(
        base(&format!("grpcs://127.0.0.1:{port}")),
        json!({"requireConnectedAtStart": true, "connectTimeoutMs": 60000,
            "tlsCaPem": server.certificate, "tlsDomainName": "localhost"}),
    );
    let mut reaction = reaction(configuration)?;
    reaction.initialize(&contexts::initialize()).await?;

    let error = reaction
        .start(&mut contexts::cancelled_start())
        .await
        .expect_err("pre-cancelled start");
    assert_eq!(error.kind(), FailureKind::Cancelled);

    let token = CancellationToken::new();
    let cancel = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        cancel.cancel();
    });
    let started_at = std::time::Instant::now();
    let error = reaction
        .start(&mut start_context(None, token))
        .await
        .expect_err("cancelled while connecting");
    assert_eq!(error.kind(), FailureKind::Cancelled);
    assert!(started_at.elapsed() < Duration::from_secs(3));

    let error = reaction
        .start(&mut start_context(
            Some(Duration::from_millis(200)),
            CancellationToken::new(),
        ))
        .await
        .expect_err("deadline while connecting");
    assert!(error.is_retryable());
    assert!(
        reaction.handle(input(1)?).await.is_err(),
        "a failed start leaves the reaction stopped"
    );

    // The object stays startable.
    silent.abort();
    let _ = silent.await;
    let identity = Identity::from_pem(&server.certificate, &server.private_key);
    let receiver = Receiver::start(
        &format!("127.0.0.1:{port}"),
        Some(ServerTlsConfig::new().identity(identity)),
    )
    .await?;
    reaction.start(&mut contexts::start()).await?;
    reaction.handle(input(1)?).await?;
    assert_eq!(receiver.state.delivered.load(Ordering::SeqCst), 1);
    reaction.stop(&contexts::stop(StopMode::Abort)).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn required_connection_fails_start_after_one_attempt() -> Result<()> {
    let configuration = with(
        base(&format!("grpc://127.0.0.1:{}", free_port())),
        json!({"requireConnectedAtStart": true, "connectTimeoutMs": 200}),
    );
    let mut reaction = reaction(configuration)?;
    reaction.initialize(&contexts::initialize()).await?;
    let error = reaction
        .start(&mut contexts::start())
        .await
        .expect_err("receiver down");
    assert!(error.is_retryable(), "{error:#}");
    Ok(())
}

// ----- delivery and classification --------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn permanent_codes_are_not_retried() -> Result<()> {
    let receiver = Receiver::start("127.0.0.1:0", None).await?;
    let mut reaction = started(base(&receiver.endpoint())).await?;
    for code in [
        Code::InvalidArgument,
        Code::Unauthenticated,
        Code::PermissionDenied,
        Code::Unimplemented,
        Code::FailedPrecondition,
    ] {
        let before = receiver.state.calls();
        receiver.state.fail(code, usize::MAX);
        let error = reaction.handle(input(1)?).await.expect_err("permanent");
        assert!(format!("{error:#}").contains("not retried"), "{error:#}");
        assert_eq!(receiver.state.calls() - before, 1, "{code:?}");
    }
    receiver.state.heal();
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn transient_codes_fail_after_one_attempt_with_the_requested_delay() -> Result<()> {
    let receiver = Receiver::start("127.0.0.1:0", None).await?;
    let mut reaction = started(base(&receiver.endpoint())).await?;
    receiver.state.pushback_ms.store(30_000, Ordering::SeqCst);
    for code in [Code::Unavailable, Code::ResourceExhausted] {
        let before = receiver.state.calls();
        receiver.state.fail(code, 1);
        let started_at = std::time::Instant::now();
        let error = reaction.handle(input(1)?).await.expect_err("transient");
        assert!(started_at.elapsed() < Duration::from_secs(5), "{code:?}");
        assert_eq!(receiver.state.calls() - before, 1, "{code:?}");
        let class = drasi_plugin_sdk::contracts::delivery_failure_class(&error)
            .context("a classified delivery failure")?;
        assert!(!class.is_permanent(), "{code:?}: {error:#}");
        // The graph retries the input in place no sooner than the receiver asked.
        assert_eq!(
            class.retry_after(),
            Some(Duration::from_secs(30)),
            "{code:?}"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn a_graph_retry_of_the_same_input_carries_the_same_delivery_id() -> Result<()> {
    let receiver = Receiver::start("127.0.0.1:0", None).await?;
    let mut reaction = started(base(&receiver.endpoint())).await?;
    receiver.state.fail(Code::Unavailable, 1);
    assert!(!permanent(
        &reaction.handle(input(7)?).await.expect_err("transient")
    ));
    reaction.handle(input(7)?).await?;
    assert_eq!(receiver.state.calls(), 2);
    let expected = format!("{Q}/out/{INCARNATION}/7.0");
    for index in 0..2 {
        assert_eq!(
            receiver
                .state
                .header(index, "x-drasi-delivery-id")
                .as_deref(),
            Some(expected.as_str()),
            "retries carry the same identity"
        );
        assert_eq!(
            receiver.state.request(index).metadata["x-drasi-delivery-id"],
            expected
        );
    }
    assert_eq!(receiver.state.request(0), receiver.state.request(1));
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn multi_change_requests_carry_a_range_identity() -> Result<()> {
    let receiver = Receiver::start("127.0.0.1:0", None).await?;
    let mut reaction = started(with(
        base(&receiver.endpoint()),
        json!({"maxBatchSize": 10}),
    ))
    .await?;
    reaction.handle(input_of(3, 3)?).await?;
    assert_eq!(receiver.state.calls(), 1);
    assert_eq!(
        receiver.state.header(0, "x-drasi-delivery-id"),
        Some(format!("{Q}/out/{INCARNATION}/3.0-3.2"))
    );
    assert_eq!(
        receiver
            .state
            .request(0)
            .changes
            .context("changes")?
            .changes
            .len(),
        3
    );
    Ok(())
}

fn permanent(error: &anyhow::Error) -> bool {
    drasi_plugin_sdk::contracts::delivery_failure_class(error)
        .is_some_and(|class| class.is_permanent())
}

#[tokio::test(flavor = "current_thread")]
async fn incomplete_and_rejected_acknowledgements_fail_without_retry() -> Result<()> {
    let receiver = Receiver::start("127.0.0.1:0", None).await?;
    let mut reaction = started(base(&receiver.endpoint())).await?;
    receiver.state.partial.store(true, Ordering::SeqCst);
    let error = reaction.handle(input(1)?).await.expect_err("partial");
    assert!(format!("{error:#}").contains("incomplete"));
    assert!(permanent(&error), "{error:#}");
    assert_eq!(receiver.state.calls(), 1);
    receiver.state.partial.store(false, Ordering::SeqCst);

    receiver.state.reject.store(true, Ordering::SeqCst);
    let error = reaction.handle(input(2)?).await.expect_err("rejected");
    assert!(format!("{error:#}").contains("rejected by receiver"));
    assert!(permanent(&error), "{error:#}");
    assert_eq!(receiver.state.calls(), 2);

    // Under skip the rejection is logged and the input still fails
    // permanently, so the graph counts it as skipped.
    let mut skip = started(with(
        base(&receiver.endpoint()),
        json!({"onPermanentFailure": "skip"}),
    ))
    .await?;
    assert!(permanent(
        &skip.handle(input(3)?).await.expect_err("skipped")
    ));
    assert_eq!(receiver.state.calls(), 3);
    receiver.state.reject.store(false, Ordering::SeqCst);
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn a_stalled_receiver_is_bounded_by_the_call_deadline() -> Result<()> {
    let receiver = Receiver::start("127.0.0.1:0", None).await?;
    receiver.state.stall.store(true, Ordering::SeqCst);
    let mut reaction = started(with(base(&receiver.endpoint()), json!({"timeoutMs": 200}))).await?;
    let started_at = std::time::Instant::now();
    let error = reaction.handle(input(1)?).await.expect_err("stalled");
    assert!(started_at.elapsed() < Duration::from_secs(3));
    assert_eq!(receiver.state.calls(), 1, "one attempt per handle");
    assert!(
        !permanent(&error),
        "a deadline expiry is transient: {error:#}"
    );
    Ok(())
}

// ----- templates and metadata ----------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn templates_render_payload_and_metadata_and_failures_follow_the_policy() -> Result<()> {
    let receiver = Receiver::start("127.0.0.1:0", None).await?;
    let templates = |template: &str| {
        json!({"outputTemplates": {"routes": {"q": {"added": {
            "template": template,
            "metadata": {"x-name": "{{after.name}}"}
        }}}}})
    };
    let mut reaction = started(with(
        base(&receiver.endpoint()),
        templates("{\"room\": {{json after.name}}, \"seq\": {{sequence}}}"),
    ))
    .await?;
    reaction.handle(input(4)?).await?;
    let request = receiver.state.request(0);
    assert_eq!(request.metadata["x-name"], "room 0");
    assert_eq!(
        receiver.state.header(0, "x-name").as_deref(),
        Some("room 0")
    );
    let change = &request.changes.context("changes")?.changes[0];
    let payload = change.payload.as_ref().context("payload")?;
    assert!(payload.fields.contains_key("room") && payload.fields.contains_key("seq"));
    assert!(change.after.is_some(), "typed images are not rewritten");

    for template in ["{\"missing\": {{after.nope}}}", "not json {{sequence}}"] {
        let before = receiver.state.calls();
        let mut stall = started(with(base(&receiver.endpoint()), templates(template))).await?;
        let error = stall.handle(input(5)?).await.expect_err(template);
        assert!(permanent(&error), "{template}: {error:#}");
        let mut skip = started(with(
            with(base(&receiver.endpoint()), templates(template)),
            json!({"onPermanentFailure": "skip"}),
        ))
        .await?;
        assert!(permanent(
            &skip.handle(input(5)?).await.expect_err(template)
        ));
        assert_eq!(
            receiver.state.calls(),
            before,
            "a template failure sends nothing"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn secret_metadata_is_sent_only_as_headers_and_redacted() -> Result<()> {
    let receiver = Receiver::start("127.0.0.1:0", None).await?;
    let configuration = with(
        base(&receiver.endpoint()),
        json!({
            "metadata": {"X-Tenant": "blue"},
            "secretMetadata": {"Authorization": "Bearer top-secret-value"}
        }),
    );
    let parsed = GrpcReactionConfig::parse(configuration.clone())?;
    assert!(!format!("{parsed:?}").contains("top-secret-value"));
    let mut reaction = started(configuration.clone()).await?;
    assert_eq!(
        reaction.configuration()?["secretMetadata"],
        configuration["secretMetadata"],
        "configuration() is the persistence hook and keeps secrets"
    );
    reaction.handle(input(1)?).await?;
    assert_eq!(
        receiver.state.header(0, "authorization").as_deref(),
        Some("Bearer top-secret-value")
    );
    assert_eq!(
        receiver.state.header(0, "x-tenant").as_deref(),
        Some("blue")
    );
    assert_eq!(
        receiver.state.header(0, "x-drasi-component").as_deref(),
        Some(Q)
    );
    assert_eq!(
        receiver.state.header(0, "x-drasi-port").as_deref(),
        Some("out")
    );
    let request = receiver.state.request(0);
    assert_eq!(request.metadata["x-tenant"], "blue");
    assert!(!request.metadata.contains_key("authorization"));
    Ok(())
}

#[test]
fn reserved_metadata_is_rejected_at_construction() {
    for extra in [
        json!({"metadata": {"x-drasi-delivery-id": "x"}}),
        json!({"metadata": {"x-drasi-component": "x"}}),
        json!({"secretMetadata": {"x-drasi-port": "x"}}),
        json!({"outputTemplates": {"defaultTemplate": {"added": {"template": "", "metadata": {"x-drasi-delivery-id": "{{sequence}}"}}}}}),
    ] {
        let configuration = with(base("grpc://127.0.0.1:1"), extra);
        assert!(reaction(configuration.clone()).is_err(), "{configuration}");
    }
}

// ----- TLS -----------------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn tls_and_mutual_tls_endpoints() -> Result<()> {
    // A workspace build can enable both rustls providers, which leaves no
    // process default; a loaded plugin library is built with ring only.
    let _ = rustls::crypto::ring::default_provider().install_default();
    let server = self_signed(&["localhost"]);
    let identity = Identity::from_pem(&server.certificate, &server.private_key);
    let receiver = Receiver::start(
        "127.0.0.1:0",
        Some(ServerTlsConfig::new().identity(identity.clone())),
    )
    .await?;
    let port = receiver.address.port();
    let tls = json!({"tlsCaPem": server.certificate, "tlsDomainName": "localhost"});
    let mut secure = started(with(
        base(&format!("grpcs://127.0.0.1:{port}")),
        tls.clone(),
    ))
    .await?;
    secure.handle(input(1)?).await?;
    assert_eq!(receiver.state.delivered.load(Ordering::SeqCst), 1);

    let mut untrusted = started(with(
        base(&format!("https://127.0.0.1:{port}")),
        json!({"tlsDomainName": "localhost"}),
    ))
    .await?;
    assert!(
        untrusted.handle(input(2)?).await.is_err(),
        "an untrusted certificate is refused"
    );
    let mut plaintext = started(base(&format!("grpc://127.0.0.1:{port}"))).await?;
    assert!(plaintext.handle(input(3)?).await.is_err());
    assert_eq!(receiver.state.delivered.load(Ordering::SeqCst), 1);

    // Mutual TLS: the receiver requires a client certificate from its CA.
    let ca = TestCa::new("Drasi gRPC reaction fixture CA");
    let client = ca.issue(&["drasi-reaction"], Usage::Client);
    let mutual = Receiver::start(
        "127.0.0.1:0",
        Some(
            ServerTlsConfig::new()
                .identity(identity)
                .client_ca_root(Certificate::from_pem(ca.certificate_pem())),
        ),
    )
    .await?;
    let endpoint = format!("https://127.0.0.1:{}", mutual.address.port());
    let mut anonymous = started(with(base(&endpoint), tls.clone())).await?;
    assert!(
        anonymous.handle(input(1)?).await.is_err(),
        "mutual TLS requires a client certificate"
    );
    let mut authenticated = started(with(
        with(base(&endpoint), tls),
        json!({
            "tlsClientCertificatePem": client.certificate,
            "tlsClientPrivateKeyPem": client.private_key,
        }),
    ))
    .await?;
    authenticated.handle(input(1)?).await?;
    assert_eq!(mutual.state.delivered.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn batching_policy_follows_in_place_updates() -> Result<()> {
    let receiver = Receiver::start("127.0.0.1:0", None).await?;
    let mut reaction = started(base(&receiver.endpoint())).await?;
    assert!(reaction.batching().context("batching")?.policy()?.is_none());
    let current = base(&receiver.endpoint());
    let proposed = with(current.clone(), json!({"maxBatchSize": 2000}));
    let mut request = update_request(
        &GrpcReactionFactory,
        &ComponentId::try_new(ID)?,
        current,
        proposed,
    );
    request.current.inputs = inputs();
    request.proposed.inputs = inputs();
    reaction.pause(&contexts::pause()).await?;
    let management = reaction.management().context("management")?;
    let plan = management.assess(&request)?.plan().context("plan")?;
    management
        .apply(
            &contexts::apply(UpdateBoundary::Pause),
            &drasi_plugin_sdk::wire::ApplyUpdateRequest {
                operation_id: "batching".into(),
                request,
                plan,
                live_facts: None,
            },
        )
        .await
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    reaction.resume(&contexts::resume()).await?;
    let batching = reaction
        .batching()
        .context("batching")?
        .policy()?
        .context("batching policy")?;
    assert_eq!((batching.max_inputs, batching.max_operations), (1024, 2000));
    reaction
        .batching()
        .context("batching")?
        .handle_batch(vec![input(1)?, input(2)?])
        .await?;
    assert_eq!(
        receiver.state.calls(),
        1,
        "compatible changes share a request"
    );
    Ok(())
}

mod declaration;
mod delivery;
