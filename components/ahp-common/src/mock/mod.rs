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

//! A small in-process AHP host served over WebSocket, for tests and demos.
//! **Not for production use.**
//!
//! One host serves every Drasi AHP plugin's tests and examples:
//!
//! - **State publishing** (source / bootstrap side): `initialize`,
//!   `reconnect`, `subscribe`/`unsubscribe`, `listSessions`, `authenticate`
//!   and `ping`. State changes are made through [`MockAhpHost::dispatch`],
//!   which runs the official `ahp` reducers, broadcasts `action` envelopes to
//!   subscribers, and keeps the session catalogue current with
//!   `root/session*` notifications — exactly as a real host would. Chat
//!   channels serve full chat state; [`MockAhpHost::add_chat`] and
//!   [`MockAhpHost::remove_chat`] add and remove chats (e.g. sub-agents).
//! - **Commands** (reaction side): `createSession`, `createChat`,
//!   `disposeSession`, `runAutomation`, and client `dispatchAction` with
//!   echoes and rejections. A simulated agent completes each turn after a
//!   configurable delay and then consumes queued follow-ups (see
//!   [`MockAhpHostBuilder`]).
//!
//! Both sides share one WebSocket server, one state store (typed
//! [`SessionState`]/[`ChatState`]/[`AutomationRunState`] mutated only through
//! the official reducers), and one action-envelope path. Tests can wait for
//! host-side conditions deterministically with [`MockAhpHost::wait_until`],
//! [`MockAhpHost::request_count`] and [`MockAhpHost::subscribe_count`].

mod agent;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::SocketAddr;
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use ahp::reducers::{
    apply_action_to_automation, apply_action_to_automation_run, apply_action_to_chat,
    apply_action_to_root, apply_action_to_session, ReduceOutcome,
};
use ahp_types::actions::{ActionEnvelope, ActionOrigin, StateAction};
use ahp_types::commands::{InitializeParams, ListSessionsParams, ReconnectParams, SubscribeParams};
use ahp_types::errors::ahp_error_codes;
use ahp_types::messages::{
    JsonRpcError, JsonRpcErrorResponse, JsonRpcMessage, JsonRpcNotification, JsonRpcRequest,
    JsonRpcSuccessResponse, JsonRpcVersion,
};
use ahp_types::notifications::PartialSessionSummary;
use ahp_types::state::{
    AgentInfo, AutomationRunState, AutomationState, ChangesSummary, ChatState, RootState,
    SessionChatSummary, SessionState, SessionSummary, Snapshot, SnapshotState,
};
use ahp_types::ROOT_RESOURCE_URI;
use anyhow::{anyhow, bail, Result};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::Message;

use crate::model::AUTOMATIONS_URI;

pub use agent::{MockHostEvent, MockPending, MockRun, MockSession, MockTurn, MockTurnState};

/// Name kept for the reaction's tests and examples; the same host as
/// [`MockAhpHost`].
pub type MockAgentHost = MockAhpHost;
/// Name kept for the reaction's tests and examples; the same builder as
/// [`MockAhpHostBuilder`].
pub type MockAgentHostBuilder = MockAhpHostBuilder;

type Responder = Arc<dyn Fn(&str) -> String + Send + Sync>;

struct Connection {
    tx: mpsc::UnboundedSender<Message>,
    subscriptions: HashSet<String>,
    task: Option<JoinHandle<()>>,
    client_id: String,
    authenticated: bool,
}

/// A chat channel and the session that owns it.
struct ChatEntry {
    session: String,
    state: ChatState,
}

struct HostState {
    seq: i64,
    root: RootState,
    sessions: BTreeMap<String, (SessionSummary, SessionState)>,
    chats: HashMap<String, ChatEntry>,
    automations: Option<AutomationState>,
    runs: HashMap<String, AutomationRunState>,
    connections: HashMap<u64, Connection>,
    next_connection: u64,
    bearer_token: Option<String>,
    subscribe_failure: Option<i32>,
    chat_subscribe_failure: Option<i32>,
    subscribe_delay: Duration,
    /// Requests received, by method.
    requests: HashMap<String, usize>,
    /// `subscribe` requests received, by channel.
    subscribes: HashMap<String, usize>,
    /// `unsubscribe` notifications received, by channel.
    unsubscribes: HashMap<String, usize>,
    /// History the simulated agent keeps for observation by tests.
    log: agent::AgentLog,
}

/// Immutable host behaviour chosen with [`MockAhpHostBuilder`].
struct HostConfig {
    turn_delay: Duration,
    ready_delay: Duration,
    ready_on_first_turn: bool,
    auth: Option<(String, String)>,
    responder: Responder,
}

struct Shared {
    state: Mutex<HostState>,
    /// Bumped after every state mutation; drives [`MockAhpHost::wait_until`].
    changed: watch::Sender<u64>,
    events: broadcast::Sender<MockHostEvent>,
    config: HostConfig,
}

/// Exclusive access to the host state that wakes waiters when released.
struct Write<'a> {
    guard: Option<MutexGuard<'a, HostState>>,
    changed: &'a watch::Sender<u64>,
}

impl Deref for Write<'_> {
    type Target = HostState;
    fn deref(&self) -> &HostState {
        self.guard.as_deref().expect("guard held until drop")
    }
}

impl DerefMut for Write<'_> {
    fn deref_mut(&mut self) -> &mut HostState {
        self.guard.as_deref_mut().expect("guard held until drop")
    }
}

impl Drop for Write<'_> {
    fn drop(&mut self) {
        self.guard.take();
        self.changed.send_modify(|v| *v = v.wrapping_add(1));
    }
}

impl Shared {
    fn read(&self) -> MutexGuard<'_, HostState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn write(&self) -> Write<'_> {
        Write {
            guard: Some(self.read()),
            changed: &self.changed,
        }
    }

    fn emit(&self, event: MockHostEvent) {
        let _ = self.events.send(event);
    }
}

impl HostState {
    fn snapshot(&self, uri: &str) -> Option<Snapshot> {
        let state = if uri == ROOT_RESOURCE_URI {
            SnapshotState::Root(Box::new(self.root.clone()))
        } else if uri == AUTOMATIONS_URI {
            SnapshotState::Automations(Box::new(self.automations.clone()?))
        } else if let Some((_, session)) = self.sessions.get(uri) {
            SnapshotState::Session(Box::new(session.clone()))
        } else if let Some(chat) = self.chats.get(uri) {
            SnapshotState::Chat(Box::new(chat.state.clone()))
        } else {
            SnapshotState::AutomationRun(Box::new(self.runs.get(uri)?.clone()))
        };
        Some(Snapshot {
            resource: uri.to_string(),
            state,
            from_seq: self.seq,
        })
    }

    fn send_to(&self, connection: u64, text: String) {
        if let Some(c) = self.connections.get(&connection) {
            let _ = c.tx.send(Message::Text(text));
        }
    }

    fn broadcast(&mut self, channel: &str, method: &str, params: Value) {
        let text = notification_text(method, params);
        self.connections.retain(|_, c| {
            if !c.subscriptions.contains(channel) {
                return true;
            }
            c.tx.send(Message::Text(text.clone())).is_ok()
        });
    }

    fn envelope(
        &mut self,
        channel: &str,
        action: StateAction,
        origin: Option<ActionOrigin>,
        rejection_reason: Option<String>,
    ) -> Value {
        self.seq += 1;
        let envelope = ActionEnvelope {
            channel: channel.to_string(),
            action,
            server_seq: u64::try_from(self.seq).unwrap_or_default(),
            origin,
            rejection_reason,
        };
        serde_json::to_value(&envelope).unwrap_or(Value::Null)
    }

    fn broadcast_action(
        &mut self,
        channel: &str,
        action: StateAction,
        origin: Option<ActionOrigin>,
    ) {
        let params = self.envelope(channel, action, origin, None);
        self.broadcast(channel, "action", params);
    }

    /// Echo `action` back to the dispatching connection only, rejected.
    fn reject(
        &mut self,
        connection: u64,
        channel: &str,
        action: StateAction,
        origin: ActionOrigin,
        reason: String,
    ) {
        let params = self.envelope(channel, action, Some(origin), Some(reason));
        self.send_to(connection, notification_text("action", params));
    }

    /// Run `action` through the reducer for `channel`'s state. Returns the
    /// catalogue delta when a session changed.
    fn reduce(
        &mut self,
        channel: &str,
        action: &StateAction,
    ) -> Result<Option<PartialSessionSummary>> {
        let outcome = if channel == ROOT_RESOURCE_URI {
            apply_action_to_root(&mut self.root, action)
        } else if channel == AUTOMATIONS_URI {
            let automations = self
                .automations
                .as_mut()
                .ok_or_else(|| anyhow!("automations are not enabled"))?;
            apply_action_to_automation(automations, action)
        } else if let Some((summary, state)) = self.sessions.get_mut(channel) {
            if let ReduceOutcome::Invalid(e) = apply_action_to_session(state, action) {
                bail!("invalid action: {e:?}");
            }
            let new_summary = summary_from_state(channel, state, Some(summary));
            let delta = summary_delta(summary, &new_summary);
            *summary = new_summary;
            return Ok(Some(delta));
        } else if let Some(chat) = self.chats.get_mut(channel) {
            apply_action_to_chat(&mut chat.state, action)
        } else if let Some(run) = self.runs.get_mut(channel) {
            apply_action_to_automation_run(run, action)
        } else {
            bail!("unknown channel '{channel}'");
        };
        if let ReduceOutcome::Invalid(e) = outcome {
            bail!("invalid action: {e:?}");
        }
        Ok(None)
    }

    /// Store a session, register its chats, and announce it.
    fn insert_session(&mut self, uri: &str, state: SessionState) {
        for chat in &state.chats {
            self.chats
                .entry(chat.resource.clone())
                .or_insert_with(|| ChatEntry {
                    session: uri.to_string(),
                    state: chat_state_from_summary(chat),
                });
        }
        let summary = summary_from_state(uri, &state, None);
        self.sessions
            .insert(uri.to_string(), (summary.clone(), state));
        self.root.active_sessions = Some(self.sessions.len() as i64);
        self.log.session_added(uri);
        self.broadcast(
            ROOT_RESOURCE_URI,
            "root/sessionAdded",
            json!({"channel": ROOT_RESOURCE_URI, "summary": summary}),
        );
    }

    /// Remove a session and its chats (kept in the log) and announce it.
    fn remove_session(&mut self, uri: &str) -> bool {
        let Some((_, state)) = self.sessions.remove(uri) else {
            return false;
        };
        let chats: Vec<String> = self
            .chats
            .iter()
            .filter(|(_, c)| c.session == uri)
            .map(|(k, _)| k.clone())
            .collect();
        let chats: Vec<(String, ChatState)> = chats
            .into_iter()
            .filter_map(|k| self.chats.remove(&k).map(|c| (k, c.state)))
            .collect();
        self.log.retire(uri, state, chats);
        self.root.active_sessions = Some(self.sessions.len() as i64);
        self.broadcast(
            ROOT_RESOURCE_URI,
            "root/sessionRemoved",
            json!({"channel": ROOT_RESOURCE_URI, "session": uri}),
        );
        for connection in self.connections.values_mut() {
            connection.subscriptions.remove(uri);
        }
        true
    }
}

/// Apply `action` to `channel` with the official reducers, broadcast it, and
/// let the simulated agent react. The single path for host-originated and
/// client-dispatched actions.
fn apply(
    shared: &Arc<Shared>,
    host: &mut HostState,
    channel: &str,
    action: StateAction,
    origin: Option<ActionOrigin>,
) -> Result<()> {
    let delta = host.reduce(channel, &action)?;
    let from_client = origin.is_some();
    host.broadcast_action(channel, action.clone(), origin);
    if let Some(delta) = delta {
        host.broadcast(
            ROOT_RESOURCE_URI,
            "root/sessionSummaryChanged",
            json!({"channel": ROOT_RESOURCE_URI, "session": channel, "changes": delta}),
        );
    }
    agent::after_action(shared, host, channel, &action, from_client);
    Ok(())
}

/// Builder for [`MockAhpHost`]. The defaults suit both plugin families; the
/// options only shape the simulated agent behind the command surface.
pub struct MockAhpHostBuilder {
    config: HostConfig,
}

impl Default for MockAhpHostBuilder {
    fn default() -> Self {
        Self {
            config: HostConfig {
                turn_delay: Duration::from_millis(100),
                ready_delay: Duration::from_millis(10),
                ready_on_first_turn: false,
                auth: None,
                responder: Arc::new(|text: &str| {
                    let first = text.lines().next().unwrap_or_default();
                    format!("On it: {first}")
                }),
            },
        }
    }
}

impl MockAhpHostBuilder {
    /// How long the simulated agent takes to finish a turn.
    pub fn with_turn_delay(mut self, delay: Duration) -> Self {
        self.config.turn_delay = delay;
        self
    }

    /// Require `authenticate` with `resource`/`token` before `createSession`
    /// and `runAutomation`.
    pub fn with_required_token(mut self, resource: &str, token: &str) -> Self {
        self.config.auth = Some((resource.to_string(), token.to_string()));
        self
    }

    /// Behave like the VS Code agent host: a new session stays `creating`
    /// (with its default chat already listed) until its first turn starts,
    /// and creating an existing session fails with a storage conflict
    /// (`-32002`) rather than `SessionAlreadyExists`.
    pub fn with_ready_on_first_turn(mut self) -> Self {
        self.config.ready_on_first_turn = true;
        self
    }

    /// Produce the simulated agent's reply from a turn's message text.
    pub fn with_responder(mut self, f: impl Fn(&str) -> String + Send + Sync + 'static) -> Self {
        self.config.responder = Arc::new(f);
        self
    }

    /// Start serving on an ephemeral local port.
    pub async fn start(self) -> Result<MockAhpHost> {
        self.start_on("127.0.0.1:0").await
    }

    /// Start serving on the given address.
    pub async fn start_on(self, addr: &str) -> Result<MockAhpHost> {
        let listener = TcpListener::bind(addr).await?;
        let addr = listener.local_addr()?;
        let (events, _) = broadcast::channel(1024);
        let shared = Arc::new(Shared {
            state: Mutex::new(HostState {
                seq: 0,
                root: RootState {
                    agents: Vec::new(),
                    active_sessions: Some(0),
                    terminals: None,
                    config: None,
                    meta: None,
                },
                sessions: BTreeMap::new(),
                chats: HashMap::new(),
                automations: None,
                runs: HashMap::new(),
                connections: HashMap::new(),
                next_connection: 1,
                bearer_token: None,
                subscribe_failure: None,
                chat_subscribe_failure: None,
                subscribe_delay: Duration::ZERO,
                requests: HashMap::new(),
                subscribes: HashMap::new(),
                unsubscribes: HashMap::new(),
                log: agent::AgentLog::default(),
            }),
            changed: watch::channel(0).0,
            events,
            config: self.config,
        });
        let accept_shared = shared.clone();
        let accept_task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let shared = accept_shared.clone();
                tokio::spawn(async move {
                    let _ = serve_connection(stream, shared).await;
                });
            }
        });
        Ok(MockAhpHost {
            addr,
            shared,
            accept_task: Arc::new(accept_task),
        })
    }
}

/// In-process AHP host listening on a local WebSocket port. Clones share the
/// same host; it stops serving when the last clone is dropped.
#[derive(Clone)]
pub struct MockAhpHost {
    addr: SocketAddr,
    shared: Arc<Shared>,
    accept_task: Arc<JoinHandle<()>>,
}

impl Drop for MockAhpHost {
    fn drop(&mut self) {
        if Arc::strong_count(&self.accept_task) == 1 {
            self.accept_task.abort();
            self.disconnect_all();
        }
    }
}

fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn notification_text(method: &str, params: Value) -> String {
    serde_json::to_string(&JsonRpcMessage::Notification(JsonRpcNotification {
        jsonrpc: JsonRpcVersion::V2,
        method: method.to_string(),
        params: Some(params),
    }))
    .unwrap_or_default()
}

fn new_chat_state(uri: &str) -> ChatState {
    serde_json::from_value(json!({
        "resource": uri,
        "title": "",
        "status": 1,
        "modifiedAt": now_iso(),
        "turns": [],
    }))
    .expect("valid chat state")
}

/// An empty chat channel state consistent with the session's chat summary.
fn chat_state_from_summary(summary: &ahp_types::state::ChatSummary) -> ChatState {
    let mut value = serde_json::to_value(summary).unwrap_or_else(|_| json!({}));
    value["turns"] = json!([]);
    serde_json::from_value(value).unwrap_or_else(|_| new_chat_state(&summary.resource))
}

fn summary_from_state(
    uri: &str,
    state: &SessionState,
    previous: Option<&SessionSummary>,
) -> SessionSummary {
    let now = now_iso();
    SessionSummary {
        provider: state.provider.clone(),
        title: state.title.clone(),
        status: state.status,
        activity: state.activity.clone(),
        origin: state.origin.clone(),
        project: state.project.clone(),
        working_directories: state.working_directories.clone(),
        annotations: state.annotations.clone(),
        resource: uri.to_string(),
        created_at: previous.map_or_else(|| now.clone(), |p| p.created_at.clone()),
        modified_at: now,
        changes: previous.and_then(|p| p.changes.clone()),
        meta: None,
        chats: Some(
            state
                .chats
                .iter()
                .map(|c| SessionChatSummary {
                    resource: c.resource.clone(),
                    title: c.title.clone(),
                    origin: c.origin.clone(),
                    interactivity: c.interactivity,
                    provider: c.provider.clone(),
                    status: Some(c.status),
                    changes: c.changes.clone(),
                })
                .collect(),
        ),
        default_chat: state.default_chat.clone(),
    }
}

/// Partial summary with only the fields that differ.
fn summary_delta(old: &SessionSummary, new: &SessionSummary) -> PartialSessionSummary {
    let mut delta = PartialSessionSummary::default();
    if old.title != new.title {
        delta.title = Some(new.title.clone());
    }
    if old.status != new.status {
        delta.status = Some(new.status);
    }
    if old.activity != new.activity {
        delta.activity = new.activity.clone().or(Some(String::new()));
    }
    if old.chats != new.chats {
        delta.chats = new.chats.clone();
    }
    if old.default_chat != new.default_chat {
        delta.default_chat = new.default_chat.clone();
    }
    if old.changes != new.changes {
        delta.changes = new.changes.clone();
    }
    if old.project != new.project {
        delta.project = new.project.clone();
    }
    delta.modified_at = Some(new.modified_at.clone());
    delta
}

impl MockAhpHost {
    /// Builder for a host with a customised simulated agent.
    pub fn builder() -> MockAhpHostBuilder {
        MockAhpHostBuilder::default()
    }

    /// Start a host with default settings on an ephemeral local port.
    pub async fn start() -> Result<Self> {
        Self::builder().start().await
    }

    /// Start a host with default settings on the given address.
    pub async fn start_on(addr: &str) -> Result<Self> {
        Self::builder().start_on(addr).await
    }

    /// `ws://` URL clients should connect to.
    pub fn url(&self) -> String {
        format!("ws://{}", self.addr)
    }

    /// Require `Authorization: Bearer <token>` on new connections.
    pub fn require_bearer_token(&self, token: Option<String>) {
        self.shared.write().bearer_token = token;
    }

    /// Advertise the automations capability and serve `ahp-automations://`.
    pub fn enable_automations(&self, catalogue: AutomationState) {
        self.shared.write().automations = Some(catalogue);
    }

    /// Make `subscribe` to session channels fail with this JSON-RPC error
    /// code (`None` restores normal behaviour).
    pub fn fail_session_subscribes(&self, code: Option<i32>) {
        self.shared.write().subscribe_failure = code;
    }

    /// Make `subscribe` to chat channels fail with this JSON-RPC error code
    /// (`None` restores normal behaviour).
    pub fn fail_chat_subscribes(&self, code: Option<i32>) {
        self.shared.write().chat_subscribe_failure = code;
    }

    /// Delay every `subscribe` response by `delay` (other requests are
    /// answered immediately).
    pub fn delay_subscribes(&self, delay: Duration) {
        self.shared.write().subscribe_delay = delay;
    }

    /// Number of open client connections.
    pub fn connection_count(&self) -> usize {
        self.shared.read().connections.len()
    }

    /// Number of requests received for `method` (on every connection).
    pub fn request_count(&self, method: &str) -> usize {
        self.shared
            .read()
            .requests
            .get(method)
            .copied()
            .unwrap_or_default()
    }

    /// Number of `subscribe` requests received for `channel`, including
    /// failed ones.
    pub fn subscribe_count(&self, channel: &str) -> usize {
        self.shared
            .read()
            .subscribes
            .get(channel)
            .copied()
            .unwrap_or_default()
    }

    /// Number of `unsubscribe` notifications received for `channel`.
    pub fn unsubscribe_count(&self, channel: &str) -> usize {
        self.shared
            .read()
            .unsubscribes
            .get(channel)
            .copied()
            .unwrap_or_default()
    }

    /// Wait until `condition` holds. It is re-evaluated whenever the host
    /// state changes (a request, notification, dispatch, connection, or
    /// simulated-agent step), so no polling interval is involved.
    pub async fn wait_until(
        &self,
        timeout: Duration,
        condition: impl Fn(&Self) -> bool,
    ) -> Result<()> {
        self.wait_for(timeout, |h| condition(h).then_some(())).await
    }

    /// Wait until `probe` returns `Some`, re-evaluated on every state change.
    async fn wait_for<T>(
        &self,
        timeout: Duration,
        probe: impl Fn(&Self) -> Option<T>,
    ) -> Result<T> {
        let deadline = tokio::time::Instant::now() + timeout;
        let mut changes = self.shared.changed.subscribe();
        loop {
            changes.borrow_and_update();
            if let Some(value) = probe(self) {
                return Ok(value);
            }
            if tokio::time::timeout_at(deadline, changes.changed())
                .await
                .is_err()
            {
                bail!("timed out after {timeout:?} waiting for the mock AHP host");
            }
        }
    }

    /// Subscribe to simulated-agent events.
    pub fn events(&self) -> broadcast::Receiver<MockHostEvent> {
        self.shared.events.subscribe()
    }

    /// Replace the advertised agents (`root/agentsChanged`).
    pub fn set_agents(&self, agents: Vec<AgentInfo>) -> Result<()> {
        let action: StateAction =
            serde_json::from_value(json!({"type": "root/agentsChanged", "agents": agents}))?;
        self.dispatch(ROOT_RESOURCE_URI, action)
    }

    /// Create a session and announce it with `root/sessionAdded`. Its chats
    /// become subscribable (empty) chat channels.
    pub fn add_session(&self, uri: &str, state: SessionState) {
        self.shared.write().insert_session(uri, state);
    }

    /// Dispose a session and announce it with `root/sessionRemoved`.
    pub fn remove_session(&self, uri: &str) {
        self.shared.write().remove_session(uri);
    }

    /// Add a chat with the given full state (turns, tool calls, origin…) to
    /// a session and announce it with `session/chatAdded`. Its chat channel
    /// serves `state` as its snapshot; later changes go through
    /// [`MockAhpHost::dispatch`] on the chat URI. Re-adding a known chat
    /// replaces its state without a new announcement.
    pub fn add_chat(&self, session: &str, state: ChatState) -> Result<()> {
        let mut host = self.shared.write();
        if !host.sessions.contains_key(session) {
            bail!("unknown session '{session}'");
        }
        let uri = state.resource.clone();
        let summary = json!({
            "resource": uri,
            "title": state.title,
            "status": state.status,
            "activity": state.activity,
            "modifiedAt": state.modified_at,
            "changes": state.changes,
            "origin": state.origin,
            "interactivity": state.interactivity,
            "provider": state.provider,
        });
        let known = host.chats.contains_key(&uri);
        host.chats.insert(
            uri,
            ChatEntry {
                session: session.to_string(),
                state,
            },
        );
        if known {
            return Ok(());
        }
        let summary: Value = summary
            .as_object()
            .map(|o| {
                Value::Object(
                    o.iter()
                        .filter(|(_, v)| !v.is_null())
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect(),
                )
            })
            .unwrap_or(Value::Null);
        let action: StateAction =
            serde_json::from_value(json!({"type": "session/chatAdded", "summary": summary}))?;
        apply(&self.shared, &mut host, session, action, None)
    }

    /// Remove a chat from its session (`session/chatRemoved`). Clients are
    /// expected to unsubscribe from its channel (see
    /// [`MockAhpHost::unsubscribe_count`]).
    pub fn remove_chat(&self, chat: &str) -> Result<()> {
        let mut host = self.shared.write();
        let Some(entry) = host.chats.remove(chat) else {
            bail!("unknown chat '{chat}'");
        };
        let action: StateAction =
            serde_json::from_value(json!({"type": "session/chatRemoved", "chat": chat}))?;
        apply(&self.shared, &mut host, &entry.session, action, None)
    }

    /// Current state of a chat channel.
    pub fn chat_state(&self, uri: &str) -> Option<ChatState> {
        self.shared.read().chats.get(uri).map(|c| c.state.clone())
    }

    /// Whether any connection is subscribed to `channel`.
    pub fn is_subscribed(&self, channel: &str) -> bool {
        self.shared
            .read()
            .connections
            .values()
            .any(|c| c.subscriptions.contains(channel))
    }

    /// Update the aggregate file-change counts in a session summary.
    pub fn set_session_changes(&self, uri: &str, changes: ChangesSummary) {
        let mut host = self.shared.write();
        let Some((summary, _)) = host.sessions.get_mut(uri) else {
            return;
        };
        summary.changes = Some(changes.clone());
        summary.modified_at = now_iso();
        let delta = PartialSessionSummary {
            changes: Some(changes),
            modified_at: Some(summary.modified_at.clone()),
            ..Default::default()
        };
        host.broadcast(
            ROOT_RESOURCE_URI,
            "root/sessionSummaryChanged",
            json!({"channel": ROOT_RESOURCE_URI, "session": uri, "changes": delta}),
        );
    }

    /// Set a session's aggregate status bitset (e.g. `Error`), as a host does
    /// when a turn ends, and announce it with `root/sessionSummaryChanged`.
    pub fn set_session_status(&self, uri: &str, status: u32) {
        let mut host = self.shared.write();
        let Some((summary, state)) = host.sessions.get_mut(uri) else {
            return;
        };
        state.status = status;
        summary.status = status;
        summary.modified_at = now_iso();
        let delta = PartialSessionSummary {
            status: Some(status),
            modified_at: Some(summary.modified_at.clone()),
            ..Default::default()
        };
        host.broadcast(
            ROOT_RESOURCE_URI,
            "root/sessionSummaryChanged",
            json!({"channel": ROOT_RESOURCE_URI, "session": uri, "changes": delta}),
        );
    }

    /// Apply `action` to the channel's state (root, automations, session,
    /// chat, or automation run) with the official reducers and broadcast it.
    /// Session actions also refresh the catalogue summary.
    pub fn dispatch(&self, channel: &str, action: StateAction) -> Result<()> {
        let mut host = self.shared.write();
        apply(&self.shared, &mut host, channel, action, None)
    }

    /// Current state of a session.
    pub fn session_state(&self, uri: &str) -> Option<SessionState> {
        self.shared.read().sessions.get(uri).map(|(_, s)| s.clone())
    }

    /// Abruptly drop every client connection (simulates a network failure).
    pub fn disconnect_all(&self) {
        let mut host = self.shared.write();
        for (_, connection) in host.connections.drain() {
            if let Some(task) = connection.task {
                task.abort();
            }
        }
    }
}

async fn serve_connection(stream: tokio::net::TcpStream, shared: Arc<Shared>) -> Result<()> {
    let required = shared.read().bearer_token.clone();
    // The handshake callback signature is fixed by tungstenite.
    #[allow(clippy::result_large_err)]
    let callback = move |request: &Request,
                         response: Response|
          -> std::result::Result<Response, ErrorResponse> {
        if let Some(token) = &required {
            let expected = format!("Bearer {token}");
            let provided = request
                .headers()
                .get("Authorization")
                .and_then(|v| v.to_str().ok());
            if provided != Some(expected.as_str()) {
                let mut error = ErrorResponse::new(Some("unauthorized".to_string()));
                *error.status_mut() = StatusCode::UNAUTHORIZED;
                return Err(error);
            }
        }
        Ok(response)
    };
    let socket = tokio_tungstenite::accept_hdr_async(stream, callback).await?;
    let (mut sink, mut source) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<Message>();

    let id = {
        let mut host = shared.write();
        let id = host.next_connection;
        host.next_connection += 1;
        host.connections.insert(
            id,
            Connection {
                tx: tx.clone(),
                subscriptions: HashSet::new(),
                task: None,
                client_id: format!("conn-{id}"),
                authenticated: shared.config.auth.is_none(),
            },
        );
        id
    };

    let reader_shared = shared.clone();
    let reader = tokio::spawn(async move {
        let shared = reader_shared;
        while let Some(Ok(message)) = source.next().await {
            let text = match message {
                Message::Text(text) => text,
                Message::Binary(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                Message::Close(_) => break,
                _ => continue,
            };
            let Ok(message) = serde_json::from_str::<JsonRpcMessage>(&text) else {
                continue;
            };
            match message {
                JsonRpcMessage::Request(request) => {
                    let mut host = shared.write();
                    let delay = if request.method == "subscribe" {
                        host.subscribe_delay
                    } else {
                        Duration::ZERO
                    };
                    let response = handle_request(&shared, &mut host, id, request);
                    let Ok(text) = serde_json::to_string(&response) else {
                        continue;
                    };
                    if delay.is_zero() {
                        // Sent under the lock so it precedes later broadcasts.
                        host.send_to(id, text);
                    } else {
                        let tx = tx.clone();
                        tokio::spawn(async move {
                            tokio::time::sleep(delay).await;
                            let _ = tx.send(Message::Text(text));
                        });
                    }
                }
                JsonRpcMessage::Notification(n) => {
                    let params = n.params.unwrap_or(Value::Null);
                    let mut host = shared.write();
                    match n.method.as_str() {
                        "unsubscribe" => {
                            if let Some(channel) = params.get("channel").and_then(Value::as_str) {
                                *host.unsubscribes.entry(channel.to_string()).or_default() += 1;
                                if let Some(c) = host.connections.get_mut(&id) {
                                    c.subscriptions.remove(channel);
                                }
                            }
                        }
                        "dispatchAction" => agent::client_dispatch(&shared, &mut host, id, params),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        shared.write().connections.remove(&id);
    });

    let writer = tokio::spawn(async move {
        while let Some(message) = rx.recv().await {
            if sink.send(message).await.is_err() {
                break;
            }
        }
    });
    {
        let mut host = shared.write();
        match host.connections.get_mut(&id) {
            Some(c) => c.task = Some(reader),
            None => reader.abort(),
        }
    }
    let _ = writer.await;
    Ok(())
}

fn handle_request(
    shared: &Arc<Shared>,
    host: &mut HostState,
    connection: u64,
    request: JsonRpcRequest,
) -> JsonRpcMessage {
    *host.requests.entry(request.method.clone()).or_default() += 1;
    let params = request.params.clone().unwrap_or(Value::Null);
    match handle_method(shared, host, connection, &request.method, params) {
        Ok(result) => JsonRpcMessage::SuccessResponse(JsonRpcSuccessResponse {
            jsonrpc: JsonRpcVersion::V2,
            id: request.id,
            result,
        }),
        Err((code, message)) => JsonRpcMessage::ErrorResponse(JsonRpcErrorResponse {
            jsonrpc: JsonRpcVersion::V2,
            id: request.id,
            error: JsonRpcError {
                code,
                message,
                data: None,
            },
        }),
    }
}

type MethodResult = std::result::Result<Value, (i32, String)>;

fn invalid(e: impl std::fmt::Display) -> (i32, String) {
    (-32602, e.to_string())
}

fn handle_method(
    shared: &Arc<Shared>,
    host: &mut HostState,
    connection: u64,
    method: &str,
    params: Value,
) -> MethodResult {
    let authenticated = host
        .connections
        .get(&connection)
        .is_some_and(|c| c.authenticated);
    match method {
        "initialize" => {
            let params: InitializeParams = serde_json::from_value(params).map_err(invalid)?;
            let version = params
                .protocol_versions
                .first()
                .cloned()
                .ok_or_else(|| (-32005, "no protocol versions offered".to_string()))?;
            let channels = params.initial_subscriptions.unwrap_or_default();
            let snapshots: Vec<Snapshot> =
                channels.iter().filter_map(|c| host.snapshot(c)).collect();
            if let Some(c) = host.connections.get_mut(&connection) {
                c.subscriptions.extend(channels);
                c.client_id = params.client_id;
            }
            let mut result = json!({
                "protocolVersion": version,
                "serverSeq": host.seq,
                "serverInfo": {"name": "drasi-mock-ahp-host", "version": env!("CARGO_PKG_VERSION")},
                "snapshots": snapshots,
            });
            if host.automations.is_some() {
                result["automations"] = json!({});
            }
            Ok(result)
        }
        "reconnect" => {
            let params: ReconnectParams = serde_json::from_value(params).map_err(invalid)?;
            let snapshots: Vec<Snapshot> = params
                .subscriptions
                .iter()
                .filter_map(|c| host.snapshot(c))
                .collect();
            if let Some(c) = host.connections.get_mut(&connection) {
                c.subscriptions.extend(params.subscriptions);
            }
            Ok(json!({"type": "snapshot", "snapshots": snapshots}))
        }
        "subscribe" => {
            let params: SubscribeParams = serde_json::from_value(params).map_err(invalid)?;
            *host.subscribes.entry(params.channel.clone()).or_default() += 1;
            if let Some(code) = host.subscribe_failure {
                if params.channel.starts_with("ahp-session:") {
                    return Err((code, "injected subscribe failure".to_string()));
                }
            }
            if let Some(code) = host.chat_subscribe_failure {
                if host.chats.contains_key(&params.channel) {
                    return Err((code, "injected chat subscribe failure".to_string()));
                }
            }
            let snapshot = host.snapshot(&params.channel).ok_or_else(|| {
                (
                    ahp_error_codes::SESSION_NOT_FOUND,
                    format!("unknown channel '{}'", params.channel),
                )
            })?;
            if let Some(c) = host.connections.get_mut(&connection) {
                c.subscriptions.insert(params.channel);
            }
            Ok(json!({"snapshot": snapshot}))
        }
        "listSessions" => {
            let params: ListSessionsParams = serde_json::from_value(params).map_err(invalid)?;
            let start: usize = params
                .cursor
                .as_deref()
                .and_then(|c| c.parse().ok())
                .unwrap_or(0);
            let limit = params.limit.map_or(usize::MAX, |l| l.max(1) as usize);
            let items: Vec<&SessionSummary> = host
                .sessions
                .values()
                .map(|(summary, _)| summary)
                .skip(start)
                .take(limit)
                .collect();
            let next = start + items.len();
            let mut result = json!({"items": items});
            if next < host.sessions.len() {
                result["nextCursor"] = json!(next.to_string());
            }
            Ok(result)
        }
        "authenticate" => {
            let ok = match &shared.config.auth {
                Some((resource, token)) => {
                    params.get("resource").and_then(Value::as_str) == Some(resource)
                        && params.get("token").and_then(Value::as_str) == Some(token)
                }
                None => true,
            };
            if !ok {
                return Err((ahp_error_codes::AUTH_REQUIRED, "invalid token".to_string()));
            }
            if let Some(c) = host.connections.get_mut(&connection) {
                c.authenticated = true;
            }
            Ok(json!({}))
        }
        "createSession" | "runAutomation" if !authenticated => Err((
            ahp_error_codes::AUTH_REQUIRED,
            "authentication required".to_string(),
        )),
        "createSession" => agent::create_session(shared, host, params),
        "createChat" => agent::create_chat(shared, host, params),
        "disposeSession" => agent::dispose_session(shared, host, params),
        "runAutomation" => agent::run_automation(shared, host, params),
        "ping" => Ok(Value::Null),
        other => Err((
            -32601,
            format!("method '{other}' not supported by mock host"),
        )),
    }
}
