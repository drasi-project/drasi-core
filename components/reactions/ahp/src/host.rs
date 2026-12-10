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

//! Thin, reconnecting wrapper over [`ahp::Client`] exposing the handful of
//! AHP operations the reaction performs.

use std::time::Duration;

use ahp::ahp_types::actions::AutomationRunCancelRequestedAction;
use ahp::ahp_types::actions::{
    ChatPendingMessageRemovedAction, ChatPendingMessageSetAction, ChatTurnCancelledAction,
    ChatTurnStartedAction, SessionIsArchivedChangedAction, SessionTitleChangedAction, StateAction,
};
use ahp::ahp_types::commands::{
    AuthenticateParams, CreateChatParams, CreateSessionParams, DisposeSessionParams,
    RunAutomationParams, RunAutomationResult,
};
use ahp::ahp_types::common::JsonObject;
use ahp::ahp_types::errors::{ahp_error_codes, json_rpc_error_codes};
use ahp::ahp_types::state::{Message, MessageKind, MessageOrigin, PendingMessageKind};
use ahp::ahp_types::{ROOT_RESOURCE_URI, SUPPORTED_PROTOCOL_VERSIONS};
use ahp::{Client, ClientConfig, ClientError, SessionSubscription, SubscriptionEvent};
use anyhow::{anyhow, bail, Context};
use log::{debug, warn};
use serde_json::{json, Value};

use crate::transport::WsTransport;

/// Channel that hosts the automation catalogue and `runAutomation`.
pub const AUTOMATIONS_CHANNEL: &str = "ahp-automations://";

/// URI scheme prefix of AHP sessions.
pub(crate) const SESSION_SCHEME: &str = "ahp-session:";
/// URI scheme prefix of AHP chats.
pub(crate) const CHAT_SCHEME: &str = "ahp-chat:";

/// An existing chat addressed through `targetChatField`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TargetChat {
    pub chat: String,
    /// Owning session, known only when the row named a session.
    pub session: Option<String>,
}

/// Connection and session-creation settings resolved from config.
#[derive(Debug, Clone)]
pub(crate) struct HostSettings {
    pub endpoint: String,
    /// Local socket (Unix domain socket or Windows named pipe) to connect
    /// over instead of TCP; `endpoint` still supplies the path and query.
    pub socket_path: Option<String>,
    pub token: Option<String>,
    /// `(resource, token)` pairs pushed with `authenticate` after `initialize`.
    pub resource_tokens: Vec<(String, String)>,
    pub client_id: String,
    pub timeout: Duration,
    pub ready_timeout: Duration,
    pub provider: Option<String>,
    pub working_directories: Vec<String>,
    pub session_config: Option<JsonObject>,
}

/// Outgoing message content for a turn or a follow-up.
#[derive(Debug, Clone)]
pub(crate) struct OutboundMessage {
    pub text: String,
    pub meta: JsonObject,
}

impl OutboundMessage {
    fn into_message(self) -> Message {
        Message {
            text: self.text,
            origin: MessageOrigin {
                kind: MessageKind::User,
                extra: Default::default(),
            },
            attachments: None,
            model: None,
            agent: None,
            meta: Some(self.meta),
            extra: Default::default(),
        }
    }
}

/// Lazily connected AHP host client. Any failed operation drops the
/// connection so the next operation reconnects.
pub(crate) struct AhpHost {
    settings: HostSettings,
    client: Option<Client>,
}

impl AhpHost {
    pub fn new(settings: HostSettings) -> Self {
        Self {
            settings,
            client: None,
        }
    }

    /// Drop the current connection (if any).
    pub async fn disconnect(&mut self) {
        if let Some(client) = self.client.take() {
            client.shutdown().await;
        }
    }

    async fn client(&mut self) -> anyhow::Result<Client> {
        if let Some(client) = &self.client {
            return Ok(client.clone());
        }
        let config = ClientConfig {
            default_request_timeout: Some(self.settings.timeout),
            ..ClientConfig::default()
        };
        let token = self.settings.token.as_deref();
        let transport = WsTransport::connect(
            &self.settings.endpoint,
            self.settings.socket_path.as_deref(),
            token,
            !self.settings.resource_tokens.is_empty(),
            self.settings.timeout,
        )
        .await?;
        let client = Client::connect(transport, config)
            .await
            .context("failed starting AHP client")?;
        client
            .initialize(
                self.settings.client_id.clone(),
                SUPPORTED_PROTOCOL_VERSIONS
                    .iter()
                    .map(|v| v.to_string())
                    .collect(),
                Vec::new(),
            )
            .await
            .map_err(rpc_error)
            .context("AHP initialize failed")?;
        authenticate(&client, &self.settings).await?;
        self.client = Some(client.clone());
        Ok(client)
    }

    async fn guarded<T>(&mut self, result: anyhow::Result<T>) -> anyhow::Result<T> {
        if result.is_err() {
            self.disconnect().await;
        }
        result
    }

    /// Create `session_uri` (idempotently), wait until it can take a turn,
    /// and return the chat to send turns to.
    ///
    /// Hosts that create a session only when its first message arrives (the
    /// VS Code agent host) report a default chat while the session is still
    /// `creating` and never become `ready` on their own; the turn is then
    /// started on that chat straight away.
    pub async fn create_session(&mut self, session_uri: &str) -> anyhow::Result<String> {
        let result = self.create_session_inner(session_uri).await;
        self.guarded(result).await
    }

    async fn create_session_inner(&mut self, session_uri: &str) -> anyhow::Result<String> {
        let client = self.client().await?;
        let params = CreateSessionParams {
            channel: session_uri.to_string(),
            meta: None,
            provider: self.settings.provider.clone(),
            working_directories: (!self.settings.working_directories.is_empty())
                .then(|| self.settings.working_directories.clone()),
            config: self.settings.session_config.clone(),
            active_client: None,
            progress_token: None,
        };
        let create_error =
            match call::<_, Value>(&client, &self.settings, "createSession", params).await {
                Ok(_) => None,
                Err(ClientError::Rpc(e)) if e.code == ahp_error_codes::SESSION_ALREADY_EXISTS => {
                    debug!("AHP session '{session_uri}' already exists; reusing it");
                    None
                }
                // Not every host reports a repeated create as SessionAlreadyExists
                // (VS Code answers with a storage conflict); reuse the session if
                // it exists, otherwise this is the error to report.
                Err(e) => Some(e),
            };

        let Some((mut sub, snapshot)) = subscribe(&client, session_uri).await? else {
            return match create_error {
                Some(e) => Err(rpc_error(e)).context("AHP createSession failed"),
                None => bail!("AHP session '{session_uri}' was not found after creation"),
            };
        };
        if let Some(e) = create_error {
            debug!(
                "AHP createSession for existing '{session_uri}' failed ({}); reusing it",
                rpc_error(e)
            );
        }
        let mut lifecycle = snapshot
            .pointer("/state/lifecycle")
            .and_then(Value::as_str)
            .unwrap_or("ready")
            .to_string();
        let mut default_chat = default_chat_from_state(snapshot.get("state"));

        let deadline = tokio::time::Instant::now() + self.settings.ready_timeout;
        while lifecycle != "ready" && !(lifecycle == "creating" && default_chat.is_some()) {
            if lifecycle == "failed" {
                let _ = client.unsubscribe(session_uri.to_string()).await;
                bail!("AHP session '{session_uri}' failed to initialize");
            }
            let event = tokio::time::timeout_at(deadline, sub.recv())
                .await
                .map_err(|_| anyhow!("timed out waiting for AHP session '{session_uri}'"))?
                .ok_or_else(|| anyhow!("AHP connection closed while creating session"))?;
            if let SubscriptionEvent::Action(env) = event {
                match env.action {
                    StateAction::SessionReady(_) => lifecycle = "ready".to_string(),
                    StateAction::SessionCreationFailed(failed) => {
                        let _ = client.unsubscribe(session_uri.to_string()).await;
                        bail!(
                            "AHP session '{session_uri}' failed to initialize: {}",
                            failed.error.message
                        );
                    }
                    StateAction::SessionDefaultChatChanged(a) if a.default_chat.is_some() => {
                        default_chat = a.default_chat;
                    }
                    StateAction::SessionChatAdded(a) if default_chat.is_none() => {
                        default_chat = Some(a.summary.resource);
                    }
                    _ => {}
                }
            }
        }

        if default_chat.is_none() {
            if let Some((_, snapshot)) = subscribe(&client, session_uri).await? {
                default_chat = default_chat_from_state(snapshot.get("state"));
            }
        }
        let chat = match default_chat {
            Some(chat) => chat,
            None => {
                let chat = format!(
                    "ahp-chat:/{}",
                    session_uri.trim_start_matches("ahp-session:/")
                );
                let params = CreateChatParams {
                    channel: session_uri.to_string(),
                    meta: None,
                    chat: chat.clone(),
                    initial_message: None,
                    source: None,
                    working_directories: None,
                    title: None,
                    provider: None,
                };
                call::<_, Value>(&client, &self.settings, "createChat", params)
                    .await
                    .map_err(rpc_error)
                    .context("AHP createChat failed")?;
                chat
            }
        };
        let _ = client.unsubscribe(session_uri.to_string()).await;
        Ok(chat)
    }

    /// Set the session title. Best effort: a failure or rejection is logged,
    /// since the work itself has already started. Hosts may later replace the
    /// title with one of their own.
    pub async fn set_title(&mut self, session_uri: &str, title: String) {
        let result = self.set_title_inner(session_uri, title).await;
        if let Err(error) = self.guarded(result).await {
            warn!("Could not set AHP session title for '{session_uri}': {error:#}");
        }
    }

    async fn set_title_inner(&mut self, session_uri: &str, title: String) -> anyhow::Result<()> {
        let client = self.client().await?;
        let Some((mut sub, _)) = subscribe(&client, session_uri).await? else {
            return Ok(());
        };
        let action = StateAction::SessionTitleChanged(SessionTitleChangedAction { title });
        let rejection = dispatch_acked(
            &client,
            &self.settings.client_id,
            &mut sub,
            session_uri,
            action,
            self.settings.timeout,
        )
        .await;
        let _ = client.unsubscribe(session_uri.to_string()).await;
        if let Some(reason) = rejection? {
            warn!("AHP host rejected session title for '{session_uri}': {reason}");
        }
        Ok(())
    }

    /// Start turn `turn_id` on `chat_uri` unless that turn already exists.
    pub async fn start_turn(
        &mut self,
        chat_uri: &str,
        turn_id: &str,
        message: OutboundMessage,
    ) -> anyhow::Result<()> {
        let result = self.start_turn_inner(chat_uri, turn_id, message).await;
        self.guarded(result).await
    }

    async fn start_turn_inner(
        &mut self,
        chat_uri: &str,
        turn_id: &str,
        message: OutboundMessage,
    ) -> anyhow::Result<()> {
        let client = self.client().await?;
        let (mut sub, snapshot) = subscribe(&client, chat_uri)
            .await?
            .ok_or_else(|| anyhow!("AHP chat '{chat_uri}' was not found"))?;
        if chat_turns(snapshot.get("state"))
            .iter()
            .any(|t| t.id == turn_id || t.work_id.as_deref() == Some(turn_id))
        {
            debug!("AHP turn '{turn_id}' already started on '{chat_uri}'");
            let _ = client.unsubscribe(chat_uri.to_string()).await;
            return Ok(());
        }
        let action = StateAction::ChatTurnStarted(ChatTurnStartedAction {
            turn_id: turn_id.to_string(),
            started_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            message: message.into_message(),
            queued_message_id: None,
            meta: None,
        });
        let rejection = dispatch_acked(
            &client,
            &self.settings.client_id,
            &mut sub,
            chat_uri,
            action,
            self.settings.timeout,
        )
        .await;
        let _ = client.unsubscribe(chat_uri.to_string()).await;
        if let Some(reason) = rejection? {
            bail!("AHP host rejected chat/turnStarted on '{chat_uri}': {reason}");
        }
        Ok(())
    }

    /// Deliver follow-up `id` to `chat_uri` unless the chat already shows it.
    ///
    /// The chat snapshot is checked first: an entry still pending under `id`,
    /// or a turn whose message carries `_meta.drasi.workId == id` (a consumed
    /// queued message), means an earlier attempt was accepted and nothing is
    /// sent. Consumed *steering* input leaves no trace in AHP chat state, so it
    /// cannot be detected here.
    pub async fn set_pending_message(
        &mut self,
        chat_uri: &str,
        id: &str,
        kind: PendingMessageKind,
        message: OutboundMessage,
    ) -> anyhow::Result<FollowUpOutcome> {
        let result = self
            .set_pending_message_inner(chat_uri, id, kind, message)
            .await;
        self.guarded(result).await
    }

    async fn set_pending_message_inner(
        &mut self,
        chat_uri: &str,
        id: &str,
        kind: PendingMessageKind,
        message: OutboundMessage,
    ) -> anyhow::Result<FollowUpOutcome> {
        let client = self.client().await?;
        let Some((mut sub, snapshot)) = subscribe(&client, chat_uri).await? else {
            return Ok(FollowUpOutcome::ChatGone);
        };
        let state = snapshot.get("state");
        if pending_entries(state).iter().any(|p| p.id == id) {
            let _ = client.unsubscribe(chat_uri.to_string()).await;
            return Ok(FollowUpOutcome::AlreadyPending);
        }
        if chat_turns(state)
            .iter()
            .any(|t| t.work_id.as_deref() == Some(id))
        {
            let _ = client.unsubscribe(chat_uri.to_string()).await;
            return Ok(FollowUpOutcome::AlreadyConsumed);
        }
        let action = StateAction::ChatPendingMessageSet(ChatPendingMessageSetAction {
            kind,
            id: id.to_string(),
            message: message.into_message(),
        });
        let rejection = dispatch_acked(
            &client,
            &self.settings.client_id,
            &mut sub,
            chat_uri,
            action,
            self.settings.timeout,
        )
        .await;
        let _ = client.unsubscribe(chat_uri.to_string()).await;
        if let Some(reason) = rejection? {
            bail!("AHP host rejected chat/pendingMessageSet on '{chat_uri}': {reason}");
        }
        Ok(FollowUpOutcome::Sent)
    }

    /// Resolve a `targetChatField` value without creating anything: a chat
    /// URI is used as is (its existence is checked on delivery) and a session
    /// URI resolves to its default chat. Returns `None` when the session does
    /// not exist or has no chat.
    pub async fn resolve_target(&mut self, target: &str) -> anyhow::Result<Option<TargetChat>> {
        let result = self.resolve_target_inner(target).await;
        self.guarded(result).await
    }

    async fn resolve_target_inner(&mut self, target: &str) -> anyhow::Result<Option<TargetChat>> {
        if !target.starts_with(SESSION_SCHEME) {
            return Ok(Some(TargetChat {
                chat: target.to_string(),
                session: None,
            }));
        }
        let client = self.client().await?;
        let Some((_, snapshot)) = subscribe(&client, target).await? else {
            return Ok(None);
        };
        let _ = client.unsubscribe(target.to_string()).await;
        Ok(
            default_chat_from_state(snapshot.get("state")).map(|chat| TargetChat {
                chat,
                session: Some(target.to_string()),
            }),
        )
    }

    /// Deliver message `id` to an existing chat the reaction does not own:
    /// start turn `id` when the chat is idle, otherwise set a pending message
    /// of `kind`. Like [`set_pending_message`](Self::set_pending_message), the
    /// chat snapshot is checked first so a retried or replayed `id` is not
    /// sent again.
    pub async fn deliver(
        &mut self,
        chat_uri: &str,
        id: &str,
        kind: PendingMessageKind,
        message: OutboundMessage,
    ) -> anyhow::Result<FollowUpOutcome> {
        let result = self.deliver_inner(chat_uri, id, kind, message).await;
        self.guarded(result).await
    }

    async fn deliver_inner(
        &mut self,
        chat_uri: &str,
        id: &str,
        kind: PendingMessageKind,
        message: OutboundMessage,
    ) -> anyhow::Result<FollowUpOutcome> {
        let client = self.client().await?;
        let Some((mut sub, snapshot)) = subscribe(&client, chat_uri).await? else {
            return Ok(FollowUpOutcome::ChatGone);
        };
        let state = snapshot.get("state");
        let outcome = if pending_entries(state).iter().any(|p| p.id == id) {
            Some(FollowUpOutcome::AlreadyPending)
        } else if chat_turns(state)
            .iter()
            .any(|t| t.id == id || t.work_id.as_deref() == Some(id))
        {
            Some(FollowUpOutcome::AlreadyConsumed)
        } else {
            None
        };
        if let Some(outcome) = outcome {
            let _ = client.unsubscribe(chat_uri.to_string()).await;
            return Ok(outcome);
        }
        let (action, name) = if active_turn(state).is_some() {
            (
                StateAction::ChatPendingMessageSet(ChatPendingMessageSetAction {
                    kind,
                    id: id.to_string(),
                    message: message.into_message(),
                }),
                "chat/pendingMessageSet",
            )
        } else {
            (
                StateAction::ChatTurnStarted(ChatTurnStartedAction {
                    turn_id: id.to_string(),
                    started_at: chrono::Utc::now()
                        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                    message: message.into_message(),
                    queued_message_id: None,
                    meta: None,
                }),
                "chat/turnStarted",
            )
        };
        let rejection = dispatch_acked(
            &client,
            &self.settings.client_id,
            &mut sub,
            chat_uri,
            action,
            self.settings.timeout,
        )
        .await;
        let _ = client.unsubscribe(chat_uri.to_string()).await;
        // A turn started by another client between the snapshot and the
        // dispatch rejects `chat/turnStarted`; the retry re-reads the chat.
        if let Some(reason) = rejection? {
            bail!("AHP host rejected {name} on '{chat_uri}': {reason}");
        }
        Ok(FollowUpOutcome::Sent)
    }

    /// Remove every pending message and cancel the active turn that this
    /// correlation created on `chat_uri`, leaving other clients' input alone.
    ///
    /// Work is reaction-owned when its pending id, turn id, or message
    /// `_meta.drasi.workId` starts with `owner_prefix`; `keep` exempts one
    /// work id (the closing message of the DELETE being processed). Removal
    /// runs before cancellation so the host cannot promote a reaction-queued
    /// follow-up into a new turn, and a fresh snapshot is re-checked until no
    /// reaction work remains.
    pub async fn clear_reaction_work(
        &mut self,
        chat_uri: &str,
        owner_prefix: &str,
        keep: Option<&str>,
    ) -> anyhow::Result<()> {
        let result = self
            .clear_reaction_work_inner(chat_uri, owner_prefix, keep)
            .await;
        self.guarded(result).await
    }

    async fn clear_reaction_work_inner(
        &mut self,
        chat_uri: &str,
        owner_prefix: &str,
        keep: Option<&str>,
    ) -> anyhow::Result<()> {
        const MAX_PASSES: usize = 5;
        let client = self.client().await?;
        let owned = |id: &str| id.starts_with(owner_prefix) && Some(id) != keep;
        for _ in 0..MAX_PASSES {
            let Some((mut sub, snapshot)) = subscribe(&client, chat_uri).await? else {
                return Ok(());
            };
            let state = snapshot.get("state");
            let pending: Vec<PendingEntry> = pending_entries(state)
                .into_iter()
                .filter(|p| owned(&p.id))
                .collect();
            let active = active_turn(state)
                .filter(|t| owned(&t.id) || t.work_id.as_deref().is_some_and(&owned));
            if pending.is_empty() && active.is_none() {
                let _ = client.unsubscribe(chat_uri.to_string()).await;
                return Ok(());
            }
            let mut actions: Vec<StateAction> = pending
                .into_iter()
                .map(|p| {
                    StateAction::ChatPendingMessageRemoved(ChatPendingMessageRemovedAction {
                        kind: p.kind,
                        id: p.id,
                    })
                })
                .collect();
            if let Some(turn) = active {
                actions.push(StateAction::ChatTurnCancelled(ChatTurnCancelledAction {
                    turn_id: turn.id,
                    duration: 0,
                    meta: None,
                }));
            }
            let mut outcome = Ok(());
            for action in actions {
                match dispatch_acked(
                    &client,
                    &self.settings.client_id,
                    &mut sub,
                    chat_uri,
                    action,
                    self.settings.timeout,
                )
                .await
                {
                    // A rejection means the entry was consumed or the turn ended
                    // meanwhile; the next pass re-reads the chat state.
                    Ok(Some(reason)) => {
                        debug!("AHP host rejected cleanup action on '{chat_uri}': {reason}")
                    }
                    Ok(None) => {}
                    Err(error) => {
                        outcome = Err(error);
                        break;
                    }
                }
            }
            let _ = client.unsubscribe(chat_uri.to_string()).await;
            outcome?;
        }
        bail!("reaction-owned work is still pending or active on '{chat_uri}' after {MAX_PASSES} cleanup passes")
    }

    /// Archive `session_uri` (no-op when it no longer exists).
    pub async fn archive_session(&mut self, session_uri: &str) -> anyhow::Result<()> {
        let result = self.archive_session_inner(session_uri).await;
        self.guarded(result).await
    }

    async fn archive_session_inner(&mut self, session_uri: &str) -> anyhow::Result<()> {
        let client = self.client().await?;
        let Some((mut sub, _)) = subscribe(&client, session_uri).await? else {
            return Ok(());
        };
        let action = StateAction::SessionIsArchivedChanged(SessionIsArchivedChangedAction {
            is_archived: true,
        });
        let rejection = dispatch_acked(
            &client,
            &self.settings.client_id,
            &mut sub,
            session_uri,
            action,
            self.settings.timeout,
        )
        .await;
        let _ = client.unsubscribe(session_uri.to_string()).await;
        if let Some(reason) = rejection? {
            bail!("AHP host rejected session/isArchivedChanged on '{session_uri}': {reason}");
        }
        Ok(())
    }

    /// Dispose `session_uri` (no-op when it no longer exists).
    pub async fn dispose_session(&mut self, session_uri: &str) -> anyhow::Result<()> {
        let result = async {
            let client = self.client().await?;
            let params = DisposeSessionParams {
                channel: session_uri.to_string(),
                meta: None,
            };
            match call::<_, Value>(&client, &self.settings, "disposeSession", params).await {
                Ok(_) => Ok(()),
                Err(ClientError::Rpc(e)) if is_not_found(e.code) => Ok(()),
                Err(e) => Err(rpc_error(e)).context("AHP disposeSession failed"),
            }
        }
        .await;
        self.guarded(result).await
    }

    /// Run `automation` with an idempotent `request_id`; returns the run URI.
    pub async fn run_automation(
        &mut self,
        automation: &str,
        request_id: &str,
        meta: JsonObject,
    ) -> anyhow::Result<String> {
        let result = async {
            let client = self.client().await?;
            let params = RunAutomationParams {
                channel: AUTOMATIONS_CHANNEL.to_string(),
                meta: Some(meta),
                automation: automation.to_string(),
                request_id: request_id.to_string(),
            };
            let result: RunAutomationResult =
                call(&client, &self.settings, "runAutomation", params)
                    .await
                    .map_err(rpc_error)
                    .context("AHP runAutomation failed")?;
            Ok(result.resource)
        }
        .await;
        self.guarded(result).await
    }

    /// Request cancellation of `run_uri` (no-op when it no longer exists).
    pub async fn cancel_run(&mut self, run_uri: &str) -> anyhow::Result<()> {
        let result = async {
            let client = self.client().await?;
            let Some((mut sub, _)) = subscribe(&client, run_uri).await? else {
                return Ok(());
            };
            let action =
                StateAction::AutomationRunCancelRequested(AutomationRunCancelRequestedAction {});
            let rejection = dispatch_acked(
                &client,
                &self.settings.client_id,
                &mut sub,
                run_uri,
                action,
                self.settings.timeout,
            )
            .await;
            let _ = client.unsubscribe(run_uri.to_string()).await;
            if let Some(reason) = rejection? {
                debug!("AHP host rejected automationRun/cancelRequested on '{run_uri}': {reason}");
            }
            Ok(())
        }
        .await;
        self.guarded(result).await
    }
}

async fn authenticate(client: &Client, settings: &HostSettings) -> anyhow::Result<()> {
    for (resource, token) in &settings.resource_tokens {
        let params = AuthenticateParams {
            channel: ROOT_RESOURCE_URI.to_string(),
            meta: None,
            resource: resource.clone(),
            token: token.clone(),
            expires_in: None,
            scopes: None,
            target: None,
            account_id: None,
        };
        client
            .request::<_, Value>("authenticate", params)
            .await
            .map_err(rpc_error)
            .with_context(|| format!("AHP authenticate for '{resource}' failed"))?;
    }
    Ok(())
}

/// Send a request; on `AuthRequired` re-push the configured token and retry once.
async fn call<P, R>(
    client: &Client,
    settings: &HostSettings,
    method: &str,
    params: P,
) -> Result<R, ClientError>
where
    P: serde::Serialize + Clone,
    R: serde::de::DeserializeOwned,
{
    match client.request(method, params.clone()).await {
        Err(ClientError::Rpc(e))
            if e.code == ahp_error_codes::AUTH_REQUIRED && !settings.resource_tokens.is_empty() =>
        {
            authenticate(client, settings)
                .await
                .map_err(|_| ClientError::Rpc(e))?;
            client.request(method, params).await
        }
        other => other,
    }
}

/// Subscribe to `uri`, returning the subscription and raw snapshot, or
/// `None` if the host reports the channel does not exist.
async fn subscribe(
    client: &Client,
    uri: &str,
) -> anyhow::Result<Option<(SessionSubscription, Value)>> {
    let sub = client.attach_subscription(uri).await;
    match client
        .request::<_, Value>("subscribe", json!({ "channel": uri }))
        .await
    {
        Ok(result) => Ok(Some((
            sub,
            result.get("snapshot").cloned().unwrap_or(Value::Null),
        ))),
        Err(ClientError::Rpc(e)) if is_not_found(e.code) => Ok(None),
        Err(e) => Err(rpc_error(e)).with_context(|| format!("AHP subscribe to '{uri}' failed")),
    }
}

/// Dispatch `action` and wait for the host's echo. Returns the
/// `rejectionReason` if the host rejected it.
async fn dispatch_acked(
    client: &Client,
    client_id: &str,
    sub: &mut SessionSubscription,
    channel: &str,
    action: StateAction,
    timeout: Duration,
) -> anyhow::Result<Option<String>> {
    let handle = client
        .dispatch(channel.to_string(), action)
        .await
        .map_err(rpc_error)
        .context("AHP dispatchAction failed")?;
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let event = tokio::time::timeout_at(deadline, sub.recv())
            .await
            .map_err(|_| {
                anyhow!("timed out waiting for AHP host to acknowledge action on '{channel}'")
            })?
            .ok_or_else(|| anyhow!("AHP connection closed before action was acknowledged"))?;
        if let SubscriptionEvent::Action(env) = event {
            if env
                .origin
                .as_ref()
                .is_some_and(|o| o.client_seq == handle.client_seq && o.client_id == client_id)
            {
                return Ok(env.rejection_reason);
            }
        }
    }
}

fn default_chat_from_state(state: Option<&Value>) -> Option<String> {
    let state = state?;
    state
        .get("defaultChat")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            state
                .get("chats")
                .and_then(Value::as_array)
                .and_then(|chats| chats.first())
                .and_then(|c| c.get("resource"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
}

/// Result of [`AhpHost::set_pending_message`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FollowUpOutcome {
    /// The message was dispatched and acknowledged.
    Sent,
    /// An entry with the same id is still pending on the chat.
    AlreadyPending,
    /// A turn on the chat already carries this work id.
    AlreadyConsumed,
    /// The chat no longer exists.
    ChatGone,
}

#[derive(Debug, Clone, PartialEq)]
struct PendingEntry {
    id: String,
    kind: PendingMessageKind,
}

#[derive(Debug, Clone, PartialEq)]
struct TurnInfo {
    id: String,
    work_id: Option<String>,
}

fn turn_info(turn: &Value) -> Option<TurnInfo> {
    Some(TurnInfo {
        id: turn.get("id")?.as_str()?.to_string(),
        work_id: turn
            .pointer("/message/_meta/drasi/workId")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

/// Pending entries of a chat snapshot: the shared `queuedMessages` list plus
/// the legacy `steeringMessage` singleton, deduplicated by id.
fn pending_entries(state: Option<&Value>) -> Vec<PendingEntry> {
    let Some(state) = state else {
        return Vec::new();
    };
    let mut entries: Vec<PendingEntry> = Vec::new();
    let mut push = |entry: &Value, default_kind: PendingMessageKind| {
        let Some(id) = entry.get("id").and_then(Value::as_str) else {
            return;
        };
        if entries.iter().any(|e| e.id == id) {
            return;
        }
        let kind = match entry.get("kind").and_then(Value::as_str) {
            Some("steering") => PendingMessageKind::Steering,
            Some("queued") => PendingMessageKind::Queued,
            _ => default_kind,
        };
        entries.push(PendingEntry {
            id: id.to_string(),
            kind,
        });
    };
    if let Some(list) = state.get("queuedMessages").and_then(Value::as_array) {
        for entry in list {
            push(entry, PendingMessageKind::Queued);
        }
    }
    if let Some(entry) = state.get("steeringMessage").filter(|v| v.is_object()) {
        push(entry, PendingMessageKind::Steering);
    }
    entries
}

fn active_turn(state: Option<&Value>) -> Option<TurnInfo> {
    state?.get("activeTurn").and_then(turn_info)
}

/// Retained historical turns plus the active turn.
fn chat_turns(state: Option<&Value>) -> Vec<TurnInfo> {
    let mut turns: Vec<TurnInfo> = state
        .and_then(|s| s.get("turns"))
        .and_then(Value::as_array)
        .map(|turns| turns.iter().filter_map(turn_info).collect())
        .unwrap_or_default();
    turns.extend(active_turn(state));
    turns
}

fn is_not_found(code: i32) -> bool {
    code == ahp_error_codes::SESSION_NOT_FOUND
        || code == ahp_error_codes::NOT_FOUND
        || code == json_rpc_error_codes::INVALID_PARAMS
}

fn rpc_error(error: ClientError) -> anyhow::Error {
    match error {
        ClientError::Rpc(e) => anyhow!("AHP error {}: {}", e.code, e.message),
        other => anyhow!(other),
    }
}
