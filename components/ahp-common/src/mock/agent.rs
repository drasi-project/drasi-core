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

//! The mock host's command surface and simulated agent: `createSession`,
//! `createChat`, `disposeSession`, `runAutomation`, client `dispatchAction`
//! validation, and the agent that completes turns and consumes queued
//! follow-ups. All state changes go through [`super::apply`].

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use ahp_types::actions::{
    ActionOrigin, AutomationRunLifecycleChangedAction, ChatPendingMessageRemovedAction,
    ChatPendingMessageSetAction, ChatTurnCompleteAction, ChatTurnStartedAction,
    SessionChatAddedAction, SessionDefaultChatChangedAction, SessionReadyAction, StateAction,
};
use ahp_types::commands::{
    CreateChatParams, CreateSessionParams, DispatchActionParams, DisposeSessionParams,
    RunAutomationParams,
};
use ahp_types::errors::ahp_error_codes;
use ahp_types::state::{
    AutomationCancelledRunLifecycle, AutomationManualRunOrigin, AutomationRunLifecycle,
    AutomationRunOrigin, AutomationRunState, AutomationRunningRunLifecycle, ChatState, ChatSummary,
    Message, PendingMessageKind, SessionLifecycle, SessionState, SessionStatus, TurnState,
};
use anyhow::Result;
use serde_json::{json, Value};

use super::{
    apply, invalid, new_chat_state, now_iso, ChatEntry, HostState, MethodResult, MockAhpHost,
    Shared,
};

/// Observable event emitted by the simulated agent.
#[derive(Debug, Clone, PartialEq)]
pub enum MockHostEvent {
    SessionCreated {
        session: String,
    },
    SessionTitled {
        session: String,
        title: String,
    },
    TurnStarted {
        chat: String,
        turn_id: String,
        text: String,
    },
    TurnCompleted {
        chat: String,
        turn_id: String,
        response: String,
    },
    TurnCancelled {
        chat: String,
        turn_id: String,
    },
    FollowUpQueued {
        chat: String,
        id: String,
        kind: String,
        text: String,
    },
    SessionArchived {
        session: String,
    },
    SessionDisposed {
        session: String,
    },
    AutomationRunStarted {
        automation: String,
        run: String,
        request_id: String,
    },
    AutomationRunCancelled {
        run: String,
    },
    /// A client removed a pending message with `chat/pendingMessageRemoved`.
    PendingMessageRemoved {
        chat: String,
        id: String,
    },
}

/// A message currently pending on a chat.
#[derive(Debug, Clone, PartialEq)]
pub struct MockPending {
    pub id: String,
    pub kind: String,
    pub text: String,
}

/// Outcome of a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MockTurnState {
    Active,
    Completed,
    Cancelled,
}

/// A turn on a session's main chat.
#[derive(Debug, Clone)]
pub struct MockTurn {
    pub id: String,
    pub text: String,
    pub meta: Value,
    pub state: MockTurnState,
    pub response: Option<String>,
}

/// A view of a session (live or removed) and its main chat.
#[derive(Debug, Clone)]
pub struct MockSession {
    pub uri: String,
    pub chat: String,
    pub provider: Option<String>,
    pub title: Option<String>,
    pub archived: bool,
    pub disposed: bool,
    pub turns: Vec<MockTurn>,
    /// Every pending message ever set on the session's chats: `(id, kind, text)`.
    pub pending: Vec<(String, String, String)>,
    /// Messages currently pending on the chat.
    pub queued: Vec<MockPending>,
}

/// A view of an automation run.
#[derive(Debug, Clone)]
pub struct MockRun {
    pub uri: String,
    pub automation: String,
    pub request_id: String,
    pub meta: Value,
    pub cancelled: bool,
}

/// History kept alongside the protocol state so tests can observe what
/// happened, including to sessions that have since been removed.
#[derive(Default)]
pub(super) struct AgentLog {
    /// Every session ever added, in creation order.
    order: Vec<String>,
    /// Pending-message history per session.
    pending: HashMap<String, Vec<(String, String, String)>>,
    /// Simulated agent replies, by `(chat, turn id)`.
    responses: HashMap<(String, String), String>,
    /// Final state of removed sessions and their chats.
    retired: HashMap<String, (SessionState, Vec<(String, ChatState)>)>,
    /// Automation runs in creation order: `(run uri, request id)`.
    runs: Vec<(String, String)>,
}

impl AgentLog {
    pub(super) fn session_added(&mut self, uri: &str) {
        self.retired.remove(uri);
        if !self.order.iter().any(|u| u == uri) {
            self.order.push(uri.to_string());
        }
    }

    pub(super) fn retire(
        &mut self,
        uri: &str,
        state: SessionState,
        chats: Vec<(String, ChatState)>,
    ) {
        self.retired.insert(uri.to_string(), (state, chats));
    }
}

fn kind_str(kind: PendingMessageKind) -> String {
    match kind {
        PendingMessageKind::Steering => "steering",
        PendingMessageKind::Queued => "queued",
    }
    .to_string()
}

fn user_message(text: &str) -> Message {
    serde_json::from_value(json!({"text": text, "origin": {"kind": "user"}}))
        .expect("valid message")
}

fn chat_summary(uri: &str) -> ChatSummary {
    serde_json::from_value(json!({
        "resource": uri,
        "title": "",
        "status": SessionStatus::Idle.bits(),
        "modifiedAt": now_iso(),
    }))
    .expect("valid chat summary")
}

fn is_terminal(run: &AutomationRunState) -> bool {
    matches!(
        run.lifecycle,
        AutomationRunLifecycle::Completed(_)
            | AutomationRunLifecycle::Failed(_)
            | AutomationRunLifecycle::Cancelled(_)
    )
}

fn internal(e: anyhow::Error) -> (i32, String) {
    (-32603, e.to_string())
}

// ── Commands ─────────────────────────────────────────────────────────────

pub(super) fn create_session(
    shared: &Arc<Shared>,
    host: &mut HostState,
    params: Value,
) -> MethodResult {
    let params: CreateSessionParams = serde_json::from_value(params).map_err(invalid)?;
    let uri = params.channel;
    let first_turn = shared.config.ready_on_first_turn;
    if host.sessions.contains_key(&uri) {
        return Err(if first_turn {
            (-32002, "Conflicting chat storage identity".to_string())
        } else {
            (
                ahp_error_codes::SESSION_ALREADY_EXISTS,
                format!("session '{uri}' already exists"),
            )
        });
    }
    let chat = format!(
        "ahp-chat:/{}-default",
        uri.trim_start_matches("ahp-session:/")
    );
    // A VS Code-like host lists the default chat while still `creating`;
    // otherwise the chat is announced when the session becomes ready.
    let state: SessionState = serde_json::from_value(json!({
        "provider": params.provider.unwrap_or_default(),
        "title": "",
        "status": SessionStatus::Idle.bits(),
        "lifecycle": "creating",
        "activeClients": [],
        "chats": if first_turn { vec![chat_summary(&chat)] } else { Vec::new() },
        "defaultChat": first_turn.then(|| chat.clone()),
    }))
    .map_err(invalid)?;
    host.insert_session(&uri, state);
    host.chats.entry(chat.clone()).or_insert_with(|| ChatEntry {
        session: uri.clone(),
        state: new_chat_state(&chat),
    });
    shared.emit(MockHostEvent::SessionCreated {
        session: uri.clone(),
    });
    if !first_turn {
        let shared = shared.clone();
        tokio::spawn(async move {
            tokio::time::sleep(shared.config.ready_delay).await;
            let mut host = shared.write();
            if !host
                .sessions
                .get(&uri)
                .is_some_and(|(_, s)| s.lifecycle == SessionLifecycle::Creating)
            {
                return;
            }
            let actions = [
                StateAction::SessionChatAdded(SessionChatAddedAction {
                    summary: chat_summary(&chat),
                }),
                StateAction::SessionDefaultChatChanged(SessionDefaultChatChangedAction {
                    default_chat: Some(chat),
                }),
                StateAction::SessionReady(SessionReadyAction {}),
            ];
            for action in actions {
                let _ = apply(&shared, &mut host, &uri, action, None);
            }
        });
    }
    Ok(Value::Null)
}

pub(super) fn create_chat(
    shared: &Arc<Shared>,
    host: &mut HostState,
    params: Value,
) -> MethodResult {
    let params: CreateChatParams = serde_json::from_value(params).map_err(invalid)?;
    if !host.sessions.contains_key(&params.channel) {
        return Err((
            ahp_error_codes::SESSION_NOT_FOUND,
            format!("session '{}' not found", params.channel),
        ));
    }
    if !host.chats.contains_key(&params.chat) {
        host.chats.insert(
            params.chat.clone(),
            ChatEntry {
                session: params.channel.clone(),
                state: new_chat_state(&params.chat),
            },
        );
        let action = StateAction::SessionChatAdded(SessionChatAddedAction {
            summary: chat_summary(&params.chat),
        });
        apply(shared, host, &params.channel, action, None).map_err(internal)?;
    }
    Ok(Value::Null)
}

pub(super) fn dispose_session(
    shared: &Arc<Shared>,
    host: &mut HostState,
    params: Value,
) -> MethodResult {
    let params: DisposeSessionParams = serde_json::from_value(params).map_err(invalid)?;
    if !host.remove_session(&params.channel) {
        return Err((
            ahp_error_codes::SESSION_NOT_FOUND,
            format!("session '{}' not found", params.channel),
        ));
    }
    shared.emit(MockHostEvent::SessionDisposed {
        session: params.channel,
    });
    Ok(Value::Null)
}

pub(super) fn run_automation(
    shared: &Arc<Shared>,
    host: &mut HostState,
    params: Value,
) -> MethodResult {
    let params: RunAutomationParams = serde_json::from_value(params).map_err(invalid)?;
    let existing = host.log.runs.iter().find(|(uri, request_id)| {
        *request_id == params.request_id
            && host
                .runs
                .get(uri)
                .is_some_and(|r| r.automation == params.automation)
    });
    if let Some((uri, _)) = existing {
        return Ok(json!({ "resource": uri }));
    }
    let uri = format!("ahp-automation-run:/run-{}", host.log.runs.len() + 1);
    let now = now_iso();
    host.runs.insert(
        uri.clone(),
        AutomationRunState {
            resource: uri.clone(),
            automation: params.automation.clone(),
            origin: AutomationRunOrigin::Manual(AutomationManualRunOrigin {}),
            lifecycle: AutomationRunLifecycle::Running(AutomationRunningRunLifecycle {
                created_at: now.clone(),
                started_at: now,
            }),
            sessions: Vec::new(),
            primary_session: None,
            meta: params.meta,
        },
    );
    host.log.runs.push((uri.clone(), params.request_id.clone()));
    shared.emit(MockHostEvent::AutomationRunStarted {
        automation: params.automation,
        run: uri.clone(),
        request_id: params.request_id,
    });
    Ok(json!({ "resource": uri }))
}

// ── Client actions ───────────────────────────────────────────────────────

/// Why the host refuses a client action, if it does.
fn rejection(host: &HostState, channel: &str, action: &StateAction) -> Option<&'static str> {
    match action {
        StateAction::ChatTurnStarted(_) => host
            .chats
            .get(channel)
            .filter(|c| c.state.active_turn.is_some())
            .map(|_| "a turn is already active"),
        StateAction::ChatPendingMessageRemoved(a) => {
            let chat = &host.chats.get(channel)?.state;
            let listed =
                chat.queued_messages.iter().flatten().any(|m| {
                    m.id == a.id && m.kind.unwrap_or(PendingMessageKind::Queued) == a.kind
                });
            let steering = a.kind == PendingMessageKind::Steering
                && chat.steering_message.as_ref().is_some_and(|m| m.id == a.id);
            (!listed && !steering).then_some("no matching pending message")
        }
        StateAction::ChatTurnCancelled(a) => {
            let chat = &host.chats.get(channel)?.state;
            (chat.active_turn.as_ref().map(|t| &t.id) != Some(&a.turn_id))
                .then_some("no active turn")
        }
        StateAction::AutomationRunCancelRequested(_) => host
            .runs
            .get(channel)
            .filter(|r| is_terminal(r))
            .map(|_| "run is terminal"),
        _ => None,
    }
}

/// Handle a client `dispatchAction`: echo it (with the client's origin) when
/// applied, or send a rejection to that client only.
pub(super) fn client_dispatch(
    shared: &Arc<Shared>,
    host: &mut HostState,
    connection: u64,
    params: Value,
) {
    let Ok(params) = serde_json::from_value::<DispatchActionParams>(params) else {
        return;
    };
    let origin = ActionOrigin {
        client_id: host
            .connections
            .get(&connection)
            .map(|c| c.client_id.clone())
            .unwrap_or_default(),
        client_seq: params.client_seq,
    };
    let channel = params.channel;
    if let Some(reason) = rejection(host, &channel, &params.action) {
        host.reject(
            connection,
            &channel,
            params.action,
            origin,
            reason.to_string(),
        );
        return;
    }
    if let Err(e) = apply(
        shared,
        host,
        &channel,
        params.action.clone(),
        Some(origin.clone()),
    ) {
        host.reject(connection, &channel, params.action, origin, e.to_string());
    }
}

// ── Simulated agent ──────────────────────────────────────────────────────

/// React to an applied action the way an agent host would.
pub(super) fn after_action(
    shared: &Arc<Shared>,
    host: &mut HostState,
    channel: &str,
    action: &StateAction,
    from_client: bool,
) {
    match action {
        StateAction::ChatTurnStarted(a) => {
            shared.emit(MockHostEvent::TurnStarted {
                chat: channel.to_string(),
                turn_id: a.turn_id.clone(),
                text: a.message.text.clone(),
            });
            // A session that is still `creating` is created by its first turn.
            let session = host.chats.get(channel).map(|c| c.session.clone());
            if let Some(session) = session.filter(|s| {
                host.sessions
                    .get(s)
                    .is_some_and(|(_, state)| state.lifecycle != SessionLifecycle::Ready)
            }) {
                let ready = StateAction::SessionReady(SessionReadyAction {});
                let _ = apply(shared, host, &session, ready, None);
            }
            schedule_completion(shared, channel, a.turn_id.clone());
        }
        StateAction::ChatPendingMessageSet(a) => {
            let Some(session) = host.chats.get(channel).map(|c| c.session.clone()) else {
                return;
            };
            let entry = (a.id.clone(), kind_str(a.kind), a.message.text.clone());
            host.log.pending.entry(session).or_default().push(entry);
            shared.emit(MockHostEvent::FollowUpQueued {
                chat: channel.to_string(),
                id: a.id.clone(),
                kind: kind_str(a.kind),
                text: a.message.text.clone(),
            });
            consume_queued(shared, host, channel, false);
        }
        StateAction::ChatPendingMessageRemoved(a) if from_client => {
            shared.emit(MockHostEvent::PendingMessageRemoved {
                chat: channel.to_string(),
                id: a.id.clone(),
            });
        }
        StateAction::ChatTurnCancelled(a) => {
            shared.emit(MockHostEvent::TurnCancelled {
                chat: channel.to_string(),
                turn_id: a.turn_id.clone(),
            });
            consume_queued(shared, host, channel, false);
        }
        StateAction::ChatTurnComplete(a) => {
            let response = host
                .log
                .responses
                .get(&(channel.to_string(), a.turn_id.clone()))
                .cloned()
                .unwrap_or_default();
            shared.emit(MockHostEvent::TurnCompleted {
                chat: channel.to_string(),
                turn_id: a.turn_id.clone(),
                response,
            });
            consume_queued(shared, host, channel, true);
        }
        StateAction::SessionTitleChanged(a) => shared.emit(MockHostEvent::SessionTitled {
            session: channel.to_string(),
            title: a.title.clone(),
        }),
        StateAction::SessionIsArchivedChanged(a) if a.is_archived => {
            shared.emit(MockHostEvent::SessionArchived {
                session: channel.to_string(),
            })
        }
        StateAction::AutomationRunCancelRequested(_) => {
            let Some(AutomationRunLifecycle::Running(running)) =
                host.runs.get(channel).map(|r| r.lifecycle.clone())
            else {
                return;
            };
            let lifecycle = AutomationRunLifecycle::Cancelled(AutomationCancelledRunLifecycle {
                created_at: running.created_at,
                started_at: Some(running.started_at),
                completed_at: now_iso(),
            });
            let action = StateAction::AutomationRunLifecycleChanged(Box::new(
                AutomationRunLifecycleChangedAction { lifecycle },
            ));
            let _ = apply(shared, host, channel, action, None);
            shared.emit(MockHostEvent::AutomationRunCancelled {
                run: channel.to_string(),
            });
        }
        _ => {}
    }
}

/// Complete `turn_id` after the configured delay unless it ended meanwhile.
fn schedule_completion(shared: &Arc<Shared>, chat: &str, turn_id: String) {
    let shared = shared.clone();
    let chat = chat.to_string();
    tokio::spawn(async move {
        tokio::time::sleep(shared.config.turn_delay).await;
        let mut host = shared.write();
        let Some(text) = host
            .chats
            .get(&chat)
            .and_then(|c| c.state.active_turn.as_ref())
            .filter(|t| t.id == turn_id)
            .map(|t| t.message.text.clone())
        else {
            return;
        };
        let response = (shared.config.responder)(&text);
        host.log
            .responses
            .insert((chat.clone(), turn_id.clone()), response);
        let duration = i64::try_from(shared.config.turn_delay.as_millis()).unwrap_or(i64::MAX);
        let action = StateAction::ChatTurnComplete(ChatTurnCompleteAction {
            turn_id,
            duration,
            meta: None,
        });
        let _ = apply(&shared, &mut host, &chat, action, None);
    });
}

/// Start a turn from the first queued message when the chat is idle. When
/// `turn_finished` is set, pending steering is treated as injected into the
/// turn that just finished: it is removed and, as on real hosts, leaves no
/// trace in chat state.
fn consume_queued(shared: &Arc<Shared>, host: &mut HostState, chat: &str, turn_finished: bool) {
    let Some(state) = host.chats.get(chat).map(|c| &c.state) else {
        return;
    };
    let pending = state.queued_messages.clone().unwrap_or_default();
    let mut actions: Vec<StateAction> = Vec::new();
    if turn_finished {
        let steering = pending
            .iter()
            .filter(|m| m.kind == Some(PendingMessageKind::Steering))
            .map(|m| m.id.clone())
            .chain(state.steering_message.as_ref().map(|m| m.id.clone()));
        let mut seen = Vec::new();
        for id in steering {
            if !seen.contains(&id) {
                seen.push(id.clone());
                actions.push(StateAction::ChatPendingMessageRemoved(
                    ChatPendingMessageRemovedAction {
                        kind: PendingMessageKind::Steering,
                        id,
                    },
                ));
            }
        }
    }
    if state.active_turn.is_none() {
        if let Some(next) = pending
            .into_iter()
            .find(|m| m.kind.unwrap_or(PendingMessageKind::Queued) == PendingMessageKind::Queued)
        {
            actions.push(StateAction::ChatTurnStarted(ChatTurnStartedAction {
                turn_id: format!("turn-{}", next.id),
                started_at: now_iso(),
                message: next.message,
                queued_message_id: Some(next.id),
                meta: None,
            }));
        }
    }
    for action in actions {
        let _ = apply(shared, host, chat, action, None);
    }
}

// ── Observation API ──────────────────────────────────────────────────────

fn turns_of(log: &AgentLog, chat_uri: &str, chat: &ChatState) -> Vec<MockTurn> {
    let meta = |m: &Message| m.meta.clone().map_or(Value::Null, Value::Object);
    let mut turns: Vec<MockTurn> = chat
        .turns
        .iter()
        .map(|t| MockTurn {
            id: t.id.clone(),
            text: t.message.text.clone(),
            meta: meta(&t.message),
            state: if t.state == TurnState::Cancelled {
                MockTurnState::Cancelled
            } else {
                MockTurnState::Completed
            },
            response: log
                .responses
                .get(&(chat_uri.to_string(), t.id.clone()))
                .cloned(),
        })
        .collect();
    turns.extend(chat.active_turn.as_ref().map(|t| MockTurn {
        id: t.id.clone(),
        text: t.message.text.clone(),
        meta: meta(&t.message),
        state: MockTurnState::Active,
        response: None,
    }));
    turns
}

fn queued_of(chat: &ChatState) -> Vec<MockPending> {
    let mut queued: Vec<MockPending> = chat
        .queued_messages
        .iter()
        .flatten()
        .map(|m| MockPending {
            id: m.id.clone(),
            kind: kind_str(m.kind.unwrap_or(PendingMessageKind::Queued)),
            text: m.message.text.clone(),
        })
        .collect();
    if let Some(m) = &chat.steering_message {
        if !queued.iter().any(|q| q.id == m.id) {
            queued.push(MockPending {
                id: m.id.clone(),
                kind: kind_str(PendingMessageKind::Steering),
                text: m.message.text.clone(),
            });
        }
    }
    queued
}

impl MockAhpHost {
    /// Every session ever added (including removed ones), in creation order,
    /// with its main chat's turns and pending messages.
    pub fn sessions(&self) -> Vec<MockSession> {
        let host = self.shared.read();
        host.log
            .order
            .iter()
            .filter_map(|uri| {
                let live = host.sessions.get(uri).map(|(_, s)| s);
                let retired = host.log.retired.get(uri);
                let state = live.or(retired.map(|(s, _)| s))?;
                let chat = state
                    .default_chat
                    .clone()
                    .or_else(|| state.chats.first().map(|c| c.resource.clone()))
                    .or_else(|| {
                        host.chats
                            .iter()
                            .find(|(_, c)| c.session == *uri)
                            .map(|(k, _)| k.clone())
                    })
                    .or_else(|| retired.and_then(|(_, chats)| chats.first().map(|c| c.0.clone())))
                    .unwrap_or_default();
                let chat_state = host.chats.get(&chat).map(|c| &c.state).or_else(|| {
                    retired.and_then(|(_, chats)| {
                        chats.iter().find(|(k, _)| *k == chat).map(|(_, c)| c)
                    })
                });
                Some(MockSession {
                    uri: uri.clone(),
                    provider: (!state.provider.is_empty()).then(|| state.provider.clone()),
                    title: (!state.title.is_empty()).then(|| state.title.clone()),
                    archived: state.status & SessionStatus::IsArchived.bits() != 0,
                    disposed: live.is_none(),
                    turns: chat_state
                        .map(|c| turns_of(&host.log, &chat, c))
                        .unwrap_or_default(),
                    pending: host.log.pending.get(uri).cloned().unwrap_or_default(),
                    queued: chat_state.map(queued_of).unwrap_or_default(),
                    chat,
                })
            })
            .collect()
    }

    /// Automation runs in creation order.
    pub fn runs(&self) -> Vec<MockRun> {
        let host = self.shared.read();
        host.log
            .runs
            .iter()
            .filter_map(|(uri, request_id)| {
                let run = host.runs.get(uri)?;
                Some(MockRun {
                    uri: uri.clone(),
                    automation: run.automation.clone(),
                    request_id: request_id.clone(),
                    meta: run.meta.clone().map_or(Value::Null, Value::Object),
                    cancelled: matches!(run.lifecycle, AutomationRunLifecycle::Cancelled(_)),
                })
            })
            .collect()
    }

    /// Add a pending message on `chat` as another (human) client would.
    /// `kind` is `queued` or `steering`.
    pub fn add_user_message(&self, chat: &str, id: &str, kind: &str, text: &str) {
        let kind = if kind == "steering" {
            PendingMessageKind::Steering
        } else {
            PendingMessageKind::Queued
        };
        let action = StateAction::ChatPendingMessageSet(ChatPendingMessageSetAction {
            kind,
            id: id.to_string(),
            message: user_message(text),
        });
        let _ = self.dispatch(chat, action);
    }

    /// Wait until `predicate` holds for [`Self::sessions`].
    pub async fn wait_for_sessions(
        &self,
        timeout: Duration,
        predicate: impl Fn(&[MockSession]) -> bool,
    ) -> Result<Vec<MockSession>> {
        self.wait_for(timeout, |h| {
            let sessions = h.sessions();
            predicate(&sessions).then_some(sessions)
        })
        .await
        .map_err(|e| e.context(format!("mock host sessions: {:#?}", self.sessions())))
    }

    /// Wait until `predicate` holds for [`Self::runs`].
    pub async fn wait_for_runs(
        &self,
        timeout: Duration,
        predicate: impl Fn(&[MockRun]) -> bool,
    ) -> Result<Vec<MockRun>> {
        self.wait_for(timeout, |h| {
            let runs = h.runs();
            predicate(&runs).then_some(runs)
        })
        .await
        .map_err(|e| e.context(format!("mock host runs: {:#?}", self.runs())))
    }
}
