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

//! Local mirror of AHP host state and its projection into a Drasi graph.
//!
//! [`AhpMirror`] holds the latest root, session, chat, and automation state
//! and is mutated by snapshots, `action` envelopes (through the official
//! `ahp` reducers), and root session-catalogue notifications.
//! [`GraphProjection`] remembers the last projected graph per [`Scope`] and
//! turns every mirror change into the minimal set of inserts, updates, and
//! deletes, so no AHP action type has to be mapped by hand. Streamed text
//! (markdown, reasoning, tool output) is never projected, so token deltas
//! produce no graph change.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::Hasher;
use std::sync::Arc;

use ahp::reducers::{
    apply_action_to_automation, apply_action_to_chat, apply_action_to_root,
    apply_action_to_session, ReduceOutcome,
};
use ahp_types::actions::{ActionEnvelope, StateAction};
use ahp_types::notifications::PartialSessionSummary;
use ahp_types::state::{
    AutomationState, BackgroundWork, ChangesSummary, ChatInteractivity, ChatOrigin, ChatState,
    Message, PendingMessage, ResponsePart, RootState, SessionState, SessionSummary, Snapshot,
    SnapshotState, TerminalClaim, TerminalLifecycleState, ToolCallState, UsageInfo,
};
use ahp_types::ROOT_RESOURCE_URI;
use chrono::{DateTime, SecondsFormat, Utc};
use drasi_core::models::SourceChange;
use drasi_core::spooky_hash::SpookyHasher;
use log::warn;
use serde_json::{Map, Value};

use crate::model::{
    active_client_id, agent_id, background_work_id, customization_id, input_request_id,
    insert_status_props, labels, pending_message_id, relations, tool_call_id, turn_id,
    ProjectedElement, ProjectionOptions, SessionFilter, AUTOMATIONS_URI,
};

/// Unit of projection. Each scope owns a disjoint set of element IDs.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Scope {
    /// Agents and terminals from the root channel.
    Root,
    /// One session: its node, chat nodes, input requests, customizations,
    /// active clients, and their relations.
    Session(String),
    /// One subscribed chat: its turns, tool calls, pending messages,
    /// background work, and their relations.
    Chat(String),
    /// The automation catalogue: automations, runs, and `HAS_RUN` relations.
    Automations,
}

/// Mirrored state of a single session.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SessionEntry {
    /// Catalogue summary from `listSessions` / root notifications.
    pub summary: Option<SessionSummary>,
    /// Full session state, present while the session channel is subscribed.
    pub state: Option<SessionState>,
}

impl SessionEntry {
    // Catalogue summaries are kept current by `root/sessionSummaryChanged`
    // (the host's aggregate view); session-channel state is the fallback.
    fn provider(&self) -> Option<&str> {
        self.summary
            .as_ref()
            .map(|s| s.provider.as_str())
            .or_else(|| self.state.as_ref().map(|s| s.provider.as_str()))
    }

    fn status(&self) -> Option<u32> {
        self.summary
            .as_ref()
            .map(|s| s.status)
            .or_else(|| self.state.as_ref().map(|s| s.status))
    }
}

/// Mirrored state of a subscribed chat channel.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatEntry {
    /// URI of the session that owns the chat.
    pub session: String,
    /// Full chat state.
    pub state: ChatState,
    last_activity: Option<DateTime<Utc>>,
    /// When each currently `running` tool call was first observed running,
    /// keyed by tool call ID. Only running tool calls are kept.
    running_since: HashMap<String, DateTime<Utc>>,
}

impl ChatEntry {
    /// Throttled time of the last action received for this chat (see
    /// [`ProjectionOptions::activity_resolution_ms`]).
    pub fn last_activity(&self) -> Option<DateTime<Utc>> {
        self.last_activity
    }

    /// When the mirror first observed the tool call in the `running` state;
    /// `None` unless it is running now. Survives re-snapshots of the chat,
    /// but a newly built mirror re-seeds it to the first observation time.
    pub fn running_since(&self, tool_call_id: &str) -> Option<DateTime<Utc>> {
        self.running_since.get(tool_call_id).copied()
    }

    /// Sync `running_since` with the tool calls running in the chat state.
    fn track_running(&mut self, now: DateTime<Utc>) {
        let running: HashSet<&str> = all_turn_parts(&self.state)
            .filter_map(running_tool_call_id)
            .collect();
        self.running_since
            .retain(|id, _| running.contains(id.as_str()));
        for id in running {
            self.running_since.entry(id.to_string()).or_insert(now);
        }
    }
}

/// Source of the current time for `lastActivityAt`.
#[derive(Clone)]
pub struct Clock(Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>);

impl Clock {
    /// A clock backed by `now`.
    pub fn new(now: impl Fn() -> DateTime<Utc> + Send + Sync + 'static) -> Self {
        Self(Arc::new(now))
    }

    fn now(&self) -> DateTime<Utc> {
        (self.0)()
    }
}

impl Default for Clock {
    fn default() -> Self {
        Self::new(Utc::now)
    }
}

impl std::fmt::Debug for Clock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Clock")
    }
}

/// Local copy of the AHP host state relevant to the Drasi graph.
#[derive(Debug, Clone)]
pub struct AhpMirror {
    filter: SessionFilter,
    options: ProjectionOptions,
    clock: Clock,
    root: Option<RootState>,
    sessions: BTreeMap<String, SessionEntry>,
    chats: BTreeMap<String, ChatEntry>,
    automations: Option<AutomationState>,
    channel_seq: HashMap<String, i64>,
}

impl AhpMirror {
    /// Create an empty mirror that projects only sessions selected by `filter`.
    pub fn new(filter: SessionFilter) -> Self {
        Self::with_options(filter, ProjectionOptions::default())
    }

    /// Create an empty mirror with explicit projection options.
    pub fn with_options(filter: SessionFilter, options: ProjectionOptions) -> Self {
        Self {
            filter,
            options,
            clock: Clock::default(),
            root: None,
            sessions: BTreeMap::new(),
            chats: BTreeMap::new(),
            automations: None,
            channel_seq: HashMap::new(),
        }
    }

    /// Replace the clock used for `lastActivityAt` (tests).
    pub fn set_clock(&mut self, clock: Clock) {
        self.clock = clock;
    }

    /// The session filter.
    pub fn filter(&self) -> &SessionFilter {
        &self.filter
    }

    /// The projection options.
    pub fn options(&self) -> &ProjectionOptions {
        &self.options
    }

    /// Root state, if known.
    pub fn root(&self) -> Option<&RootState> {
        self.root.as_ref()
    }

    /// Mirrored sessions keyed by session URI.
    pub fn sessions(&self) -> &BTreeMap<String, SessionEntry> {
        &self.sessions
    }

    /// Mirrored (subscribed) chats keyed by chat URI.
    pub fn chats(&self) -> &BTreeMap<String, ChatEntry> {
        &self.chats
    }

    /// Automation catalogue, if subscribed.
    pub fn automations(&self) -> Option<&AutomationState> {
        self.automations.as_ref()
    }

    /// Every scope that currently has state.
    pub fn scopes(&self) -> Vec<Scope> {
        let mut scopes = vec![Scope::Root, Scope::Automations];
        scopes.extend(self.sessions.keys().cloned().map(Scope::Session));
        scopes.extend(self.chats.keys().cloned().map(Scope::Chat));
        scopes
    }

    /// Whether the session is known and selected by the filter.
    pub fn is_session_included(&self, uri: &str) -> bool {
        self.sessions
            .get(uri)
            .is_some_and(|entry| match (entry.provider(), entry.status()) {
                (Some(provider), Some(status)) => self.filter.includes(provider, status),
                _ => false,
            })
    }

    /// Whether the full session state is mirrored (channel subscribed).
    pub fn has_session_state(&self, uri: &str) -> bool {
        self.sessions.get(uri).is_some_and(|e| e.state.is_some())
    }

    /// Chat URIs listed in the mirrored state of a session.
    pub fn session_chat_uris(&self, uri: &str) -> Vec<String> {
        self.sessions
            .get(uri)
            .and_then(|e| e.state.as_ref())
            .map(|s| s.chats.iter().map(|c| c.resource.clone()).collect())
            .unwrap_or_default()
    }

    /// URIs of mirrored chats owned by a session.
    pub fn mirrored_chats_of(&self, session: &str) -> Vec<String> {
        self.chats
            .iter()
            .filter(|(_, c)| c.session == session)
            .map(|(uri, _)| uri.clone())
            .collect()
    }

    fn owning_session(&self, chat: &str) -> Option<String> {
        self.sessions
            .iter()
            .find(|(_, e)| {
                e.state
                    .as_ref()
                    .is_some_and(|s| s.chats.iter().any(|c| c.resource == chat))
            })
            .map(|(uri, _)| uri.clone())
    }

    /// Apply a subscription / initialize / reconnect snapshot and return the
    /// scopes it affects.
    pub fn apply_snapshot(&mut self, snapshot: &Snapshot) -> Vec<Scope> {
        let uri = snapshot.resource.clone();
        let scopes = match &snapshot.state {
            SnapshotState::Root(root) => {
                self.root = Some((**root).clone());
                vec![Scope::Root]
            }
            SnapshotState::Session(state) => {
                self.sessions.entry(uri.clone()).or_default().state = Some((**state).clone());
                vec![Scope::Session(uri.clone())]
            }
            SnapshotState::Chat(state) => {
                let Some(session) = self
                    .chats
                    .get(&uri)
                    .map(|c| c.session.clone())
                    .or_else(|| self.owning_session(&uri))
                else {
                    warn!("AHP chat snapshot for '{uri}' does not belong to a mirrored session");
                    return Vec::new();
                };
                let seeded = initial_activity(state);
                let previous = self.chats.remove(&uri);
                let mut entry = ChatEntry {
                    session: session.clone(),
                    state: (**state).clone(),
                    last_activity: previous.as_ref().and_then(|c| c.last_activity).max(seeded),
                    running_since: previous.map(|c| c.running_since).unwrap_or_default(),
                };
                entry.track_running(self.clock.now());
                self.chats.insert(uri.clone(), entry);
                vec![Scope::Chat(uri.clone()), Scope::Session(session)]
            }
            SnapshotState::Automations(state) => {
                self.automations = Some((**state).clone());
                vec![Scope::Automations]
            }
            _ => return Vec::new(),
        };
        self.channel_seq.insert(uri, snapshot.from_seq);
        scopes
    }

    /// Apply an `action` envelope. Returns the affected scopes; empty when
    /// the action is for an unmirrored channel, already covered by a
    /// snapshot, or does not change the projection.
    pub fn apply_action(&mut self, envelope: &ActionEnvelope) -> Vec<Scope> {
        let channel = envelope.channel.as_str();
        let seq = i64::try_from(envelope.server_seq).unwrap_or(i64::MAX);
        match self.channel_seq.get(channel) {
            Some(seen) if seq <= *seen => return Vec::new(),
            Some(_) => {}
            // Never snapshotted: we cannot apply deltas without a base state.
            None => return Vec::new(),
        }
        self.channel_seq.insert(channel.to_string(), seq);
        let action = &envelope.action;

        let (outcome, scopes) = if channel == ROOT_RESOURCE_URI {
            let Some(root) = self.root.as_mut() else {
                return Vec::new();
            };
            (apply_action_to_root(root, action), vec![Scope::Root])
        } else if channel == AUTOMATIONS_URI {
            let Some(automations) = self.automations.as_mut() else {
                return Vec::new();
            };
            (
                apply_action_to_automation(automations, action),
                vec![Scope::Automations],
            )
        } else if let Some(entry) = self.chats.get_mut(channel) {
            let now = self.clock.now();
            let resolution = i64::try_from(self.options.activity_resolution_ms).unwrap_or(i64::MAX);
            let advanced = entry
                .last_activity
                .is_none_or(|last| (now - last).num_milliseconds() >= resolution);
            if advanced {
                entry.last_activity = Some(now);
            }
            let outcome = apply_action_to_chat(&mut entry.state, action);
            if matches!(outcome, ReduceOutcome::Applied) && !is_content_only(action) {
                entry.track_running(now);
            }
            let session = Scope::Session(entry.session.clone());
            let chat = Scope::Chat(channel.to_string());
            // Streamed text never reaches the graph; only a new
            // `lastActivityAt` value can change it.
            if is_content_only(action) {
                return if advanced { vec![session] } else { Vec::new() };
            }
            match outcome {
                ReduceOutcome::Applied => (outcome, vec![chat, session]),
                _ if advanced => {
                    log_rejected(&outcome, envelope);
                    return vec![session];
                }
                _ => (outcome, Vec::new()),
            }
        } else if channel.starts_with("ahp-session:") {
            let Some(state) = self
                .sessions
                .get_mut(channel)
                .and_then(|e| e.state.as_mut())
            else {
                return Vec::new();
            };
            let outcome = apply_action_to_session(state, action);
            let mut scopes = vec![Scope::Session(channel.to_string())];
            // Tool calls show the MCP server names of session customizations.
            if affects_customizations(action) {
                scopes.extend(self.mirrored_chats_of(channel).into_iter().map(Scope::Chat));
            }
            (outcome, scopes)
        } else {
            return Vec::new();
        };

        match outcome {
            ReduceOutcome::Applied => scopes,
            other => {
                log_rejected(&other, envelope);
                Vec::new()
            }
        }
    }

    /// Insert or replace a session summary (`listSessions`, `root/sessionAdded`).
    pub fn upsert_summary(&mut self, summary: SessionSummary) -> Scope {
        let uri = summary.resource.clone();
        self.sessions.entry(uri.clone()).or_default().summary = Some(summary);
        Scope::Session(uri)
    }

    /// Merge a `root/sessionSummaryChanged` delta. Unknown sessions are ignored.
    pub fn merge_summary(&mut self, uri: &str, changes: &PartialSessionSummary) -> Option<Scope> {
        let summary = self.sessions.get_mut(uri)?.summary.as_mut()?;
        merge_partial_summary(summary, changes);
        Some(Scope::Session(uri.to_string()))
    }

    /// Forget a session and its chats (`root/sessionRemoved`).
    pub fn remove_session(&mut self, uri: &str) -> Vec<Scope> {
        let mut scopes = self.drop_chats_of(uri);
        self.sessions.remove(uri);
        self.channel_seq.remove(uri);
        scopes.push(Scope::Session(uri.to_string()));
        scopes
    }

    /// Drop the full state of a session and its chats after unsubscribing.
    pub fn clear_session_state(&mut self, uri: &str) -> Vec<Scope> {
        let mut scopes = self.drop_chats_of(uri);
        if let Some(entry) = self.sessions.get_mut(uri) {
            entry.state = None;
        }
        self.channel_seq.remove(uri);
        scopes.push(Scope::Session(uri.to_string()));
        scopes
    }

    /// Drop a chat's state after unsubscribing from it.
    pub fn remove_chat(&mut self, uri: &str) -> Vec<Scope> {
        self.channel_seq.remove(uri);
        match self.chats.remove(uri) {
            Some(entry) => vec![Scope::Chat(uri.to_string()), Scope::Session(entry.session)],
            None => Vec::new(),
        }
    }

    fn drop_chats_of(&mut self, session: &str) -> Vec<Scope> {
        self.mirrored_chats_of(session)
            .into_iter()
            .map(|chat| {
                self.chats.remove(&chat);
                self.channel_seq.remove(&chat);
                Scope::Chat(chat)
            })
            .collect()
    }

    /// Project one scope into graph elements keyed by element ID.
    pub fn project(&self, scope: &Scope) -> BTreeMap<String, ProjectedElement> {
        let mut out = BTreeMap::new();
        match scope {
            Scope::Root => self.project_root(&mut out),
            Scope::Session(uri) => self.project_session(uri, &mut out),
            Scope::Chat(uri) => self.project_chat(uri, &mut out),
            Scope::Automations => self.project_automations(&mut out),
        }
        out
    }

    fn project_root(&self, out: &mut BTreeMap<String, ProjectedElement>) {
        let Some(root) = &self.root else { return };
        for agent in &root.agents {
            let mut props = Map::new();
            props.insert("provider".into(), Value::from(agent.provider.clone()));
            props.insert(
                "displayName".into(),
                Value::from(agent.display_name.clone()),
            );
            props.insert("description".into(), Value::from(agent.description.clone()));
            props.insert("modelCount".into(), Value::from(agent.models.len()));
            props.insert(
                "requiresAuth".into(),
                Value::from(
                    agent
                        .protected_resources
                        .as_ref()
                        .is_some_and(|r| !r.is_empty()),
                ),
            );
            insert(
                out,
                ProjectedElement::node(agent_id(&agent.provider), labels::AGENT, props),
            );
        }
        for terminal in root.terminals.iter().flatten() {
            let mut t = Map::new();
            t.insert("uri".into(), Value::from(terminal.resource.clone()));
            t.insert("id".into(), Value::from(channel_id(&terminal.resource)));
            t.insert("title".into(), Value::from(terminal.title.clone()));
            let (lifecycle, exit_code) = match &terminal.lifecycle {
                TerminalLifecycleState::Running(_) => ("running", None),
                TerminalLifecycleState::Exited(e) => ("exited", e.exit_code),
            };
            t.insert("lifecycle".into(), Value::from(lifecycle));
            t.insert("exitCode".into(), opt(exit_code));
            let (kind, client, session, chat, turn, tool) = match &terminal.claim {
                TerminalClaim::Client(c) => {
                    ("client", Some(c.client_id.clone()), None, None, None, None)
                }
                TerminalClaim::Session(s) => (
                    "session",
                    None,
                    Some(s.session.clone()),
                    Some(s.chat.clone()),
                    s.turn_id.clone(),
                    s.tool_call_id.clone(),
                ),
            };
            t.insert("claimKind".into(), Value::from(kind));
            t.insert("claimClientId".into(), opt_str(client));
            t.insert("sessionUri".into(), opt_str(session.clone()));
            t.insert("chatUri".into(), opt_str(chat));
            t.insert("turnId".into(), opt_str(turn));
            t.insert("toolCallId".into(), opt_str(tool));
            insert(
                out,
                ProjectedElement::node(terminal.resource.clone(), labels::TERMINAL, t),
            );
            if let Some(session) = session {
                insert(
                    out,
                    ProjectedElement::relation(
                        &session,
                        relations::HAS_TERMINAL,
                        &terminal.resource,
                    ),
                );
            }
        }
    }

    fn project_session(&self, uri: &str, out: &mut BTreeMap<String, ProjectedElement>) {
        if !self.is_session_included(uri) {
            return;
        }
        let Some(entry) = self.sessions.get(uri) else {
            return;
        };
        let summary = entry.summary.as_ref();
        let state = entry.state.as_ref();

        let provider = entry.provider().unwrap_or_default().to_string();
        let status = entry.status().unwrap_or_default();
        let title = state
            .map(|s| s.title.clone())
            .or_else(|| summary.map(|s| s.title.clone()))
            .unwrap_or_default();
        let activity = state
            .and_then(|s| s.activity.clone())
            .or_else(|| summary.and_then(|s| s.activity.clone()));
        let project = state
            .and_then(|s| s.project.as_ref())
            .or_else(|| summary.and_then(|s| s.project.as_ref()));
        let origin = state
            .and_then(|s| s.origin.as_ref())
            .or_else(|| summary.and_then(|s| s.origin.as_ref()));

        let mut props = Map::new();
        props.insert("uri".into(), Value::from(uri));
        props.insert("id".into(), Value::from(channel_id(uri)));
        props.insert("provider".into(), Value::from(provider.clone()));
        props.insert("title".into(), Value::from(title));
        insert_status_props(&mut props, status);
        props.insert("activity".into(), opt_str(activity));
        props.insert(
            "lifecycle".into(),
            state
                .and_then(|s| serde_json::to_value(&s.lifecycle).ok())
                .unwrap_or(Value::Null),
        );
        props.insert(
            "creationError".into(),
            opt_str(
                state
                    .and_then(|s| s.creation_error.as_ref())
                    .map(|e| e.message.clone()),
            ),
        );
        props.insert(
            "createdAt".into(),
            opt_str(summary.map(|s| s.created_at.clone())),
        );
        props.insert(
            "modifiedAt".into(),
            opt_str(summary.map(|s| s.modified_at.clone())),
        );
        insert_changes(&mut props, summary.and_then(|s| s.changes.as_ref()));
        props.insert(
            "projectName".into(),
            opt_str(project.map(|p| p.display_name.clone())),
        );
        props.insert("projectUri".into(), opt_str(project.map(|p| p.uri.clone())));
        props.insert(
            "activeClientCount".into(),
            state
                .map(|s| Value::from(s.active_clients.len()))
                .unwrap_or(Value::Null),
        );
        props.insert(
            "pendingInputCount".into(),
            state
                .map(|s| Value::from(s.input_needed.as_ref().map_or(0, Vec::len)))
                .unwrap_or(Value::Null),
        );

        let default_chat = state
            .and_then(|s| s.default_chat.clone())
            .or_else(|| summary.and_then(|s| s.default_chat.clone()));

        // Chats: full summaries while subscribed, catalogue summaries otherwise.
        let listings: Vec<ChatListing> = if let Some(state) = state {
            state
                .chats
                .iter()
                .map(|c| ChatListing {
                    resource: c.resource.clone(),
                    title: c.title.clone(),
                    status: Some(c.status),
                    activity: c.activity.clone(),
                    modified_at: Some(c.modified_at.clone()),
                    provider: c.provider.clone(),
                    changes: c.changes.clone(),
                    origin: c.origin.clone(),
                    interactivity: c.interactivity,
                })
                .collect()
        } else {
            summary
                .and_then(|s| s.chats.as_ref())
                .into_iter()
                .flatten()
                .map(|c| ChatListing {
                    resource: c.resource.clone(),
                    title: c.title.clone(),
                    status: c.status,
                    activity: None,
                    modified_at: None,
                    provider: c.provider.clone(),
                    changes: c.changes.clone(),
                    origin: c.origin.clone(),
                    interactivity: c.interactivity,
                })
                .collect()
        };

        let mut session_tool_calls: Option<usize> = None;
        let mut session_usage = UsageTotals::default();
        let mut sub_agents = 0usize;
        for listing in &listings {
            let chat_state = self
                .chats
                .get(&listing.resource)
                .filter(|c| c.session == uri);
            let origin = chat_origin(listing.origin.as_ref());
            if origin.kind.as_deref() == Some("tool") {
                sub_agents += 1;
            }
            let mut c = Map::new();
            c.insert("uri".into(), Value::from(listing.resource.clone()));
            c.insert("id".into(), Value::from(channel_id(&listing.resource)));
            c.insert("sessionUri".into(), Value::from(uri));
            c.insert(
                "isDefault".into(),
                Value::from(default_chat.as_deref() == Some(listing.resource.as_str())),
            );
            c.insert("originKind".into(), opt_str(origin.kind.clone()));
            c.insert("parentChatUri".into(), opt_str(origin.parent.clone()));
            c.insert(
                "spawnedByToolCallId".into(),
                opt_str(origin.tool_call.clone()),
            );
            c.insert("originTurnId".into(), opt_str(origin.turn.clone()));
            c.insert(
                "isSubAgent".into(),
                Value::from(origin.kind.as_deref() == Some("tool")),
            );

            match chat_state {
                Some(entry) => {
                    let chat = &entry.state;
                    c.insert("title".into(), Value::from(chat.title.clone()));
                    insert_status_props(&mut c, chat.status);
                    c.insert("activity".into(), opt_str(chat.activity.clone()));
                    c.insert("modifiedAt".into(), Value::from(chat.modified_at.clone()));
                    c.insert(
                        "provider".into(),
                        opt_str(chat.provider.clone().or_else(|| listing.provider.clone())),
                    );
                    c.insert(
                        "interactivity".into(),
                        interactivity(chat.interactivity.or(listing.interactivity)),
                    );
                    insert_changes(&mut c, chat.changes.as_ref().or(listing.changes.as_ref()));
                    let stats = ChatStats::of(chat);
                    *session_tool_calls.get_or_insert(0) += stats.tool_calls;
                    session_usage.merge(&stats.usage);
                    c.insert("turnCount".into(), Value::from(stats.turns));
                    c.insert("toolCallCount".into(), Value::from(stats.tool_calls));
                    stats.usage.insert_into(&mut c);
                    c.insert("model".into(), opt_str(stats.model));
                    c.insert(
                        "activeTurnId".into(),
                        opt_str(chat.active_turn.as_ref().map(|t| t.id.clone())),
                    );
                    c.insert(
                        "queuedMessageCount".into(),
                        Value::from(chat.queued_messages.as_ref().map_or(0, Vec::len)),
                    );
                    c.insert(
                        "hasSteeringMessage".into(),
                        Value::from(chat.steering_message.is_some()),
                    );
                    c.insert(
                        "backgroundWorkCount".into(),
                        Value::from(chat.background_work.as_ref().map_or(0, Vec::len)),
                    );
                    c.insert(
                        "runningToolCallCount".into(),
                        Value::from(chat.active_turn.as_ref().map_or(0, |t| {
                            t.response_parts
                                .iter()
                                .filter_map(running_tool_call_id)
                                .count()
                        })),
                    );
                    c.insert(
                        "lastActivityAt".into(),
                        opt_str(entry.last_activity.map(iso)),
                    );
                }
                None => {
                    c.insert("title".into(), Value::from(listing.title.clone()));
                    match listing.status {
                        Some(status) => insert_status_props(&mut c, status),
                        None => {
                            c.insert("status".into(), Value::Null);
                            c.insert("state".into(), Value::Null);
                        }
                    }
                    c.insert("activity".into(), opt_str(listing.activity.clone()));
                    c.insert("modifiedAt".into(), opt_str(listing.modified_at.clone()));
                    c.insert("provider".into(), opt_str(listing.provider.clone()));
                    c.insert("interactivity".into(), interactivity(listing.interactivity));
                    insert_changes(&mut c, listing.changes.as_ref());
                    for key in [
                        "turnCount",
                        "toolCallCount",
                        "inputTokens",
                        "outputTokens",
                        "cacheReadTokens",
                        "model",
                        "activeTurnId",
                        "queuedMessageCount",
                        "hasSteeringMessage",
                        "backgroundWorkCount",
                        "runningToolCallCount",
                        "lastActivityAt",
                    ] {
                        c.insert(key.into(), Value::Null);
                    }
                }
            }
            add_chat(out, uri, &listing.resource, c);

            let origin_relation = match origin.kind.as_deref() {
                Some("tool") => Some(relations::SUBAGENT_OF),
                Some("fork") => Some(relations::FORKED_FROM),
                Some("sideChat") => Some(relations::SIDE_CHAT_OF),
                _ => None,
            };
            if let (Some(relation), Some(parent)) = (origin_relation, origin.parent.as_deref()) {
                insert(
                    out,
                    ProjectedElement::relation(&listing.resource, relation, parent),
                );
                if let Some(tool_call) = origin.tool_call.as_deref() {
                    insert(
                        out,
                        ProjectedElement::relation(
                            &listing.resource,
                            relations::SPAWNED_BY,
                            &tool_call_id(parent, tool_call),
                        ),
                    );
                }
            }
        }
        props.insert("chatCount".into(), Value::from(listings.len()));
        props.insert("subAgentCount".into(), Value::from(sub_agents));
        props.insert("toolCallCount".into(), opt(session_tool_calls));
        session_usage.insert_into(&mut props);

        insert(out, ProjectedElement::node(uri, labels::SESSION, props));
        if !provider.is_empty() {
            insert(
                out,
                ProjectedElement::relation(uri, relations::USES_AGENT, &agent_id(&provider)),
            );
        }

        if let Some(Value::Object(origin)) = origin.and_then(|o| serde_json::to_value(o).ok()) {
            if origin.get("kind").and_then(Value::as_str) == Some("automation") {
                if let Some(run) = origin.get("run").and_then(Value::as_str) {
                    insert(
                        out,
                        ProjectedElement::relation(run, relations::CREATED_SESSION, uri),
                    );
                }
            }
        }

        let Some(state) = state else { return };
        self.project_input_requests(uri, state, out);
        project_customizations(uri, state, out);
        for client in &state.active_clients {
            let node_id = active_client_id(uri, &client.client_id);
            let mut p = Map::new();
            p.insert("clientId".into(), Value::from(client.client_id.clone()));
            p.insert("displayName".into(), opt_str(client.display_name.clone()));
            p.insert("sessionUri".into(), Value::from(uri));
            p.insert("toolCount".into(), Value::from(client.tools.len()));
            p.insert(
                "customizationCount".into(),
                Value::from(client.customizations.as_ref().map_or(0, Vec::len)),
            );
            insert(
                out,
                ProjectedElement::node(node_id.clone(), labels::ACTIVE_CLIENT, p),
            );
            insert(
                out,
                ProjectedElement::relation(uri, relations::HAS_CLIENT, &node_id),
            );
        }
    }

    fn project_input_requests(
        &self,
        uri: &str,
        state: &SessionState,
        out: &mut BTreeMap<String, ProjectedElement>,
    ) {
        let Some(requests) = state.input_needed.as_ref() else {
            return;
        };
        for request in requests {
            let Ok(Value::Object(v)) = serde_json::to_value(request) else {
                continue;
            };
            let Some(request_id) = v.get("id").and_then(Value::as_str) else {
                continue;
            };
            let node_id = input_request_id(uri, request_id);
            let chat = v.get("chat").and_then(Value::as_str);
            let tool_call = v.get("toolCall");
            let mut p = Map::new();
            p.insert("id".into(), Value::from(request_id));
            p.insert("kind".into(), json_field(&v, &["kind"]));
            p.insert("sessionUri".into(), Value::from(uri));
            p.insert("chatUri".into(), opt_str(chat.map(str::to_string)));
            p.insert("turnId".into(), json_field(&v, &["turnId"]));
            p.insert("message".into(), json_field(&v, &["request", "message"]));
            p.insert(
                "questionCount".into(),
                v.get("request")
                    .and_then(|r| r.get("questions"))
                    .and_then(Value::as_array)
                    .map(|q| Value::from(q.len()))
                    .unwrap_or(Value::Null),
            );
            p.insert(
                "toolName".into(),
                tool_call
                    .and_then(|t| t.get("toolName"))
                    .cloned()
                    .unwrap_or(Value::Null),
            );
            p.insert(
                "toolDisplayName".into(),
                tool_call
                    .and_then(|t| t.get("displayName"))
                    .cloned()
                    .unwrap_or(Value::Null),
            );
            insert(
                out,
                ProjectedElement::node(node_id.clone(), labels::INPUT_REQUEST, p),
            );
            insert(
                out,
                ProjectedElement::relation(uri, relations::NEEDS_INPUT, &node_id),
            );
            if let Some(chat) = chat {
                insert(
                    out,
                    ProjectedElement::relation(&node_id, relations::IN_CHAT, chat),
                );
            }
        }
    }

    fn project_chat(&self, uri: &str, out: &mut BTreeMap<String, ProjectedElement>) {
        let Some(entry) = self.chats.get(uri) else {
            return;
        };
        let session = entry.session.as_str();
        if !self.is_session_included(session) {
            return;
        }
        let chat = &entry.state;
        let customizations = self
            .sessions
            .get(session)
            .and_then(|e| e.state.as_ref())
            .and_then(|s| s.customizations.as_ref())
            .and_then(|c| serde_json::to_value(c).ok())
            .unwrap_or(Value::Null);
        let ctx = ChatContext {
            chat: uri,
            session,
            customizations: &customizations,
            running_since: &entry.running_since,
        };

        let skip = chat
            .turns
            .len()
            .saturating_sub(self.options.max_turns_per_chat);
        for turn in &chat.turns[skip..] {
            let state = serde_json::to_value(turn.state).unwrap_or(Value::Null);
            ctx.project_turn(
                out,
                TurnView {
                    id: &turn.id,
                    state,
                    started_at: turn.started_at.as_deref(),
                    duration: turn.duration,
                    message: &turn.message,
                    parts: &turn.response_parts,
                    usage: turn.usage.as_ref(),
                },
            );
        }
        if let Some(turn) = &chat.active_turn {
            ctx.project_turn(
                out,
                TurnView {
                    id: &turn.id,
                    state: Value::from("active"),
                    started_at: Some(&turn.started_at),
                    duration: None,
                    message: &turn.message,
                    parts: &turn.response_parts,
                    usage: turn.usage.as_ref(),
                },
            );
        }

        let pending = chat
            .steering_message
            .iter()
            .map(|m| (m, "steering", None))
            .chain(
                chat.queued_messages
                    .iter()
                    .flatten()
                    .enumerate()
                    .map(|(i, m)| (m, "queued", Some(i))),
            );
        for (message, default_kind, position) in pending {
            ctx.project_pending(out, message, default_kind, position);
        }

        for work in chat.background_work.iter().flatten() {
            let mut p = Map::new();
            let (work_id, kind) = match work {
                BackgroundWork::Shell(s) => {
                    p.insert("label".into(), Value::from(s.label.clone()));
                    p.insert("startedAt".into(), Value::from(s.started_at.clone()));
                    p.insert("command".into(), Value::from(s.command.clone()));
                    p.insert("terminalUri".into(), opt_str(s.terminal.clone()));
                    p.insert("subAgentChatUri".into(), Value::Null);
                    (s.id.clone(), "shell".to_string())
                }
                BackgroundWork::Subagent(s) => {
                    p.insert("label".into(), Value::from(s.label.clone()));
                    p.insert("startedAt".into(), Value::from(s.started_at.clone()));
                    p.insert("command".into(), Value::Null);
                    p.insert("terminalUri".into(), Value::Null);
                    p.insert("subAgentChatUri".into(), Value::from(s.chat.clone()));
                    (s.id.clone(), "subagent".to_string())
                }
                BackgroundWork::Unknown(v) => {
                    let Some(id) = v.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    for (key, path) in [
                        ("label", "label"),
                        ("startedAt", "startedAt"),
                        ("command", "command"),
                        ("terminalUri", "terminal"),
                        ("subAgentChatUri", "chat"),
                    ] {
                        p.insert(key.into(), json_value_field(v, &[path]));
                    }
                    let kind = v
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown")
                        .to_string();
                    (id.to_string(), kind)
                }
            };
            p.insert("id".into(), Value::from(work_id.clone()));
            p.insert("kind".into(), Value::from(kind));
            p.insert("chatUri".into(), Value::from(uri));
            p.insert("sessionUri".into(), Value::from(session));
            let node_id = background_work_id(uri, &work_id);
            insert(
                out,
                ProjectedElement::node(node_id.clone(), labels::BACKGROUND_WORK, p),
            );
            insert(
                out,
                ProjectedElement::relation(uri, relations::HAS_BACKGROUND_WORK, &node_id),
            );
        }
    }

    fn project_automations(&self, out: &mut BTreeMap<String, ProjectedElement>) {
        let Some(automations) = &self.automations else {
            return;
        };
        for entry in &automations.entries {
            let mut a = Map::new();
            a.insert("uri".into(), Value::from(entry.resource.clone()));
            a.insert("id".into(), Value::from(channel_id(&entry.resource)));
            a.insert("title".into(), Value::from(entry.definition.title.clone()));
            a.insert("enabled".into(), Value::from(entry.definition.enabled));
            a.insert(
                "triggerCount".into(),
                Value::from(entry.definition.triggers.len()),
            );
            a.insert("nextRunAt".into(), opt_str(entry.next_run_at.clone()));
            a.insert(
                "runCount".into(),
                entry.run_count.map(Value::from).unwrap_or(Value::Null),
            );
            a.insert("createdAt".into(), Value::from(entry.created_at.clone()));
            a.insert("modifiedAt".into(), Value::from(entry.modified_at.clone()));
            insert(
                out,
                ProjectedElement::node(entry.resource.clone(), labels::AUTOMATION, a),
            );

            for run in &entry.runs {
                let lifecycle = serde_json::to_value(&run.lifecycle).unwrap_or(Value::Null);
                let origin = serde_json::to_value(&run.origin).unwrap_or(Value::Null);
                let mut r = Map::new();
                r.insert("uri".into(), Value::from(run.resource.clone()));
                r.insert("id".into(), Value::from(channel_id(&run.resource)));
                r.insert("automationUri".into(), Value::from(run.automation.clone()));
                r.insert("status".into(), json_value_field(&lifecycle, &["status"]));
                r.insert("originKind".into(), json_value_field(&origin, &["kind"]));
                r.insert(
                    "error".into(),
                    json_value_field(&lifecycle, &["error", "message"]),
                );
                r.insert(
                    "primarySessionUri".into(),
                    opt_str(run.primary_session.clone()),
                );
                r.insert("sessionCount".into(), Value::from(run.session_count));
                insert(
                    out,
                    ProjectedElement::node(run.resource.clone(), labels::AUTOMATION_RUN, r),
                );
                insert(
                    out,
                    ProjectedElement::relation(&entry.resource, relations::HAS_RUN, &run.resource),
                );
            }
        }
    }
}

fn log_rejected(outcome: &ReduceOutcome, envelope: &ActionEnvelope) {
    if let ReduceOutcome::Invalid(reason) = outcome {
        warn!(
            "AHP action #{} on '{}' rejected by reducer: {reason:?}",
            envelope.server_seq, envelope.channel
        );
    }
}

/// Actions that only append streamed text, which is never projected.
fn is_content_only(action: &StateAction) -> bool {
    matches!(
        action,
        StateAction::ChatDelta(_)
            | StateAction::ChatReasoning(_)
            | StateAction::ChatDraftChanged(_)
    )
}

fn affects_customizations(action: &StateAction) -> bool {
    matches!(
        action,
        StateAction::SessionCustomizationsChanged(_)
            | StateAction::SessionCustomizationToggled(_)
            | StateAction::SessionCustomizationUpdated(_)
            | StateAction::SessionCustomizationRemoved(_)
            | StateAction::SessionMcpServerStateChanged(_)
            | StateAction::SessionMcpServerStartRequested(_)
            | StateAction::SessionMcpServerBackgroundRequested(_)
            | StateAction::SessionMcpServerStopRequested(_)
    )
}

/// Seed `lastActivityAt` from the newest timestamp in a chat snapshot.
fn initial_activity(chat: &ChatState) -> Option<DateTime<Utc>> {
    let parse = |s: &str| {
        DateTime::parse_from_rfc3339(s)
            .ok()
            .map(|d| d.with_timezone(&Utc))
    };
    let modified = parse(&chat.modified_at);
    let active = chat.active_turn.as_ref().and_then(|t| parse(&t.started_at));
    modified.max(active)
}

fn iso(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A chat as listed by a session (state summary or catalogue summary).
struct ChatListing {
    resource: String,
    title: String,
    status: Option<u32>,
    activity: Option<String>,
    modified_at: Option<String>,
    provider: Option<String>,
    changes: Option<ChangesSummary>,
    origin: Option<ChatOrigin>,
    interactivity: Option<ChatInteractivity>,
}

#[derive(Default)]
struct OriginInfo {
    kind: Option<String>,
    parent: Option<String>,
    tool_call: Option<String>,
    turn: Option<String>,
}

fn chat_origin(origin: Option<&ChatOrigin>) -> OriginInfo {
    let Some(origin) = origin else {
        return OriginInfo::default();
    };
    let s = |v: &str| Some(v.to_string());
    match origin {
        ChatOrigin::User => OriginInfo {
            kind: s("user"),
            ..Default::default()
        },
        ChatOrigin::Fork { chat, turn_id } => OriginInfo {
            kind: s("fork"),
            parent: s(chat),
            turn: s(turn_id),
            ..Default::default()
        },
        ChatOrigin::SideChat { chat, turn_id, .. } => OriginInfo {
            kind: s("sideChat"),
            parent: s(chat),
            turn: s(turn_id),
            ..Default::default()
        },
        ChatOrigin::Tool { chat, tool_call_id } => OriginInfo {
            kind: s("tool"),
            parent: s(chat),
            tool_call: s(tool_call_id),
            ..Default::default()
        },
        ChatOrigin::Unknown(v) => {
            let get = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
            OriginInfo {
                kind: get("kind"),
                parent: get("chat"),
                tool_call: get("toolCallId"),
                turn: get("turnId"),
            }
        }
    }
}

fn interactivity(value: Option<ChatInteractivity>) -> Value {
    value
        .and_then(|v| serde_json::to_value(v).ok())
        .unwrap_or(Value::Null)
}

/// Token totals; each stays `None` until some turn reports it.
#[derive(Default, Clone, Copy)]
struct UsageTotals {
    input: Option<i64>,
    output: Option<i64>,
    cache_read: Option<i64>,
}

impl UsageTotals {
    fn add(&mut self, usage: Option<&UsageInfo>) {
        let Some(usage) = usage else { return };
        let add = |total: &mut Option<i64>, value: Option<i64>| {
            if let Some(value) = value {
                *total = Some(total.unwrap_or(0).saturating_add(value));
            }
        };
        add(&mut self.input, usage.input_tokens);
        add(&mut self.output, usage.output_tokens);
        add(&mut self.cache_read, usage.cache_read_tokens);
    }

    fn merge(&mut self, other: &UsageTotals) {
        self.add(Some(&UsageInfo {
            input_tokens: other.input,
            output_tokens: other.output,
            model: None,
            cache_read_tokens: other.cache_read,
            meta: None,
        }));
    }

    fn insert_into(&self, props: &mut Map<String, Value>) {
        props.insert("inputTokens".into(), opt(self.input));
        props.insert("outputTokens".into(), opt(self.output));
        props.insert("cacheReadTokens".into(), opt(self.cache_read));
    }
}

/// Aggregates over every mirrored turn of a chat (not capped).
struct ChatStats {
    turns: usize,
    tool_calls: usize,
    usage: UsageTotals,
    model: Option<String>,
}

impl ChatStats {
    fn of(chat: &ChatState) -> Self {
        let mut stats = Self {
            turns: 0,
            tool_calls: 0,
            usage: UsageTotals::default(),
            model: None,
        };
        let turns = chat
            .turns
            .iter()
            .map(|t| (&t.message, &t.response_parts, t.usage.as_ref()))
            .chain(
                chat.active_turn
                    .iter()
                    .map(|t| (&t.message, &t.response_parts, t.usage.as_ref())),
            );
        for (message, parts, usage) in turns {
            stats.turns += 1;
            stats.tool_calls += count_tool_calls(parts);
            stats.usage.add(usage);
            if let Some(model) = turn_model(message, usage) {
                stats.model = Some(model);
            }
        }
        stats
    }
}

fn count_tool_calls(parts: &[ResponsePart]) -> usize {
    parts
        .iter()
        .filter(|p| match p {
            ResponsePart::ToolCall(_) => true,
            ResponsePart::Unknown(v) => v.get("kind").and_then(Value::as_str) == Some("toolCall"),
            _ => false,
        })
        .count()
}

fn turn_model(message: &Message, usage: Option<&UsageInfo>) -> Option<String> {
    message
        .model
        .as_ref()
        .map(|m| m.id.clone())
        .or_else(|| usage.and_then(|u| u.model.clone()))
}

/// Drasi's own `Message._meta.drasi` envelope (written by the AHP reaction).
fn insert_drasi_meta(props: &mut Map<String, Value>, message: &Message) {
    let drasi = message
        .meta
        .as_ref()
        .and_then(|m| m.get("drasi"))
        .cloned()
        .unwrap_or(Value::Null);
    props.insert("workId".into(), json_value_field(&drasi, &["workId"]));
    props.insert("resultKey".into(), json_value_field(&drasi, &["resultKey"]));
    props.insert(
        "drasiOperation".into(),
        json_value_field(&drasi, &["operation"]),
    );
    props.insert(
        "drasiQueryId".into(),
        json_value_field(&drasi, &["queryId"]),
    );
}

struct TurnView<'a> {
    id: &'a str,
    state: Value,
    started_at: Option<&'a str>,
    duration: Option<i64>,
    message: &'a Message,
    parts: &'a [ResponsePart],
    usage: Option<&'a UsageInfo>,
}

struct ChatContext<'a> {
    chat: &'a str,
    session: &'a str,
    customizations: &'a Value,
    running_since: &'a HashMap<String, DateTime<Utc>>,
}

impl ChatContext<'_> {
    fn project_turn(&self, out: &mut BTreeMap<String, ProjectedElement>, turn: TurnView<'_>) {
        let node_id = turn_id(self.chat, turn.id);
        let mut p = Map::new();
        p.insert("id".into(), Value::from(turn.id));
        p.insert("chatUri".into(), Value::from(self.chat));
        p.insert("sessionUri".into(), Value::from(self.session));
        p.insert("state".into(), turn.state);
        p.insert(
            "startedAt".into(),
            opt_str(turn.started_at.map(str::to_string)),
        );
        p.insert("duration".into(), opt(turn.duration));
        p.insert(
            "model".into(),
            opt_str(turn_model(turn.message, turn.usage)),
        );
        let mut usage = UsageTotals::default();
        usage.add(turn.usage);
        usage.insert_into(&mut p);
        p.insert(
            "toolCallCount".into(),
            Value::from(count_tool_calls(turn.parts)),
        );
        let error = turn.parts.iter().rev().find_map(|part| match part {
            ResponsePart::Error(e) => Some(e),
            _ => None,
        });
        p.insert(
            "errorType".into(),
            opt_str(error.map(|e| e.error.error_type.clone())),
        );
        p.insert(
            "errorMessage".into(),
            opt_str(error.map(|e| e.error.message.clone())),
        );
        p.insert(
            "messageOriginKind".into(),
            serde_json::to_value(&turn.message.origin.kind).unwrap_or(Value::Null),
        );
        insert_drasi_meta(&mut p, turn.message);
        insert(
            out,
            ProjectedElement::node(node_id.clone(), labels::TURN, p),
        );
        insert(
            out,
            ProjectedElement::relation(self.chat, relations::HAS_TURN, &node_id),
        );

        let views: Vec<ToolCallView> = turn
            .parts
            .iter()
            .filter_map(|part| match part {
                ResponsePart::ToolCall(tc) => tool_call_view(&tc.tool_call),
                ResponsePart::Unknown(v)
                    if v.get("kind").and_then(Value::as_str) == Some("toolCall") =>
                {
                    v.get("toolCall").and_then(tool_call_view_json)
                }
                _ => None,
            })
            .collect();
        let mut repeats: HashMap<(String, &str), usize> = HashMap::new();
        for view in &views {
            if let Some(hash) = view.input_hash.as_deref() {
                *repeats
                    .entry((view.tool_name.to_string(), hash))
                    .or_default() += 1;
            }
        }
        let mut seen: HashMap<(String, &str), usize> = HashMap::new();
        for view in &views {
            let repeat = view.input_hash.as_deref().map(|hash| {
                let key = (view.tool_name.to_string(), hash);
                let index = seen.entry(key.clone()).or_default();
                *index += 1;
                (repeats[&key], *index)
            });
            self.project_tool_call(out, turn.id, &node_id, view, repeat);
        }
    }

    fn project_tool_call(
        &self,
        out: &mut BTreeMap<String, ProjectedElement>,
        turn: &str,
        turn_node: &str,
        view: &ToolCallView,
        repeat: Option<(usize, usize)>,
    ) {
        let node_id = tool_call_id(self.chat, &view.id);
        let contributor_kind = json_value_field(&view.contributor, &["kind"]);
        let customization = view
            .contributor
            .get("customizationId")
            .and_then(Value::as_str)
            .map(str::to_string);
        let mcp_server = customization.as_deref().map(|id| {
            find_customization_name(self.customizations, id)
                .unwrap_or(id)
                .to_string()
        });
        let mut p = Map::new();
        p.insert("id".into(), Value::from(view.id.clone()));
        p.insert("turnId".into(), Value::from(turn));
        p.insert("chatUri".into(), Value::from(self.chat));
        p.insert("sessionUri".into(), Value::from(self.session));
        p.insert("toolName".into(), view.tool_name.clone());
        p.insert("displayName".into(), view.display_name.clone());
        p.insert(
            "toolKind".into(),
            json_value_field(&view.meta, &["toolKind"]),
        );
        p.insert("status".into(), view.status.clone());
        p.insert("success".into(), view.success.clone());
        p.insert("confirmed".into(), view.confirmed.clone());
        p.insert("intention".into(), view.intention.clone());
        p.insert("contributorKind".into(), contributor_kind);
        p.insert(
            "contributorClientId".into(),
            json_value_field(&view.contributor, &["clientId"]),
        );
        p.insert("mcpCustomizationId".into(), opt_str(customization));
        p.insert("mcpServer".into(), opt_str(mcp_server));
        p.insert("riskKind".into(), view.risk_kind.clone());
        p.insert(
            "cancellationReason".into(),
            view.cancellation_reason.clone(),
        );
        let running_since = (view.status.as_str() == Some("running"))
            .then(|| self.running_since.get(&view.id).copied().map(iso))
            .flatten();
        p.insert("runningSince".into(), opt_str(running_since));
        p.insert("inputHash".into(), opt_str(view.input_hash.clone()));
        p.insert("repeatCount".into(), opt(repeat.map(|(count, _)| count)));
        p.insert("repeatIndex".into(), opt(repeat.map(|(_, index)| index)));
        insert(
            out,
            ProjectedElement::node(node_id.clone(), labels::TOOL_CALL, p),
        );
        insert(
            out,
            ProjectedElement::relation(turn_node, relations::CALLED_TOOL, &node_id),
        );
    }

    fn project_pending(
        &self,
        out: &mut BTreeMap<String, ProjectedElement>,
        message: &PendingMessage,
        default_kind: &str,
        position: Option<usize>,
    ) {
        let node_id = pending_message_id(self.chat, &message.id);
        let kind = message
            .kind
            .and_then(|k| serde_json::to_value(k).ok())
            .unwrap_or_else(|| Value::from(default_kind));
        let mut p = Map::new();
        p.insert("id".into(), Value::from(message.id.clone()));
        p.insert("kind".into(), kind);
        p.insert("chatUri".into(), Value::from(self.chat));
        p.insert("sessionUri".into(), Value::from(self.session));
        p.insert("position".into(), opt(position));
        p.insert(
            "messageOriginKind".into(),
            serde_json::to_value(&message.message.origin.kind).unwrap_or(Value::Null),
        );
        insert_drasi_meta(&mut p, &message.message);
        insert(
            out,
            ProjectedElement::node(node_id.clone(), labels::PENDING_MESSAGE, p),
        );
        insert(
            out,
            ProjectedElement::relation(self.chat, relations::HAS_PENDING, &node_id),
        );
    }
}

/// Scalar view of a tool call; content and input are deliberately omitted
/// (the input is reduced to a hash).
struct ToolCallView {
    id: String,
    tool_name: Value,
    display_name: Value,
    status: Value,
    intention: Value,
    contributor: Value,
    meta: Value,
    success: Value,
    confirmed: Value,
    risk_kind: Value,
    cancellation_reason: Value,
    input_hash: Option<String>,
}

fn tool_call_view(state: &ToolCallState) -> Option<ToolCallView> {
    macro_rules! view {
        ($s:expr, $status:expr) => {
            ToolCallView {
                id: $s.tool_call_id.clone(),
                tool_name: Value::from($s.tool_name.clone()),
                display_name: Value::from($s.display_name.clone()),
                status: Value::from($status),
                intention: opt_str($s.intention.clone()),
                contributor: to_json(&$s.contributor),
                meta: to_json(&$s.meta),
                success: Value::Null,
                confirmed: Value::Null,
                risk_kind: Value::Null,
                cancellation_reason: Value::Null,
                input_hash: None,
            }
        };
        ($s:expr, $status:expr, input) => {
            ToolCallView {
                input_hash: $s.tool_input.as_ref().and_then(|i| input_hash(&to_json(i))),
                ..view!($s, $status)
            }
        };
    }
    let view = match state {
        ToolCallState::Streaming(s) => view!(s, "streaming"),
        ToolCallState::PendingConfirmation(s) => ToolCallView {
            risk_kind: s
                .risk_assessment
                .as_ref()
                .map(|r| json_value_field(&to_json(r), &["kind"]))
                .unwrap_or(Value::Null),
            ..view!(s, "pending-confirmation", input)
        },
        ToolCallState::Running(s) => ToolCallView {
            confirmed: to_json(&s.confirmed),
            ..view!(s, "running", input)
        },
        ToolCallState::AuthRequired(s) => ToolCallView {
            confirmed: to_json(&s.confirmed),
            ..view!(s, "auth-required", input)
        },
        ToolCallState::PendingResultConfirmation(s) => ToolCallView {
            success: Value::from(s.success),
            confirmed: to_json(&s.confirmed),
            ..view!(s, "pending-result-confirmation", input)
        },
        ToolCallState::Completed(s) => ToolCallView {
            success: Value::from(s.success),
            confirmed: to_json(&s.confirmed),
            ..view!(s, "completed", input)
        },
        ToolCallState::Cancelled(s) => ToolCallView {
            cancellation_reason: to_json(&s.reason),
            ..view!(s, "cancelled", input)
        },
        ToolCallState::Unknown(v) => return tool_call_view_json(v),
    };
    Some(view)
}

fn tool_call_view_json(v: &Value) -> Option<ToolCallView> {
    let id = v.get("toolCallId")?.as_str()?.to_string();
    let f = |path: &[&str]| json_value_field(v, path);
    Some(ToolCallView {
        id,
        tool_name: f(&["toolName"]),
        display_name: f(&["displayName"]),
        status: f(&["status"]),
        intention: f(&["intention"]),
        contributor: f(&["contributor"]),
        meta: f(&["_meta"]),
        success: f(&["success"]),
        confirmed: f(&["confirmed"]),
        risk_kind: f(&["riskAssessment", "kind"]),
        cancellation_reason: f(&["reason"]),
        input_hash: v.get("toolInput").and_then(input_hash),
    })
}

/// Stable 128-bit SpookyHash of a tool input as lowercase hex: an inline
/// string hashes its text, a content reference its canonical JSON (sorted
/// keys). A leading tag byte keeps the two forms apart.
fn input_hash(input: &Value) -> Option<String> {
    let mut hasher = SpookyHasher::default();
    match input {
        Value::Null => return None,
        Value::String(s) => {
            hasher.write(b"i");
            hasher.write(s.as_bytes());
        }
        other => {
            let mut canonical = String::new();
            write_canonical_json(other, &mut canonical);
            hasher.write(b"r");
            hasher.write(canonical.as_bytes());
        }
    }
    let (high, low) = hasher.finish128();
    Some(format!("{high:016x}{low:016x}"))
}

fn write_canonical_json(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (i, key) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::from(key.as_str()).to_string());
                out.push(':');
                write_canonical_json(&map[key], out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical_json(item, out);
            }
            out.push(']');
        }
        scalar => out.push_str(&scalar.to_string()),
    }
}

/// Response parts of every mirrored turn, including the active one.
fn all_turn_parts(chat: &ChatState) -> impl Iterator<Item = &ResponsePart> {
    chat.turns
        .iter()
        .flat_map(|t| &t.response_parts)
        .chain(chat.active_turn.iter().flat_map(|t| &t.response_parts))
}

/// The ID of a tool call part that is currently `running`.
fn running_tool_call_id(part: &ResponsePart) -> Option<&str> {
    fn running_json(v: &Value) -> Option<&str> {
        (v.get("status").and_then(Value::as_str) == Some("running"))
            .then(|| v.get("toolCallId").and_then(Value::as_str))
            .flatten()
    }
    match part {
        ResponsePart::ToolCall(tc) => match &tc.tool_call {
            ToolCallState::Running(s) => Some(s.tool_call_id.as_str()),
            ToolCallState::Unknown(v) => running_json(v),
            _ => None,
        },
        ResponsePart::Unknown(v) if v.get("kind").and_then(Value::as_str) == Some("toolCall") => {
            v.get("toolCall").and_then(running_json)
        }
        _ => None,
    }
}

fn to_json<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

/// Name of the customization with `id`, searching nested children too.
fn find_customization_name<'a>(customizations: &'a Value, id: &str) -> Option<&'a str> {
    customizations.as_array()?.iter().find_map(|c| {
        if c.get("id").and_then(Value::as_str) == Some(id) {
            return c.get("name").and_then(Value::as_str);
        }
        c.get("children")
            .and_then(|children| find_customization_name(children, id))
    })
}

fn project_customizations(
    session: &str,
    state: &SessionState,
    out: &mut BTreeMap<String, ProjectedElement>,
) {
    let Some(customizations) = state.customizations.as_ref() else {
        return;
    };
    let Ok(Value::Array(items)) = serde_json::to_value(customizations) else {
        return;
    };
    fn walk(
        session: &str,
        items: &[Value],
        parent: Option<(&str, &str)>,
        out: &mut BTreeMap<String, ProjectedElement>,
    ) {
        for item in items {
            let Some(id) = item.get("id").and_then(Value::as_str) else {
                continue;
            };
            let path = match parent {
                Some((parent_path, _)) => format!("{parent_path}/{id}"),
                None => id.to_string(),
            };
            let children = item
                .get("children")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let f = |p: &[&str]| json_value_field(item, p);
            let mut p = Map::new();
            p.insert("id".into(), Value::from(id));
            p.insert("sessionUri".into(), Value::from(session));
            p.insert("type".into(), f(&["type"]));
            p.insert("name".into(), f(&["name"]));
            p.insert("uri".into(), f(&["uri"]));
            p.insert("clientId".into(), f(&["clientId"]));
            p.insert("version".into(), f(&["version"]));
            p.insert("loadStatus".into(), f(&["load", "kind"]));
            p.insert("loadMessage".into(), f(&["load", "message"]));
            p.insert("mcpStatus".into(), f(&["state", "kind"]));
            p.insert("mcpError".into(), f(&["state", "error", "message"]));
            p.insert(
                "parentId".into(),
                opt_str(parent.map(|(_, id)| id.to_string())),
            );
            p.insert("childCount".into(), Value::from(children.len()));
            let node_id = customization_id(session, &path);
            insert(
                out,
                ProjectedElement::node(node_id.clone(), labels::CUSTOMIZATION, p),
            );
            insert(
                out,
                ProjectedElement::relation(session, relations::HAS_CUSTOMIZATION, &node_id),
            );
            walk(session, children, Some((&path, id)), out);
        }
    }
    walk(session, &items, None, out);
}

fn add_chat(
    out: &mut BTreeMap<String, ProjectedElement>,
    session_uri: &str,
    chat_uri: &str,
    props: Map<String, Value>,
) {
    insert(out, ProjectedElement::node(chat_uri, labels::CHAT, props));
    insert(
        out,
        ProjectedElement::relation(session_uri, relations::HAS_CHAT, chat_uri),
    );
}

fn insert(out: &mut BTreeMap<String, ProjectedElement>, element: ProjectedElement) {
    out.insert(element.id.clone(), element);
}

fn insert_changes(props: &mut Map<String, Value>, changes: Option<&ChangesSummary>) {
    let get = |f: fn(&ChangesSummary) -> Option<i64>| {
        changes.and_then(f).map(Value::from).unwrap_or(Value::Null)
    };
    props.insert("additions".into(), get(|c| c.additions));
    props.insert("deletions".into(), get(|c| c.deletions));
    props.insert("filesChanged".into(), get(|c| c.files));
}

fn opt_str(value: Option<String>) -> Value {
    value.map(Value::from).unwrap_or(Value::Null)
}

fn opt<T: Into<Value>>(value: Option<T>) -> Value {
    value.map(Into::into).unwrap_or(Value::Null)
}

fn json_field(map: &Map<String, Value>, path: &[&str]) -> Value {
    let Some((first, rest)) = path.split_first() else {
        return Value::Null;
    };
    map.get(*first)
        .map(|v| json_value_field(v, rest))
        .unwrap_or(Value::Null)
}

fn json_value_field(value: &Value, path: &[&str]) -> Value {
    let mut current = value;
    for key in path {
        match current.get(key) {
            Some(next) => current = next,
            None => return Value::Null,
        }
    }
    current.clone()
}

/// The identifier part of a channel URI (`ahp-session:/abc` -> `abc`).
pub fn channel_id(uri: &str) -> &str {
    let rest = uri.split_once(':').map_or(uri, |(_, rest)| rest);
    rest.trim_start_matches('/')
}

/// Apply a partial session summary to a full one.
pub fn merge_partial_summary(summary: &mut SessionSummary, changes: &PartialSessionSummary) {
    macro_rules! set {
        ($field:ident) => {
            if let Some(v) = &changes.$field {
                summary.$field = v.clone();
            }
        };
    }
    macro_rules! set_opt {
        ($field:ident) => {
            if let Some(v) = &changes.$field {
                summary.$field = Some(v.clone());
            }
        };
    }
    set!(provider);
    set!(title);
    set!(status);
    set!(resource);
    set!(created_at);
    set!(modified_at);
    set_opt!(activity);
    set_opt!(origin);
    set_opt!(project);
    set_opt!(working_directories);
    set_opt!(annotations);
    set_opt!(changes);
    set_opt!(meta);
    set_opt!(chats);
    set_opt!(default_chat);
}

/// One element-level change produced by diffing projections.
#[derive(Debug, Clone, PartialEq)]
pub enum ElementChange {
    /// A new element.
    Insert(ProjectedElement),
    /// An element whose properties changed.
    Update(ProjectedElement),
    /// An element that no longer exists.
    Delete(ProjectedElement),
}

impl ElementChange {
    /// The element this change refers to.
    pub fn element(&self) -> &ProjectedElement {
        match self {
            Self::Insert(e) | Self::Update(e) | Self::Delete(e) => e,
        }
    }

    /// Ordering rank that keeps relations consistent with their endpoints:
    /// relation deletes, node deletes, node upserts, relation upserts.
    fn rank(&self) -> u8 {
        match (self, self.element().is_relation()) {
            (Self::Delete(_), true) => 0,
            (Self::Delete(_), false) => 1,
            (_, false) => 2,
            (_, true) => 3,
        }
    }

    /// Convert into a Drasi [`SourceChange`].
    pub fn to_source_change(&self, source_id: &str, effective_from: u64) -> SourceChange {
        match self {
            Self::Insert(e) => e.to_insert(source_id, effective_from),
            Self::Update(e) => e.to_update(source_id, effective_from),
            Self::Delete(e) => e.to_delete(source_id, effective_from),
        }
    }
}

/// Last emitted graph, per scope. Diffs the mirror against it on demand.
#[derive(Debug, Default, Clone)]
pub struct GraphProjection {
    scopes: HashMap<Scope, BTreeMap<String, ProjectedElement>>,
}

impl GraphProjection {
    /// Create an empty projection.
    pub fn new() -> Self {
        Self::default()
    }

    /// Re-project one scope and return the changes since the last refresh.
    pub fn refresh(&mut self, mirror: &AhpMirror, scope: &Scope) -> Vec<ElementChange> {
        let mut changes = self.refresh_unsorted(mirror, scope);
        sort_changes(&mut changes);
        changes
    }

    fn refresh_unsorted(&mut self, mirror: &AhpMirror, scope: &Scope) -> Vec<ElementChange> {
        let new = mirror.project(scope);
        let old = if new.is_empty() {
            self.scopes.remove(scope).unwrap_or_default()
        } else {
            self.scopes
                .insert(scope.clone(), new.clone())
                .unwrap_or_default()
        };
        diff(&old, &new)
    }

    /// Re-project several scopes and return their changes as one batch,
    /// ordered so relations never reference a deleted or missing endpoint
    /// within the batch.
    pub fn refresh_scopes(&mut self, mirror: &AhpMirror, scopes: &[Scope]) -> Vec<ElementChange> {
        let mut unique: Vec<&Scope> = Vec::with_capacity(scopes.len());
        for scope in scopes {
            if !unique.contains(&scope) {
                unique.push(scope);
            }
        }
        let mut changes = Vec::new();
        for scope in unique {
            changes.extend(self.refresh_unsorted(mirror, scope));
        }
        sort_changes(&mut changes);
        changes
    }

    /// Re-project every scope known to either the mirror or this projection
    /// (used after a full resynchronisation).
    pub fn refresh_all(&mut self, mirror: &AhpMirror) -> Vec<ElementChange> {
        let mut scopes: Vec<Scope> = self.scopes.keys().cloned().collect();
        scopes.extend(mirror.scopes());
        scopes.sort();
        scopes.dedup();
        self.refresh_scopes(mirror, &scopes)
    }

    /// Iterate every currently projected element.
    pub fn elements(&self) -> impl Iterator<Item = &ProjectedElement> {
        self.scopes.values().flat_map(BTreeMap::values)
    }

    /// Number of projected elements.
    pub fn len(&self) -> usize {
        self.scopes.values().map(BTreeMap::len).sum()
    }

    /// Whether no elements are projected.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn diff(
    old: &BTreeMap<String, ProjectedElement>,
    new: &BTreeMap<String, ProjectedElement>,
) -> Vec<ElementChange> {
    let mut changes = Vec::new();
    for (id, element) in old {
        if !new.contains_key(id) {
            changes.push(ElementChange::Delete(element.clone()));
        }
    }
    for (id, element) in new {
        match old.get(id) {
            None => changes.push(ElementChange::Insert(element.clone())),
            Some(previous) if previous != element => {
                changes.push(ElementChange::Update(element.clone()))
            }
            Some(_) => {}
        }
    }
    changes
}

fn sort_changes(changes: &mut [ElementChange]) {
    changes.sort_by_key(ElementChange::rank);
}

#[cfg(test)]
mod tests;
