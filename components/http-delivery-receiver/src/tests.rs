// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The receiver against the HTTP delivery reaction's own sender: a local
//! `DeliveryRunner` drives `HttpDeliveryHandler`, which posts to the endpoint,
//! whose runner hands each batch to a counting handler. Both runners keep
//! their progress in RocksDB, so a restarted endpoint reads what it recorded.

use super::*;
use async_trait::async_trait;
use axum::{body::Body, extract::Request, middleware::Next};
use drasi_core::graph::StateStore as _;
use drasi_core::interface::FailureMode;
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};
use drasi_lib::graph::{
    ComponentId, DeliveryItem, DeliveryOptions, DeliveryScope, GraphChangeCodec,
    GraphProducerIdentity, GraphProducerProgress, PortId, RecoveryScope, StreamId,
};
use drasi_reaction_http::delivery::HttpDeliveryHandler;
use serde_json::value::RawValue;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::sync::Notify;

const SUBSCRIBER: &str = "0eb1090a-1248-5dfe-a934-6fbc2708fc5b";
const PRODUCER: &str = "6f4b7a2e-91c3-4d58-8e0a-2b7c1d9e3f65";
const STREAM: &str = "producer/out";

fn size(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).expect("nonzero")
}

/// A directory of its own under the workspace's `target/`, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-scratch/drasi-http-delivery-receiver")
            .join(format!(
                "{name}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
        std::fs::create_dir_all(&directory)?;
        Ok(Self(directory))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn codec() -> Result<EnvelopeCodec> {
    let mut codec = EnvelopeCodec::new(size(1 << 20));
    codec.register_schema(GraphChangeCodec::schema())?;
    Ok(codec)
}

/// The subscriber both sides record progress for: the endpoint derives each
/// batch's identity again from the same scope.
fn scope() -> Result<DeliveryScope> {
    DeliveryScope::new(
        "instance".into(),
        "graph".into(),
        ComponentId::try_new(SUBSCRIBER)?,
    )
}

async fn runner(path: &Path) -> Result<DeliveryRunner> {
    let indexes = drasi_state_store_rocksdb::testing::provider(path)
        .create_indexes("graph", &ComponentId::try_new(SUBSCRIBER)?)
        .await?;
    DeliveryRunner::new(
        scope()?,
        indexes,
        codec()?,
        DeliveryOptions {
            scope: RecoveryScope::Failure(FailureMode::ProcessRestart),
            max_streams: size(2),
            receipts_per_stream: size(2),
        },
    )
}

/// One input of `operations` inserts at producer `sequence`.
fn input(sequence: u64, operations: usize) -> Result<InputEnvelope> {
    let changes = (0..operations)
        .map(|index| SourceChange::Insert {
            element: Element::Node {
                metadata: ElementMetadata {
                    reference: ElementReference::new("source", &format!("row-{index}")),
                    labels: Arc::from([Arc::from("Item")]),
                    effective_from: sequence,
                },
                properties: ElementPropertyMap::default(),
            },
        })
        .collect::<Vec<_>>();
    let stream = StreamId::try_new(STREAM)?;
    let mut envelope = GraphChangeCodec::encode_changes(&changes, stream.clone(), sequence, None)?;
    let producer = GraphProducerIdentity::new(
        "instance".into(),
        "graph".into(),
        ComponentId::try_new(PRODUCER)?,
        stream,
        1,
        true,
    )?;
    GraphProducerProgress::annotate(&mut envelope, &producer, sequence)?;
    Ok(InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in")?,
        envelope,
    })
}

/// The exact request the sender posts for `input`.
fn request(runner: &DeliveryRunner, input: &InputEnvelope) -> Result<DeliveryRequest> {
    Ok(DeliveryRequest {
        version: DELIVERY_VERSION,
        port: input.port.clone(),
        identity: runner.batch_identity(input)?,
        envelope: RawValue::from_string(String::from_utf8(
            codec()?.encode(&input.envelope)?.to_vec(),
        )?)?,
    })
}

fn client() -> Result<reqwest::Client> {
    Ok(drasi_http_common::client::builder()?
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}

/// What the receiving handler does with each operation.
#[derive(Default)]
struct Effects {
    applied: AtomicUsize,
    calls: AtomicUsize,
    /// Fails this call (1-based) once, before applying its effect.
    fail_before: Option<usize>,
    /// Fails the first call once, after applying its effect.
    fail_after_first: AtomicBool,
    /// Notified when an operation arrives that then never completes.
    hold: Option<Arc<Notify>>,
}

impl Effects {
    fn applied(&self) -> usize {
        self.applied.load(Ordering::Acquire)
    }
}

struct Handler(Arc<Effects>);

#[async_trait]
impl DeliveryHandler for Handler {
    async fn handle(&mut self, _item: DeliveryItem<'_>) -> Result<()> {
        let call = self.0.calls.fetch_add(1, Ordering::AcqRel) + 1;
        if let Some(entered) = &self.0.hold {
            entered.notify_one();
            std::future::pending::<()>().await;
        }
        if self.0.fail_before == Some(call) {
            anyhow::bail!("failure before the effect of call {call}");
        }
        self.0.applied.fetch_add(1, Ordering::AcqRel);
        if self.0.fail_after_first.swap(false, Ordering::AcqRel) {
            anyhow::bail!("failure after a nontransactional effect");
        }
        Ok(())
    }
}

async fn endpoint(
    path: &Path,
    effects: &Arc<Effects>,
    limit: usize,
) -> Result<HttpDeliveryEndpoint> {
    HttpDeliveryEndpoint::new(
        runner(path).await?,
        codec()?,
        Box::new(Handler(effects.clone())),
        size(limit),
    )
}

/// Counts requests and can hold or replace a response after the endpoint
/// produced it.
#[derive(Default)]
struct Responses {
    requests: AtomicUsize,
    hold: AtomicBool,
    held: Notify,
    release: Notify,
    replacement: std::sync::Mutex<Option<(StatusCode, Vec<u8>)>>,
}

impl Responses {
    fn requests(&self) -> usize {
        self.requests.load(Ordering::Acquire)
    }

    fn replace(&self, status: StatusCode, body: Vec<u8>) {
        *self.replacement.lock().expect("replacement") = Some((status, body));
    }
}

struct Server {
    endpoint: HttpDeliveryEndpoint,
    stop: CancellationToken,
    worker: tokio::task::JoinHandle<std::io::Result<()>>,
    url: reqwest::Url,
}

impl Server {
    async fn start(endpoint: HttpDeliveryEndpoint, responses: Arc<Responses>) -> Result<Self> {
        let router = endpoint.router().layer(axum::middleware::from_fn(
            move |request: Request, next: Next| {
                let responses = responses.clone();
                async move {
                    responses.requests.fetch_add(1, Ordering::AcqRel);
                    let mut response = next.run(request).await;
                    if responses.hold.load(Ordering::Acquire) {
                        responses.held.notify_one();
                        responses.release.notified().await;
                    }
                    let replacement = responses.replacement.lock().expect("replacement").take();
                    if let Some((status, body)) = replacement {
                        *response.status_mut() = status;
                        *response.body_mut() = Body::from(body);
                        response.headers_mut().remove("content-length");
                    }
                    response
                }
            },
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}{DELIVERY_PATH}", listener.local_addr()?).parse()?;
        let stop = CancellationToken::new();
        let shutdown = stop.clone();
        let worker = tokio::spawn(async move {
            axum::serve(listener, router)
                .with_graceful_shutdown(shutdown.cancelled_owned())
                .await
        });
        Ok(Self {
            endpoint,
            stop,
            worker,
            url,
        })
    }

    fn sender(&self, timeout: Duration) -> Result<HttpDeliveryHandler> {
        HttpDeliveryHandler::new(
            client()?,
            self.url.clone(),
            codec()?,
            size(1 << 20),
            timeout,
        )
    }

    async fn post(&self, body: Vec<u8>) -> Result<StatusCode> {
        Ok(client()?
            .post(self.url.clone())
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await?
            .status())
    }

    async fn stop(self) -> Result<()> {
        self.endpoint.shutdown().await?;
        self.stop.cancel();
        tokio::time::timeout(Duration::from_secs(5), self.worker).await???;
        Ok(())
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_runner_that_keeps_transactional_state_is_refused() -> Result<()> {
    let remote = Scratch::new("transactional")?;
    let indexes = drasi_state_store_rocksdb::testing::provider(remote.path())
        .create_indexes("graph", &ComponentId::try_new(SUBSCRIBER)?)
        .await?;
    let transactional = DeliveryRunner::new_transactional(
        scope()?,
        indexes,
        codec()?,
        DeliveryOptions {
            scope: RecoveryScope::Failure(FailureMode::ProcessRestart),
            max_streams: size(2),
            receipts_per_stream: size(2),
        },
    )?;
    let effects = Arc::new(Effects::default());
    let Err(error) = HttpDeliveryEndpoint::new(
        transactional,
        codec()?,
        Box::new(Handler(effects.clone())),
        size(1 << 20),
    ) else {
        panic!("a runner that keeps transactional state must not host external effects");
    };
    assert!(matches!(
        error.downcast_ref(),
        Some(DeliveryError::ModeMismatch)
    ));
    assert_eq!(effects.applied(), 0);
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn a_message_limit_above_the_protocol_bound_is_refused() -> Result<()> {
    let remote = Scratch::new("limit")?;
    let effects = Arc::new(Effects::default());
    assert!(endpoint(remote.path(), &effects, (16 << 20) + 1)
        .await
        .is_err());
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn a_confirmed_batch_completes_every_operation_with_one_request() -> Result<()> {
    let (remote, local) = (Scratch::new("remote")?, Scratch::new("local")?);
    let effects = Arc::new(Effects::default());
    let responses = Arc::new(Responses::default());
    let server = Server::start(
        endpoint(remote.path(), &effects, 1 << 20).await?,
        responses.clone(),
    )
    .await?;
    let mut delivery = runner(local.path()).await?;
    let mut sender = server.sender(Duration::from_secs(5))?;
    let batch = input(1, 3)?;
    delivery.deliver(&batch, &mut sender).await?;
    assert_eq!(effects.applied(), 3);
    assert_eq!(delivery.progress().await?[0].completed_operations, 3);
    assert_eq!(responses.requests(), 1, "the whole batch is sent once");
    delivery.deliver(&batch, &mut sender).await?;
    assert_eq!(
        responses.requests(),
        1,
        "a completed batch is not sent again"
    );
    delivery.shutdown().await?;
    server.stop().await
}

#[tokio::test(flavor = "current_thread")]
async fn a_partial_batch_resumes_at_its_first_unfinished_operation() -> Result<()> {
    let (remote, local) = (Scratch::new("remote")?, Scratch::new("local")?);
    let effects = Arc::new(Effects {
        fail_before: Some(2),
        ..Effects::default()
    });
    let server = Server::start(
        endpoint(remote.path(), &effects, 1 << 20).await?,
        Arc::default(),
    )
    .await?;
    let mut delivery = runner(local.path()).await?;
    let mut sender = server.sender(Duration::from_secs(5))?;
    let batch = input(1, 3)?;
    assert!(delivery.deliver(&batch, &mut sender).await.is_err());
    assert_eq!(effects.applied(), 1);
    assert_eq!(delivery.progress().await?[0].completed_operations, 0);
    delivery.deliver(&batch, &mut sender).await?;
    assert_eq!(
        effects.applied(),
        3,
        "the completed operation is not repeated"
    );
    assert_eq!(delivery.progress().await?[0].completed_operations, 3);
    delivery.shutdown().await?;
    server.stop().await
}

#[tokio::test(flavor = "current_thread")]
async fn a_lost_confirmation_is_answered_from_recorded_progress_after_a_restart() -> Result<()> {
    let (remote, local) = (Scratch::new("remote")?, Scratch::new("local")?);
    let effects = Arc::new(Effects::default());
    let responses = Arc::new(Responses::default());
    let server = Server::start(
        endpoint(remote.path(), &effects, 1 << 20).await?,
        responses.clone(),
    )
    .await?;
    let mut delivery = runner(local.path()).await?;
    let batch = input(1, 3)?;
    responses.hold.store(true, Ordering::Release);
    let mut sender = server.sender(Duration::from_secs(1))?;
    {
        let pending = delivery.deliver(&batch, &mut sender);
        tokio::pin!(pending);
        tokio::select! {
            result = &mut pending => panic!("the endpoint must complete the batch before the sender times out: {result:?}"),
            _ = responses.held.notified() => {}
        }
        assert_eq!(effects.applied(), 3);
        assert!(
            pending.await.is_err(),
            "a lost confirmation fails the delivery"
        );
    }
    assert_eq!(delivery.progress().await?[0].completed_operations, 0);
    responses.hold.store(false, Ordering::Release);
    responses.release.notify_one();
    drop(sender);
    server.stop().await?;

    let server = Server::start(
        endpoint(remote.path(), &effects, 1 << 20).await?,
        responses.clone(),
    )
    .await?;
    let mut sender = server.sender(Duration::from_secs(5))?;
    delivery.deliver(&batch, &mut sender).await?;
    assert_eq!(
        effects.applied(),
        3,
        "the restarted endpoint repeats no effect"
    );
    assert_eq!(delivery.progress().await?[0].completed_operations, 3);
    assert_eq!(responses.requests(), 2);
    delivery.shutdown().await?;
    server.stop().await
}

#[tokio::test(flavor = "current_thread")]
async fn a_request_that_disagrees_with_its_content_or_scope_is_refused_without_effects(
) -> Result<()> {
    let (remote, local) = (Scratch::new("remote")?, Scratch::new("local")?);
    let effects = Arc::new(Effects::default());
    let server = Server::start(
        endpoint(remote.path(), &effects, 1 << 20).await?,
        Arc::default(),
    )
    .await?;
    let mut delivery = runner(local.path()).await?;
    let original = serde_json::to_value(request(&delivery, &input(1, 1)?)?)?;
    let other_content = serde_json::to_value(request(&delivery, &input(1, 2)?)?)?;
    let changed = |path: &[&str], value: serde_json::Value| {
        let mut request = original.clone();
        let mut slot = &mut request;
        for key in path {
            slot = &mut slot[*key];
        }
        *slot = value;
        request
    };
    for request in [
        changed(&["version"], serde_json::json!(2)),
        changed(&["identity", "digest"], serde_json::to_value([0_u8; 32])?),
        changed(
            &["identity", "stream"],
            serde_json::json!("another-subscriber"),
        ),
        changed(&["envelope"], other_content["envelope"].clone()),
        changed(&["port"], serde_json::json!("different")),
    ] {
        let status = server.post(serde_json::to_vec(&request)?).await?;
        assert!(
            matches!(status, StatusCode::BAD_REQUEST | StatusCode::CONFLICT),
            "{request}: {status}"
        );
        assert_eq!(effects.applied(), 0);
    }
    assert_eq!(
        server.post(vec![b' '; (1 << 20) + 1]).await?,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert_eq!(effects.applied(), 0);
    let mut sender = server.sender(Duration::from_secs(5))?;
    delivery.deliver(&input(1, 1)?, &mut sender).await?;
    assert_eq!(effects.applied(), 1);
    delivery.shutdown().await?;
    server.stop().await
}

#[tokio::test(flavor = "current_thread")]
async fn only_an_exact_confirmation_completes_the_batch() -> Result<()> {
    let (remote, local) = (Scratch::new("remote")?, Scratch::new("local")?);
    let effects = Arc::new(Effects::default());
    let responses = Arc::new(Responses::default());
    let server = Server::start(
        endpoint(remote.path(), &effects, 1 << 20).await?,
        responses.clone(),
    )
    .await?;
    let mut delivery = runner(local.path()).await?;
    let mut sender = server.sender(Duration::from_secs(5))?;
    let batch = input(1, 1)?;
    let identity = delivery.batch_identity(&batch)?;
    let mut forged = serde_json::to_value(&identity)?;
    forged["sequence"] = serde_json::json!(99);
    for (status, body) in [
        (StatusCode::ACCEPTED, serde_json::to_vec(&identity)?),
        (StatusCode::OK, serde_json::to_vec(&forged)?),
        (StatusCode::OK, vec![b' '; 4097]),
    ] {
        responses.replace(status, body);
        assert!(delivery.deliver(&batch, &mut sender).await.is_err());
        assert_eq!(delivery.progress().await?[0].completed_operations, 0);
    }
    delivery.deliver(&batch, &mut sender).await?;
    assert_eq!(delivery.progress().await?[0].completed_operations, 1);
    assert_eq!(
        effects.applied(),
        1,
        "the endpoint's own progress answers the resent batch"
    );
    delivery.shutdown().await?;
    server.stop().await
}

#[tokio::test(flavor = "current_thread")]
async fn one_request_is_admitted_at_a_time_and_shutdown_cancels_it() -> Result<()> {
    let (remote, local) = (Scratch::new("remote")?, Scratch::new("local")?);
    let entered = Arc::new(Notify::new());
    let held = Arc::new(Effects {
        hold: Some(entered.clone()),
        ..Effects::default()
    });
    let server = Server::start(
        endpoint(remote.path(), &held, 1 << 20).await?,
        Arc::default(),
    )
    .await?;
    let mut delivery = runner(local.path()).await?;
    let batch = input(1, 1)?;
    let payload = serde_json::to_vec(&request(&delivery, &batch)?)?;
    let mut sender = server.sender(Duration::from_secs(5))?;
    {
        let pending = delivery.deliver(&batch, &mut sender);
        tokio::pin!(pending);
        tokio::select! {
            result = &mut pending => panic!("the held operation must not complete: {result:?}"),
            _ = entered.notified() => {}
        }
        assert_eq!(
            server.post(payload.clone()).await?,
            StatusCode::TOO_MANY_REQUESTS
        );
        tokio::time::timeout(Duration::from_secs(5), server.endpoint.shutdown()).await??;
        assert!(
            pending.await.is_err(),
            "shutdown cancels the request in flight"
        );
    }
    assert_eq!(server.post(payload).await?, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(held.applied(), 0);
    assert_eq!(delivery.progress().await?[0].completed_operations, 0);
    drop(sender);
    server.stop().await?;

    let effects = Arc::new(Effects::default());
    let server = Server::start(
        endpoint(remote.path(), &effects, 1 << 20).await?,
        Arc::default(),
    )
    .await?;
    let mut sender = server.sender(Duration::from_secs(5))?;
    delivery.deliver(&batch, &mut sender).await?;
    assert_eq!(effects.applied(), 1);
    delivery.shutdown().await?;
    server.stop().await
}

#[tokio::test(flavor = "current_thread")]
async fn nontransactional_effects_remain_at_least_once() -> Result<()> {
    let (remote, local) = (Scratch::new("remote")?, Scratch::new("local")?);
    let effects = Arc::new(Effects {
        fail_after_first: AtomicBool::new(true),
        ..Effects::default()
    });
    let server = Server::start(
        endpoint(remote.path(), &effects, 1 << 20).await?,
        Arc::default(),
    )
    .await?;
    let mut delivery = runner(local.path()).await?;
    let mut sender = server.sender(Duration::from_secs(5))?;
    let batch = input(1, 1)?;
    assert!(delivery.deliver(&batch, &mut sender).await.is_err());
    assert_eq!(delivery.progress().await?[0].completed_operations, 0);
    delivery.deliver(&batch, &mut sender).await?;
    assert_eq!(
        effects.applied(),
        2,
        "stable identities alone do not deduplicate an effect the handler applied before failing"
    );
    assert_eq!(delivery.progress().await?[0].completed_operations, 1);
    delivery.shutdown().await?;
    server.stop().await
}

#[tokio::test(flavor = "current_thread")]
async fn the_message_limit_is_exact() -> Result<()> {
    let (remote, local) = (Scratch::new("remote")?, Scratch::new("local")?);
    let mut delivery = runner(local.path()).await?;
    let batch = input(u64::MAX, 1)?;
    let limit = serde_json::to_vec(&request(&delivery, &batch)?)?.len();
    let effects = Arc::new(Effects::default());
    let responses = Arc::new(Responses::default());
    let server = Server::start(
        endpoint(remote.path(), &effects, limit).await?,
        responses.clone(),
    )
    .await?;
    let mut too_small = HttpDeliveryHandler::new(
        client()?,
        server.url.clone(),
        codec()?,
        size(limit - 1),
        Duration::from_secs(5),
    )?;
    assert!(delivery.deliver(&batch, &mut too_small).await.is_err());
    assert_eq!(responses.requests(), 0, "the sender refuses before sending");
    assert_eq!(
        server.post(vec![b' '; limit + 1]).await?,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    let mut exact = HttpDeliveryHandler::new(
        client()?,
        server.url.clone(),
        codec()?,
        size(limit),
        Duration::from_secs(5),
    )?;
    delivery.deliver(&batch, &mut exact).await?;
    assert_eq!(effects.applied(), 1);
    assert_eq!(delivery.progress().await?[0].handled_sequence, u64::MAX);
    delivery.shutdown().await?;
    server.stop().await
}
