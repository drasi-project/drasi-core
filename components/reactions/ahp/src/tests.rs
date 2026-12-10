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

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use drasi_lib::channels::{ComponentStatus, QueryResult, ResultDiff};
use drasi_lib::component_graph::ComponentGraph;
use drasi_lib::context::ReactionRuntimeContext;
use drasi_lib::reactions::common::{QueryConfig, TemplateSpec};
use drasi_lib::{
    MemoryStateStoreProvider, Reaction, StateStoreError, StateStoreProvider, StateStoreResult,
};
use drasi_plugin_sdk::prelude::ReactionPluginDescriptor;
use serde_json::{json, Value};

use crate::activation::{next_action, Action, Activation, Operation, ResultKey};
use crate::descriptor::AhpReactionDescriptor;
use crate::process::{extract_result_key, resolve_query_config, work_id, DiffPayload};
use crate::{AhpMode, AhpReaction, FollowUpKind, OnDelete};
use drasi_ahp_common::mock::{MockAgentHost, MockHostEvent, MockTurn, MockTurnState};

const WAIT: Duration = Duration::from_secs(5);

fn result(query_id: &str, sequence: u64, diffs: Vec<ResultDiff>) -> QueryResult {
    QueryResult::new(
        query_id.to_string(),
        sequence,
        Utc::now(),
        diffs,
        HashMap::new(),
    )
}

fn add(query_id: &str, sequence: u64, row: Value) -> QueryResult {
    result(
        query_id,
        sequence,
        vec![ResultDiff::Add {
            data: row,
            row_signature: 0,
        }],
    )
}

fn update(query_id: &str, sequence: u64, before: Value, after: Value) -> QueryResult {
    result(
        query_id,
        sequence,
        vec![ResultDiff::Update {
            data: json!({}),
            before,
            after,
            grouping_keys: None,
            row_signature: 0,
        }],
    )
}

fn delete(query_id: &str, sequence: u64, row: Value) -> QueryResult {
    result(
        query_id,
        sequence,
        vec![ResultDiff::Delete {
            data: row,
            row_signature: 0,
        }],
    )
}

async fn init(reaction: &AhpReaction, store: Option<Arc<MemoryStateStoreProvider>>) {
    let (graph, _rx) = ComponentGraph::new("ahp-test");
    let store = store.map(|s| s as Arc<dyn drasi_lib::state_store::StateStoreProvider>);
    let context = ReactionRuntimeContext::new(
        "ahp-test",
        reaction.id(),
        store,
        graph.update_sender(),
        None,
    );
    reaction.initialize(context).await;
}

fn base_builder(host: &MockAgentHost) -> crate::AhpReactionBuilder {
    AhpReaction::builder("incident-agent")
        .with_query("incidents")
        .with_endpoint(host.url())
        .with_result_key_fields(["id"])
        .with_timeout_ms(2_000)
}

async fn wait_status(reaction: &AhpReaction, expected: ComponentStatus) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while reaction.status().await != expected {
        assert!(
            tokio::time::Instant::now() < deadline,
            "status never became {expected:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Deterministic barrier for negative assertions: the reaction processes
/// results in order, so once a fresh `id` row has started its own turn on the
/// host, every earlier result has been fully handled.
async fn process_sentinel(reaction: &AhpReaction, host: &MockAgentHost, sequence: u64, id: &str) {
    reaction
        .enqueue_query_result(add("incidents", sequence, json!({"id": id})))
        .await
        .expect("enqueue sentinel");
    host.wait_for_sessions(WAIT, |s| {
        s.iter().any(|session| {
            session
                .turns
                .iter()
                .any(|t| t.meta.pointer("/drasi/resultKey") == Some(&json!(id)))
        })
    })
    .await
    .expect("sentinel processed");
}

// ── Builder / config ──────────────────────────────────────────────────────

#[test]
fn builder_validates_configuration() {
    let ok = AhpReaction::builder("r")
        .with_query("q")
        .with_endpoint("wss://host.example/ahp")
        .with_result_key_fields(["id"])
        .build();
    assert!(ok.is_ok());

    let cases: Vec<(&str, crate::AhpReactionBuilder)> = vec![
        (
            "scheme",
            AhpReaction::builder("r")
                .with_query("q")
                .with_endpoint("http://host")
                .with_result_key_fields(["id"]),
        ),
        (
            "resultKeyFields",
            AhpReaction::builder("r")
                .with_query("q")
                .with_endpoint("ws://host"),
        ),
        (
            "automation",
            AhpReaction::builder("r")
                .with_query("q")
                .with_endpoint("ws://host")
                .with_result_key_fields(["id"])
                .with_mode(AhpMode::Automation),
        ),
        (
            "template",
            AhpReaction::builder("r")
                .with_query("q")
                .with_endpoint("ws://host")
                .with_result_key_fields(["id"])
                .with_message_template("{{#if}}"),
        ),
        (
            "route",
            AhpReaction::builder("r")
                .with_query("q")
                .with_endpoint("ws://host")
                .with_result_key_fields(["id"])
                .with_route("other", QueryConfig::default()),
        ),
        (
            "authResource",
            AhpReaction::builder("r")
                .with_query("q")
                .with_endpoint("ws://host")
                .with_result_key_fields(["id"])
                .with_auth_resource("res"),
        ),
    ];
    for (needle, builder) in cases {
        let error = builder.build().err().expect("build should fail");
        assert!(
            format!("{error:#}").contains(needle),
            "expected '{needle}' in '{error:#}'"
        );
    }
}

#[tokio::test]
async fn reaction_trait_surface() {
    let reaction = AhpReaction::builder("r1")
        .with_queries(vec!["q1".into(), "q2".into()])
        .with_endpoint("ws://localhost:1")
        .with_token("secret")
        .with_result_key_fields(["id"])
        .with_auto_start(false)
        .build()
        .expect("build");
    assert_eq!(reaction.id(), "r1");
    assert_eq!(reaction.type_name(), "ahp");
    assert_eq!(reaction.query_ids(), vec!["q1", "q2"]);
    assert!(!reaction.auto_start());
    assert!(!reaction.is_durable());
    assert_eq!(reaction.status().await, ComponentStatus::Stopped);
    let props = reaction.properties();
    assert_eq!(props["endpoint"], json!("ws://localhost:1"));
    assert_eq!(props["token"], json!("secret"));
}

// ── Pure logic ────────────────────────────────────────────────────────────

#[test]
fn next_action_covers_every_operation() {
    let session = Activation::Session {
        session: "s".into(),
        chat: "c".into(),
        sequence: 5,
        diff_index: 0,
    };
    let run = Activation::Automation {
        run: "r".into(),
        sequence: 5,
        diff_index: 0,
    };
    use AhpMode::*;
    use Operation::*;
    assert_eq!(next_action(Session, Add, None, 1, 0), Action::StartSession);
    assert_eq!(
        next_action(Automation, Add, None, 1, 0),
        Action::RunAutomation
    );
    assert_eq!(
        next_action(Session, Update, None, 1, 0),
        Action::StartSession
    );
    assert!(matches!(
        next_action(Session, Add, Some(&session), 6, 0),
        Action::Drop { .. }
    ));
    assert_eq!(
        next_action(Session, Update, Some(&session), 6, 0),
        Action::FollowUp {
            session: "s".into(),
            chat: "c".into()
        }
    );
    assert!(matches!(
        next_action(Automation, Update, Some(&run), 6, 0),
        Action::Drop { .. }
    ));
    assert_eq!(
        next_action(Session, Delete, Some(&session), 6, 0),
        Action::Close(session.clone())
    );
    assert!(matches!(
        next_action(Session, Delete, None, 6, 0),
        Action::Drop { .. }
    ));
    // Already applied (replay) is dropped.
    assert!(matches!(
        next_action(Session, Update, Some(&session), 5, 0),
        Action::Drop { .. }
    ));
}

#[test]
fn work_ids_are_deterministic_and_uri_safe() {
    let key = ResultKey("a:b/c d".into());
    let a = work_id("r", "q", &key, 3, 1);
    assert_eq!(a, work_id("r", "q", &key, 3, 1));
    assert_ne!(a, work_id("r", "q", &key, 4, 1));
    assert_ne!(a, work_id("r2", "q", &key, 3, 1));
    assert!(a.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
}

#[test]
fn result_keys_support_nested_and_composite_fields() {
    let payload = DiffPayload::from_result_diff(&ResultDiff::Add {
        data: json!({"a": {"b": 7}, "c": "x&y"}),
        row_signature: 0,
    })
    .expect("payload");
    assert_eq!(
        extract_result_key(&payload, &["a.b".into()])
            .expect("key")
            .0,
        "7"
    );
    assert_eq!(
        extract_result_key(&payload, &["a.b".into(), "c".into()])
            .expect("key")
            .0,
        "a.b=7&c=x%26y"
    );
    assert!(extract_result_key(&payload, &["missing".into()]).is_err());
}

#[test]
fn routes_resolve_by_query_then_dotted_segment_then_default() {
    let specific = QueryConfig {
        added: Some(TemplateSpec::new("specific")),
        ..Default::default()
    };
    let default = QueryConfig {
        added: Some(TemplateSpec::new("default")),
        ..Default::default()
    };
    let routes = HashMap::from([("incidents".to_string(), specific.clone())]);
    assert_eq!(
        resolve_query_config("incidents", &routes, Some(&default)),
        Some(&specific)
    );
    assert_eq!(
        resolve_query_config("ns.incidents", &routes, Some(&default)),
        Some(&specific)
    );
    assert_eq!(
        resolve_query_config("other", &routes, Some(&default)),
        Some(&default)
    );
}

// ── End to end against the mock host ─────────────────────────────────────

#[tokio::test]
async fn session_mode_add_update_delete() {
    let host = MockAgentHost::builder()
        .with_turn_delay(Duration::from_millis(300))
        .start()
        .await
        .expect("mock host");
    let reaction = base_builder(&host)
        .with_provider("copilot")
        .with_title_template("Incident {{after.id}}")
        .with_message_template("Investigate {{after.id}}: {{after.title}} {{json after.tags}}")
        .with_follow_up_template("Severity is now {{after.severity}}")
        .with_on_delete(OnDelete::Archive)
        .build()
        .expect("build");
    init(&reaction, None).await;
    reaction.start().await.expect("start");

    let row = json!({"id": "INC-1", "title": "DB down", "severity": 2, "tags": ["db"]});
    reaction
        .enqueue_query_result(add("incidents", 1, row.clone()))
        .await
        .expect("enqueue");
    let sessions = host
        // The title is set after the first turn starts.
        .wait_for_sessions(WAIT, |s| {
            s.len() == 1 && s[0].turns.len() == 1 && s[0].title.is_some()
        })
        .await
        .expect("session started");
    let session = &sessions[0];
    assert_eq!(session.provider.as_deref(), Some("copilot"));
    assert_eq!(session.title.as_deref(), Some("Incident INC-1"));
    assert_eq!(
        session.turns[0].text,
        r#"Investigate INC-1: DB down ["db"]"#
    );
    assert_eq!(session.turns[0].meta["drasi"]["operation"], json!("ADD"));
    assert_eq!(session.turns[0].meta["drasi"]["after"], row);
    assert_eq!(session.turns[0].meta["drasi"]["resultKey"], json!("INC-1"));

    let row2 = json!({"id": "INC-1", "title": "DB down", "severity": 1, "tags": ["db"]});
    reaction
        .enqueue_query_result(update("incidents", 2, row.clone(), row2.clone()))
        .await
        .expect("enqueue");
    // The queued follow-up starts a second turn once the first completes.
    let sessions = host
        .wait_for_sessions(WAIT, |s| s[0].turns.len() == 2)
        .await
        .expect("follow-up consumed");
    assert_eq!(sessions[0].turns[1].text, "Severity is now 1");
    assert_eq!(sessions[0].turns[0].state, MockTurnState::Completed);

    reaction
        .enqueue_query_result(delete("incidents", 3, row2))
        .await
        .expect("enqueue");
    let sessions = host
        .wait_for_sessions(WAIT, |s| s[0].archived)
        .await
        .expect("archived");
    assert_eq!(sessions[0].turns[1].state, MockTurnState::Cancelled);
    assert_eq!(sessions.len(), 1);

    reaction.stop().await.expect("stop");
    assert_eq!(reaction.status().await, ComponentStatus::Stopped);
}

#[tokio::test]
async fn replayed_add_is_idempotent_and_state_survives_restart() {
    let host = MockAgentHost::builder()
        .with_turn_delay(Duration::from_millis(20))
        .start()
        .await
        .expect("mock host");
    let store = Arc::new(MemoryStateStoreProvider::new());
    let row = json!({"id": "INC-7", "title": "Disk full"});

    let first = base_builder(&host).build().expect("build");
    init(&first, Some(store.clone())).await;
    first.start().await.expect("start");
    first
        .enqueue_query_result(add("incidents", 1, row.clone()))
        .await
        .expect("enqueue");
    host.wait_for_sessions(WAIT, |s| s.len() == 1 && s[0].turns.len() == 1)
        .await
        .expect("session");
    first.stop().await.expect("stop");

    // A reaction without the stored activation replays the same ADD: the
    // deterministic session URI and turn id prevent duplicates.
    let replay = base_builder(&host).build().expect("build");
    init(&replay, None).await;
    replay.start().await.expect("start");
    replay
        .enqueue_query_result(add("incidents", 1, row.clone()))
        .await
        .expect("enqueue");
    process_sentinel(&replay, &host, 2, "INC-sentinel").await;
    replay.stop().await.expect("stop");
    let sessions = host.sessions();
    assert_eq!(sessions.len(), 2, "{sessions:#?}");
    assert_eq!(sessions[0].turns.len(), 1);

    // A restarted reaction with the store follows up on the same chat.
    let restarted = base_builder(&host).build().expect("build");
    init(&restarted, Some(store)).await;
    restarted.start().await.expect("start");
    restarted
        .enqueue_query_result(update(
            "incidents",
            2,
            row,
            json!({"id": "INC-7", "title": "Disk 95% full"}),
        ))
        .await
        .expect("enqueue");
    let sessions = host
        .wait_for_sessions(WAIT, |s| s[0].turns.len() == 2)
        .await
        .expect("follow-up");
    assert_eq!(sessions.len(), 2);
    assert!(sessions[0].turns[1].text.contains("Disk 95% full"));
    restarted.stop().await.expect("stop");
}

#[tokio::test]
async fn follow_up_on_disposed_session_starts_a_new_one() {
    let host = MockAgentHost::builder()
        .with_turn_delay(Duration::from_millis(20))
        .start()
        .await
        .expect("mock host");
    let reaction = base_builder(&host)
        .with_on_delete(OnDelete::Dispose)
        .with_follow_up_kind(FollowUpKind::Steering)
        .build()
        .expect("build");
    init(&reaction, None).await;
    reaction.start().await.expect("start");

    let row = json!({"id": "A"});
    reaction
        .enqueue_query_result(add("incidents", 1, row.clone()))
        .await
        .expect("enqueue");
    host.wait_for_sessions(WAIT, |s| s.len() == 1)
        .await
        .expect("one");
    reaction
        .enqueue_query_result(delete("incidents", 2, row.clone()))
        .await
        .expect("enqueue");
    host.wait_for_sessions(WAIT, |s| s[0].disposed)
        .await
        .expect("disposed");

    // Re-adding the row after DELETE starts a fresh session.
    reaction
        .enqueue_query_result(add("incidents", 3, row))
        .await
        .expect("enqueue");
    let sessions = host
        .wait_for_sessions(WAIT, |s| s.len() == 2 && s[1].turns.len() == 1)
        .await
        .expect("new session");
    assert_ne!(sessions[0].uri, sessions[1].uri);
    reaction.stop().await.expect("stop");
}

#[tokio::test]
async fn automation_mode_runs_and_cancels() {
    let host = MockAgentHost::start().await.expect("mock host");
    let reaction = base_builder(&host)
        .with_automation("ahp-automation:/triage")
        .build()
        .expect("build");
    init(&reaction, None).await;
    reaction.start().await.expect("start");

    let row = json!({"id": "B", "title": "Flaky test"});
    reaction
        .enqueue_query_result(add("incidents", 1, row.clone()))
        .await
        .expect("enqueue");
    let runs = host
        .wait_for_runs(WAIT, |r| r.len() == 1)
        .await
        .expect("run");
    assert_eq!(runs[0].automation, "ahp-automation:/triage");
    assert_eq!(runs[0].meta["drasi"]["after"], row);
    assert!(runs[0].request_id.starts_with("drasi-"));

    reaction
        .enqueue_query_result(delete("incidents", 2, row))
        .await
        .expect("enqueue");
    host.wait_for_runs(WAIT, |r| r[0].cancelled)
        .await
        .expect("cancelled");
    assert!(host.sessions().is_empty());
    reaction.stop().await.expect("stop");
}

#[tokio::test]
async fn authenticates_with_configured_token() {
    let host = MockAgentHost::builder()
        .with_required_token("https://agent.example/api", "s3cret")
        .start()
        .await
        .expect("mock host");

    let authed = base_builder(&host)
        .with_token("s3cret")
        .with_auth_resource("https://agent.example/api")
        .build()
        .expect("build");
    init(&authed, None).await;
    authed.start().await.expect("start");
    authed
        .enqueue_query_result(add("incidents", 1, json!({"id": "C"})))
        .await
        .expect("enqueue");
    host.wait_for_sessions(WAIT, |s| s.len() == 1)
        .await
        .expect("session");
    authed.stop().await.expect("stop");

    // Without a token the strict recovery policy stops the reaction.
    let anonymous = base_builder(&host).build().expect("build");
    init(&anonymous, None).await;
    anonymous.start().await.expect("start");
    anonymous
        .enqueue_query_result(add("incidents", 1, json!({"id": "D"})))
        .await
        .expect("enqueue");
    wait_status(&anonymous, ComponentStatus::Error).await;
    assert_eq!(host.sessions().len(), 1);
    anonymous.stop().await.expect("stop");
}

#[tokio::test]
async fn sessions_created_by_their_first_turn() {
    // Like the VS Code agent host: never `ready` before the first turn, and a
    // repeated createSession conflicts instead of reporting SessionAlreadyExists.
    let host = MockAgentHost::builder()
        .with_ready_on_first_turn()
        .with_turn_delay(Duration::from_millis(20))
        .start()
        .await
        .expect("mock host");
    let row = json!({"id": "V1"});

    let first = base_builder(&host)
        .with_session_ready_timeout_ms(1_000)
        .with_title_template("Task {{after.id}}")
        .build()
        .expect("build");
    init(&first, None).await;
    first.start().await.expect("start");
    first
        .enqueue_query_result(add("incidents", 1, row.clone()))
        .await
        .expect("enqueue");
    let sessions = host
        .wait_for_sessions(WAIT, |s| {
            s.len() == 1 && s[0].turns.len() == 1 && s[0].title.is_some()
        })
        .await
        .expect("session started by its first turn");
    assert_eq!(sessions[0].title.as_deref(), Some("Task V1"));
    first.stop().await.expect("stop");

    // A reaction without the correlation replays the ADD: the conflicting
    // createSession is resolved by reusing the existing session.
    let replay = base_builder(&host)
        .with_session_ready_timeout_ms(1_000)
        .build()
        .expect("build");
    init(&replay, None).await;
    replay.start().await.expect("start");
    replay
        .enqueue_query_result(add("incidents", 1, row))
        .await
        .expect("enqueue");
    process_sentinel(&replay, &host, 2, "V2").await;
    assert_eq!(replay.status().await, ComponentStatus::Running);
    replay.stop().await.expect("stop");
    let sessions = host.sessions();
    assert_eq!(sessions.len(), 2, "{sessions:#?}");
    assert_eq!(sessions[0].turns.len(), 1);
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

/// Unique per process, call, and start time, so a reused pid never collides
/// with a socket left behind by an earlier run.
fn local_socket_suffix() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    format!("{}-{n}-{nanos}", std::process::id())
}

/// Serve `target` (a TCP `host:port`) on a fresh local socket, the way VS
/// Code's own agent host exposes AHP on a named pipe / Unix socket.
fn local_socket_proxy(target: String) -> LocalSocket {
    async fn pipe(
        mut local: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
        target: String,
    ) {
        if let Ok(mut tcp) = tokio::net::TcpStream::connect(target).await {
            let _ = tokio::io::copy_bidirectional(&mut local, &mut tcp).await;
        }
    }
    let suffix = local_socket_suffix();
    #[cfg(windows)]
    {
        use tokio::net::windows::named_pipe::ServerOptions;
        let path = format!(r"\\.\pipe\drasi-ahp-reaction-test-{suffix}");
        let mut server = ServerOptions::new()
            .first_pipe_instance(true)
            .create(&path)
            .expect("pipe");
        let name = path.clone();
        tokio::spawn(async move {
            while server.connect().await.is_ok() {
                let Ok(next) = ServerOptions::new().create(&name) else {
                    return;
                };
                let connected = std::mem::replace(&mut server, next);
                tokio::spawn(pipe(connected, target.clone()));
            }
        });
        LocalSocket { path }
    }
    #[cfg(unix)]
    {
        let path = std::env::temp_dir()
            .join(format!("drasi-ahp-reaction-{suffix}.sock"))
            .to_string_lossy()
            .into_owned();
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path).expect("socket");
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(pipe(stream, target.clone()));
            }
        });
        LocalSocket { path }
    }
}

#[tokio::test]
async fn connects_over_a_local_socket() {
    let host = MockAgentHost::start().await.expect("mock host");
    let socket = local_socket_proxy(host.url().trim_start_matches("ws://").to_string());
    let reaction = AhpReaction::builder("incident-agent")
        .with_query("incidents")
        // The endpoint only supplies the request path and query over the socket.
        .with_endpoint("ws://localhost/?tkn=secret")
        .with_socket_path(&socket.path)
        .with_result_key_fields(["id"])
        .with_timeout_ms(2_000)
        .build()
        .expect("build");
    init(&reaction, None).await;
    reaction.start().await.expect("start");
    reaction
        .enqueue_query_result(add("incidents", 1, json!({"id": "S"})))
        .await
        .expect("enqueue");
    host.wait_for_sessions(WAIT, |s| s.len() == 1 && s[0].turns.len() == 1)
        .await
        .expect("session started over the local socket");
    reaction.stop().await.expect("stop");
}

#[tokio::test]
async fn authenticates_with_resource_tokens() {
    let host = MockAgentHost::builder()
        .with_required_token("https://api.github.com", "gh-token")
        .start()
        .await
        .expect("mock host");
    let reaction = base_builder(&host)
        .with_resource_token("https://api.github.com", "gh-token")
        .build()
        .expect("build");
    init(&reaction, None).await;
    reaction.start().await.expect("start");
    reaction
        .enqueue_query_result(add("incidents", 1, json!({"id": "R"})))
        .await
        .expect("enqueue");
    host.wait_for_sessions(WAIT, |s| s.len() == 1)
        .await
        .expect("session");
    reaction.stop().await.expect("stop");
}

#[tokio::test]
async fn rows_without_result_key_and_noops_are_skipped() {
    let host = MockAgentHost::start().await.expect("mock host");
    let reaction = base_builder(&host).build().expect("build");
    init(&reaction, None).await;
    reaction.start().await.expect("start");
    reaction
        .enqueue_query_result(result(
            "incidents",
            1,
            vec![
                ResultDiff::Noop,
                ResultDiff::Add {
                    data: json!({"no_id": true}),
                    row_signature: 0,
                },
            ],
        ))
        .await
        .expect("enqueue");
    reaction
        .enqueue_query_result(result("incidents", 2, vec![]))
        .await
        .expect("enqueue");
    reaction
        .enqueue_query_result(add("incidents", 3, json!({"id": "E"})))
        .await
        .expect("enqueue");
    let sessions = host
        .wait_for_sessions(WAIT, |s| s.len() == 1 && s[0].turns.len() == 1)
        .await
        .expect("session");
    assert!(sessions[0].turns[0].text.contains("`E`"));
    assert_eq!(reaction.status().await, ComponentStatus::Running);
    reaction.stop().await.expect("stop");
}

// ── Descriptor ────────────────────────────────────────────────────────────

#[tokio::test]
async fn descriptor_creates_reaction_and_preserves_raw_config() {
    let descriptor = AhpReactionDescriptor;
    assert_eq!(descriptor.kind(), "ahp");
    let schema: Value =
        serde_json::from_str(&descriptor.config_schema_json()).expect("schema json");
    assert!(schema.get("reaction.ahp.AhpReactionConfig").is_some());

    let config = json!({
        "endpoint": "ws://localhost:9",
        "token": "abc",
        "resourceTokens": [{"resource": "https://api.github.com", "token": "gh"}],
        "resultKeyFields": ["id"],
        "titleTemplate": "{{after.id}}",
        "defaultTemplate": {"added": {"template": "hi {{after.id}}"}},
        "routes": {"q1": {"updated": {"template": "upd"}}},
        "onDelete": "dispose",
        "followUpKind": "steering",
        "recoveryPolicy": "auto_skip_gap"
    });
    let reaction = descriptor
        .create_reaction("r", vec!["q1".into()], &config, true)
        .await
        .expect("create");
    assert_eq!(reaction.type_name(), "ahp");
    assert_eq!(
        reaction.default_recovery_policy(),
        drasi_lib::recovery::ReactionRecoveryPolicy::AutoSkipGap
    );
    let props = reaction.properties();
    assert_eq!(props["token"], json!("abc"));
    assert_eq!(
        props["resourceTokens"],
        json!([{"resource": "https://api.github.com", "token": "gh"}])
    );
    assert_eq!(props["onDelete"], json!("dispose"));

    let automation = json!({
        "endpoint": "ws://localhost:9",
        "resultKeyFields": ["id"],
        "automation": "ahp-automation:/x"
    });
    descriptor
        .create_reaction("r2", vec!["q1".into()], &automation, true)
        .await
        .expect("create automation");

    let bad = json!({"endpoint": "ws://x", "resultKeyFields": ["id"], "bogus": 1});
    assert!(descriptor
        .create_reaction("r3", vec!["q1".into()], &bad, true)
        .await
        .is_err());
}

// ── Review regressions ────────────────────────────────────────────────────

/// Memory store that fails `set` for activation keys whose JSON `sequence`
/// equals `fail_sequence`, `remaining` times (`usize::MAX` = always).
struct FlakyStore {
    inner: MemoryStateStoreProvider,
    fail_sequence: u64,
    remaining: std::sync::atomic::AtomicUsize,
    failures: std::sync::atomic::AtomicUsize,
}

impl FlakyStore {
    fn new(fail_sequence: u64, times: usize) -> Self {
        Self {
            inner: MemoryStateStoreProvider::new(),
            fail_sequence,
            remaining: std::sync::atomic::AtomicUsize::new(times),
            failures: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    fn disarm(&self) {
        self.remaining.store(0, std::sync::atomic::Ordering::SeqCst);
    }
}

#[async_trait::async_trait]
impl StateStoreProvider for FlakyStore {
    async fn get(&self, s: &str, k: &str) -> StateStoreResult<Option<Vec<u8>>> {
        self.inner.get(s, k).await
    }
    async fn set(&self, s: &str, k: &str, v: Vec<u8>) -> StateStoreResult<()> {
        use std::sync::atomic::Ordering::SeqCst;
        let matches = k.starts_with("activation:")
            && serde_json::from_slice::<Value>(&v)
                .ok()
                .and_then(|j| j.get("sequence").and_then(Value::as_u64))
                == Some(self.fail_sequence);
        if matches
            && self
                .remaining
                .fetch_update(SeqCst, SeqCst, |n| n.checked_sub(1))
                .is_ok()
        {
            self.failures.fetch_add(1, SeqCst);
            return Err(StateStoreError::StorageError("injected failure".into()));
        }
        self.inner.set(s, k, v).await
    }
    async fn delete(&self, s: &str, k: &str) -> StateStoreResult<bool> {
        self.inner.delete(s, k).await
    }
    async fn contains_key(&self, s: &str, k: &str) -> StateStoreResult<bool> {
        self.inner.contains_key(s, k).await
    }
    async fn get_many(&self, s: &str, k: &[&str]) -> StateStoreResult<HashMap<String, Vec<u8>>> {
        self.inner.get_many(s, k).await
    }
    async fn set_many(&self, s: &str, e: &[(&str, &[u8])]) -> StateStoreResult<()> {
        self.inner.set_many(s, e).await
    }
    async fn delete_many(&self, s: &str, k: &[&str]) -> StateStoreResult<usize> {
        self.inner.delete_many(s, k).await
    }
    async fn clear_store(&self, s: &str) -> StateStoreResult<usize> {
        self.inner.clear_store(s).await
    }
    async fn list_keys(&self, s: &str) -> StateStoreResult<Vec<String>> {
        self.inner.list_keys(s).await
    }
    async fn store_exists(&self, s: &str) -> StateStoreResult<bool> {
        self.inner.store_exists(s).await
    }
    async fn key_count(&self, s: &str) -> StateStoreResult<usize> {
        self.inner.key_count(s).await
    }
}

async fn init_with(reaction: &AhpReaction, store: Arc<dyn StateStoreProvider>) {
    let (graph, _rx) = ComponentGraph::new("ahp-test");
    let context = ReactionRuntimeContext::new(
        "ahp-test",
        reaction.id(),
        Some(store),
        graph.update_sender(),
        None,
    );
    reaction.initialize(context).await;
}

async fn stored_sequence(store: &FlakyStore) -> Option<u64> {
    let keys = store.list_keys("incident-agent").await.expect("keys");
    let key = keys.iter().find(|k| k.starts_with("activation:"))?;
    let bytes = store.get("incident-agent", key).await.expect("get")?;
    serde_json::from_slice::<Value>(&bytes)
        .ok()?
        .get("sequence")
        .and_then(Value::as_u64)
}

fn is_reaction_turn(turn: &MockTurn) -> bool {
    turn.id.starts_with("drasi-") || turn.meta.pointer("/drasi/workId").is_some()
}

#[tokio::test]
async fn persistence_retry_does_not_redeliver_a_consumed_follow_up() {
    let host = MockAgentHost::builder()
        .with_turn_delay(Duration::from_millis(10))
        .start()
        .await
        .expect("mock host");
    let store = Arc::new(FlakyStore::new(2, 1));
    let reaction = base_builder(&host).build().expect("build");
    init_with(&reaction, store.clone()).await;
    reaction.start().await.expect("start");

    let row = json!({"id": "R1", "title": "first"});
    reaction
        .enqueue_query_result(add("incidents", 1, row.clone()))
        .await
        .expect("enqueue");
    host.wait_for_sessions(WAIT, |s| {
        s.len() == 1 && s[0].turns.len() == 1 && s[0].turns[0].state == MockTurnState::Completed
    })
    .await
    .expect("first turn completed");

    reaction
        .enqueue_query_result(update(
            "incidents",
            2,
            row,
            json!({"id": "R1", "title": "second"}),
        ))
        .await
        .expect("enqueue");
    let deadline = tokio::time::Instant::now() + WAIT;
    while stored_sequence(&store).await != Some(2) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "correlation never persisted"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Any (wrong) re-delivery happens before the sentinel is processed.
    process_sentinel(&reaction, &host, 3, "R1-sentinel").await;
    assert_eq!(store.failures.load(std::sync::atomic::Ordering::SeqCst), 1);
    let sessions = host.sessions();
    assert_eq!(sessions[0].turns.len(), 2, "{:#?}", sessions[0].turns);
    assert_eq!(sessions[0].pending.len(), 1);
    assert_eq!(reaction.status().await, ComponentStatus::Running);
    reaction.stop().await.expect("stop");
}

#[tokio::test]
async fn replay_after_failed_persistence_detects_consumed_follow_up_from_host_state() {
    let host = MockAgentHost::builder()
        .with_turn_delay(Duration::from_millis(10))
        .start()
        .await
        .expect("mock host");
    let store = Arc::new(FlakyStore::new(2, usize::MAX));
    let row = json!({"id": "R2", "title": "first"});
    let updated = json!({"id": "R2", "title": "second"});

    let first = base_builder(&host).build().expect("build");
    init_with(&first, store.clone()).await;
    first.start().await.expect("start");
    first
        .enqueue_query_result(add("incidents", 1, row.clone()))
        .await
        .expect("enqueue");
    host.wait_for_sessions(WAIT, |s| s.len() == 1 && s[0].turns.len() == 1)
        .await
        .expect("session");
    first
        .enqueue_query_result(update("incidents", 2, row.clone(), updated.clone()))
        .await
        .expect("enqueue");
    // Every persistence attempt fails, so the strict policy stops the reaction
    // after the follow-up was accepted (and consumed) by the host.
    wait_status(&first, ComponentStatus::Error).await;
    first.stop().await.expect("stop");
    assert_eq!(stored_sequence(&store).await, Some(1));
    host.wait_for_sessions(WAIT, |s| s[0].turns.len() == 2)
        .await
        .expect("follow-up consumed");

    // A restarted reaction replays the unacknowledged UPDATE. Nothing in its
    // memory knows about the earlier delivery; the chat state does.
    store.disarm();
    let restarted = base_builder(&host).build().expect("build");
    init_with(&restarted, store.clone()).await;
    restarted.start().await.expect("start");
    restarted
        .enqueue_query_result(update("incidents", 2, row, updated))
        .await
        .expect("enqueue");
    let deadline = tokio::time::Instant::now() + WAIT;
    while stored_sequence(&store).await != Some(2) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "replay never persisted"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    process_sentinel(&restarted, &host, 3, "R2-sentinel").await;
    let sessions = host.sessions();
    assert_eq!(sessions[0].turns.len(), 2, "{:#?}", sessions[0].turns);
    assert_eq!(sessions[0].pending.len(), 1);
    restarted.stop().await.expect("stop");
}

async fn delete_clears_reaction_work(kind: FollowUpKind, user_kind: &str) {
    let host = MockAgentHost::builder()
        .with_turn_delay(Duration::from_secs(60))
        .start()
        .await
        .expect("mock host");
    let mut events = host.events();
    let reaction = base_builder(&host)
        .with_follow_up_kind(kind)
        .build()
        .expect("build");
    init(&reaction, None).await;
    reaction.start().await.expect("start");

    let row = json!({"id": "D1", "title": "first"});
    let updated = json!({"id": "D1", "title": "second"});
    reaction
        .enqueue_query_result(add("incidents", 1, row.clone()))
        .await
        .expect("enqueue");
    host.wait_for_sessions(WAIT, |s| s.len() == 1 && s[0].turns.len() == 1)
        .await
        .expect("first turn");
    reaction
        .enqueue_query_result(update("incidents", 2, row, updated.clone()))
        .await
        .expect("enqueue");
    let sessions = host
        .wait_for_sessions(WAIT, |s| s[0].queued.len() == 1)
        .await
        .expect("follow-up pending");
    let chat = sessions[0].chat.clone();
    host.add_user_message(&chat, "user-1", user_kind, "please also check the logs");

    reaction
        .enqueue_query_result(delete("incidents", 3, updated))
        .await
        .expect("enqueue");
    host.wait_for_sessions(WAIT, |s| s[0].turns[0].state == MockTurnState::Cancelled)
        .await
        .expect("reaction turn cancelled");
    // Anything the reaction still does for the DELETE happens before the
    // sentinel is processed.
    process_sentinel(&reaction, &host, 4, "D1-sentinel").await;
    let session = host.sessions().remove(0);

    assert!(
        session.queued.iter().all(|p| !p.id.starts_with("drasi-")),
        "reaction follow-up still pending: {:?}",
        session.queued
    );
    assert!(
        session
            .turns
            .iter()
            .filter(|t| t.state == MockTurnState::Active)
            .all(|t| !is_reaction_turn(t)),
        "reaction turn still active: {:#?}",
        session.turns
    );
    // The reaction follow-up was withdrawn, never promoted into a turn.
    assert_eq!(
        session.turns.iter().filter(|t| is_reaction_turn(t)).count(),
        1,
        "reaction follow-up became a turn: {:#?}",
        session.turns
    );
    // The user's input survives: still pending (steering) or promoted into a
    // turn of its own (queued), never removed by the reaction.
    let user_pending = session.queued.iter().any(|p| p.id == "user-1");
    let user_turn = session
        .turns
        .iter()
        .any(|t| t.text == "please also check the logs");
    assert!(user_pending || user_turn, "user input lost: {session:#?}");
    while let Ok(event) = events.try_recv() {
        if let MockHostEvent::PendingMessageRemoved { id, .. } = event {
            assert_ne!(id, "user-1", "reaction removed user input");
        }
    }
    reaction.stop().await.expect("stop");
}

#[tokio::test]
async fn delete_clears_queued_follow_ups_before_cancelling() {
    delete_clears_reaction_work(FollowUpKind::Queued, "queued").await;
}

#[tokio::test]
async fn delete_clears_steering_follow_ups_before_cancelling() {
    delete_clears_reaction_work(FollowUpKind::Steering, "steering").await;
}

#[tokio::test]
async fn delete_with_closing_template_sends_only_the_closing_turn_then_archives() {
    let host = MockAgentHost::builder()
        .with_turn_delay(Duration::from_secs(60))
        .start()
        .await
        .expect("mock host");
    let reaction = base_builder(&host)
        .with_closing_template("{{before.id}} is resolved; wrap up.")
        .with_on_delete(OnDelete::Archive)
        .build()
        .expect("build");
    init(&reaction, None).await;
    reaction.start().await.expect("start");

    let row = json!({"id": "C1"});
    reaction
        .enqueue_query_result(add("incidents", 1, row.clone()))
        .await
        .expect("enqueue");
    host.wait_for_sessions(WAIT, |s| s.len() == 1 && s[0].turns.len() == 1)
        .await
        .expect("first turn");
    reaction
        .enqueue_query_result(update("incidents", 2, row.clone(), row.clone()))
        .await
        .expect("enqueue");
    host.wait_for_sessions(WAIT, |s| s[0].queued.len() == 1)
        .await
        .expect("follow-up pending");
    reaction
        .enqueue_query_result(delete("incidents", 3, row))
        .await
        .expect("enqueue");
    let sessions = host
        .wait_for_sessions(WAIT, |s| s[0].archived)
        .await
        .expect("archived");
    let session = &sessions[0];
    assert_eq!(session.turns.len(), 2, "{:#?}", session.turns);
    assert_eq!(session.turns[0].state, MockTurnState::Cancelled);
    assert_eq!(session.turns[1].text, "C1 is resolved; wrap up.");
    assert!(session.queued.is_empty());
    reaction.stop().await.expect("stop");
}

#[tokio::test]
async fn live_correlations_survive_many_misses_without_a_state_store() {
    let host = MockAgentHost::builder()
        .with_turn_delay(Duration::from_millis(10))
        .start()
        .await
        .expect("mock host");
    let reaction = base_builder(&host).build().expect("build");
    init(&reaction, None).await;
    reaction.start().await.expect("start");

    let keep = json!({"id": "keep"});
    reaction
        .enqueue_query_result(add("incidents", 1, keep.clone()))
        .await
        .expect("enqueue");
    host.wait_for_sessions(WAIT, |s| s.len() == 1 && s[0].turns.len() == 1)
        .await
        .expect("session");

    let misses = (0..crate::process::MAX_ACTIVATION_CACHE + 10)
        .map(|i| ResultDiff::Delete {
            data: json!({"id": format!("gone-{i}")}),
            row_signature: 0,
        })
        .collect();
    reaction
        .enqueue_query_result(result("incidents", 2, misses))
        .await
        .expect("enqueue");
    reaction
        .enqueue_query_result(update("incidents", 3, keep.clone(), keep.clone()))
        .await
        .expect("enqueue");
    host.wait_for_sessions(WAIT, |s| s[0].turns.len() == 2)
        .await
        .expect("follow-up on the same session");
    reaction
        .enqueue_query_result(delete("incidents", 4, keep))
        .await
        .expect("enqueue");
    process_sentinel(&reaction, &host, 5, "keep-sentinel").await;
    let sessions = host.sessions();
    assert_eq!(sessions.len(), 2, "{sessions:#?}");
    reaction.stop().await.expect("stop");
}

#[tokio::test]
async fn activation_cache_is_bounded_only_when_store_backed() {
    let misses: Vec<ResultDiff> = (0..crate::process::MAX_ACTIVATION_CACHE + 10)
        .map(|i| ResultDiff::Delete {
            data: json!({"id": format!("gone-{i}")}),
            row_signature: 0,
        })
        .collect();
    for with_store in [true, false] {
        let reaction = AhpReaction::builder("r")
            .with_query("incidents")
            .with_endpoint("ws://127.0.0.1:9")
            .with_result_key_fields(["id"])
            .build()
            .expect("build");
        let store = with_store.then(|| Arc::new(MemoryStateStoreProvider::new()));
        init(&reaction, store).await;
        let mut processor = crate::process::Processor {
            reaction_id: "r".into(),
            base: reaction.base.clone_shared(),
            config: reaction.config.clone(),
            host: crate::host::AhpHost::new(crate::process::host_settings("r", &reaction.config)),
            handlebars: crate::process::build_handlebars(),
            live: HashMap::new(),
            cache: HashMap::new(),
            confirmed: Default::default(),
        };
        processor
            .process(&result("incidents", 1, misses.clone()))
            .await
            .expect("process");
        assert!(processor.live.is_empty());
        if with_store {
            assert!(processor.cache.len() <= crate::process::MAX_ACTIVATION_CACHE);
        } else {
            assert!(
                processor.cache.is_empty(),
                "misses must not be cached without a store"
            );
        }
    }
}

// ── Steering existing chats (`targetChatField`) ───────────────────────────

/// Create a session on the mock host as another client (the agent being
/// supervised) would, returning its session and default chat URIs.
async fn worker_session(host: &MockAgentHost, name: &str) -> (String, String) {
    let reaction = base_builder(host).build().expect("build");
    let mut client =
        crate::host::AhpHost::new(crate::process::host_settings("worker", &reaction.config));
    let session = format!("ahp-session:/{name}");
    let chat = client
        .create_session(&session)
        .await
        .expect("worker session");
    client.disconnect().await;
    (session, chat)
}

/// Start a long-running user turn on `chat`, as the supervised agent's user would.
async fn busy_worker(host: &MockAgentHost, session: &str, chat: &str) {
    host.add_user_message(chat, "user-work", "queued", "Implement the feature");
    host.wait_for_sessions(WAIT, |s| {
        s.iter()
            .any(|x| x.uri == session && x.turns.iter().any(|t| t.state == MockTurnState::Active))
    })
    .await
    .expect("worker busy");
}

fn target_builder(host: &MockAgentHost) -> crate::AhpReactionBuilder {
    base_builder(host)
        .with_target_chat_field("agent.chat")
        .with_title_template("ignored {{after.id}}")
        .with_message_template("Are you stuck on {{after.id}}? Report status.")
}

fn target_row(id: &str, chat: &str) -> Value {
    json!({"id": id, "agent": {"chat": chat}})
}

/// Barrier for negative assertions in target mode: once the sentinel row's
/// message reached `session` (as a turn or a pending message), every earlier
/// result has been fully handled.
async fn target_sentinel(
    reaction: &AhpReaction,
    host: &MockAgentHost,
    sequence: u64,
    id: &str,
    session: &str,
    chat: &str,
) {
    reaction
        .enqueue_query_result(add("incidents", sequence, target_row(id, chat)))
        .await
        .expect("enqueue sentinel");
    let needle = format!("Are you stuck on {id}?");
    host.wait_for_sessions(WAIT, |s| {
        s.iter().any(|x| {
            x.uri == session
                && (x.turns.iter().any(|t| t.text.contains(&needle))
                    || x.pending.iter().any(|(_, _, text)| text.contains(&needle)))
        })
    })
    .await
    .expect("sentinel processed");
}

fn session_of(host: &MockAgentHost, uri: &str) -> drasi_ahp_common::mock::MockSession {
    host.sessions()
        .into_iter()
        .find(|s| s.uri == uri)
        .expect("session")
}

#[tokio::test]
async fn target_add_starts_a_turn_on_an_idle_chat() {
    let host = MockAgentHost::builder()
        .with_turn_delay(Duration::from_secs(60))
        .start()
        .await
        .expect("mock host");
    let (session, chat) = worker_session(&host, "worker-idle").await;
    let reaction = target_builder(&host)
        .with_follow_up_template("{{after.id}} is at {{after.budget}}% of budget; wrap up.")
        .build()
        .expect("build");
    init(&reaction, None).await;
    reaction.start().await.expect("start");

    reaction
        .enqueue_query_result(add("incidents", 1, target_row("T1", &chat)))
        .await
        .expect("enqueue");
    let sessions = host
        .wait_for_sessions(WAIT, |s| s.iter().any(|x| x.turns.len() == 1))
        .await
        .expect("turn started");
    assert_eq!(
        sessions.len(),
        1,
        "no session may be created: {sessions:#?}"
    );
    let turn = &sessions[0].turns[0];
    assert_eq!(sessions[0].uri, session);
    assert_eq!(turn.text, "Are you stuck on T1? Report status.");
    assert_eq!(turn.meta["drasi"]["resultKey"], json!("T1"));
    assert_eq!(turn.meta["drasi"]["workId"], json!(turn.id));
    assert!(
        sessions[0].title.is_none(),
        "title template must be ignored"
    );

    // UPDATE uses the `updated` template; the turn is still running, so it steers.
    let before = target_row("T1", &chat);
    let mut after = before.clone();
    after["budget"] = json!(120);
    reaction
        .enqueue_query_result(update("incidents", 2, before, after))
        .await
        .expect("enqueue");
    let sessions = host
        .wait_for_sessions(WAIT, |s| {
            s[0].pending
                .iter()
                .any(|p| p.2 == "T1 is at 120% of budget; wrap up.")
        })
        .await
        .expect("update delivered");
    assert_eq!(sessions[0].pending[0].1, "steering");
    reaction.stop().await.expect("stop");
}

#[tokio::test]
async fn target_add_steers_an_active_turn_via_a_session_uri() {
    let host = MockAgentHost::builder()
        .with_turn_delay(Duration::from_secs(60))
        .start()
        .await
        .expect("mock host");
    let (session, chat) = worker_session(&host, "worker-busy").await;
    busy_worker(&host, &session, &chat).await;
    let reaction = target_builder(&host).build().expect("build");
    init(&reaction, None).await;
    reaction.start().await.expect("start");

    // A session URI addresses the session's default chat.
    reaction
        .enqueue_query_result(add("incidents", 1, target_row("T2", &session)))
        .await
        .expect("enqueue");
    let sessions = host
        .wait_for_sessions(WAIT, |s| s[0].pending.iter().any(|p| p.2.contains("T2")))
        .await
        .expect("steering message set");
    let worker = &sessions[0];
    assert_eq!(sessions.len(), 1);
    let (id, kind, text) = &worker.pending[worker.pending.len() - 1];
    assert!(id.starts_with("drasi-"));
    assert_eq!(kind, "steering");
    assert_eq!(text, "Are you stuck on T2? Report status.");
    assert_eq!(worker.turns.len(), 1);
    assert_eq!(worker.turns[0].state, MockTurnState::Active);
    reaction.stop().await.expect("stop");
}

#[tokio::test]
async fn target_replayed_add_is_not_resent() {
    let host = MockAgentHost::builder()
        .with_turn_delay(Duration::from_secs(60))
        .start()
        .await
        .expect("mock host");
    let (session, chat) = worker_session(&host, "worker-replay").await;
    let row = target_row("T3", &chat);

    let first = target_builder(&host).build().expect("build");
    init(&first, None).await;
    first.start().await.expect("start");
    first
        .enqueue_query_result(add("incidents", 1, row.clone()))
        .await
        .expect("enqueue");
    host.wait_for_sessions(WAIT, |s| s[0].turns.len() == 1)
        .await
        .expect("turn started");
    first.stop().await.expect("stop");

    // Without the stored correlation, the replayed ADD is recognised from
    // the chat's state (the turn carries the same work id).
    let replay = target_builder(&host).build().expect("build");
    init(&replay, None).await;
    replay.start().await.expect("start");
    replay
        .enqueue_query_result(add("incidents", 1, row))
        .await
        .expect("enqueue");
    target_sentinel(&replay, &host, 2, "T3-sentinel", &session, &chat).await;
    let worker = session_of(&host, &session);
    let mentions = worker
        .turns
        .iter()
        .map(|t| t.text.as_str())
        .chain(worker.pending.iter().map(|p| p.2.as_str()))
        .filter(|text| text.contains("T3?"))
        .count();
    assert_eq!(mentions, 1, "{worker:#?}");
    replay.stop().await.expect("stop");
}

#[tokio::test]
async fn target_rows_without_a_usable_chat_are_skipped() {
    let host = MockAgentHost::builder()
        .with_turn_delay(Duration::from_secs(60))
        .start()
        .await
        .expect("mock host");
    let (session, chat) = worker_session(&host, "worker-skip").await;
    let reaction = target_builder(&host).build().expect("build");
    init(&reaction, None).await;
    reaction.start().await.expect("start");

    let rows = [
        json!({"id": "M1"}),
        json!({"id": "M2", "agent": {"chat": 7}}),
        target_row("M3", "https://not-a-chat"),
        target_row("M4", "ahp-chat:/missing"),
        target_row("M5", "ahp-session:/missing"),
    ];
    reaction
        .enqueue_query_result(result(
            "incidents",
            1,
            rows.into_iter()
                .map(|data| ResultDiff::Add {
                    data,
                    row_signature: 0,
                })
                .collect(),
        ))
        .await
        .expect("enqueue");
    target_sentinel(&reaction, &host, 2, "M-sentinel", &session, &chat).await;
    assert_eq!(reaction.status().await, ComponentStatus::Running);
    let sessions = host.sessions();
    assert_eq!(sessions.len(), 1, "{sessions:#?}");
    assert_eq!(sessions[0].turns.len(), 1, "{:#?}", sessions[0].turns);
    assert!(sessions[0].pending.is_empty());
    reaction.stop().await.expect("stop");
}

#[tokio::test]
async fn target_delete_sends_closing_message_without_cancelling_or_archiving() {
    let host = MockAgentHost::builder()
        .with_turn_delay(Duration::from_secs(60))
        .start()
        .await
        .expect("mock host");
    let (session, chat) = worker_session(&host, "worker-delete").await;
    let reaction = target_builder(&host)
        .with_closing_template("{{before.id}} is resolved.")
        .build()
        .expect("build");
    init(&reaction, None).await;
    reaction.start().await.expect("start");

    let row = target_row("T5", &session);
    reaction
        .enqueue_query_result(add("incidents", 1, row.clone()))
        .await
        .expect("enqueue");
    host.wait_for_sessions(WAIT, |s| s[0].turns.len() == 1)
        .await
        .expect("turn started");
    reaction
        .enqueue_query_result(delete("incidents", 2, row))
        .await
        .expect("enqueue");
    target_sentinel(&reaction, &host, 3, "T5-sentinel", &session, &chat).await;

    let worker = session_of(&host, &session);
    assert!(!worker.archived && !worker.disposed, "{worker:#?}");
    assert_eq!(worker.turns.len(), 1);
    assert_eq!(worker.turns[0].state, MockTurnState::Active);
    let closing: Vec<_> = worker
        .pending
        .iter()
        .filter(|p| p.2 == "T5 is resolved.")
        .collect();
    assert_eq!(closing.len(), 1, "{worker:#?}");
    assert_eq!(closing[0].1, "steering");
    reaction.stop().await.expect("stop");
}

#[test]
fn target_chat_field_defaults_and_validation() {
    let target = AhpReaction::builder("r")
        .with_query("q")
        .with_endpoint("ws://host")
        .with_result_key_fields(["id"])
        .with_target_chat_field("chat")
        .build()
        .expect("build");
    assert_eq!(
        target.config.effective_follow_up_kind(),
        FollowUpKind::Steering
    );
    assert_eq!(target.config.effective_on_delete(), OnDelete::None);
    let plain = AhpReaction::builder("r")
        .with_query("q")
        .with_endpoint("ws://host")
        .with_result_key_fields(["id"])
        .build()
        .expect("build");
    assert_eq!(
        plain.config.effective_follow_up_kind(),
        FollowUpKind::Queued
    );
    assert_eq!(plain.config.effective_on_delete(), OnDelete::Cancel);

    for builder in [
        AhpReaction::builder("r")
            .with_query("q")
            .with_endpoint("ws://host")
            .with_result_key_fields(["id"])
            .with_automation("ahp-automation:/x")
            .with_target_chat_field("chat"),
        AhpReaction::builder("r")
            .with_query("q")
            .with_endpoint("ws://host")
            .with_result_key_fields(["id"])
            .with_target_chat_field(" "),
    ] {
        let error = builder.build().err().expect("build should fail");
        assert!(
            format!("{error:#}").contains("targetChatField"),
            "{error:#}"
        );
    }
}

#[tokio::test]
async fn descriptor_round_trips_target_chat_field() {
    let descriptor = AhpReactionDescriptor;
    let schema: Value =
        serde_json::from_str(&descriptor.config_schema_json()).expect("schema json");
    assert!(schema["reaction.ahp.AhpReactionConfig"]["properties"]
        .get("targetChatField")
        .is_some());

    let reaction = AhpReaction::builder("r")
        .with_query("q1")
        .with_endpoint("ws://localhost:9")
        .with_result_key_fields(["id"])
        .with_target_chat_field("agent.chat")
        .build()
        .expect("build");
    let dto = crate::descriptor::AhpReactionConfigDto::from(&reaction.config);
    let json = serde_json::to_value(&dto).expect("dto json");
    assert_eq!(json["targetChatField"], json!("agent.chat"));
    // Unset kinds stay unset so target-mode defaults apply after a round trip.
    assert!(json.get("followUpKind").is_none() && json.get("onDelete").is_none());
    descriptor
        .create_reaction("r", vec!["q1".into()], &json, true)
        .await
        .expect("create");

    let automation = json!({
        "endpoint": "ws://localhost:9",
        "resultKeyFields": ["id"],
        "automation": "ahp-automation:/x",
        "targetChatField": "chat"
    });
    assert!(descriptor
        .create_reaction("r2", vec!["q1".into()], &automation, true)
        .await
        .is_err());
}
