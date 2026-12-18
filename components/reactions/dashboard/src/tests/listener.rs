// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use drasi_plugin_sdk::{
    lifecycle::UpdateBoundary,
    testing::{
        network::{TestCa, Usage},
        update_request,
    },
    wire::ApplyUpdateRequest,
};
use futures::{SinkExt, StreamExt};
use reqwest::{header, StatusCode};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, Message},
};

pub(super) fn client() -> reqwest::Client {
    drasi_http_common::client::builder()
        .unwrap()
        .connect_timeout(WAIT)
        .timeout(WAIT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}
pub(super) fn url(port: u16, path: &str) -> String {
    format!("http://127.0.0.1:{port}{path}")
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;
async fn connect(port: u16, token: Option<&str>) -> Result<Socket> {
    let mut request = format!("ws://127.0.0.1:{port}/ws").into_client_request()?;
    if let Some(token) = token {
        request
            .headers_mut()
            .insert("authorization", format!("Bearer {token}").parse()?);
    }
    Ok(connect_async(request).await?.0)
}
async fn next(socket: &mut Socket) -> Value {
    tokio::time::timeout(WAIT, async {
        loop {
            if let Some(Ok(Message::Text(text))) = socket.next().await {
                let value: Value = serde_json::from_str(&text).unwrap();
                if value["type"] != "heartbeat" {
                    return value;
                }
            }
        }
    })
    .await
    .unwrap()
}
async fn subscribe(socket: &mut Socket) -> Value {
    socket
        .send(Message::Text(
            json!({"type":"subscribe","queries":["q"]})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    next(socket).await
}

#[tokio::test]
async fn ui_assets_definitions_and_drafts_remain_available_and_bounded() -> Result<()> {
    let port = free_port();
    let mut reaction = started(with(
        base(port),
        json!({"dashboards":[dashboard()],"maxDraftDashboards":1}),
    ))
    .await?;
    let client = client();
    let page = client.get(url(port, "/")).send().await?;
    assert_eq!(page.status(), StatusCode::OK);
    assert!(page.headers()[header::CONTENT_SECURITY_POLICY]
        .to_str()?
        .contains("frame-ancestors 'none'"));
    assert!(page.text().await?.contains("Drasi Dashboard"));
    let asset = client.get(url(port, "/assets/js/app.js")).send().await?;
    let etag = asset.headers()[header::ETAG].clone();
    assert_eq!(
        client
            .get(url(port, "/assets/js/app.js"))
            .header(header::IF_NONE_MATCH, etag)
            .send()
            .await?
            .status(),
        StatusCode::NOT_MODIFIED
    );
    let dashboards: Value = client
        .get(url(port, "/api/dashboards"))
        .send()
        .await?
        .json()
        .await?;
    assert_eq!(dashboards[0]["readOnly"], true);
    assert_eq!(
        client
            .delete(url(port, "/api/dashboards/warehouse"))
            .send()
            .await?
            .status(),
        StatusCode::CONFLICT
    );
    let body = json!({"name":"Draft","widgets":[]});
    let created: Value = client
        .post(url(port, "/api/dashboards"))
        .json(&body)
        .send()
        .await?
        .json()
        .await?;
    let path = format!("/api/dashboards/{}", created["id"].as_str().unwrap());
    assert_eq!(created["readOnly"], false);
    assert_eq!(
        client
            .post(url(port, "/api/dashboards"))
            .json(&body)
            .send()
            .await?
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        client
            .put(url(port, &path))
            .json(&json!({"name":"Edited","widgets":[]}))
            .send()
            .await?
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        client.delete(url(port, &path)).send().await?.status(),
        StatusCode::NO_CONTENT
    );
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    Ok(())
}

#[tokio::test]
async fn snapshot_then_tail_has_no_gaps_and_renders_generic_binding_metadata() -> Result<()> {
    let port = free_port();
    let mut reaction = started(base(port)).await?;
    reaction
        .snapshot_reader(&PortId::input())
        .unwrap()
        .replace_snapshot(input(&[insert("a", 1)], 1))
        .await?;
    let mut socket = connect(port, None).await?;
    let snapshot = subscribe(&mut socket).await;
    assert_eq!(snapshot["type"], "query_snapshot");
    assert_eq!(snapshot["rows"][0]["v"]["value"], 1);
    assert!(snapshot.get("epoch").is_none());
    reaction
        .handle(input(
            &[SourceChange::Replace {
                element: element("a", &[("value", 2)]),
            }],
            2,
        ))
        .await?;
    let change = next(&mut socket).await;
    assert_eq!(change["type"], "query_result");
    assert_eq!(change["component"], PRODUCER);
    assert_eq!(change["port"], "out");
    assert_eq!(change["results"][0]["after"], json!({"value":2}));
    assert_eq!(
        change["revision"].as_u64().unwrap(),
        snapshot["revision"].as_u64().unwrap() + 1
    );
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    assert!(std::net::TcpListener::bind(("127.0.0.1", port)).is_ok());
    Ok(())
}

#[tokio::test]
async fn tokens_sessions_query_exchange_cors_and_pause_are_enforced() -> Result<()> {
    let port = free_port();
    let mut reaction = started(with(
        base(port),
        json!({"authToken":TOKEN,"authTokenSecondary":"secondary-token-012345",
        "corsAllowedOrigins":["https://allowed.example"]}),
    ))
    .await?;
    let client = client();
    assert_eq!(
        client.get(url(port, "/api/queries")).send().await?.status(),
        StatusCode::UNAUTHORIZED
    );
    for token in [TOKEN, "secondary-token-012345"] {
        assert_eq!(
            client
                .get(url(port, "/api/queries"))
                .bearer_auth(token)
                .send()
                .await?
                .status(),
            StatusCode::OK
        );
    }
    let login = client
        .post(url(port, "/api/session"))
        .json(&json!({"token":TOKEN}))
        .send()
        .await?;
    assert_eq!(login.status(), StatusCode::NO_CONTENT);
    let cookie = login.headers()[header::SET_COOKIE].to_str()?.to_owned();
    assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict"));
    let cookie = cookie.split(';').next().unwrap();
    assert_eq!(
        client
            .get(url(port, "/api/queries"))
            .header(header::COOKIE, cookie)
            .send()
            .await?
            .status(),
        StatusCode::OK
    );
    let exchange = client
        .get(url(port, &format!("/?access_token={TOKEN}")))
        .send()
        .await?;
    assert_eq!(exchange.status(), StatusCode::SEE_OTHER);
    assert_eq!(exchange.headers()[header::LOCATION], "/");
    let refused = client
        .get(url(port, "/api/queries"))
        .bearer_auth(TOKEN)
        .header(header::ORIGIN, "https://denied.example")
        .send()
        .await?;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let allowed = client
        .get(url(port, "/api/queries"))
        .bearer_auth(TOKEN)
        .header(header::ORIGIN, "https://allowed.example")
        .send()
        .await?;
    assert_eq!(
        allowed.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
        "https://allowed.example"
    );
    let mut socket = connect(port, Some(TOKEN)).await?;
    assert_eq!(subscribe(&mut socket).await["type"], "query_snapshot");
    reaction.pause(&contexts::pause()).await?;
    for path in ["/api/queries", "/api/queries/q/snapshot"] {
        assert_eq!(
            client
                .get(url(port, path))
                .bearer_auth(TOKEN)
                .send()
                .await?
                .status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
    }
    assert_eq!(
        client
            .post(url(port, "/api/session"))
            .json(&json!({"token":TOKEN}))
            .send()
            .await?
            .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        client
            .get(url(port, &format!("/?access_token={TOKEN}")))
            .send()
            .await?
            .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert!(connect(port, Some(TOKEN)).await.is_err());
    socket
        .send(Message::Text(
            json!({"type":"subscribe","queries":["q"]})
                .to_string()
                .into(),
        ))
        .await?;
    assert_eq!(next(&mut socket).await["type"], "error");
    assert!(reaction
        .handle(input(&[insert("paused", 1)], 1))
        .await
        .is_err());
    reaction.resume(&contexts::resume()).await?;
    assert_eq!(
        client
            .get(url(port, "/api/queries"))
            .bearer_auth(TOKEN)
            .send()
            .await?
            .status(),
        StatusCode::OK
    );
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    Ok(())
}

#[tokio::test]
async fn live_token_rotation_revokes_already_connected_sessions() -> Result<()> {
    let port = free_port();
    let config = with(base(port), json!({"authToken":TOKEN}));
    let mut reaction = started(config.clone()).await?;
    let mut socket = connect(port, Some(TOKEN)).await?;
    assert_eq!(subscribe(&mut socket).await["type"], "query_snapshot");
    let mut request = update_request(
        &DashboardReactionFactory,
        &ComponentId::try_new(ID)?,
        config.clone(),
        with(config, json!({"authToken":"rotated-0123456789abcdef"})),
    );
    request.current.inputs = inputs();
    request.proposed.inputs = inputs();
    let management = reaction.management().unwrap();
    let assessment = management.assess(&request)?;
    let update = ApplyUpdateRequest {
        operation_id: "rotate".into(),
        request,
        plan: assessment.plan().unwrap(),
        live_facts: None,
    };
    reaction.pause(&contexts::pause()).await?;
    reaction
        .management()
        .unwrap()
        .apply(&contexts::apply(UpdateBoundary::Pause), &update)
        .await?;
    reaction.resume(&contexts::resume()).await?;
    let closed = tokio::time::timeout(WAIT, async {
        while let Some(Ok(message)) = socket.next().await {
            if let Message::Close(frame) = message {
                return frame.map(|frame| frame.code);
            }
        }
        None
    })
    .await?;
    assert_eq!(
        closed,
        Some(tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Policy)
    );
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    Ok(())
}

#[tokio::test]
async fn subscriber_caps_rate_limits_and_header_deadline_are_enforced() -> Result<()> {
    let port = free_port();
    let mut reaction = started(with(base(port), json!({"maxSubscribers":1}))).await?;
    let _socket = connect(port, None).await?;
    assert!(connect(port, None).await.is_err());
    reaction.stop(&contexts::stop(StopMode::Abort)).await?;
    // The shared listener owns HTTP transports; upgraded sockets are owned
    // separately by the session tracker and its subscriber cap.
    let port = free_port();
    let mut reaction = started(with(
        base(port),
        json!({"maxConnections":1,"headerReadTimeoutMs":250}),
    ))
    .await?;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stalled = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
    stalled.write_all(b"GET / HTTP/1.1\r\nHost: ").await?;
    let mut byte = [0];
    let mut excess = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
    assert!(matches!(
        tokio::time::timeout(WAIT, excess.read(&mut byte)).await?,
        Ok(0) | Err(_)
    ));
    assert_eq!(
        tokio::time::timeout(WAIT, stalled.read(&mut byte)).await??,
        0
    );
    reaction.stop(&contexts::stop(StopMode::Abort)).await?;
    let port = free_port();
    let mut reaction = started(with(
        base(port),
        json!({"rateLimitPerSecond":1,"rateLimitBurst":1}),
    ))
    .await?;
    let client = client();
    assert_eq!(
        client.get(url(port, "/api/queries")).send().await?.status(),
        StatusCode::OK
    );
    assert_eq!(
        client
            .post(url(port, "/api/session"))
            .json(&json!({"token":"invalid"}))
            .send()
            .await?
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    Ok(())
}

#[tokio::test]
async fn overflow_is_terminal_and_is_reported_to_existing_browsers_and_new_reads() -> Result<()> {
    use drasi_plugin_sdk::lifecycle::{FailureKind, LifecycleError};
    let port = free_port();
    let mut reaction = started(with(
        base(port),
        json!({"maxSnapshotRows":1,"onPermanentFailure":"skip"}),
    ))
    .await?;
    reaction.handle(input(&[insert("a", 1)], 1)).await?;
    let mut socket = connect(port, None).await?;
    assert_eq!(
        subscribe(&mut socket).await["rows"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let error = reaction
        .handle(input(&[insert("b", 2)], 2))
        .await
        .unwrap_err();
    assert_eq!(
        error.downcast_ref::<LifecycleError>().unwrap().kind(),
        FailureKind::Permanent
    );
    let failure = next(&mut socket).await;
    assert_eq!(failure["type"], "query_error");
    assert_eq!(failure["code"], "TOO_LARGE");
    assert_eq!(
        client()
            .get(url(port, "/api/queries/q/snapshot"))
            .send()
            .await?
            .status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    Ok(())
}

#[tokio::test]
async fn shared_listener_enforces_tls_and_mutual_tls() -> Result<()> {
    let ca = TestCa::new("Dashboard listener CA");
    let server = ca.issue(&["127.0.0.1"], Usage::Server);
    let identity = ca.issue(&["browser"], Usage::Client);
    let port = free_port();
    let mut reaction = started(with(
        base(port),
        json!({"tlsCertificatePem":server.certificate,
        "tlsPrivateKeyPem":server.private_key,"tlsClientCaPem":ca.certificate_pem()}),
    ))
    .await?;
    let tls = drasi_http_common::client::rustls_config(
        Some(&ca.certificate_pem()),
        Some(drasi_http_common::client::IdentityPem {
            certificate: &identity.certificate,
            private_key: &identity.private_key,
        }),
    )?;
    let client = drasi_http_common::client::builder_with(tls)
        .timeout(WAIT)
        .build()?;
    assert_eq!(
        client
            .get(format!("https://127.0.0.1:{port}/api/queries"))
            .send()
            .await?
            .status(),
        StatusCode::OK
    );
    let no_identity = drasi_http_common::client::builder_with(
        drasi_http_common::client::rustls_config(Some(&ca.certificate_pem()), None)?,
    )
    .timeout(WAIT)
    .build()?;
    assert!(no_identity
        .get(format!("https://127.0.0.1:{port}/api/queries"))
        .send()
        .await
        .is_err());
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    Ok(())
}
