// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::{plugin, HttpDeliveryReactionFactory, HttpReactionFactory};
use async_trait::async_trait;
use drasi_network_common::config::{SecretString, TlsMaterial};
use drasi_plugin_sdk::lifecycle::{ApplyError, StopMode, UpdateBoundary};
use drasi_plugin_sdk::testing::{
    contexts, create_reaction,
    network::{CertifiedPem, TestCa, Usage},
    update_request, ReactionConformance, ReactionProbe,
};
use drasi_plugin_sdk::{
    __host::ExportedPlugin, wire::ApplyUpdateRequest, DeliveryReactionMode, Factory, PluginReaction,
};
use serde_json::{json, Value};
use std::time::Instant;

struct Probe(Arc<Destination>);

#[async_trait]
impl ReactionProbe for Probe {
    fn input(&self, sequence: u64) -> Result<InputEnvelope> {
        input(sequence)
    }
    async fn expect_delivered(&self, _configuration: &Value, count: usize) -> Result<()> {
        self.0.wait_for(count).await
    }
    async fn set_available(&self, available: bool) -> Result<bool> {
        self.0
            .status
            .store(if available { 200 } else { 503 }, Ordering::Release);
        Ok(true)
    }
}

fn conformance() -> ReactionConformance<'static> {
    ReactionConformance::new(&HttpReactionFactory, REACTION_ID, inputs()).expect("conformance")
}

fn base(server: &Server) -> Value {
    json!({"url": server.url("/events")})
}

fn with(mut value: Value, extra: Value) -> Value {
    if let (Some(value), Some(extra)) = (value.as_object_mut(), extra.as_object()) {
        value.extend(extra.clone());
    }
    value
}

fn reaction(configuration: Value) -> Result<Box<dyn PluginReaction>> {
    create_reaction(
        &HttpReactionFactory,
        &ComponentId::try_new(REACTION_ID)?,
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

#[test]
fn metadata_is_valid() -> Result<()> {
    ExportedPlugin::new(plugin()?)?;
    let reaction = HttpReactionFactory.metadata();
    assert!(reaction.capabilities.management && !reaction.capabilities.erases_owned_state);
    assert!(reaction.capabilities.binds_inputs);
    for secret in ["token", "tlsClientPrivateKeyPem"] {
        assert!(reaction.configuration.fields[secret].secret, "{secret}");
    }
    let headers = &reaction.configuration.fields["secretHeaders"];
    assert!(!headers.secret && headers.items.as_ref().is_some_and(|value| value.secret));
    let subscriber = HttpDeliveryReactionFactory.metadata();
    assert_eq!(
        HttpDeliveryReactionFactory
            .metadata()
            .capabilities
            .services
            .delivery_reaction,
        Some(DeliveryReactionMode::External)
    );
    DeliveryReactionMode::External.validate_factory(&subscriber)?;
    assert!(subscriber.capabilities.management && !subscriber.capabilities.erases_owned_state);
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn lifecycle_conformance_current_thread() -> Result<()> {
    let server = Server::start().await?;
    conformance()
        .lifecycle(base(&server), &Probe(server.state.clone()))
        .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lifecycle_conformance_multi_thread() -> Result<()> {
    let server = Server::start().await?;
    conformance()
        .lifecycle(
            with(base(&server), json!({"token": "conformance-token"})),
            &Probe(server.state.clone()),
        )
        .await
}

#[tokio::test(flavor = "current_thread")]
async fn retry_after_failure_conformance() -> Result<()> {
    let server = Server::start().await?;
    conformance()
        .retry_after_failure(base(&server), &Probe(server.state.clone()))
        .await
}

#[tokio::test(flavor = "current_thread")]
async fn every_dispose_reason_ends_an_initialized_reaction() -> Result<()> {
    let server = Server::start().await?;
    conformance().dispose_matrix(base(&server)).await
}

#[tokio::test(flavor = "current_thread")]
async fn pre_cancelled_start_leaves_the_reaction_startable() -> Result<()> {
    let server = Server::start().await?;
    conformance()
        .cancelled_start(base(&server), &Probe(server.state.clone()))
        .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_collected_batch_is_delivered() -> Result<()> {
    let server = Server::start().await?;
    let batched = json!({"baseUrl": server.url(""), "batchEndpoint": "/batch",
        "adaptive": {"maxBatchSize": 10}});
    conformance()
        .batching(batched, &Probe(server.state.clone()), 3, 1)
        .await
}

#[test]
fn configuration_round_trips() -> Result<()> {
    let ca = TestCa::new("Drasi HTTP reaction fixture CA");
    let CertifiedPem {
        certificate,
        private_key: key,
    } = ca.issue(&["localhost", "127.0.0.1"], Usage::Client);
    let url = "http://127.0.0.1:9/events";
    conformance().configuration_round_trip(&[
        json!({"url": url}),
        json!({"url": url, "token": "secret-token", "secretHeaders": {"x-api-key": "k"},
            "headers": {"x-tenant": "t"}, "successStatusCodes": [200, 202],
            "onPermanentFailure": "skip"}),
        json!({"baseUrl": "http://127.0.0.1:9", "batchEndpoint": "/batch",
            "adaptive": {"minBatchSize": 1, "maxBatchSize": 10, "minWaitMs": 1,
                "maxWaitMs": 50, "windowMs": 1000}}),
        json!({"baseUrl": "http://127.0.0.1:9", "outputs": {"q": {"component": OUTPUT_ID, "port": "out"}},
            "outputTemplates": {"routes": {"q": {"added": {"method": "PUT", "url": "/rooms/{{identity.id}}",
                "template": "{{json after}}", "headers": {"x-op": "{{operation}}"}}}}}}),
        json!({"url": "https://127.0.0.1:9/events", "tlsCaPem": ca.certificate_pem(),
            "tlsClientCertificatePem": certificate, "tlsClientPrivateKeyPem": key,
            "connectTimeoutMs": 500, "poolIdleTimeoutMs": 1000, "poolMaxIdlePerHost": 0}),
    ])
}

#[test]
fn assessment_matrix() -> Result<()> {
    let ca = TestCa::new("Drasi HTTP reaction fixture CA");
    let current = json!({"url": "http://127.0.0.1:9/events"});
    let case = |extra: Value| with(current.clone(), extra);
    let adaptive = json!({"baseUrl": "http://127.0.0.1:9", "batchEndpoint": "/batch",
        "adaptive": {"maxBatchSize": 10}});
    conformance().change_matrix(
        &current,
        &[
            (current.clone(), Some(drasi_plugin_sdk::contracts::FingerprintChange::None)),
            (case(json!({"timeoutMs": 5000})), Some(drasi_plugin_sdk::contracts::FingerprintChange::None)),
            (case(json!({"headers": {"x-a": "b"}})), Some(drasi_plugin_sdk::contracts::FingerprintChange::None)),
            (case(json!({"secretHeaders": {"x-k": "v"}})), Some(drasi_plugin_sdk::contracts::FingerprintChange::None)),
            (case(json!({"token": "t"})), Some(drasi_plugin_sdk::contracts::FingerprintChange::None)),
            (case(json!({"maxRetries": 0})), None),
            (case(json!({"retryBudgetMs": 10})), None),
            (case(json!({"onPermanentFailure": "skip"})), Some(drasi_plugin_sdk::contracts::FingerprintChange::Runtime)),
            (case(json!({"successStatusCodes": [202]})), Some(drasi_plugin_sdk::contracts::FingerprintChange::None)),
            (case(json!({"unroutedChanges": "ignore"})), Some(drasi_plugin_sdk::contracts::FingerprintChange::None)),
            (case(json!({"maxRequestBytes": 10})), Some(drasi_plugin_sdk::contracts::FingerprintChange::None)),
            (
                case(json!({"outputTemplates": {"defaultTemplate": {"added": {"template": "{{json after}}"}}}})),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::None),
            ),
            (json!({"url": "http://127.0.0.1:9/other"}), Some(drasi_plugin_sdk::contracts::FingerprintChange::Runtime)),
            (case(json!({"baseUrl": "http://127.0.0.1:9"})), Some(drasi_plugin_sdk::contracts::FingerprintChange::Runtime)),
            (case(json!({"tlsCaPem": ca.certificate_pem()})), Some(drasi_plugin_sdk::contracts::FingerprintChange::Runtime)),
            (case(json!({"connectTimeoutMs": 5})), Some(drasi_plugin_sdk::contracts::FingerprintChange::Runtime)),
            (case(json!({"poolMaxIdlePerHost": 1})), Some(drasi_plugin_sdk::contracts::FingerprintChange::Runtime)),
            (case(json!({"maxBatchBytes": 1024})), Some(drasi_plugin_sdk::contracts::FingerprintChange::None)),
            (adaptive.clone(), Some(drasi_plugin_sdk::contracts::FingerprintChange::Runtime)),
            (
                case(json!({"outputs": {"q": {"component": OUTPUT_ID}}})),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::None),
            ),
            (case(json!({"timeoutMs": 0})), None),
            (case(json!({"headers": {"x-drasi-port": "x"}})), None),
            (
                case(json!({"outputs": {"q": {"component": REACTION_ID}}})),
                None,
            ),
        ],
    )?;
    // Adaptive bounds are read by the host before every collection.
    let batched = |extra: Value| with(adaptive.clone(), extra);
    conformance().change_matrix(
        &adaptive,
        &[
            (
                batched(json!({"adaptive": {"maxBatchSize": 20, "maxWaitMs": 5}})),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::None),
            ),
            (
                batched(json!({"maxBatchBytes": 2048})),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::None),
            ),
            (batched(json!({"adaptive": {"maxBatchSize": 70000}})), None),
            (
                batched(json!({"adaptive": {"adaptiveMaxBatchSize": 5}})),
                None,
            ),
        ],
    )
}

#[test]
fn changed_input_bindings_replace_the_reaction() -> Result<()> {
    let configuration = json!({"url": "http://127.0.0.1:9/events"});
    let id = ComponentId::try_new(REACTION_ID)?;
    let mut request = update_request(
        &HttpReactionFactory,
        &id,
        configuration.clone(),
        configuration,
    );
    request.current.inputs = inputs();
    let mut moved = inputs();
    moved[0].stream = StreamId::try_new("q/other")?;
    request.proposed.inputs = moved;
    let assessment = crate::component::assess(&request)?;
    assert_eq!(
        assessment
            .plan()
            .map(|plan| UpdateBoundary::from(plan.mode)),
        Some(UpdateBoundary::Replace)
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn in_place_update_applies_at_pause() -> Result<()> {
    let server = Server::start().await?;
    let current = base(&server);
    let proposed = with(current.clone(), json!({"headers": {"x-updated": "yes"}}));
    conformance()
        .apply(current, proposed, &Probe(server.state.clone()))
        .await?;
    let requests = server.state.requests();
    assert_eq!(requests[0].header("x-updated"), None);
    assert_eq!(requests[1].header("x-updated"), Some("yes"));
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn restart_update_applies_at_stop() -> Result<()> {
    let server = Server::start().await?;
    let current = base(&server);
    let proposed = json!({"url": server.url("/moved")});
    conformance()
        .apply(current, proposed, &Probe(server.state.clone()))
        .await?;
    let paths: Vec<_> = server
        .state
        .requests()
        .into_iter()
        .map(|request| request.path)
        .collect();
    assert_eq!(paths, ["/events", "/moved"]);
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn apply_refuses_stale_plans_and_wrong_boundaries() -> Result<()> {
    let server = Server::start().await?;
    let current = base(&server);
    let mut reaction = started(current.clone()).await?;
    let id = ComponentId::try_new(REACTION_ID)?;
    let request = |from: Value, to: Value| {
        let mut request = update_request(&HttpReactionFactory, &id, from, to);
        request.current.inputs = inputs();
        request.proposed.inputs = inputs();
        request
    };
    let in_place = request(
        current.clone(),
        with(current.clone(), json!({"timeoutMs": 10})),
    );
    let assessment = reaction
        .management()
        .context("management")?
        .assess(&in_place)?;
    let update = ApplyUpdateRequest {
        operation_id: "test".into(),
        request: in_place,
        plan: assessment.plan().context("plan")?,
        live_facts: None,
    };
    let refused =
        |result: Result<(), ApplyError>| matches!(result, Err(ApplyError::Refused { .. }));
    let management = reaction.management().context("management")?;
    assert!(
        refused(
            management
                .apply(&contexts::apply(UpdateBoundary::Pause), &update)
                .await
        ),
        "an in-place update requires a completed pause"
    );
    let stale = ApplyUpdateRequest {
        request: request(
            with(current.clone(), json!({"timeoutMs": 7})),
            with(current.clone(), json!({"timeoutMs": 10})),
        ),
        ..update.clone()
    };
    reaction.pause(&contexts::pause()).await?;
    let management = reaction.management().context("management")?;
    assert!(
        refused(
            management
                .apply(&contexts::apply(UpdateBoundary::Pause), &stale)
                .await
        ),
        "a plan for another current configuration is stale"
    );
    let restart = request(current.clone(), json!({"url": server.url("/x")}));
    let forged = ApplyUpdateRequest {
        request: restart,
        ..update.clone()
    };
    assert!(
        refused(
            management
                .apply(&contexts::apply(UpdateBoundary::Pause), &forged)
                .await
        ),
        "a plan that no longer matches is refused"
    );
    management
        .apply(&contexts::apply(UpdateBoundary::Pause), &update)
        .await
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    reaction.resume(&contexts::resume()).await?;
    assert_eq!(reaction.configuration()?["timeoutMs"], 10);
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn a_transient_failure_returns_after_one_attempt_with_the_requested_delay() -> Result<()> {
    let server = Server::start().await?;
    server
        .state
        .push(Reply::status(429).header("retry-after", "30"));
    let mut reaction = started(base(&server)).await?;
    let started_at = Instant::now();
    let error = reaction.handle(input(7)?).await.unwrap_err();
    assert!(
        started_at.elapsed() < Duration::from_secs(5),
        "the reaction does not wait for Retry-After itself"
    );
    assert_eq!(server.state.requests().len(), 1, "one attempt per handle");
    let class = drasi_plugin_sdk::contracts::delivery_failure_class(&error)
        .context("a classified delivery failure")?;
    assert!(!class.is_permanent(), "{error:#}");
    // The graph retries the input in place no sooner than the receiver asked.
    assert_eq!(class.retry_after(), Some(Duration::from_secs(30)));
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn a_graph_retry_of_the_same_input_carries_the_same_delivery_id() -> Result<()> {
    let server = Server::start().await?;
    server.state.push(Reply::status(503));
    let mut reaction = started(base(&server)).await?;
    let error = reaction.handle(input(7)?).await.unwrap_err();
    assert!(!permanent(&error), "{error:#}");
    reaction.handle(input(7)?).await?;
    let requests = server.state.requests();
    assert_eq!(requests.len(), 2);
    let expected = format!("{OUTPUT_ID}/out/{INCARNATION}/7.0");
    for request in &requests {
        assert_eq!(
            request.header("x-drasi-delivery-id"),
            Some(expected.as_str())
        );
        assert_eq!(request.header("x-drasi-component"), Some(OUTPUT_ID));
        assert_eq!(request.header("x-drasi-port"), Some("out"));
        assert_eq!(request.header("content-type"), Some("application/json"));
    }
    assert_eq!(requests[0].body, requests[1].body);
    Ok(())
}

/// Every graph output carries its producer's incarnation, so a change
/// without a producer marker has no delivery identity: it is refused, not
/// sent under a made-up one.
#[tokio::test(flavor = "current_thread")]
async fn a_change_without_a_producer_marker_is_not_delivered() -> Result<()> {
    let server = Server::start().await?;
    let mut reaction = started(base(&server)).await?;
    let unmarked = InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in")?,
        envelope: GraphChangeCodec::encode_changes(
            &[insert("room-3", "one")],
            StreamId::try_new(STREAM)?,
            3,
            None,
        )?,
    };
    let error = reaction.handle(unmarked).await.unwrap_err();
    assert!(
        format!("{error:#}").contains("carries no producer marker"),
        "{error:#}"
    );
    assert!(server.state.requests().is_empty());
    Ok(())
}

/// A producer restarted, or removed and added again with the same ID, begins
/// a new numbering under a higher incarnation the graph assigns, and its
/// sequences start again: its deliveries never repeat an earlier run's IDs,
/// and `(incarnation, sequence)` read from the IDs orders every run's changes.
#[tokio::test(flavor = "current_thread")]
async fn delivery_ids_order_changes_across_runs() -> Result<()> {
    use drasi_plugin_sdk::contracts::{ComponentId, GraphProducerIdentity, GraphProducerProgress};
    let server = Server::start().await?;
    let mut reaction = started(base(&server)).await?;
    // Two runs: the second's clock is behind the first's incarnation, so
    // the graph assigns one above it; its sequences start again at 1.
    let first = drasi_plugin_sdk::contracts::next_incarnation(1_765_000_000_000_000, 0);
    let second = drasi_plugin_sdk::contracts::next_incarnation(1_764_999_999_000_000, first);
    let runs = [(first, [7, 8]), (second, [1, 2])];
    for (incarnation, sequences) in runs {
        for sequence in sequences {
            let mut input = input(sequence)?;
            let producer = GraphProducerIdentity::volatile(
                "instance".into(),
                "graph".into(),
                ComponentId::try_new(OUTPUT_ID)?,
                input.envelope.system().stream().clone(),
                incarnation,
            )?;
            GraphProducerProgress::annotate(&mut input.envelope, &producer, sequence)?;
            reaction.handle(input).await?;
        }
    }
    let ids: Vec<String> = server
        .state
        .requests()
        .iter()
        .map(|request| request.header("x-drasi-delivery-id").map(str::to_owned))
        .collect::<Option<_>>()
        .context("every request carries its delivery ID")?;
    let expected: Vec<String> = runs
        .iter()
        .flat_map(|(incarnation, sequences)| {
            sequences
                .iter()
                .map(move |sequence| format!("{OUTPUT_ID}/out/{incarnation}/{sequence}.0"))
        })
        .collect();
    assert_eq!(ids, expected);
    let positions: Vec<(u64, u64)> = ids
        .iter()
        .map(|id| -> Result<(u64, u64)> {
            let mut parts = id.rsplit('/');
            let sequence = parts.next().context("sequence")?;
            let incarnation = parts.next().context("incarnation")?.parse()?;
            Ok((
                incarnation,
                sequence.split('.').next().context("sequence")?.parse()?,
            ))
        })
        .collect::<Result<_>>()?;
    assert!(
        positions.windows(2).all(|pair| pair[0] < pair[1]),
        "{positions:?}"
    );
    // The same number of digits, so the IDs sort as their positions do.
    assert!(ids.windows(2).all(|pair| pair[0] < pair[1]), "{ids:?}");
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn permanent_rejections_are_not_retried() -> Result<()> {
    let server = Server::start().await?;
    server.state.push(Reply::status(400).body("bad\nrequest"));
    let mut reaction = started(base(&server)).await?;
    let error = reaction
        .handle(input(1)?)
        .await
        .err()
        .context("400 fails")?;
    let status = error
        .chain()
        .find_map(|cause| cause.downcast_ref::<crate::StatusError>())
        .context("typed status error")?;
    assert_eq!(status.status.as_u16(), 400);
    assert!(!status.retryable);
    assert_eq!(status.body, "bad\\nrequest", "the body is sanitized");
    assert!(permanent(&error), "{error:#}");
    assert_eq!(server.state.requests().len(), 1);
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn accepted_is_not_success_unless_configured() -> Result<()> {
    let server = Server::start().await?;
    server.state.status.store(202, Ordering::Release);
    let mut reaction = started(base(&server)).await?;
    let error = reaction
        .handle(input(1)?)
        .await
        .err()
        .context("202 is not Handled")?;
    assert!(permanent(&error), "202 is not retried: {error:#}");
    assert_eq!(server.state.requests().len(), 1);
    let mut accepting = started(with(
        base(&server),
        json!({"successStatusCodes": [200, 202]}),
    ))
    .await?;
    accepting.handle(input(2)?).await?;
    server.state.status.store(204, Ordering::Release);
    reaction.handle(input(3)?).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn redirects_are_not_followed() -> Result<()> {
    let server = Server::start().await?;
    server
        .state
        .push(Reply::status(302).header("location", server.url("/elsewhere")));
    let mut reaction = started(base(&server)).await?;
    assert!(reaction.handle(input(1)?).await.is_err());
    let requests = server.state.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/events");
    Ok(())
}

#[test]
fn reserved_template_headers_reject_at_construction() {
    for name in ["x-drasi-delivery-id", "X-Drasi-Component", "x-drasi-port"] {
        let configuration = json!({"url": "http://127.0.0.1:9/events",
            "outputTemplates": {"defaultTemplate": {"added": {"headers": {name: "{{sequence}}"}}}}});
        assert!(reaction(configuration).is_err(), "{name}");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn secret_headers_and_token_are_sent() -> Result<()> {
    let server = Server::start().await?;
    let mut reaction = started(with(
        base(&server),
        json!({"token": "tok", "headers": {"x-tenant": "t1"},
            "secretHeaders": {"X-Api-Key": "key-1"}}),
    ))
    .await?;
    reaction.handle(input(1)?).await?;
    let request = &server.state.requests()[0];
    assert_eq!(request.header("authorization"), Some("Bearer tok"));
    assert_eq!(request.header("x-api-key"), Some("key-1"));
    assert_eq!(request.header("x-tenant"), Some("t1"));
    let config = crate::HttpReactionConfig::parse(with(
        base(&server),
        json!({"token": "tok-secret", "secretHeaders": {"x-api-key": "key-secret"}}),
    ))?;
    let debug = format!("{config:?}");
    assert!(!debug.contains("tok-secret") && !debug.contains("key-secret"));
    assert_eq!(
        config.token.as_ref().map(SecretString::expose),
        Some("tok-secret")
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn templates_render_url_method_headers_and_body() -> Result<()> {
    let server = Server::start().await?;
    let mut reaction = started(json!({
        "baseUrl": server.url(""),
        "outputs": {"rooms": {"component": OUTPUT_ID, "port": "out"}},
        "outputTemplates": {"routes": {"rooms": {"added": {
            "method": "PUT", "url": "/rooms/{{identity.id}}",
            "headers": {"x-op": "{{operation}}"},
            "template": "{\"name\":{{json after.name}},\"alias\":\"{{output.alias}}\"}"
        }}}}
    }))
    .await?;
    reaction.handle(input(3)?).await?;
    let request = &server.state.requests()[0];
    assert_eq!(request.method, Method::PUT);
    assert_eq!(request.path, "/rooms/room-3");
    assert_eq!(request.header("x-op"), Some("ADD"));
    assert_eq!(request.json()?, json!({"name": "one", "alias": "rooms"}));
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn render_failures_follow_on_permanent_failure() -> Result<()> {
    let server = Server::start().await?;
    // The delete renders a URL off the configured origin.
    let templates = json!({"defaultTemplate": {
        "added": {"url": "/ok"},
        "deleted": {"url": "{{#if before}}/ok{{else}}http://elsewhere.example/{{identity.id}}{{/if}}"}
    }});
    let changes = [insert("r1", "one"), delete("r1")];
    let mut stall =
        started(json!({"baseUrl": server.url(""), "outputTemplates": templates})).await?;
    let error = stall.handle(envelope(1, &changes)?).await.unwrap_err();
    assert!(permanent(&error), "{error:#}");
    assert_eq!(server.state.requests().len(), 1, "the add was delivered");
    // Under skip the input's other changes are still delivered and the input
    // completes as permanently failed, so the graph counts it as skipped.
    let changes = [delete("r1"), insert("r2", "two")];
    let mut skip = started(
        json!({"baseUrl": server.url(""), "outputTemplates": templates,
        "onPermanentFailure": "skip"}),
    )
    .await?;
    let error = skip.handle(envelope(2, &changes)?).await.unwrap_err();
    assert!(permanent(&error), "{error:#}");
    assert_eq!(
        server.state.requests().len(),
        2,
        "the delete was skipped and the later add delivered"
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn unrouted_changes_are_sent_by_default_or_ignored() -> Result<()> {
    let server = Server::start().await?;
    let templates = json!({"defaultTemplate": {"added": {"url": "/added"}}});
    let changes = [insert("r1", "one"), delete("r1")];
    let mut send =
        started(json!({"baseUrl": server.url(""), "outputTemplates": templates})).await?;
    send.handle(envelope(1, &changes)?).await?;
    let requests = server.state.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].path, "/added");
    assert!(
        requests[1].path.starts_with("/changes/"),
        "{}",
        requests[1].path
    );
    let mut ignore = started(
        json!({"baseUrl": server.url(""), "outputTemplates": templates,
        "unroutedChanges": "ignore"}),
    )
    .await?;
    ignore.handle(envelope(2, &changes)?).await?;
    let requests = server.state.requests();
    assert_eq!(requests.len(), 3, "only the add was delivered");
    assert_eq!(requests[2].path, "/added");
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn routes_fall_back_per_operation_and_validate_with_the_same_rule() -> Result<()> {
    let server = Server::start().await?;
    let outputs = json!({"east.rooms": {"component": OUTPUT_ID, "port": "out"}});
    let mut routed = started(json!({
        "baseUrl": server.url(""),
        "outputs": outputs,
        "outputTemplates": {
            "routes": {
                "east.rooms": {"added": {"url": "/full"}},
                "rooms": {"deleted": {"url": "/segment"}}
            },
            "defaultTemplate": {"added": {"url": "/default"}, "deleted": {"url": "/default"}}
        }
    }))
    .await?;
    routed
        .handle(envelope(1, &[insert("r1", "one"), delete("r1")])?)
        .await?;
    let paths: Vec<_> = server
        .state
        .requests()
        .into_iter()
        .map(|request| request.path)
        .collect();
    assert_eq!(paths, ["/full", "/segment"]);
    for (route, accepted) in [
        ("east.rooms", true),
        ("rooms", true),
        ("x.east.rooms", false),
    ] {
        let configuration = json!({
            "baseUrl": server.url(""),
            "outputs": outputs,
            "outputTemplates": {"routes": {route: {"added": {"url": "/r"}}}}
        });
        assert_eq!(reaction(configuration).is_ok(), accepted, "{route}");
    }
    Ok(())
}

fn permanent(error: &anyhow::Error) -> bool {
    drasi_plugin_sdk::contracts::delivery_failure_class(error)
        .is_some_and(|class| class.is_permanent())
}

fn batch_config(server: &Server, extra: Value) -> Value {
    with(
        json!({"baseUrl": server.url(""), "batchEndpoint": "/batch",
            "adaptive": {"minBatchSize": 1, "maxBatchSize": 100, "maxWaitMs": 10}}),
        extra,
    )
}

#[tokio::test(flavor = "current_thread")]
async fn batch_template_failures_follow_on_permanent_failure() -> Result<()> {
    let server = Server::start().await?;
    let templates = json!({"defaultTemplate": {
        "added": {"template": "{\"id\":{{json identity.id}}}"},
        "deleted": {"template": "not json {{identity.id}}"}
    }});
    let changes = [insert("r1", "one"), delete("r1")];
    let mut strict = started(batch_config(&server, json!({"outputTemplates": templates}))).await?;
    assert!(
        strict
            .batching()
            .context("batching")?
            .handle_batch(vec![envelope(1, &changes)?])
            .await
            .is_err(),
        "strict never falls back to the default body"
    );
    assert!(server.state.requests().is_empty());
    let mut skip = started(batch_config(
        &server,
        json!({"outputTemplates": templates, "onPermanentFailure": "skip"}),
    ))
    .await?;
    let error = skip
        .batching()
        .context("batching")?
        .handle_batch(vec![envelope(2, &changes)?])
        .await
        .unwrap_err();
    assert!(permanent(&error), "{error:#}");
    let requests = server.state.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/batch");
    assert_eq!(requests[0].json()?, json!({"batch": [{"id": "r1"}]}));
    assert_eq!(
        requests[0].header("x-drasi-delivery-id"),
        Some(format!("{OUTPUT_ID}/out/{INCARNATION}/2.0").as_str()),
        "the identity names the changes the request carries"
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn batches_split_at_max_request_bytes() -> Result<()> {
    let server = Server::start().await?;
    let mut reaction = started(batch_config(
        &server,
        json!({"outputTemplates": {"defaultTemplate": {"added": {"template": "{\"n\":{{json after.name}}}"}}},
            "maxRequestBytes": 30}),
    ))
    .await?;
    reaction
        .batching()
        .context("batching")?
        .handle_batch(vec![envelope(
            4,
            &[insert("a", "one"), insert("b", "two"), insert("c", "six")],
        )?])
        .await?;
    let requests = server.state.requests();
    assert!(requests.len() >= 2, "{requests:?}");
    let mut items = Vec::new();
    for request in &requests {
        assert!(request.body.len() <= 30);
        items.extend(
            request.json()?["batch"]
                .as_array()
                .cloned()
                .unwrap_or_default(),
        );
    }
    assert_eq!(
        items,
        [json!({"n":"one"}), json!({"n":"two"}), json!({"n":"six"})]
    );
    let ids: std::collections::BTreeSet<_> = requests
        .iter()
        .filter_map(|request| request.header("x-drasi-delivery-id").map(str::to_owned))
        .collect();
    assert_eq!(ids.len(), requests.len(), "each request names its own run");
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn batches_split_at_max_batch_size_so_a_retry_sends_the_same_requests() -> Result<()> {
    let server = Server::start().await?;
    server.state.push(Reply::status(503));
    let mut reaction = started(with(
        batch_config(&server, json!({})),
        json!({"adaptive": {"minBatchSize": 1, "maxBatchSize": 2, "maxWaitMs": 10}}),
    ))
    .await?;
    let changes = [insert("a", "one"), insert("b", "two"), insert("c", "six")];
    let error = reaction
        .batching()
        .context("batching")?
        .handle_batch(vec![envelope(4, &changes)?])
        .await
        .unwrap_err();
    assert!(!permanent(&error), "{error:#}");
    reaction
        .batching()
        .context("batching")?
        .handle_batch(vec![envelope(4, &changes)?])
        .await?;
    let ids: Vec<_> = server
        .state
        .requests()
        .iter()
        .map(|request| request.header("x-drasi-delivery-id").map(str::to_owned))
        .collect();
    let first = Some(format!("{OUTPUT_ID}/out/{INCARNATION}/4.0-4.1"));
    assert_eq!(
        ids,
        [
            first.clone(),
            first,
            Some(format!("{OUTPUT_ID}/out/{INCARNATION}/4.2"))
        ]
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn a_dropped_in_flight_delivery_leaves_the_reaction_usable() -> Result<()> {
    let server = Server::start().await?;
    server.state.stall.store(true, Ordering::Release);
    let mut reaction = started(base(&server)).await?;
    assert!(
        tokio::time::timeout(Duration::from_millis(100), reaction.handle(input(1)?))
            .await
            .is_err(),
        "a stalled destination cannot complete the delivery"
    );
    server.state.stall.store(false, Ordering::Release);
    reaction.handle(input(1)?).await?;
    reaction.stop(&contexts::stop(StopMode::Abort)).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn private_ca_and_client_certificate() -> Result<()> {
    let ca = TestCa::new("Drasi HTTP reaction fixture CA");
    let server_pem = ca.issue(&["localhost", "127.0.0.1"], Usage::Server);
    let client_pem = ca.issue(&["localhost", "127.0.0.1"], Usage::Client);
    let server = Server::start_with(
        Some(TlsMaterial {
            certificate_pem: server_pem.certificate,
            private_key_pem: SecretString::new(server_pem.private_key),
            client_ca_pem: Some(ca.certificate_pem()),
        }),
        None,
    )
    .await?;
    let url = format!("https://127.0.0.1:{}/events", server.address.port());
    let mutual = json!({"url": url, "tlsCaPem": ca.certificate_pem(),
        "tlsClientCertificatePem": client_pem.certificate, "tlsClientPrivateKeyPem": client_pem.private_key});
    let mut reaction = started(mutual.clone()).await?;
    reaction.handle(input(1)?).await?;
    assert_eq!(server.state.requests().len(), 1);
    let mut untrusted = started(json!({"url": url})).await?;
    assert!(untrusted.handle(input(2)?).await.is_err(), "unknown CA");
    let mut anonymous = started(json!({"url": url, "tlsCaPem": ca.certificate_pem()})).await?;
    assert!(
        anonymous.handle(input(3)?).await.is_err(),
        "the server requires a client certificate"
    );
    assert_eq!(server.state.requests().len(), 1);
    Ok(())
}
