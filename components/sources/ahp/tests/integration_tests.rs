// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! End-to-end tests: AHP source + bootstrap provider + continuous queries
//! against the in-process mock AHP host (real WebSocket, real AHP wire
//! format, official `ahp` reducers).

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use drasi_ahp_common::ahp_types::actions::StateAction;
use drasi_ahp_common::ahp_types::state::{
    AutomationState, ChangesSummary, ChatState, SessionState,
};
use drasi_ahp_common::mock::MockAhpHost;
use drasi_bootstrap_ahp::AhpBootstrapProvider;
use drasi_lib::{DrasiLib, Query};
use drasi_source_ahp::{AhpSource, AhpSourceBuilder};
use serde_json::{json, Value};

const SOURCE_ID: &str = "agents";

fn session_state(title: &str, status: u32) -> SessionState {
    let id = title.to_lowercase().replace(' ', "-");
    serde_json::from_value(json!({
        "provider": "copilot",
        "title": title,
        "status": status,
        "lifecycle": "ready",
        "activeClients": [],
        "chats": [{
            "resource": format!("ahp-chat:/{id}"),
            "title": "Main",
            "status": status,
            "modifiedAt": "2026-01-01T00:00:00.000Z"
        }],
        "defaultChat": format!("ahp-chat:/{id}")
    }))
    .expect("valid session state")
}

fn action(value: Value) -> StateAction {
    serde_json::from_value(value).expect("valid action")
}

async fn start_host() -> Result<MockAhpHost> {
    let host = MockAhpHost::start().await?;
    host.set_agents(vec![serde_json::from_value(json!({
        "provider": "copilot",
        "displayName": "GitHub Copilot",
        "description": "Coding agent",
        "models": []
    }))?])?;
    host.add_session("ahp-session:/s1", session_state("Fix login", 1));
    host.add_session("ahp-session:/s2", session_state("Write docs", 8));
    Ok(host)
}

async fn build_core(host: &MockAhpHost, queries: &[(&str, &str)]) -> Result<Arc<DrasiLib>> {
    build_core_with(host, queries, |b| b).await
}

async fn build_core_with(
    host: &MockAhpHost,
    queries: &[(&str, &str)],
    customize: impl FnOnce(AhpSourceBuilder) -> AhpSourceBuilder,
) -> Result<Arc<DrasiLib>> {
    let source = customize(
        AhpSource::builder(SOURCE_ID)
            .with_url(host.url())
            .with_keepalive_interval(Duration::from_millis(500))
            .with_reconnect_delay(Duration::from_millis(100), Duration::from_millis(500)),
    )
    .build()?;
    let mut builder = DrasiLib::builder().with_id("ahp-test").with_source(source);
    for (id, cypher) in queries {
        builder = builder.with_query(
            Query::cypher(*id)
                .query(*cypher)
                .from_source(SOURCE_ID)
                .auto_start(true)
                .enable_bootstrap(true)
                .build(),
        );
    }
    let core = Arc::new(builder.build().await?);
    core.start().await?;
    Ok(core)
}

async fn wait_for(
    core: &DrasiLib,
    query_id: &str,
    predicate: impl Fn(&[Value]) -> bool,
) -> Result<Vec<Value>> {
    let start = Instant::now();
    loop {
        if let Ok(results) = core.get_query_results(query_id).await {
            if predicate(&results) {
                return Ok(results);
            }
            if start.elapsed() > Duration::from_secs(20) {
                anyhow::bail!("timed out waiting on '{query_id}'; latest results: {results:?}");
            }
        } else if start.elapsed() > Duration::from_secs(20) {
            anyhow::bail!("timed out waiting on '{query_id}'");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

const SESSIONS_QUERY: &str = "MATCH (s:Session)-[:USES_AGENT]->(a:Agent) \
     RETURN s.id AS id, s.title AS title, s.state AS state, a.displayName AS agent";
const INPUT_QUERY: &str =
    "MATCH (s:Session)-[:NEEDS_INPUT]->(r:InputRequest)-[:IN_CHAT]->(c:Chat) \
     RETURN s.title AS session, r.message AS message, c.title AS chat";

#[tokio::test(flavor = "multi_thread")]
async fn bootstraps_and_streams_session_changes() -> Result<()> {
    let host = start_host().await?;
    let core = build_core(
        &host,
        &[("sessions", SESSIONS_QUERY), ("input", INPUT_QUERY)],
    )
    .await?;

    let results = wait_for(&core, "sessions", |r| r.len() == 2).await?;
    assert!(results
        .iter()
        .all(|r| r["agent"] == json!("GitHub Copilot")));
    wait_for(&core, "input", |r| r.is_empty()).await?;

    // Agent asks for input -> appears as InputRequest.
    host.dispatch(
        "ahp-session:/s2",
        action(json!({
            "type": "session/inputNeededSet",
            "request": {
                "kind": "chatInput", "id": "q1", "chat": "ahp-chat:/write-docs",
                "request": {"id": "q1", "message": "Which audience?"}
            }
        })),
    )?;
    let results = wait_for(&core, "input", |r| r.len() == 1).await?;
    assert_eq!(results[0]["message"], json!("Which audience?"));
    assert_eq!(results[0]["chat"], json!("Main"));

    // Answered -> removed.
    host.dispatch(
        "ahp-session:/s2",
        action(json!({"type": "session/inputNeededRemoved", "id": "q1"})),
    )?;
    wait_for(&core, "input", |r| r.is_empty()).await?;

    // Title change flows through the session reducer.
    host.dispatch(
        "ahp-session:/s1",
        action(json!({"type": "session/titleChanged", "title": "Fix login flow"})),
    )?;
    wait_for(&core, "sessions", |r| {
        r.iter().any(|x| x["title"] == json!("Fix login flow"))
    })
    .await?;

    // Catalogue: new session added, then one removed.
    host.add_session("ahp-session:/s3", session_state("Refactor", 1));
    wait_for(&core, "sessions", |r| r.len() == 3).await?;
    host.remove_session("ahp-session:/s1");
    let results = wait_for(&core, "sessions", |r| r.len() == 2).await?;
    assert!(results.iter().all(|r| r["id"] != json!("s1")));

    core.stop().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn summary_changes_drive_file_change_queries() -> Result<()> {
    let host = start_host().await?;
    let core = build_core(
        &host,
        &[
            (
                "big",
                "MATCH (s:Session) WHERE s.filesChanged > 10 \
                 RETURN s.title AS title, s.filesChanged AS files",
            ),
            (
                "failed",
                "MATCH (s:Session) WHERE s.hasError = true RETURN s.title AS title",
            ),
        ],
    )
    .await?;
    wait_for(&core, "big", |r| r.is_empty()).await?;
    wait_for(&core, "failed", |r| r.is_empty()).await?;

    host.set_session_status("ahp-session:/s2", 2);
    let results = wait_for(&core, "failed", |r| r.len() == 1).await?;
    assert_eq!(results[0]["title"], json!("Write docs"));

    host.set_session_changes(
        "ahp-session:/s1",
        ChangesSummary {
            additions: Some(400),
            deletions: Some(20),
            files: Some(25),
        },
    );
    let results = wait_for(&core, "big", |r| r.len() == 1).await?;
    assert_eq!(results[0]["files"], json!(25));
    core.stop().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn resynchronises_after_connection_loss() -> Result<()> {
    let host = start_host().await?;
    let core = build_core(&host, &[("sessions", SESSIONS_QUERY)]).await?;
    wait_for(&core, "sessions", |r| r.len() == 2).await?;
    // Wait until the streaming connection is up alongside the closed bootstrap one.
    host.wait_until(Duration::from_secs(10), |h| h.connection_count() > 0)
        .await?;

    host.disconnect_all();
    // Changes made while the source is disconnected are not pushed to it.
    host.remove_session("ahp-session:/s2");
    host.add_session("ahp-session:/s4", session_state("Offline change", 2));

    let results = wait_for(&core, "sessions", |r| {
        r.len() == 2
            && r.iter().any(|x| x["id"] == json!("s4"))
            && r.iter().all(|x| x["id"] != json!("s2"))
    })
    .await?;
    let s4 = results
        .iter()
        .find(|x| x["id"] == json!("s4"))
        .expect("s4 present");
    assert_eq!(s4["state"], json!("error"));
    core.stop().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn mirrors_automation_runs() -> Result<()> {
    let host = start_host().await?;
    let entry = |status: Value| {
        json!({
            "resource": "ahp-automation:/nightly",
            "definition": {
                "title": "Nightly triage",
                "message": {"text": "Triage new issues", "origin": {"kind": "user"}},
                "session": {},
                "enabled": true,
                "triggers": []
            },
            "runs": [{
                "resource": "ahp-automation-run:/r1",
                "automation": "ahp-automation:/nightly",
                "origin": {"kind": "manual"},
                "lifecycle": status,
                "sessionCount": 1
            }],
            "operations": [],
            "createdAt": "2026-01-01T00:00:00.000Z",
            "modifiedAt": "2026-01-01T00:00:00.000Z"
        })
    };
    let catalogue: AutomationState = serde_json::from_value(json!({
        "entries": [entry(json!({
            "status": "running",
            "createdAt": "2026-01-01T00:00:00.000Z",
            "startedAt": "2026-01-01T00:00:01.000Z"
        }))]
    }))?;
    host.enable_automations(catalogue);

    let core = build_core(
        &host,
        &[(
            "runs",
            "MATCH (a:Automation)-[:HAS_RUN]->(r:AutomationRun) \
             RETURN a.title AS automation, r.status AS status",
        )],
    )
    .await?;
    let results = wait_for(&core, "runs", |r| r.len() == 1).await?;
    assert_eq!(results[0]["status"], json!("running"));

    host.dispatch(
        "ahp-automations://",
        action(json!({
            "type": "automation/set",
            "automation": entry(json!({
                "status": "failed",
                "createdAt": "2026-01-01T00:00:00.000Z",
                "completedAt": "2026-01-01T00:05:00.000Z",
                "error": {"errorType": "timeout", "message": "Run timed out"}
            }))
        })),
    )?;
    wait_for(&core, "runs", |r| {
        r.len() == 1 && r[0]["status"] == json!("failed")
    })
    .await?;
    core.stop().await?;
    Ok(())
}

/// A local socket path that is removed (Unix) when dropped.
struct LocalSocket {
    path: String,
}

impl Drop for LocalSocket {
    fn drop(&mut self) {
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Serve `target` (a TCP `host:port`) on a fresh local socket, the way VS
/// Code's own agent host exposes AHP on a named pipe / Unix socket. The
/// socket file is removed when the returned guard is dropped.
fn local_socket_proxy(target: String) -> Result<LocalSocket> {
    async fn pipe(
        mut local: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
        target: String,
    ) {
        if let Ok(mut tcp) = tokio::net::TcpStream::connect(target).await {
            let _ = tokio::io::copy_bidirectional(&mut local, &mut tcp).await;
        }
    }
    #[cfg(windows)]
    {
        use tokio::net::windows::named_pipe::ServerOptions;
        let path = format!(r"\\.\pipe\drasi-ahp-test-{}", unique_suffix());
        let mut server = ServerOptions::new()
            .first_pipe_instance(true)
            .create(&path)?;
        let name = path.clone();
        tokio::spawn(async move {
            loop {
                if server.connect().await.is_err() {
                    return;
                }
                let Ok(next) = ServerOptions::new().create(&name) else {
                    return;
                };
                let connected = std::mem::replace(&mut server, next);
                tokio::spawn(pipe(connected, target.clone()));
            }
        });
        Ok(LocalSocket { path })
    }
    #[cfg(unix)]
    {
        let path = std::env::temp_dir()
            .join(format!("drasi-ahp-test-{}.sock", unique_suffix()))
            .to_string_lossy()
            .into_owned();
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path)?;
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(pipe(stream, target.clone()));
            }
        });
        Ok(LocalSocket { path })
    }
}

/// Unique per process, call, and start time, so a reused pid never collides
/// with a socket left behind by an earlier run.
fn unique_suffix() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    format!(
        "{}-{}-{nanos}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn connects_over_a_local_socket() -> Result<()> {
    let host = start_host().await?;
    let target = host.url().trim_start_matches("ws://").to_string();
    let socket = local_socket_proxy(target)?;
    let source = AhpSource::builder(SOURCE_ID)
        // The URL only supplies the request path and query over the socket.
        .with_url("ws://localhost/?tkn=secret")
        .with_socket_path(&socket.path)
        .build()?;
    let core = Arc::new(
        DrasiLib::builder()
            .with_id("ahp-socket-test")
            .with_source(source)
            .with_query(
                Query::cypher("sessions")
                    .query(SESSIONS_QUERY)
                    .from_source(SOURCE_ID)
                    .auto_start(true)
                    .enable_bootstrap(true)
                    .build(),
            )
            .build()
            .await?,
    );
    core.start().await?;
    wait_for(&core, "sessions", |r| r.len() == 2).await?;
    host.add_session("ahp-session:/s3", session_state("Refactor", 1));
    wait_for(&core, "sessions", |r| r.len() == 3).await?;
    core.stop().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn rejected_bearer_token_fails_start() -> Result<()> {
    let host = start_host().await?;
    host.require_bearer_token(Some("right".into()));

    let wrong = AhpSource::builder("wrong")
        .with_url(host.url())
        .with_bearer_token("wrong")
        .build()?;
    let err = drasi_lib::Source::start(&wrong)
        .await
        .expect_err("must fail");
    assert!(format!("{err:#}").contains("rejected"), "{err:#}");
    assert_eq!(
        drasi_lib::Source::status(&wrong).await,
        drasi_lib::channels::ComponentStatus::Error
    );

    let right = AhpSource::builder("right")
        .with_url(host.url())
        .with_bearer_token("right")
        .build()?;
    drasi_lib::Source::start(&right).await?;
    assert_eq!(
        drasi_lib::Source::status(&right).await,
        drasi_lib::channels::ComponentStatus::Running
    );
    drasi_lib::Source::stop(&right).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn excludes_archived_sessions_when_configured() -> Result<()> {
    let host = start_host().await?;
    let source = AhpSource::builder(SOURCE_ID)
        .with_url(host.url())
        .with_include_archived(false)
        .build()?;
    let core = Arc::new(
        DrasiLib::builder()
            .with_id("ahp-archive-test")
            .with_source(source)
            .with_query(
                Query::cypher("active")
                    .query("MATCH (s:Session) RETURN s.id AS id")
                    .from_source(SOURCE_ID)
                    .auto_start(true)
                    .enable_bootstrap(true)
                    .build(),
            )
            .build()
            .await?,
    );
    core.start().await?;
    wait_for(&core, "active", |r| r.len() == 2).await?;

    host.dispatch(
        "ahp-session:/s1",
        action(json!({"type": "session/isArchivedChanged", "isArchived": true})),
    )?;
    let results = wait_for(&core, "active", |r| r.len() == 1).await?;
    assert_eq!(results[0]["id"], json!("s2"));
    core.stop().await?;
    Ok(())
}

// ── Regression tests for review feedback ───────────────────────────────────

const CHATS_QUERY: &str =
    "MATCH (s:Session)-[:HAS_CHAT]->(c:Chat) RETURN s.id AS id, c.title AS chat";

async fn wait_until(what: &str, condition: impl Fn() -> bool) -> Result<()> {
    let start = Instant::now();
    while !condition() {
        if start.elapsed() > Duration::from_secs(10) {
            anyhow::bail!("timed out waiting for {what}");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

fn client_config(host: &MockAhpHost) -> drasi_ahp_common::AhpClientConfig {
    drasi_ahp_common::AhpClientConfig::new(host.url())
}

/// The event queue is bounded; overflowing it closes the connection after
/// delivering every queued event instead of dropping events silently.
#[tokio::test(flavor = "multi_thread")]
async fn event_queue_overflow_closes_connection() -> Result<()> {
    use drasi_ahp_common::client::ServerEvent;
    let host = start_host().await?;
    let mut config = client_config(&host);
    config.event_buffer_capacity = 4;
    let mut session = drasi_ahp_common::AhpSession::open(config).await?;
    for i in 0..30 {
        host.dispatch(
            "ahp-session:/s1",
            action(json!({"type": "session/titleChanged", "title": format!("t{i}")})),
        )?;
    }
    // Nothing has been drained yet, so the bounded queue must overflow and the
    // client must close the connection. Observe that from the host side before
    // draining so the outcome does not depend on scheduling.
    wait_until("client to close the overflowing connection", || {
        host.connection_count() == 0
    })
    .await?;
    let mut delivered = 0;
    let reason = loop {
        match tokio::time::timeout(Duration::from_secs(5), session.next_event()).await? {
            ServerEvent::Closed(reason) => break reason,
            _ => delivered += 1,
        }
    };
    assert!(reason.contains("overflow"), "{reason}");
    // Each title change emits two notifications; the 4 queued ones are all
    // delivered before Closed.
    assert_eq!(
        delivered, 4,
        "every queued event is delivered before Closed"
    );
    Ok(())
}

/// After an overflow the source reconnects and resynchronises, so the final
/// state still reaches queries.
#[tokio::test(flavor = "multi_thread")]
async fn source_resynchronises_after_event_queue_overflow() -> Result<()> {
    let host = start_host().await?;
    let core = build_core_with(&host, &[("sessions", SESSIONS_QUERY)], |b| {
        b.with_event_buffer_capacity(4)
    })
    .await?;
    wait_for(&core, "sessions", |r| r.len() == 2).await?;

    // Block the consumer in a slow subscribe while a burst arrives.
    host.delay_subscribes(Duration::from_millis(400));
    host.add_session("ahp-session:/s3", session_state("Refactor", 1));
    for i in 0..50 {
        host.dispatch(
            "ahp-session:/s1",
            action(json!({"type": "session/titleChanged", "title": format!("t{i}")})),
        )?;
    }
    wait_for(&core, "sessions", |r| {
        r.len() == 3 && r.iter().any(|x| x["title"] == json!("t49"))
    })
    .await?;
    core.stop().await?;
    Ok(())
}

/// stop() during startup must stop ingestion, and the startup must not later
/// overwrite `Stopped` with `Running`.
#[tokio::test(flavor = "multi_thread")]
async fn stop_during_startup_wins() -> Result<()> {
    use drasi_lib::channels::ComponentStatus;
    // A listener that never completes the WebSocket handshake: an accepted
    // connection proves start() is in its connect loop.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let source = Arc::new(
        AhpSource::builder("starting")
            .with_url(format!("ws://{}", listener.local_addr()?))
            .with_reconnect_delay(Duration::from_millis(50), Duration::from_millis(50))
            .with_startup_sync_timeout(Duration::from_secs(30))
            .build()?,
    );
    let starter = {
        let source = source.clone();
        tokio::spawn(async move { drasi_lib::Source::start(source.as_ref()).await })
    };
    let (attempt, _) = tokio::time::timeout(Duration::from_secs(10), listener.accept()).await??;
    // Later attempts are refused, so startup keeps retrying.
    drop(listener);
    drop(attempt);
    assert_eq!(
        drasi_lib::Source::status(source.as_ref()).await,
        ComponentStatus::Starting
    );
    drasi_lib::Source::stop(source.as_ref()).await?;
    assert_eq!(
        drasi_lib::Source::status(source.as_ref()).await,
        ComponentStatus::Stopped
    );
    tokio::time::timeout(Duration::from_secs(5), starter).await???;
    assert_eq!(
        drasi_lib::Source::status(source.as_ref()).await,
        ComponentStatus::Stopped
    );
    Ok(())
}

/// A cancelled start() leaves `Starting` behind; stop() must still clean up.
#[tokio::test(flavor = "multi_thread")]
async fn stop_after_cancelled_start_cleans_up() -> Result<()> {
    use drasi_lib::channels::ComponentStatus;
    let host = start_host().await?;
    host.delay_subscribes(Duration::from_secs(5));
    let source = AhpSource::builder("cancelled")
        .with_url(host.url())
        .with_startup_sync_timeout(Duration::from_secs(30))
        .build()?;
    {
        // Cancel start() once it is blocked on the (delayed) subscribe.
        let start = drasi_lib::Source::start(&source);
        tokio::pin!(start);
        tokio::select! {
            result = &mut start => anyhow::bail!("start should still be waiting: {result:?}"),
            ready = host.wait_until(Duration::from_secs(10), |h| h.request_count("subscribe") >= 1) => ready?,
        }
    }
    assert_eq!(
        drasi_lib::Source::status(&source).await,
        ComponentStatus::Starting
    );
    assert_eq!(host.connection_count(), 1);
    drasi_lib::Source::stop(&source).await?;
    assert_eq!(
        drasi_lib::Source::status(&source).await,
        ComponentStatus::Stopped
    );
    wait_until("ingestion connection to close", || {
        host.connection_count() == 0
    })
    .await
}

/// A session the host refuses to open (for example VS Code's "Provider
/// copilotcli is not ready to open …") is skipped, not fatal: open() and the
/// bootstrap provider succeed with the rest of the host. A session that no
/// longer exists is skipped too.
#[tokio::test(flavor = "multi_thread")]
async fn refused_and_missing_sessions_are_skipped() -> Result<()> {
    use drasi_ahp_common::ahp_types::errors::ahp_error_codes::SESSION_NOT_FOUND;
    use drasi_lib::bootstrap::{BootstrapContext, BootstrapProvider, BootstrapRequest};
    let host = start_host().await?;

    host.fail_session_subscribes(Some(-32603));
    let session = drasi_ahp_common::AhpSession::open(client_config(&host)).await?;
    assert!(session
        .subscriptions()
        .iter()
        .all(|s| !s.starts_with("ahp-session:")));
    assert!(
        session.next_retry_at().is_some(),
        "refused sessions are retried"
    );
    assert_eq!(session.mirror().sessions().len(), 2, "summaries still load");
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    let bootstrap = AhpBootstrapProvider::builder()
        .with_url(host.url())
        .build()?;
    bootstrap
        .bootstrap(
            BootstrapRequest {
                query_id: "q".into(),
                node_labels: vec![],
                relation_labels: vec![],
                request_id: "r".into(),
            },
            &BootstrapContext::new_minimal("server".into(), SOURCE_ID.into()),
            tx,
            None,
        )
        .await?;
    assert!(rx.recv().await.is_some(), "bootstrap returns the summaries");

    host.fail_session_subscribes(Some(SESSION_NOT_FOUND));
    let session = drasi_ahp_common::AhpSession::open(client_config(&host)).await?;
    assert!(session
        .subscriptions()
        .iter()
        .all(|s| !s.starts_with("ahp-session:")));
    assert!(
        session.next_retry_at().is_none(),
        "missing sessions are not retried"
    );
    Ok(())
}

/// A session refused while streaming is projected from its summary without
/// reconnecting, and subscribed once a later retry succeeds.
#[tokio::test(flavor = "multi_thread")]
async fn refused_streaming_subscription_is_retried_without_reconnecting() -> Result<()> {
    let host = start_host().await?;
    let core = build_core(&host, &[("chats", CHATS_QUERY)]).await?;
    wait_for(&core, "chats", |r| r.len() == 2).await?;
    let connections = host.request_count("initialize");

    host.fail_session_subscribes(Some(-32603));
    host.add_session("ahp-session:/s3", session_state("Refactor", 1));
    let results = wait_for(&core, "chats", |r| r.len() == 3).await?;
    assert!(results.iter().any(|r| r["id"] == json!("s3")));
    host.wait_until(Duration::from_secs(20), |h| {
        h.subscribe_count("ahp-session:/s3") >= 1
    })
    .await?;
    assert!(!host.is_subscribed("ahp-session:/s3"));

    host.fail_session_subscribes(None);
    host.wait_until(Duration::from_secs(20), |h| {
        h.is_subscribed("ahp-session:/s3")
    })
    .await?;
    assert_eq!(
        host.request_count("initialize"),
        connections,
        "a refused channel must not force a reconnect"
    );
    core.stop().await?;
    Ok(())
}

/// Keepalive ticks must not cancel an event that is being applied (here a
/// slow session subscription triggered by `root/sessionAdded`).
#[tokio::test(flavor = "multi_thread")]
async fn keepalive_does_not_cancel_event_processing() -> Result<()> {
    let host = start_host().await?;
    let core = build_core_with(&host, &[("chats", CHATS_QUERY)], |b| {
        b.with_keepalive_interval(Duration::from_millis(10))
    })
    .await?;
    wait_for(&core, "chats", |r| r.len() == 2).await?;

    host.delay_subscribes(Duration::from_millis(300));
    host.add_session("ahp-session:/s3", session_state("Refactor", 1));
    let results = wait_for(&core, "chats", |r| r.len() == 3).await?;
    assert!(results.iter().any(|r| r["id"] == json!("s3")));
    // No reconnect was needed: the original streaming connection is intact.
    assert_eq!(host.connection_count(), 1);
    core.stop().await?;
    Ok(())
}

// ── Bootstrap / stream hand-off ─────────────────────────────────────────────

const COUNT_QUERY: &str = "MATCH (s:Session) RETURN count(s) AS total";

fn total_is(expected: i64) -> impl Fn(&[Value]) -> bool {
    move |r: &[Value]| r.len() == 1 && r[0]["total"] == json!(expected)
}

/// The count must reach `initial` and then move by exactly one when a session
/// is added. Duplicated (or missing) initial inserts make it overshoot (or
/// undershoot) and never match.
async fn assert_counts_exactly(core: &DrasiLib, host: &MockAhpHost, query: &str) -> Result<()> {
    wait_for(core, query, total_is(2)).await?;
    host.add_session("ahp-session:/s3", session_state("Refactor", 1));
    wait_for(core, query, total_is(3)).await?;
    Ok(())
}

/// startupSyncTimeoutMs=0: queries subscribe right away, possibly before
/// the first sync; existing sessions must still be counted exactly once.
#[tokio::test(flavor = "multi_thread")]
async fn zero_startup_wait_counts_existing_sessions_once() -> Result<()> {
    let host = start_host().await?;
    let core = build_core_with(&host, &[("total", COUNT_QUERY)], |b| {
        b.with_startup_sync_timeout(Duration::ZERO)
    })
    .await?;
    assert_counts_exactly(&core, &host, "total").await?;
    core.stop().await?;
    Ok(())
}

/// Default startup wait and no external bootstrap provider: bootstrapping
/// queries get the existing sessions from the source itself.
#[tokio::test(flavor = "multi_thread")]
async fn default_startup_bootstraps_existing_sessions() -> Result<()> {
    let host = start_host().await?;
    let core = build_core(&host, &[("total", COUNT_QUERY)]).await?;
    assert_counts_exactly(&core, &host, "total").await?;
    core.stop().await?;
    Ok(())
}

/// A query that subscribes while the first sync is still in flight (session
/// subscribes are delayed) gets an empty bootstrap and the existing sessions
/// as stream inserts, each exactly once.
#[tokio::test(flavor = "multi_thread")]
async fn query_subscribing_before_first_sync_counts_once() -> Result<()> {
    let host = start_host().await?;
    host.delay_subscribes(Duration::from_millis(300));
    let core = build_core_with(&host, &[("total", COUNT_QUERY)], |b| {
        b.with_startup_sync_timeout(Duration::ZERO)
    })
    .await?;
    assert_counts_exactly(&core, &host, "total").await?;
    core.stop().await?;
    Ok(())
}

/// Queries added after the source has synchronised: a bootstrapping query
/// counts existing sessions once; a streaming-only query (enable_bootstrap
/// false) sees only later changes, without disturbing the other.
#[tokio::test(flavor = "multi_thread")]
async fn late_queries_with_and_without_bootstrap() -> Result<()> {
    let host = start_host().await?;
    let core = build_core(&host, &[]).await?;
    core.add_query(
        Query::cypher("with-bootstrap")
            .query(COUNT_QUERY)
            .from_source(SOURCE_ID)
            .auto_start(true)
            .build(),
    )
    .await?;
    core.add_query(
        Query::cypher("streaming-only")
            .query("MATCH (s:Session) RETURN s.id AS id")
            .from_source(SOURCE_ID)
            .auto_start(true)
            .enable_bootstrap(false)
            .build(),
    )
    .await?;
    wait_for(&core, "with-bootstrap", total_is(2)).await?;
    wait_for(&core, "streaming-only", |r| r.is_empty()).await?;

    host.add_session("ahp-session:/s3", session_state("Refactor", 1));
    wait_for(&core, "with-bootstrap", total_is(3)).await?;
    let results = wait_for(&core, "streaming-only", |r| r.len() == 1).await?;
    assert_eq!(results[0]["id"], json!("s3"));
    core.stop().await?;
    Ok(())
}

/// A configured external bootstrap provider is ignored: it would read a
/// separate snapshot that cannot be aligned with the stream.
#[tokio::test(flavor = "multi_thread")]
async fn external_bootstrap_provider_is_ignored() -> Result<()> {
    let host = start_host().await?;
    let source = AhpSource::builder(SOURCE_ID)
        .with_url(host.url())
        .with_startup_sync_timeout(Duration::ZERO)
        .build()?;
    drasi_lib::Source::set_bootstrap_provider(
        &source,
        Box::new(
            AhpBootstrapProvider::builder()
                .with_url(host.url())
                .build()?,
        ),
    )
    .await;
    let core = Arc::new(
        DrasiLib::builder()
            .with_id("ahp-external-bootstrap")
            .with_source(source)
            .with_query(
                Query::cypher("total")
                    .query(COUNT_QUERY)
                    .from_source(SOURCE_ID)
                    .auto_start(true)
                    .build(),
            )
            .build()
            .await?,
    );
    core.start().await?;
    assert_counts_exactly(&core, &host, "total").await?;
    core.stop().await?;
    Ok(())
}

/// Bootstrap snapshots honour the query's label filter.
#[tokio::test(flavor = "multi_thread")]
async fn bootstrap_honours_label_filter() -> Result<()> {
    let host = start_host().await?;
    let core = build_core(
        &host,
        &[
            ("agent-count", "MATCH (a:Agent) RETURN count(a) AS total"),
            ("chats", CHATS_QUERY),
        ],
    )
    .await?;
    wait_for(&core, "agent-count", total_is(1)).await?;
    wait_for(&core, "chats", |r| r.len() == 2).await?;
    core.stop().await?;
    Ok(())
}

/// A resuming subscription's checkpointed sequence raises the source's
/// sequence floor, so later stream events are numbered above it.
#[tokio::test(flavor = "multi_thread")]
async fn resume_sequence_raises_stream_sequence_floor() -> Result<()> {
    use std::collections::HashSet;
    let host = start_host().await?;
    let source = AhpSource::builder(SOURCE_ID).with_url(host.url()).build()?;
    drasi_lib::Source::start(&source).await?;
    let response = drasi_lib::Source::subscribe(
        &source,
        drasi_lib::config::SourceSubscriptionSettings {
            source_id: SOURCE_ID.into(),
            enable_bootstrap: false,
            query_id: "resuming".into(),
            nodes: HashSet::new(),
            relations: HashSet::new(),
            resume_from: None,
            resume_sequence: Some(500),
            request_position_handle: false,
        },
    )
    .await?;
    let mut receiver = response.receiver;
    host.dispatch(
        "ahp-session:/s1",
        action(json!({"type": "session/titleChanged", "title": "Resumed"})),
    )?;
    let event = tokio::time::timeout(Duration::from_secs(10), receiver.recv()).await??;
    assert!(
        event.sequence > 500,
        "sequence {} must exceed 500",
        event.sequence
    );
    drasi_lib::Source::stop(&source).await?;
    Ok(())
}

// ── Chat channels: turns, tool calls, usage, sub-agents ─────────────────────

const PARENT_CHAT: &str = "ahp-chat:/fix-login";

/// A host whose simulated agent never completes turns on its own, so tests
/// drive every chat action explicitly.
async fn start_manual_host() -> Result<MockAhpHost> {
    let host = MockAhpHost::builder()
        .with_turn_delay(Duration::from_secs(3600))
        .start()
        .await?;
    host.set_agents(vec![serde_json::from_value(json!({
        "provider": "copilot",
        "displayName": "GitHub Copilot",
        "description": "Coding agent",
        "models": []
    }))?])?;
    host.add_session("ahp-session:/s1", session_state("Fix login", 1));
    host.add_session("ahp-session:/s2", session_state("Write docs", 8));
    Ok(host)
}

fn chat(host: &MockAhpHost, uri: &str, value: Value) -> Result<()> {
    host.dispatch(uri, action(value))
}

fn start_turn(host: &MockAhpHost, uri: &str, turn: &str) -> Result<()> {
    chat(
        host,
        uri,
        json!({"type": "chat/turnStarted", "turnId": turn,
               "startedAt": chrono_now(),
               "message": {"text": "fix it", "origin": {"kind": "user"}, "model": {"id": "gpt-5"}}}),
    )
}

fn start_tool(host: &MockAhpHost, uri: &str, turn: &str, id: &str, name: &str) -> Result<()> {
    chat(
        host,
        uri,
        json!({"type": "chat/toolCallStart", "turnId": turn, "toolCallId": id,
               "toolName": name, "displayName": name, "_meta": {"toolKind": "read"}}),
    )
}

fn chrono_now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

const TOOL_CALLS_QUERY: &str =
    "MATCH (c:Chat)-[:HAS_TURN]->(t:Turn)-[:CALLED_TOOL]->(tc:ToolCall) \
     RETURN tc.id AS id, tc.toolName AS tool, tc.status AS status, tc.success AS success, \
            t.state AS turn, c.uri AS chat";
const TOOL_COUNTS_QUERY: &str =
    "MATCH (tc:ToolCall) RETURN tc.toolName AS tool, count(tc) AS calls";
const SESSION_TOTALS_QUERY: &str = "MATCH (s:Session) WHERE s.toolCallCount > 0 \
     RETURN s.id AS id, s.toolCallCount AS calls, s.inputTokens AS input, \
            s.outputTokens AS output, s.subAgentCount AS subAgents";

fn row<'a>(results: &'a [Value], key: &str, value: &Value) -> Option<&'a Value> {
    results.iter().find(|r| &r[key] == value)
}

/// Chat channels are subscribed, and a tool call's lifecycle flows through
/// the chat reducer into Turn/ToolCall nodes and session totals.
#[tokio::test(flavor = "multi_thread")]
async fn chat_tool_call_lifecycle_reaches_queries() -> Result<()> {
    let host = start_manual_host().await?;
    let core = build_core(
        &host,
        &[
            ("tools", TOOL_CALLS_QUERY),
            ("counts", TOOL_COUNTS_QUERY),
            ("totals", SESSION_TOTALS_QUERY),
        ],
    )
    .await?;
    host.wait_until(Duration::from_secs(10), |h| {
        h.subscribe_count(PARENT_CHAT) >= 1 && h.subscribe_count("ahp-chat:/write-docs") >= 1
    })
    .await?;
    wait_for(&core, "tools", |r| r.is_empty()).await?;

    start_turn(&host, PARENT_CHAT, "t1")?;
    start_tool(&host, PARENT_CHAT, "t1", "tc1", "view")?;
    let results = wait_for(&core, "tools", |r| r.len() == 1).await?;
    assert_eq!(results[0]["status"], json!("streaming"));
    assert_eq!(results[0]["turn"], json!("active"));
    assert_eq!(results[0]["chat"], json!(PARENT_CHAT));

    chat(
        &host,
        PARENT_CHAT,
        json!({"type": "chat/toolCallReady", "turnId": "t1", "toolCallId": "tc1",
               "invocationMessage": "Reading", "confirmed": "not-needed"}),
    )?;
    wait_for(&core, "tools", |r| {
        r.len() == 1 && r[0]["status"] == json!("running")
    })
    .await?;
    chat(
        &host,
        PARENT_CHAT,
        json!({"type": "chat/toolCallComplete", "turnId": "t1", "toolCallId": "tc1",
               "result": {"success": true, "pastTenseMessage": "Read"}}),
    )?;
    start_tool(&host, PARENT_CHAT, "t1", "tc2", "view")?;
    start_tool(&host, PARENT_CHAT, "t1", "tc3", "powershell")?;
    chat(
        &host,
        PARENT_CHAT,
        json!({"type": "chat/usage", "turnId": "t1",
               "usage": {"inputTokens": 1200, "outputTokens": 300, "model": "gpt-5"}}),
    )?;
    chat(
        &host,
        PARENT_CHAT,
        json!({"type": "chat/turnComplete", "turnId": "t1", "duration": 1000}),
    )?;

    let results = wait_for(&core, "tools", |r| {
        r.len() == 3 && r.iter().all(|x| x["turn"] == json!("complete"))
    })
    .await?;
    let tc1 = row(&results, "id", &json!("tc1")).expect("tc1");
    assert_eq!(tc1["status"], json!("completed"));
    assert_eq!(tc1["success"], json!(true));

    let counts = wait_for(&core, "counts", |r| {
        row(r, "tool", &json!("view")).is_some_and(|x| x["calls"] == json!(2))
    })
    .await?;
    assert_eq!(
        row(&counts, "tool", &json!("powershell")).expect("powershell")["calls"],
        json!(1)
    );

    let totals = wait_for(&core, "totals", |r| {
        r.len() == 1 && r[0]["input"] == json!(1200)
    })
    .await?;
    assert_eq!(totals[0]["id"], json!("s1"));
    assert_eq!(totals[0]["calls"], json!(3));
    assert_eq!(totals[0]["output"], json!(300));
    assert_eq!(totals[0]["subAgents"], json!(0));
    core.stop().await?;
    Ok(())
}

fn sub_agent_chat(uri: &str, parent_tool_call: &str) -> ChatState {
    serde_json::from_value(json!({
        "resource": uri,
        "title": "Explore codebase",
        "status": 8,
        "modifiedAt": chrono_now(),
        "origin": {"kind": "tool", "chat": PARENT_CHAT, "toolCallId": parent_tool_call},
        "interactivity": "read-only",
        "turns": [{
            "id": "s1", "startedAt": "2026-01-01T00:00:00.000Z", "duration": 10,
            "state": "complete",
            "message": {"text": "explore", "origin": {"kind": "agent"}},
            "responseParts": [{"kind": "toolCall", "toolCall": {
                "status": "completed", "toolCallId": "sub-tc1", "toolName": "grep",
                "displayName": "Search", "invocationMessage": "Searching",
                "success": true, "pastTenseMessage": "Searched", "confirmed": "not-needed"
            }}],
            "usage": {"inputTokens": 50, "outputTokens": 5}
        }]
    }))
    .expect("valid chat state")
}

/// A tool-origin chat appears as a sub-agent linked to its parent chat and
/// the spawning tool call; removing it unsubscribes and deletes it.
#[tokio::test(flavor = "multi_thread")]
async fn sub_agents_are_linked_and_removed() -> Result<()> {
    let host = start_manual_host().await?;
    let core = build_core(
        &host,
        &[
            (
                "subagents",
                "MATCH (c:Chat)-[:SUBAGENT_OF]->(p:Chat) WHERE c.isSubAgent = true \
                 RETURN c.uri AS sub, p.uri AS parent, c.toolCallCount AS calls",
            ),
            (
                "spawned",
                "MATCH (c:Chat)-[:SPAWNED_BY]->(tc:ToolCall) \
                 RETURN c.uri AS sub, tc.toolName AS tool, tc.status AS status",
            ),
            ("totals", SESSION_TOTALS_QUERY),
        ],
    )
    .await?;
    host.wait_until(Duration::from_secs(10), |h| {
        h.subscribe_count(PARENT_CHAT) >= 1
    })
    .await?;

    start_turn(&host, PARENT_CHAT, "t1")?;
    start_tool(&host, PARENT_CHAT, "t1", "toolu_1", "task")?;
    let sub = "ahp-chat://subagent/fix-login/toolu_1";
    host.add_chat("ahp-session:/s1", sub_agent_chat(sub, "toolu_1"))?;

    let results = wait_for(&core, "subagents", |r| r.len() == 1).await?;
    assert_eq!(results[0]["sub"], json!(sub));
    assert_eq!(results[0]["parent"], json!(PARENT_CHAT));
    assert_eq!(results[0]["calls"], json!(1));
    let results = wait_for(&core, "spawned", |r| r.len() == 1).await?;
    assert_eq!(results[0]["tool"], json!("task"));
    assert_eq!(results[0]["status"], json!("streaming"));
    let totals = wait_for(&core, "totals", |r| {
        r.len() == 1 && r[0]["subAgents"] == json!(1)
    })
    .await?;
    assert_eq!(totals[0]["calls"], json!(2));
    assert_eq!(totals[0]["input"], json!(50));

    host.remove_chat(sub)?;
    host.wait_until(Duration::from_secs(10), |h| h.unsubscribe_count(sub) >= 1)
        .await?;
    wait_for(&core, "subagents", |r| r.is_empty()).await?;
    wait_for(&core, "spawned", |r| r.is_empty()).await?;
    wait_for(&core, "totals", |r| {
        r.len() == 1 && r[0]["subAgents"] == json!(0) && r[0]["calls"] == json!(1)
    })
    .await?;
    core.stop().await?;
    Ok(())
}

/// Removing a session unsubscribes from its chats as well.
#[tokio::test(flavor = "multi_thread")]
async fn removed_sessions_unsubscribe_their_chats() -> Result<()> {
    let host = start_manual_host().await?;
    let core = build_core(&host, &[("turns", "MATCH (t:Turn) RETURN t.id AS id")]).await?;
    host.wait_until(Duration::from_secs(10), |h| {
        h.subscribe_count(PARENT_CHAT) >= 1
    })
    .await?;
    start_turn(&host, PARENT_CHAT, "t1")?;
    wait_for(&core, "turns", |r| r.len() == 1).await?;
    host.remove_session("ahp-session:/s1");
    host.wait_until(Duration::from_secs(10), |h| {
        h.unsubscribe_count("ahp-session:/s1") >= 1 && h.unsubscribe_count(PARENT_CHAT) >= 1
    })
    .await?;
    wait_for(&core, "turns", |r| r.is_empty()).await?;
    core.stop().await?;
    Ok(())
}

/// `subscribeChats: false` keeps the summary-level graph only.
#[tokio::test(flavor = "multi_thread")]
async fn chat_subscriptions_can_be_disabled() -> Result<()> {
    let host = start_manual_host().await?;
    let core = build_core_with(
        &host,
        &[
            ("chats", CHATS_QUERY),
            ("turns", "MATCH (t:Turn) RETURN t.id AS id"),
        ],
        |b| b.with_subscribe_chats(false),
    )
    .await?;
    wait_for(&core, "chats", |r| r.len() == 2).await?;
    start_turn(&host, PARENT_CHAT, "t1")?;
    // The turn reaches the session channel's chat summary (status) but no
    // Turn node is projected and no chat channel is subscribed.
    host.dispatch(
        "ahp-session:/s1",
        action(json!({"type": "session/titleChanged", "title": "Sync point"})),
    )?;
    wait_for(&core, "chats", |r| r.len() == 2).await?;
    assert_eq!(host.subscribe_count(PARENT_CHAT), 0);
    assert!(core.get_query_results("turns").await?.is_empty());
    core.stop().await?;
    Ok(())
}

/// A chat the host refuses to open is retried later without reconnecting.
#[tokio::test(flavor = "multi_thread")]
async fn refused_chat_subscription_is_retried() -> Result<()> {
    let host = start_manual_host().await?;
    host.fail_chat_subscribes(Some(-32603));
    let core = build_core_with(
        &host,
        &[("turns", "MATCH (t:Turn) RETURN t.id AS id")],
        |b| b.with_startup_sync_timeout(Duration::ZERO),
    )
    .await?;
    host.wait_until(Duration::from_secs(20), |h| {
        h.subscribe_count(PARENT_CHAT) >= 2
    })
    .await?;
    let connections = host.request_count("initialize");
    host.fail_chat_subscribes(None);
    host.wait_until(Duration::from_secs(20), |h| h.is_subscribed(PARENT_CHAT))
        .await?;
    assert_eq!(host.request_count("initialize"), connections);
    start_turn(&host, PARENT_CHAT, "t1")?;
    wait_for(&core, "turns", |r| r.len() == 1).await?;
    core.stop().await?;
    Ok(())
}

/// `lastActivityAt` lets a query detect a stalled agent with
/// `drasi.trueLater`, even though the host does not bump `modifiedAt` while
/// a turn streams.
#[tokio::test(flavor = "multi_thread")]
async fn stalled_agents_are_detected_with_true_later() -> Result<()> {
    let host = start_manual_host().await?;
    let core = build_core_with(
        &host,
        &[(
            "stalled",
            "MATCH (c:Chat) WHERE c.activeTurnId IS NOT NULL \
             AND drasi.trueLater( \
                 datetime.realtime() >= datetime(c.lastActivityAt) + duration({seconds: 2}), \
                 datetime(c.lastActivityAt) + duration({seconds: 2})) \
             RETURN c.uri AS chat, c.lastActivityAt AS lastActivityAt",
        )],
        |b| b.with_activity_resolution(Duration::from_millis(100)),
    )
    .await?;
    host.wait_until(Duration::from_secs(10), |h| {
        h.subscribe_count(PARENT_CHAT) >= 1
    })
    .await?;
    wait_for(&core, "stalled", |r| r.is_empty()).await?;

    start_turn(&host, PARENT_CHAT, "t1")?;
    let started = Instant::now();
    let results = wait_for(&core, "stalled", |r| r.len() == 1).await?;
    assert!(started.elapsed() >= Duration::from_millis(1500));
    assert_eq!(results[0]["chat"], json!(PARENT_CHAT));
    let first = results[0]["lastActivityAt"].clone();

    // New activity moves lastActivityAt; the alert is re-raised for the new
    // value once the chat stalls again.
    chat(
        &host,
        PARENT_CHAT,
        json!({"type": "chat/activityChanged", "activity": "Running tests"}),
    )?;
    let results = wait_for(&core, "stalled", |r| {
        r.len() == 1 && r[0]["lastActivityAt"] != first
    })
    .await?;
    assert!(results[0]["lastActivityAt"].as_str() > first.as_str());

    // Ending the turn clears it.
    chat(
        &host,
        PARENT_CHAT,
        json!({"type": "chat/turnComplete", "turnId": "t1", "duration": 10}),
    )?;
    wait_for(&core, "stalled", |r| r.is_empty()).await?;
    core.stop().await?;
    Ok(())
}

/// Chat snapshots carry full turn history and can exceed the 16 MiB
/// tungstenite default (seen on VS Code's own host).
#[tokio::test(flavor = "multi_thread")]
async fn large_chat_snapshots_are_accepted() -> Result<()> {
    let host = start_manual_host().await?;
    let big: ChatState = serde_json::from_value(json!({
        "resource": "ahp-chat:/big",
        "title": "Long running",
        "status": 1,
        "modifiedAt": chrono_now(),
        "turns": [{
            "id": "t1", "state": "complete",
            "message": {"text": "go", "origin": {"kind": "user"}},
            "responseParts": [{"kind": "markdown", "id": "m1", "content": "x".repeat(20 << 20)}]
        }]
    }))?;
    host.add_chat("ahp-session:/s1", big)?;
    let session = drasi_ahp_common::AhpSession::open(client_config(&host)).await?;
    assert!(session.mirror().chats().contains_key("ahp-chat:/big"));
    Ok(())
}
