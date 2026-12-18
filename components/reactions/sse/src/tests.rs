// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::component::{test_support, Frame, PathEntry, Running, SseReaction, SubscriberSlot};
use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{
    ComponentDescriptor, ComponentId, InputBinding, InputEnvelope, OutputEndpoint, PortId,
    ReactionCompletion, ReactionOutputs, StreamId,
};
use drasi_plugin_sdk::lifecycle::{
    ApplyContext, CancellationToken, DisposeContext, FailureKind, InitializeContext,
    LifecycleResult, OperationScope, PauseContext, ResumeContext, StartContext, StopContext,
    StopMode, UpdateBoundary,
};
use drasi_plugin_sdk::testing::network::{free_port, self_signed};
use drasi_plugin_sdk::testing::{
    contexts, create_reaction, update_request, ReactionConformance, ReactionProbe,
};
use drasi_plugin_sdk::types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};
use drasi_plugin_sdk::{
    wire::CreateRequest, Component, ControlSender, CreatedComponent, Factory, FactoryMetadata,
    PluginComponent, PluginManagement, PluginReaction,
};
use futures::StreamExt;
use serde_json::{json, Value};
use std::{collections::BTreeSet, sync::Arc, time::Duration};
use tokio::time::Instant;

mod declaration;

const ID: &str = "268e23f4-4a61-59ee-8d8f-0ab7a4b9f5c1";
const OUTPUT_COMPONENT_ID: &str = "76b8e87b-4275-567c-a37f-d48582112ba1";
const TOKEN: &str = "0123456789abcdef-token";
const WAIT: Duration = Duration::from_secs(5);

fn q_outputs() -> Value {
    json!({"q": {"component": OUTPUT_COMPONENT_ID, "port": "out"}})
}

fn inputs() -> Vec<InputBinding> {
    vec![InputBinding {
        input_port: PortId::try_new("in").expect("port"),
        output: OutputEndpoint::new(
            ComponentId::try_new(OUTPUT_COMPONENT_ID).expect("id"),
            PortId::try_new("out").expect("port"),
        ),
        stream: StreamId::try_new("q/out").expect("stream"),
    }]
}

fn base(port: u16) -> Value {
    json!({"outputs": q_outputs(), "port": port})
}

fn with(mut value: Value, extra: Value) -> Value {
    if let (Some(value), Some(extra)) = (value.as_object_mut(), extra.as_object()) {
        value.extend(extra.clone());
    }
    value
}

fn input(sequence: u64) -> Result<InputEnvelope> {
    let element = Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new(OUTPUT_COMPONENT_ID, &format!("e{sequence}")),
            labels: Arc::from([Arc::from("Item")]),
            effective_from: 1,
        },
        properties: ElementPropertyMap::new(),
    };
    Ok(InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in")?,
        envelope: drasi_plugin_sdk::contracts::GraphChangeCodec::encode_change(
            SourceChange::Insert { element },
            StreamId::try_new("q/out")?,
            sequence,
            None,
        )?,
    })
}

fn component_id() -> ComponentId {
    ComponentId::try_new(ID).expect("id")
}

async fn started(configuration: Value) -> Result<Box<dyn PluginReaction>> {
    let mut reaction = create_reaction(
        &SseReactionFactory,
        &component_id(),
        configuration,
        &inputs(),
    )?;
    reaction.initialize(&contexts::initialize()).await?;
    reaction.start(&mut contexts::start()).await?;
    Ok(reaction)
}

fn stop_with_deadline(mode: StopMode, deadline: Instant) -> StopContext {
    StopContext::new(
        OperationScope::new("stop", "test", 1, Some(deadline), CancellationToken::new()),
        mode,
    )
}

fn client() -> reqwest::Client {
    drasi_http_common::client::builder()
        .expect("client builder")
        .connect_timeout(WAIT)
        .build()
        .expect("client")
}

fn url(port: u16, path: &str) -> String {
    format!("http://127.0.0.1:{port}{path}")
}

/// One parsed SSE frame.
#[derive(Debug, Default)]
struct SseFrame {
    data: Option<String>,
    id: Option<String>,
    comments: Vec<String>,
}

impl SseFrame {
    fn json(&self) -> Option<Value> {
        serde_json::from_str(self.data.as_deref()?).ok()
    }
    fn is_heartbeat(&self) -> bool {
        self.json()
            .is_some_and(|value| value["type"] == "heartbeat")
    }
}

struct EventStream {
    response: reqwest::Response,
    pending: String,
}

impl EventStream {
    fn new(response: reqwest::Response) -> Self {
        Self {
            response,
            pending: String::new(),
        }
    }

    /// The next frame, or `None` when the stream ends.
    async fn frame(&mut self) -> Result<Option<SseFrame>> {
        loop {
            if let Some(end) = self.pending.find("\n\n") {
                let raw: String = self.pending.drain(..end + 2).collect();
                let mut frame = SseFrame::default();
                let mut data = Vec::new();
                for line in raw.lines() {
                    if let Some(value) = line.strip_prefix("data:") {
                        data.push(value.trim_start().to_owned());
                    } else if let Some(value) = line.strip_prefix("id:") {
                        frame.id = Some(value.trim_start().to_owned());
                    } else if let Some(value) = line.strip_prefix(':') {
                        frame.comments.push(value.trim_start().to_owned());
                    }
                }
                if !data.is_empty() {
                    frame.data = Some(data.join("\n"));
                }
                return Ok(Some(frame));
            }
            match self.response.chunk().await? {
                Some(bytes) => self.pending.push_str(std::str::from_utf8(&bytes)?),
                None => return Ok(None),
            }
        }
    }

    /// The next non-heartbeat data frame.
    async fn data(&mut self) -> Result<SseFrame> {
        tokio::time::timeout(WAIT, async {
            loop {
                let frame = self.frame().await?.context("SSE stream ended")?;
                if frame.data.is_some() && !frame.is_heartbeat() {
                    return Ok(frame);
                }
            }
        })
        .await?
    }
}

async fn open(request: reqwest::RequestBuilder) -> Result<EventStream> {
    let response = request.send().await?.error_for_status()?;
    Ok(EventStream::new(response))
}

// ---------------------------------------------------------------- the probe

/// Observes delivery through real SSE clients. Volatile broadcasts reach only
/// subscribers connected when `handle` runs, so [`Observed`] asks the probe to
/// subscribe before every delivery. Sequences are de-duplicated across the
/// probe's connections, so overlapping subscriptions never double count.
struct SseProbe {
    client: reqwest::Client,
    seen: Arc<std::sync::Mutex<BTreeSet<u64>>>,
    readers: std::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>,
}

impl SseProbe {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            client: client(),
            seen: Arc::default(),
            readers: std::sync::Mutex::default(),
        })
    }

    /// Opens one subscription at the reaction's configured endpoint; false when
    /// the reaction refuses or is not listening.
    async fn subscribe(&self, configuration: &Value) -> bool {
        let address = format!(
            "http://{}:{}{}",
            configuration["host"].as_str().unwrap_or("127.0.0.1"),
            configuration["port"],
            configuration["ssePath"].as_str().unwrap_or("/events"),
        );
        let mut request = self.client.get(address);
        if let Some(token) = configuration["authToken"].as_str() {
            request = request.bearer_auth(token);
        }
        let Ok(response) = request.send().await else {
            return false;
        };
        if !response.status().is_success() {
            return false;
        }
        let seen = self.seen.clone();
        let reader = tokio::spawn(async move {
            let mut stream = EventStream::new(response);
            while let Ok(Some(frame)) = stream.frame().await {
                if let Some(sequence) = frame.json().and_then(|value| value["sequence"].as_u64()) {
                    seen.lock().expect("seen").insert(sequence);
                }
            }
        });
        self.readers.lock().expect("readers").push(reader);
        true
    }
}

impl Drop for SseProbe {
    fn drop(&mut self) {
        if let Ok(readers) = self.readers.get_mut() {
            for reader in readers.drain(..) {
                reader.abort();
            }
        }
    }
}

#[async_trait]
impl ReactionProbe for SseProbe {
    fn input(&self, sequence: u64) -> Result<InputEnvelope> {
        input(sequence)
    }
    async fn expect_delivered(&self, _configuration: &Value, count: usize) -> Result<()> {
        tokio::time::timeout(WAIT, async {
            while self.seen.lock().expect("seen").len() < count {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .with_context(|| {
            format!(
                "SSE subscribers observed {:?}, expected {count} deliveries",
                self.seen
                    .lock()
                    .map(|seen| seen.clone())
                    .unwrap_or_default()
            )
        })
    }
}

/// The real factory, with every created reaction wrapped so the probe subscribes
/// before each `handle`. Everything else is delegated unchanged.
struct Observed {
    probe: Arc<SseProbe>,
}

impl Factory for Observed {
    fn declare(
        &self,
        _request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        Ok(drasi_plugin_sdk::contracts::InstanceDeclaration::undeclared())
    }
    fn metadata(&self) -> FactoryMetadata {
        SseReactionFactory.metadata()
    }
    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        SseReactionFactory.configuration()
    }
    fn create(
        &self,
        request: &CreateRequest,
        control: ControlSender,
        services: drasi_plugin_sdk::ServiceBindings,
    ) -> Result<CreatedComponent> {
        match SseReactionFactory
            .create(request, control, services)?
            .component
        {
            Component::Reaction(inner) => Ok(Component::Reaction(Box::new(ObservedReaction {
                inner,
                probe: self.probe.clone(),
            }))
            .into()),
            _ => anyhow::bail!("SSE factory did not create a reaction"),
        }
    }
}

struct ObservedReaction {
    inner: Box<dyn PluginReaction>,
    probe: Arc<SseProbe>,
}

#[async_trait]
impl PluginComponent for ObservedReaction {
    fn descriptor(&self) -> &ComponentDescriptor {
        self.inner.descriptor()
    }
    fn configuration(&self) -> Result<Value> {
        self.inner.configuration()
    }
    fn management(&mut self) -> Option<&mut dyn PluginManagement> {
        self.inner.management()
    }
    async fn initialize(&mut self, ctx: &InitializeContext) -> LifecycleResult {
        self.inner.initialize(ctx).await
    }
    async fn start(&mut self, ctx: &mut StartContext) -> LifecycleResult {
        self.inner.start(ctx).await
    }
    async fn pause(&mut self, ctx: &PauseContext) -> LifecycleResult {
        self.inner.pause(ctx).await
    }
    async fn resume(&mut self, ctx: &ResumeContext) -> LifecycleResult {
        self.inner.resume(ctx).await
    }
    async fn stop(&mut self, ctx: &StopContext) -> LifecycleResult {
        self.inner.stop(ctx).await
    }
    async fn dispose(&mut self, ctx: &DisposeContext) -> LifecycleResult {
        self.inner.dispose(ctx).await
    }
}

#[async_trait]
impl PluginReaction for ObservedReaction {
    fn completion(&self) -> ReactionCompletion {
        self.inner.completion()
    }
    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
        if let Ok(configuration) = self.inner.configuration() {
            self.probe.subscribe(&configuration).await;
        }
        self.inner.handle(input).await
    }
}

fn conformance(factory: &dyn Factory) -> ReactionConformance<'_> {
    ReactionConformance::new(factory, ID, inputs()).expect("conformance")
}

// ---------------------------------------------------------- conformance kit

#[test]
fn metadata_is_valid() -> Result<()> {
    plugin()?;
    let capabilities = SseReactionFactory.metadata().capabilities;
    assert!(capabilities.management && !capabilities.erases_owned_state);
    let details = SseReactionFactory.configuration().details();
    details.validate_schema(&SseReactionFactory.metadata().configuration)?;
    let schema = &SseReactionFactory.metadata().configuration;
    for secret in ["authToken", "authTokenSecondary", "tlsPrivateKeyPem"] {
        assert!(schema.fields[secret].secret, "{secret} must be secret");
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn lifecycle_conformance_current_thread() -> Result<()> {
    let factory = Observed {
        probe: SseProbe::new(),
    };
    conformance(&factory)
        .lifecycle(base(free_port()), factory.probe.as_ref())
        .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lifecycle_conformance_multi_thread() -> Result<()> {
    let factory = Observed {
        probe: SseProbe::new(),
    };
    conformance(&factory)
        .lifecycle(
            with(base(free_port()), json!({"authToken": TOKEN})),
            factory.probe.as_ref(),
        )
        .await
}

#[tokio::test(flavor = "current_thread")]
async fn cancelled_start_conformance() -> Result<()> {
    let factory = Observed {
        probe: SseProbe::new(),
    };
    conformance(&factory)
        .cancelled_start(base(free_port()), factory.probe.as_ref())
        .await
}

#[tokio::test(flavor = "current_thread")]
async fn an_erasing_dispose_owns_nothing_and_succeeds_twice() -> Result<()> {
    let factory = Observed {
        probe: SseProbe::new(),
    };
    conformance(&factory).erase(base(free_port())).await
}

// Not run: `batching` (the kind does not declare `reaction_batching`),
// `retry_after_failure` (the
// destination is the subscribers, which cannot refuse a frame) and
// `dispose_after_failed_initialize` (Initialize checks nothing and cannot fail).

#[tokio::test(flavor = "current_thread")]
async fn every_dispose_reason_ends_an_initialized_reaction() -> Result<()> {
    conformance(&SseReactionFactory)
        .dispose_matrix(base(free_port()))
        .await
}

#[test]
fn configuration_round_trips() -> Result<()> {
    let certificate = self_signed(&["localhost"]);
    conformance(&SseReactionFactory).configuration_round_trip(&[
        base(9100),
        json!({}),
        with(
            base(9101),
            json!({
                "authToken": TOKEN, "authTokenSecondary": "fedcba9876543210-token",
                "allowQueryToken": false, "corsAllowedOrigins": ["https://app.example"],
                "rateLimitPerSecond": 10, "eventIds": true, "maxSubscribers": 5,
                "keepAliveIntervalMs": 1000, "headerReadTimeoutMs": 500,
            }),
        ),
        with(
            base(9102),
            json!({"routes": {"q": {"added": {"template": "{{json after}}", "path": "items"}}}}),
        ),
        with(
            base(9103),
            json!({
                "tlsCertificatePem": certificate.certificate,
                "tlsPrivateKeyPem": certificate.private_key,
            }),
        ),
        with(
            base(9104),
            json!({"host": "0.0.0.0", "allowUnauthenticated": true}),
        ),
    ])
}

#[test]
fn assessment_matrix() -> Result<()> {
    use UpdateBoundary::*;
    let current = base(9000);
    let certificate = self_signed(&["localhost"]);
    let change = |extra: Value| with(current.clone(), extra);
    conformance(&SseReactionFactory).change_matrix(
        &current,
        &[
            (
                current.clone(),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::None),
            ),
            (
                change(json!({"routes": {"q": {"added": {"template": "x"}}}})),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::None),
            ),
            (
                change(json!({"defaultTemplate": {"added": {"template": "x"}}})),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::None),
            ),
            (
                change(json!({"heartbeatIntervalMs": 5})),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::None),
            ),
            (
                change(json!({"keepAliveIntervalMs": 5})),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::None),
            ),
            (
                change(json!({"eventIds": true})),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::None),
            ),
            (
                change(json!({"authToken": TOKEN})),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::None),
            ),
            (
                change(json!({"allowQueryToken": false})),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::None),
            ),
            (
                change(json!({"corsAllowedOrigins": ["*"]})),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::None),
            ),
            (
                change(json!({"rateLimitPerSecond": 3})),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::None),
            ),
            (
                change(json!({"maxSubscribers": 3})),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::None),
            ),
            (
                change(json!({"port": 9001})),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::Runtime),
            ),
            (
                change(json!({"host": "::1"})),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::Runtime),
            ),
            (
                change(json!({"ssePath": "/stream"})),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::Runtime),
            ),
            (
                change(json!({"broadcastCapacity": 3})),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::Runtime),
            ),
            (
                change(json!({"maxPaths": 3})),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::Runtime),
            ),
            (
                change(json!({"maxConnections": 3})),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::Runtime),
            ),
            (
                change(json!({"headerReadTimeoutMs": 3})),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::Runtime),
            ),
            (
                change(json!({
                    "tlsCertificatePem": certificate.certificate,
                    "tlsPrivateKeyPem": certificate.private_key,
                })),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::Runtime),
            ),
            (
                change(
                    json!({"outputs": {"r": {"component": OUTPUT_COMPONENT_ID, "port": "out"}}}),
                ),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::None),
            ),
            (change(json!({"heartbeatIntervalMs": 0})), None),
            (change(json!({"host": "0.0.0.0"})), None),
            (change(json!({"routes": {"missing": {}}})), None),
            (
                change(json!({"corsAllowedOrigins": ["*", "https://a.example"]})),
                None,
            ),
        ],
    )?;
    // A change to the incoming edges replaces the reaction.
    let mut request = update_request(
        &SseReactionFactory,
        &component_id(),
        current.clone(),
        current,
    );
    request.current.inputs = inputs();
    let mut moved = inputs();
    moved[0].stream = StreamId::try_new("q/other")?;
    request.proposed.inputs = moved;
    assert_eq!(
        crate::config::assess(&request)?
            .plan()
            .map(|plan| UpdateBoundary::from(plan.mode)),
        Some(Replace)
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn in_place_and_restart_updates_apply_to_a_running_reaction() -> Result<()> {
    let factory = Observed {
        probe: SseProbe::new(),
    };
    let port = free_port();
    // In place: a new token, CORS and heartbeat take effect without a restart.
    conformance(&factory)
        .apply(
            base(port),
            with(
                base(port),
                json!({"authToken": TOKEN, "corsAllowedOrigins": ["*"], "heartbeatIntervalMs": 1000}),
            ),
            factory.probe.as_ref(),
        )
        .await?;
    let factory = Observed {
        probe: SseProbe::new(),
    };
    let port = free_port();
    conformance(&factory)
        .apply(
            base(port),
            with(base(port), json!({"ssePath": "/stream"})),
            factory.probe.as_ref(),
        )
        .await
}

#[tokio::test(flavor = "current_thread")]
async fn apply_refuses_stale_plans_and_unsettled_boundaries() -> Result<()> {
    let port = free_port();
    let mut reaction = started(base(port)).await?;
    let proposed = with(base(port), json!({"eventIds": true}));
    let mut request = update_request(&SseReactionFactory, &component_id(), base(port), proposed);
    request.current.inputs = inputs();
    request.proposed.inputs = inputs();
    let management = reaction.management().context("management")?;
    let assessment = management.assess(&request)?;
    let update = drasi_plugin_sdk::wire::ApplyUpdateRequest {
        operation_id: "test".into(),
        request: request.clone(),
        plan: assessment.plan().context("plan")?,
        live_facts: None,
    };
    // Not paused: an in-place update is refused and nothing changes.
    assert!(management
        .apply(
            &ApplyContext::new(contexts::scope("apply"), UpdateBoundary::Pause),
            &update
        )
        .await
        .is_err());
    assert_eq!(reaction.configuration()?["eventIds"], false);
    // A forged Stop plan for a Pause change is refused.
    let mut forged = update.clone();
    forged.plan = drasi_plugin_sdk::lifecycle::Assessment::supported(
        UpdateBoundary::Stop,
        drasi_plugin_sdk::contracts::ComponentUpdateData::Preserve,
    )
    .plan()
    .context("plan")?;
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    assert!(reaction
        .management()
        .context("management")?
        .apply(&contexts::apply(UpdateBoundary::Stop), &forged)
        .await
        .is_err());
    Ok(())
}

// ------------------------------------------------------------- pause / stop

#[tokio::test(flavor = "current_thread")]
async fn pause_refuses_new_subscribers_and_snapshots_and_resume_reopens() -> Result<()> {
    let port = free_port();
    let mut reaction = started(with(
        base(port),
        json!({"heartbeatIntervalMs": 20, "keepAliveIntervalMs": 20}),
    ))
    .await?;
    let client = client();
    let mut existing = open(client.get(url(port, "/events"))).await?;
    reaction.pause(&contexts::pause()).await?;
    let paused_at = Instant::now();
    for path in ["/events", "/snapshot/q"] {
        let response = client.get(url(port, path)).send().await?;
        assert_eq!(
            response.status(),
            reqwest::StatusCode::SERVICE_UNAVAILABLE,
            "{path}"
        );
        assert_eq!(response.headers()["retry-after"], "1");
    }
    assert!(
        reaction.handle(input(1)?).await.is_err(),
        "paused reaction refuses input"
    );
    // The existing subscriber stays connected: heartbeats stop, keep-alive
    // comments continue.
    let mut late_heartbeat = false;
    let mut late_comment = false;
    while paused_at.elapsed() < Duration::from_millis(400) {
        let frame = tokio::time::timeout(WAIT, existing.frame())
            .await??
            .context("existing subscriber stays connected while paused")?;
        let late = paused_at.elapsed() > Duration::from_millis(100);
        late_heartbeat |= late && frame.is_heartbeat();
        late_comment |= late && frame.comments.iter().any(|c| c == "keep-alive");
    }
    assert!(!late_heartbeat, "heartbeats are suspended while paused");
    assert!(late_comment, "keep-alive comments continue while paused");

    reaction.resume(&contexts::resume()).await?;
    let response = client.get(url(port, "/snapshot/q")).send().await?;
    assert_eq!(response.status(), reqwest::StatusCode::NOT_IMPLEMENTED);
    let mut fresh = open(client.get(url(port, "/events"))).await?;
    reaction.handle(input(2)?).await?;
    for stream in [&mut existing, &mut fresh] {
        assert_eq!(stream.data().await?.json().context("json")?["sequence"], 2);
    }
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn cancelled_pause_reopens() -> Result<()> {
    let port = free_port();
    let mut reaction = started(base(port)).await?;
    let scope = contexts::scope("pause");
    scope.cancellation().cancel();
    // Pause with no in-flight reads completes; the biased cancellation wins.
    let error = reaction
        .pause(&PauseContext::new(scope))
        .await
        .expect_err("cancelled pause");
    assert_eq!(error.kind(), FailureKind::Cancelled);
    assert!(client()
        .get(url(port, "/events"))
        .send()
        .await?
        .status()
        .is_success());
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn short_stop_deadline_retains_a_draining_server_and_a_later_stop_succeeds() -> Result<()> {
    use tokio::io::AsyncWriteExt;
    let port = free_port();
    let large = "x".repeat(64 * 1024);
    let mut reaction = started(with(
        base(port),
        json!({"maxSubscribers": 1, "routes": {"q": {"added": {"template": large}}}}),
    ))
    .await?;
    // A subscriber that never reads: once its socket buffers fill, the
    // listener cannot finish draining the stream.
    let mut stalled = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
    stalled
        .write_all(b"GET /events HTTP/1.1\r\nhost: localhost\r\n\r\n")
        .await?;
    // The stalled client holds the only subscriber slot once registered.
    tokio::time::timeout(WAIT, async {
        loop {
            let response = client().get(url(port, "/events")).send().await?;
            if response.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE {
                return Ok::<_, anyhow::Error>(());
            }
            drop(response);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    for sequence in 1..=256 {
        reaction.handle(input(sequence)?).await?;
        tokio::task::yield_now().await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let error = reaction
        .stop(&stop_with_deadline(
            StopMode::Drain,
            Instant::now() + Duration::from_millis(200),
        ))
        .await
        .expect_err("a stalled subscriber keeps the drain from finishing");
    assert!(error.is_retryable(), "{error:#}");
    assert!(
        reaction.start(&mut contexts::start()).await.is_err(),
        "a retained listener blocks restart"
    );
    // Closing the stalled client lets the retained drain finish.
    drop(stalled);
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    reaction.start(&mut contexts::start()).await?;
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn abort_closes_connections_promptly() -> Result<()> {
    let port = free_port();
    let mut reaction = started(base(port)).await?;
    let mut subscriber = open(client().get(url(port, "/events"))).await?;
    let started_at = Instant::now();
    reaction.stop(&contexts::stop(StopMode::Abort)).await?;
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Ok(Some(_)) = subscriber.frame().await {}
    })
    .await
    .context("abort must close the connection promptly")?;
    assert!(started_at.elapsed() < Duration::from_secs(2));
    let _released = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    Ok(())
}

/// The kit's `cancelled_start` cannot see the listener.
#[tokio::test(flavor = "current_thread")]
async fn pre_cancelled_start_binds_nothing() -> Result<()> {
    let port = free_port();
    let mut reaction =
        create_reaction(&SseReactionFactory, &component_id(), base(port), &inputs())?;
    reaction.initialize(&contexts::initialize()).await?;
    assert!(reaction
        .start(&mut contexts::cancelled_start())
        .await
        .is_err());
    let _free = std::net::TcpListener::bind(("127.0.0.1", port))?;
    Ok(())
}

fn direct_reaction(config: Value) -> Result<SseReaction> {
    let config = SseReactionConfig::parse(config)?;
    let outputs = ReactionOutputs::from_inputs(&inputs(), &config.outputs)?;
    SseReaction::new(
        SseReactionFactory.metadata().descriptor(component_id())?,
        config,
        outputs,
        None,
    )
}

#[tokio::test(flavor = "current_thread")]
async fn cancelled_cleanup_retains_the_server_and_blocks_restart() -> Result<()> {
    use futures::FutureExt;
    let mut reaction = direct_reaction(base(0))?;
    let (release, wait) = tokio::sync::oneshot::channel::<()>();
    let activation = test_support::activation(&reaction.config)?;
    reaction.running = Some(Running {
        activation,
        server: tokio::sync::RwLock::new(None),
        address: "127.0.0.1:0".parse()?,
    });
    drasi_plugin_sdk::contracts::runtime::workers::spawn_owned_component_worker(
        &reaction.running.as_ref().context("owner")?.server,
        async {
            let _ = wait.await;
            Ok(())
        },
    )
    .await?;
    assert!(reaction
        .stop(&contexts::stop(StopMode::Drain))
        .now_or_never()
        .is_none());
    assert!(reaction
        .running
        .as_ref()
        .context("retained owner")?
        .server
        .read()
        .await
        .is_some());
    assert!(reaction.start(&mut contexts::start()).await.is_err());
    let _ = release.send(());
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    reaction.start(&mut contexts::start()).await?;
    assert!(reaction.local_address().is_some());
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    Ok(())
}

/// A panicked listener was reported when it panicked (through the SDK's
/// owned-worker observation); stopping afterwards succeeds and the reaction can
/// start again.
#[tokio::test(flavor = "current_thread")]
async fn stop_after_a_listener_panic_succeeds_and_allows_restart() -> Result<()> {
    let mut reaction = direct_reaction(base(0))?;
    let activation = test_support::activation(&reaction.config)?;
    reaction.running = Some(Running {
        activation,
        server: tokio::sync::RwLock::new(None),
        address: "127.0.0.1:0".parse()?,
    });
    let (panicked, observed) = tokio::sync::oneshot::channel::<()>();
    drasi_plugin_sdk::contracts::runtime::workers::spawn_owned_component_worker(
        &reaction.running.as_ref().context("owner")?.server,
        async move {
            let _guard = panicked;
            panic!("injected listener panic");
        },
    )
    .await?;
    // The sender drops when the listener unwinds.
    let _ = observed.await;
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    assert!(reaction.running.is_none());
    reaction.start(&mut contexts::start()).await?;
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn failed_bind_starts_no_worker_and_remains_retryable() -> Result<()> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let mut reaction = direct_reaction(base(port))?;
    assert!(reaction.start(&mut contexts::start()).await.is_err());
    assert!(reaction.running.is_none());
    drop(listener);
    reaction.start(&mut contexts::start()).await?;
    assert!(reaction.start(&mut contexts::start()).await.is_err());
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    reaction
        .dispose(&contexts::dispose(
            drasi_plugin_sdk::lifecycle::DisposeReason::Removal,
            drasi_plugin_sdk::lifecycle::StateIntent::Erase,
            1,
        )?)
        .await?;
    Ok(())
}

#[tokio::test]
async fn lag_and_shutdown_close_subscriptions() -> Result<()> {
    let config = SseReactionConfig::parse(base(0))?;
    let activation = test_support::activation(&config)?;
    let slots = test_support::subscribers(&activation).clone();
    let entry = PathEntry::new(1);
    let frame = |data: &str| Frame {
        id: 0,
        data: Arc::from(data),
    };
    let slot = SubscriberSlot::acquire(&slots, 8).context("slot")?;
    let stream = component::events(
        entry.sender.subscribe(),
        activation.clone(),
        slot,
        Duration::from_secs(30),
        Duration::from_secs(30),
    );
    tokio::pin!(stream);
    // The first heartbeat is immediate.
    assert!(stream.next().await.is_some());
    entry.sender.send(frame("first"))?;
    assert!(stream.next().await.is_some());
    entry.sender.send(frame("second"))?;
    entry.sender.send(frame("third"))?;
    assert!(
        stream.next().await.is_none(),
        "a lagging subscriber is closed"
    );
    // The finished stream released its subscriber slot.
    assert_eq!(
        slots.load(std::sync::atomic::Ordering::Acquire),
        0,
        "slot released"
    );
    let slot = SubscriberSlot::acquire(&slots, 8).context("slot")?;
    let stream = component::events(
        entry.sender.subscribe(),
        activation.clone(),
        slot,
        Duration::from_secs(30),
        Duration::from_secs(30),
    );
    tokio::pin!(stream);
    test_support::cancel(&activation);
    assert!(stream.next().await.is_none());
    Ok(())
}

// ----------------------------------------------------------- admission

#[tokio::test(flavor = "current_thread")]
async fn subscriber_cap_rejects_excess_subscribers() -> Result<()> {
    let port = free_port();
    let mut reaction = started(with(base(port), json!({"maxSubscribers": 2}))).await?;
    let client = client();
    let first = open(client.get(url(port, "/events"))).await?;
    let _second = open(client.get(url(port, "/events"))).await?;
    let third = client.get(url(port, "/events")).send().await?;
    assert_eq!(third.status(), reqwest::StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(third.headers()["retry-after"], "1");
    // A disconnect frees its slot.
    drop(first);
    tokio::time::timeout(WAIT, async {
        loop {
            let response = client.get(url(port, "/events")).send().await?;
            if response.status().is_success() {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await??;
    reaction.stop(&contexts::stop(StopMode::Abort)).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn bearer_token_by_header_or_query_protects_events_and_snapshots() -> Result<()> {
    let port = free_port();
    let secondary = "fedcba9876543210-token";
    let mut reaction = started(with(
        base(port),
        json!({"authToken": TOKEN, "authTokenSecondary": secondary}),
    ))
    .await?;
    let client = client();
    for path in ["/events", "/snapshot/q"] {
        let response = client.get(url(port, path)).send().await?;
        assert_eq!(
            response.status(),
            reqwest::StatusCode::UNAUTHORIZED,
            "{path}"
        );
        assert_eq!(response.headers()["www-authenticate"], "Bearer");
        let response = client
            .get(url(port, path))
            .bearer_auth("wrong-token-0123456")
            .send()
            .await?;
        assert_eq!(
            response.status(),
            reqwest::StatusCode::UNAUTHORIZED,
            "{path}"
        );
        let response = client
            .get(url(
                port,
                &format!("{path}?access_token=wrong-token-0123456"),
            ))
            .send()
            .await?;
        assert_eq!(
            response.status(),
            reqwest::StatusCode::UNAUTHORIZED,
            "{path}"
        );
    }
    let snapshot = client
        .get(url(port, "/snapshot/q"))
        .bearer_auth(TOKEN)
        .send()
        .await?;
    assert_eq!(snapshot.status(), reqwest::StatusCode::NOT_IMPLEMENTED);
    let mut by_header = open(client.get(url(port, "/events")).bearer_auth(TOKEN)).await?;
    let mut by_secondary = open(client.get(url(port, "/events")).bearer_auth(secondary)).await?;
    // Percent-encoded query tokens are decoded.
    let mut by_query =
        open(client.get(url(port, "/events?access_token=0123456789abcdef%2Dtoken"))).await?;
    reaction.handle(input(5)?).await?;
    for stream in [&mut by_header, &mut by_secondary, &mut by_query] {
        assert_eq!(stream.data().await?.json().context("json")?["sequence"], 5);
    }
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;

    // allowQueryToken: false accepts only the header.
    let port = free_port();
    let mut reaction = started(with(
        base(port),
        json!({"authToken": TOKEN, "allowQueryToken": false}),
    ))
    .await?;
    let response = client
        .get(url(port, &format!("/events?access_token={TOKEN}")))
        .send()
        .await?;
    assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);
    assert!(client
        .get(url(port, "/events"))
        .bearer_auth(TOKEN)
        .send()
        .await?
        .status()
        .is_success());
    reaction.stop(&contexts::stop(StopMode::Abort)).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn rate_limit_rejects_bursts_of_new_connections() -> Result<()> {
    let port = free_port();
    let mut reaction = started(with(
        base(port),
        json!({"rateLimitPerSecond": 1, "rateLimitBurst": 2}),
    ))
    .await?;
    let client = client();
    let mut statuses = Vec::new();
    for _ in 0..3 {
        statuses.push(client.get(url(port, "/missing")).send().await?.status());
    }
    assert_eq!(statuses[..2], [reqwest::StatusCode::NOT_FOUND; 2]);
    assert_eq!(statuses[2], reqwest::StatusCode::TOO_MANY_REQUESTS);
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn cors_is_off_by_default_and_follows_configured_origins() -> Result<()> {
    let client = client();
    let origin = "https://app.example";
    // Default: no CORS headers on responses or preflights.
    let port = free_port();
    let mut reaction = started(base(port)).await?;
    let response = client
        .get(url(port, "/events"))
        .header("origin", origin)
        .send()
        .await?;
    assert!(response.status().is_success());
    assert!(response
        .headers()
        .get("access-control-allow-origin")
        .is_none());
    let preflight = client
        .request(reqwest::Method::OPTIONS, url(port, "/events"))
        .header("origin", origin)
        .send()
        .await?;
    assert_eq!(preflight.status(), reqwest::StatusCode::NO_CONTENT);
    assert!(preflight
        .headers()
        .get("access-control-allow-origin")
        .is_none());
    reaction.stop(&contexts::stop(StopMode::Abort)).await?;

    // Listed origins are echoed; others get nothing.
    let port = free_port();
    let mut reaction = started(with(base(port), json!({"corsAllowedOrigins": [origin]}))).await?;
    let response = client
        .get(url(port, "/events"))
        .header("origin", origin)
        .send()
        .await?;
    assert_eq!(response.headers()["access-control-allow-origin"], origin);
    assert_eq!(response.headers()["vary"], "origin");
    let response = client
        .get(url(port, "/events"))
        .header("origin", "https://evil.example")
        .send()
        .await?;
    assert!(response
        .headers()
        .get("access-control-allow-origin")
        .is_none());
    let preflight = client
        .request(reqwest::Method::OPTIONS, url(port, "/snapshot/q"))
        .header("origin", origin)
        .send()
        .await?;
    assert_eq!(preflight.headers()["access-control-allow-origin"], origin);
    assert_eq!(
        preflight.headers()["access-control-allow-methods"],
        "GET, OPTIONS"
    );
    let snapshot = client
        .get(url(port, "/snapshot/q"))
        .header("origin", origin)
        .send()
        .await?;
    assert_eq!(
        snapshot.headers()["access-control-expose-headers"],
        "x-drasi-output-epoch, x-drasi-output-position"
    );
    reaction.stop(&contexts::stop(StopMode::Abort)).await?;

    // An explicit wildcard.
    let port = free_port();
    let mut reaction = started(with(base(port), json!({"corsAllowedOrigins": ["*"]}))).await?;
    let response = client.get(url(port, "/events")).send().await?;
    assert_eq!(response.headers()["access-control-allow-origin"], "*");
    reaction.stop(&contexts::stop(StopMode::Abort)).await?;
    Ok(())
}

#[test]
fn configuration_rejects_invalid_unsafe_and_unsupported_options() {
    for value in [
        json!({"outputs": {"bad id": {"component": OUTPUT_COMPONENT_ID}}}),
        json!({"queryStreams": {"q": "q/out"}}),
        json!({"producers": {"q": "q/out"}}),
        json!({"outputs": {"q": {"component": OUTPUT_COMPONENT_ID, "stream": "q/out"}}}),
        json!({"outputs": q_outputs(), "heartbeatIntervalMs": 0}),
        json!({"outputs": q_outputs(), "keepAliveIntervalMs": 0}),
        json!({"outputs": q_outputs(), "broadcastCapacity": 0}),
        json!({"outputs": q_outputs(), "ssePath": "events"}),
        json!({"outputs": q_outputs(), "ssePath": "/snapshot/x"}),
        json!({"outputs": q_outputs(), "maxPaths": 0}),
        json!({"outputs": q_outputs(), "maxSubscribers": 0}),
        json!({"outputs": q_outputs(), "maxConnections": 0}),
        json!({"outputs": q_outputs(), "headerReadTimeoutMs": 0}),
        json!({"outputs": q_outputs(), "routes": {"q": {"added": {"templat": "typo"}}}}),
        json!({"outputs": q_outputs(), "host": "localhost"}),
        // Non-loopback exposure needs a token or an explicit opt-in.
        json!({"outputs": q_outputs(), "host": "0.0.0.0"}),
        json!({"outputs": q_outputs(), "host": "192.168.1.10"}),
        json!({"outputs": q_outputs(), "authToken": "short"}),
        json!({"outputs": q_outputs(), "authTokenSecondary": TOKEN}),
        json!({"outputs": q_outputs(), "rateLimitBurst": 4}),
        json!({"outputs": q_outputs(), "tlsCertificatePem": "not pem"}),
        json!({"outputs": q_outputs(), "corsAllowedOrigins": ["*", "https://a.example"]}),
        json!({"outputs": q_outputs(), "corsAllowedOrigins": ["https://a.example/path"]}),
        json!({"outputs": q_outputs(), "corsAllowedOrigins": ["a.example"]}),
        json!({"outputs": q_outputs(), "corsAllowedOrigins": ["https://a.example", "https://A.example"]}),
    ] {
        assert!(SseReactionConfig::parse(value.clone()).is_err(), "{value}");
    }
    for value in [
        json!({"host": "0.0.0.0", "authToken": TOKEN}),
        json!({"host": "0.0.0.0", "allowUnauthenticated": true}),
        json!({"host": "::1"}),
    ] {
        assert!(SseReactionConfig::parse(value.clone()).is_ok(), "{value}");
    }
    assert_eq!(
        SseReactionConfig::parse(json!({}))
            .expect("defaults")
            .listener
            .host,
        "127.0.0.1"
    );
}

#[test]
fn routes_must_name_an_incoming_output() -> Result<()> {
    let config =
        SseReactionConfig::parse(json!({"outputs": q_outputs(), "routes": {"missing": {}}}))?;
    let outputs = ReactionOutputs::from_inputs(&inputs(), &config.outputs)?;
    assert!(config.validate_outputs(&outputs).is_err());
    assert!(create_reaction(
        &SseReactionFactory,
        &component_id(),
        json!({"outputs": q_outputs(), "routes": {"missing": {}}}),
        &inputs()
    )
    .is_err());
    let config = SseReactionConfig::parse(json!({"outputs": q_outputs(), "routes": {"q": {}}}))?;
    let outputs = ReactionOutputs::from_inputs(&inputs(), &config.outputs)?;
    config.validate_outputs(&outputs)?;
    assert_eq!(outputs.aliases().collect::<Vec<_>>(), ["q"]);
    Ok(())
}

#[test]
fn routes_fall_back_to_the_default_per_operation_and_validate_with_the_same_rule() -> Result<()> {
    let config = SseReactionConfig::parse(json!({
        "outputs": q_outputs(),
        "routes": {"q": {"added": {"template": "route add"}}},
        "defaultTemplate": {"deleted": {"template": "default delete"}},
    }))?;
    let outputs = ReactionOutputs::from_inputs(&inputs(), &config.outputs)?;
    let renderer = config.renderer()?;
    let delete = |sequence: u64| -> Result<InputEnvelope> {
        let mut input = input(sequence)?;
        input.envelope = drasi_plugin_sdk::contracts::GraphChangeCodec::encode_change(
            SourceChange::Delete {
                metadata: ElementMetadata {
                    reference: ElementReference::new(OUTPUT_COMPONENT_ID, "e1"),
                    labels: Arc::from([Arc::from("Item")]),
                    effective_from: 1,
                },
            },
            StreamId::try_new("q/out")?,
            sequence,
            None,
        )?;
        Ok(input)
    };
    let payloads = |input: InputEnvelope| -> Result<Vec<String>> {
        let notifications = drasi_network_common::wire::notifications(&input, &outputs)?;
        Ok(renderer
            .render_changes(&notifications, 0)?
            .into_iter()
            .map(|event| event.payload)
            .collect())
    };
    assert_eq!(payloads(input(1)?)?, ["route add"]);
    // The route has no delete: the default's delete applies (it used to be
    // dropped because the route was chosen for every operation).
    assert_eq!(payloads(delete(2)?)?, ["default delete"]);
    // Validation accepts only what routing can reach: the full alias or its
    // last dotted segment, never a deeper suffix.
    for (route, accepted) in [("app.east.q", true), ("q", true), ("east.q", false)] {
        let config = SseReactionConfig::parse(json!({
            "outputs": {"app.east.q": {"component": OUTPUT_COMPONENT_ID, "port": "out"}},
            "routes": {route: {}},
        }))?;
        let outputs = ReactionOutputs::from_inputs(&inputs(), &config.outputs)?;
        assert_eq!(
            config.validate_outputs(&outputs).is_ok(),
            accepted,
            "{route}"
        );
    }
    Ok(())
}

#[test]
fn query_tokens_are_found_and_decoded() {
    use component::query_token;
    assert_eq!(
        query_token(Some("a=1&access_token=x%2By")),
        Some("x+y".into())
    );
    assert_eq!(query_token(Some("access_token=abc")), Some("abc".into()));
    assert_eq!(query_token(Some("access_token=%zz")), None);
    assert_eq!(query_token(Some("token=abc")), None);
    assert_eq!(query_token(None), None);
}

// ------------------------------------------------------------ transport

#[tokio::test(flavor = "current_thread")]
async fn tls_listener_serves_event_streams() -> Result<()> {
    let server = self_signed(&["localhost"]);
    let port = free_port();
    let mut reaction = started(with(
        base(port),
        json!({
            "tlsCertificatePem": server.certificate,
            "tlsPrivateKeyPem": server.private_key,
        }),
    ))
    .await?;
    let tls = drasi_http_common::client::builder_with(drasi_http_common::client::rustls_config(
        Some(&server.certificate),
        None,
    )?)
    .resolve(
        "localhost",
        std::net::SocketAddr::from(([127, 0, 0, 1], port)),
    )
    .connect_timeout(WAIT)
    .build()?;
    let mut stream = open(tls.get(format!("https://localhost:{port}/events"))).await?;
    reaction.handle(input(9)?).await?;
    assert_eq!(stream.data().await?.json().context("json")?["sequence"], 9);
    let plain = tokio::time::timeout(WAIT, client().get(url(port, "/events")).send()).await?;
    assert!(
        plain
            .map(|response| !response.status().is_success())
            .unwrap_or(true),
        "plaintext must not be served by a TLS listener"
    );
    reaction.stop(&contexts::stop(StopMode::Abort)).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn keep_alive_comments_and_event_ids_are_sent() -> Result<()> {
    let port = free_port();
    let mut reaction = started(with(
        base(port),
        json!({"keepAliveIntervalMs": 20, "eventIds": true}),
    ))
    .await?;
    let mut stream = open(client().get(url(port, "/events"))).await?;
    tokio::time::timeout(WAIT, async {
        loop {
            let frame = stream.frame().await?.context("stream ended")?;
            if frame.comments.iter().any(|comment| comment == "keep-alive") {
                return Ok::<_, anyhow::Error>(());
            }
        }
    })
    .await??;
    reaction.handle(input(1)?).await?;
    reaction.handle(input(2)?).await?;
    assert_eq!(stream.data().await?.id.as_deref(), Some("1"));
    assert_eq!(stream.data().await?.id.as_deref(), Some("2"));
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn carriage_returns_in_templates_are_normalised() -> Result<()> {
    let port = free_port();
    let mut reaction = started(with(
        base(port),
        json!({"routes": {"q": {"added": {"template": "a\r\nb\rc"}}}}),
    ))
    .await?;
    let mut stream = open(client().get(url(port, "/events"))).await?;
    reaction.handle(input(1)?).await?;
    assert_eq!(stream.data().await?.data.as_deref(), Some("a\nb\nc"));
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn idle_dynamic_paths_are_pruned_at_the_path_bound() -> Result<()> {
    let port = free_port();
    let mut reaction = started(with(
        base(port),
        json!({
            "maxPaths": 2,
            "routes": {"q": {"added": {"template": "", "path": "items/{{identity.id}}"}}},
        }),
    ))
    .await?;
    let client = client();
    reaction.handle(input(1)?).await?;
    assert!(client
        .get(url(port, "/events/items/e1"))
        .send()
        .await?
        .status()
        .is_success());
    // e1 is idle again (the probe response above was dropped), so e2 replaces it.
    tokio::time::sleep(Duration::from_millis(50)).await;
    reaction.handle(input(2)?).await?;
    assert_eq!(
        client
            .get(url(port, "/events/items/e1"))
            .send()
            .await?
            .status(),
        reqwest::StatusCode::NOT_FOUND,
        "a pruned dynamic path returns 404 until its next event"
    );
    let mut subscriber = open(client.get(url(port, "/events/items/e2"))).await?;
    // e2 has a subscriber, so a third dynamic path exceeds the bound.
    assert!(reaction.handle(input(3)?).await.is_err());
    // The static base path is never pruned.
    assert!(client
        .get(url(port, "/events"))
        .send()
        .await?
        .status()
        .is_success());
    drop(subscriber.frame().await?);
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn handle_requires_a_started_listener() -> Result<()> {
    let mut reaction = create_reaction(
        &SseReactionFactory,
        &component_id(),
        base(free_port()),
        &inputs(),
    )?;
    assert!(reaction.handle(input(1)?).await.is_err());
    reaction.initialize(&contexts::initialize()).await?;
    reaction.start(&mut contexts::start()).await?;
    reaction.handle(input(1)?).await?;
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    assert!(reaction.handle(input(2)?).await.is_err());
    Ok(())
}

#[test]
fn unknown_helpers_in_any_branch_are_refused_at_construction() {
    for spec in [
        json!({"template": "{{#if after}}{{lowercase after.name}}{{/if}}"}),
        json!({"template": "", "path": "items/{{#if after}}{{upper identity.id}}{{/if}}"}),
        json!({"template": "{{> partial}}"}),
    ] {
        let config = with(base(free_port()), json!({"routes": {"q": {"added": spec}}}));
        assert!(
            create_reaction(&SseReactionFactory, &component_id(), config, &inputs()).is_err(),
            "{spec}"
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn render_failures_are_permanent_and_never_publish_a_fallback_or_raw_path() -> Result<()> {
    for spec in [
        // The inserted element carries no `before`: strict rendering fails.
        json!({"template": "{{before.name}}"}),
        json!({"template": "", "path": "items/{{before.id}}"}),
    ] {
        let port = free_port();
        let mut reaction =
            started(with(base(port), json!({"routes": {"q": {"added": spec}}}))).await?;
        let mut stream = open(client().get(url(port, "/events"))).await?;
        let error = reaction.handle(input(1)?).await.unwrap_err();
        assert_eq!(
            drasi_plugin_sdk::contracts::delivery_failure_class(&error),
            Some(drasi_plugin_sdk::contracts::DeliveryFailureClass::Permanent),
            "{spec}"
        );
        assert_eq!(
            client()
                .get(url(port, "/events/items/%7B%7Bbefore.id%7D%7D"))
                .send()
                .await?
                .status(),
            reqwest::StatusCode::NOT_FOUND,
            "the unrendered path is never created"
        );
        // Nothing was broadcast before the stream closed.
        reaction.stop(&contexts::stop(StopMode::Drain)).await?;
        assert!(stream.data().await.is_err(), "{spec}: no frame was sent");
    }
    Ok(())
}

/// Two outputs routed to their own literal paths: each stream receives only
/// its own output's rendered events, never the other route's.
#[tokio::test(flavor = "current_thread")]
async fn routes_of_two_outputs_publish_only_on_their_own_paths() -> Result<()> {
    const OTHER: &str = "9d0b3c59-1a3e-5b2f-8c47-2f6c1e0d7a11";
    let port = free_port();
    let configuration = json!({
        "port": port,
        "outputs": {"q": {"component": OUTPUT_COMPONENT_ID, "port": "out"},
                    "r": {"component": OTHER, "port": "out"}},
        "routes": {
            "q": {"added": {"template": "{\"type\":\"person\",\"id\":\"{{identity.id}}\"}", "path": "persons"}},
            "r": {"added": {"template": "{\"type\":\"company\",\"id\":\"{{identity.id}}\"}", "path": "companies"}},
        },
    });
    let mut bindings = inputs();
    bindings.push(InputBinding {
        input_port: PortId::try_new("in")?,
        output: OutputEndpoint::new(ComponentId::try_new(OTHER)?, PortId::try_new("out")?),
        stream: StreamId::try_new("r/out")?,
    });
    let mut reaction = create_reaction(
        &SseReactionFactory,
        &component_id(),
        configuration,
        &bindings,
    )?;
    reaction.initialize(&contexts::initialize()).await?;
    reaction.start(&mut contexts::start()).await?;
    let client = client();
    let mut persons = open(client.get(url(port, "/events/persons"))).await?;
    let mut companies = open(client.get(url(port, "/events/companies"))).await?;
    let company = |sequence: u64| -> Result<InputEnvelope> {
        let mut input = input(sequence)?;
        input.envelope = drasi_plugin_sdk::contracts::GraphChangeCodec::encode_change(
            SourceChange::Insert {
                element: Element::Node {
                    metadata: ElementMetadata {
                        reference: ElementReference::new(OTHER, &format!("c{sequence}")),
                        labels: Arc::from([Arc::from("Company")]),
                        effective_from: 1,
                    },
                    properties: ElementPropertyMap::new(),
                },
            },
            StreamId::try_new("r/out")?,
            sequence,
            None,
        )?;
        Ok(input)
    };
    reaction.handle(input(1)?).await?;
    reaction.handle(company(1)?).await?;
    reaction.handle(input(2)?).await?;
    let person_ids = [
        persons.data().await?.json().context("person")?,
        persons.data().await?.json().context("person")?,
    ];
    let company_id = companies.data().await?.json().context("company")?;
    assert!(
        person_ids.iter().all(|event| event["type"] == "person"),
        "{person_ids:?}"
    );
    assert_eq!(company_id["type"], "company");
    // Cross-route leakage would arrive before this second company event.
    reaction.handle(company(2)?).await?;
    assert_eq!(
        companies.data().await?.json().context("company")?["type"],
        "company"
    );
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    Ok(())
}
