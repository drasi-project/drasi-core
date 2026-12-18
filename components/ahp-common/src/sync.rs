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

//! Connection settings and the synchronised AHP session used by both the
//! source (long-lived) and the bootstrap provider (one-shot snapshot).

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use tokio::time::Instant;

use crate::client::{AhpConnection, EventDelivery, RequestError, ServerEvent, ServerEvents};
use crate::mirror::{AhpMirror, Scope};
use crate::model::{
    ProjectionOptions, SessionFilter, AUTOMATIONS_URI, DEFAULT_ACTIVITY_RESOLUTION_MS,
    DEFAULT_MAX_TURNS_PER_CHAT,
};
use ahp_types::commands::{
    AuthenticateParams, AuthenticateResult, Implementation, InitializeParams, InitializeResult,
    ListSessionsParams, ListSessionsResult, SubscribeParams, SubscribeResult, UnsubscribeParams,
};
use ahp_types::errors::ahp_error_codes::{NOT_FOUND, SESSION_NOT_FOUND};
use ahp_types::{PROTOCOL_VERSION, ROOT_RESOURCE_URI, SUPPORTED_PROTOCOL_VERSIONS};
use anyhow::{anyhow, Result};
use log::{debug, info, warn};
use serde::{Deserialize, Serialize};

/// Default `listSessions` page size.
pub const DEFAULT_PAGE_SIZE: u32 = 100;
/// Default connect timeout in milliseconds.
pub const DEFAULT_CONNECT_TIMEOUT_MS: u64 = 10_000;
/// Default request timeout in milliseconds.
pub const DEFAULT_REQUEST_TIMEOUT_MS: u64 = 30_000;
/// Default maximum number of buffered, not yet applied server events.
pub const DEFAULT_EVENT_BUFFER_CAPACITY: usize = 10_000;

/// A bearer token pushed to the host with the AHP `authenticate` command for
/// an agent's protected resource.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceToken {
    /// Protected resource identifier from `AgentInfo.protectedResources[].resource`.
    pub resource: String,
    /// Bearer token for the resource.
    pub token: String,
}

/// Resolved connection and selection settings shared by the AHP source and
/// bootstrap provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AhpClientConfig {
    /// WebSocket URL of the AHP host, e.g. `ws://localhost:4321`.
    pub url: String,
    /// Local socket to run the WebSocket over instead of TCP: a Unix domain
    /// socket path or a Windows named pipe (`\\.\pipe\…`). `url` still
    /// supplies the request path and query.
    pub socket_path: Option<String>,
    /// Optional bearer token sent as an `Authorization` header on connect.
    pub bearer_token: Option<String>,
    /// Client identifier sent in `initialize`.
    pub client_id: String,
    /// Tokens pushed with `authenticate` after `initialize`.
    pub resource_tokens: Vec<ResourceToken>,
    /// Session selection.
    pub filter: SessionFilter,
    /// Subscribe to each selected session channel to mirror chats and input
    /// requests in full. When `false`, only catalogue summaries are used.
    pub subscribe_sessions: bool,
    /// Also subscribe to every chat channel of each subscribed session to
    /// mirror turns, tool calls, token usage, and pending messages. Only
    /// effective when `subscribe_sessions` is set.
    pub subscribe_chats: bool,
    /// Project only the newest N completed turns of each chat (plus the
    /// active turn).
    pub max_turns_per_chat: usize,
    /// Minimum interval between `Chat.lastActivityAt` advances, in milliseconds.
    pub activity_resolution_ms: u64,
    /// Subscribe to the `ahp-automations://` catalogue when the host supports it.
    pub include_automations: bool,
    /// `listSessions` page size.
    pub page_size: u32,
    /// Connect timeout in milliseconds.
    pub connect_timeout_ms: u64,
    /// Request timeout in milliseconds.
    pub request_timeout_ms: u64,
    /// Maximum number of server events buffered before they are applied.
    /// When exceeded the connection is closed and must be resynchronised.
    pub event_buffer_capacity: usize,
}

impl AhpClientConfig {
    /// Create a configuration with defaults for everything but the URL.
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            socket_path: None,
            bearer_token: None,
            client_id: "drasi".to_string(),
            resource_tokens: Vec::new(),
            filter: SessionFilter::default(),
            subscribe_sessions: true,
            subscribe_chats: true,
            max_turns_per_chat: DEFAULT_MAX_TURNS_PER_CHAT,
            activity_resolution_ms: DEFAULT_ACTIVITY_RESOLUTION_MS,
            include_automations: true,
            page_size: DEFAULT_PAGE_SIZE,
            connect_timeout_ms: DEFAULT_CONNECT_TIMEOUT_MS,
            request_timeout_ms: DEFAULT_REQUEST_TIMEOUT_MS,
            event_buffer_capacity: DEFAULT_EVENT_BUFFER_CAPACITY,
        }
    }

    /// Validate the configuration.
    pub fn validate(&self) -> Result<()> {
        let url = self.url.trim();
        if url.is_empty() {
            return Err(anyhow!("AHP url is required"));
        }
        if !(url.starts_with("ws://") || url.starts_with("wss://")) {
            return Err(anyhow!(
                "AHP url must use ws:// or wss:// (got '{}')",
                crate::client::redact_url(url)
            ));
        }
        crate::client::normalize_url(url)?;
        if self.client_id.trim().is_empty() {
            return Err(anyhow!("AHP clientId must not be empty"));
        }
        if self.page_size == 0 {
            return Err(anyhow!("AHP pageSize must be greater than zero"));
        }
        if self.connect_timeout_ms == 0 || self.request_timeout_ms == 0 {
            return Err(anyhow!("AHP timeouts must be greater than zero"));
        }
        if self.event_buffer_capacity == 0 {
            return Err(anyhow!("AHP eventBufferCapacity must be greater than zero"));
        }
        Ok(())
    }

    /// Projection options derived from this configuration.
    pub fn projection_options(&self) -> ProjectionOptions {
        ProjectionOptions {
            max_turns_per_chat: self.max_turns_per_chat,
            activity_resolution_ms: self.activity_resolution_ms,
        }
    }
}

/// Error that retrying cannot fix (protocol mismatch, rejected credentials).
#[derive(Debug)]
pub struct FatalAhpError(pub String);

impl std::fmt::Display for FatalAhpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for FatalAhpError {}

/// Whether an error returned by [`AhpSession::open`] is fatal.
pub fn is_fatal(error: &anyhow::Error) -> bool {
    error.downcast_ref::<FatalAhpError>().is_some()
}

/// Whether the host reports that the requested channel no longer exists
/// (e.g. a session removed between `listSessions` and `subscribe`).
fn is_gone(error: &RequestError) -> bool {
    matches!(error, RequestError::Rpc(e) if e.code == SESSION_NOT_FOUND || e.code == NOT_FOUND)
}

/// First delay before re-subscribing a channel the host refused.
const UNAVAILABLE_INITIAL_RETRY: Duration = Duration::from_secs(5);
/// Longest delay between re-subscribe attempts for a refused channel.
const UNAVAILABLE_MAX_RETRY: Duration = Duration::from_secs(300);

/// A channel the host refused to open; it is retried with backoff.
#[derive(Debug, Clone, Copy)]
struct Unavailable {
    retry_at: Instant,
    backoff: Duration,
}

/// Outcome of subscribing one channel.
enum Subscribed {
    Ok(Vec<Scope>),
    /// The channel no longer exists; its removal notification follows.
    Gone,
    /// The host answered with an error for this channel only (for example
    /// VS Code's "Provider copilotcli is not ready to open …"). The rest of
    /// the host stays in sync; the channel is retried later.
    Refused,
}

fn protocol_versions() -> Vec<String> {
    let mut versions = vec![PROTOCOL_VERSION.to_string()];
    for v in SUPPORTED_PROTOCOL_VERSIONS {
        if !versions.iter().any(|existing| existing == v) {
            versions.push((*v).to_string());
        }
    }
    versions
}

/// A connected AHP client whose [`AhpMirror`] is kept in sync with the host.
pub struct AhpSession {
    connection: AhpConnection,
    events: ServerEvents,
    mirror: AhpMirror,
    config: AhpClientConfig,
    subscribed: HashSet<String>,
    /// Chat channels we track (subscribed or found gone), by owning session.
    chat_owner: HashMap<String, String>,
    /// Session and chat channels the host refused to open, with retry times.
    unavailable: HashMap<String, Unavailable>,
}

impl AhpSession {
    /// Connect, initialize, and load a complete snapshot: root state, the
    /// paginated session catalogue, selected session channels, and (when
    /// supported) the automation catalogue. Live events received while
    /// loading are queued; receive them with [`AhpSession::next_event`] and
    /// apply them with [`AhpSession::apply`].
    ///
    /// Any subscription failure other than "channel no longer exists" or a
    /// per-channel error from the host fails the call. A channel the host
    /// refuses to open is projected from its summary and retried later (see
    /// [`AhpSession::next_retry_at`]).
    pub async fn open(config: AhpClientConfig) -> Result<Self> {
        let delivery = EventDelivery::Bounded(config.event_buffer_capacity);
        Self::open_with(config, delivery).await
    }

    /// Like [`AhpSession::open`], but discards live events. For one-shot
    /// readers (bootstrap) that only need the loaded snapshot.
    pub async fn open_snapshot(config: AhpClientConfig) -> Result<Self> {
        Self::open_with(config, EventDelivery::Discard).await
    }

    async fn open_with(config: AhpClientConfig, delivery: EventDelivery) -> Result<Self> {
        config.validate()?;
        let (connection, events) = AhpConnection::connect(
            config.url.trim(),
            config
                .socket_path
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty()),
            config.bearer_token.as_deref(),
            !config.resource_tokens.is_empty(),
            Duration::from_millis(config.connect_timeout_ms),
            Duration::from_millis(config.request_timeout_ms),
            delivery,
        )
        .await?;
        let mut session = Self {
            connection,
            events,
            mirror: AhpMirror::with_options(config.filter.clone(), config.projection_options()),
            config,
            subscribed: HashSet::new(),
            chat_owner: HashMap::new(),
            unavailable: HashMap::new(),
        };
        session.load().await?;
        Ok(session)
    }

    async fn load(&mut self) -> Result<()> {
        let init: InitializeResult = self
            .connection
            .request(
                "initialize",
                InitializeParams {
                    channel: ROOT_RESOURCE_URI.to_string(),
                    meta: None,
                    protocol_versions: protocol_versions(),
                    client_id: self.config.client_id.clone(),
                    initial_subscriptions: Some(vec![ROOT_RESOURCE_URI.to_string()]),
                    locale: None,
                    capabilities: None,
                    client_info: Some(Implementation {
                        name: "drasi".to_string(),
                        version: Some(env!("CARGO_PKG_VERSION").to_string()),
                        title: Some("Drasi AHP source".to_string()),
                    }),
                },
            )
            .await
            .map_err(|e| match e {
                RequestError::Rpc(rpc) => anyhow::Error::new(FatalAhpError(format!(
                    "AHP host rejected initialize ({}): {}",
                    rpc.code, rpc.message
                ))),
                other => anyhow!("AHP initialize failed: {other}"),
            })?;
        info!(
            "Connected to AHP host '{}' (protocol {})",
            init.server_info
                .as_ref()
                .map_or("unknown", |i| i.name.as_str()),
            init.protocol_version
        );
        for snapshot in &init.snapshots {
            self.mirror.apply_snapshot(snapshot);
        }

        for token in &self.config.resource_tokens {
            let _: AuthenticateResult = self
                .connection
                .request(
                    "authenticate",
                    AuthenticateParams {
                        channel: ROOT_RESOURCE_URI.to_string(),
                        meta: None,
                        resource: token.resource.clone(),
                        token: token.token.clone(),
                        expires_in: None,
                        scopes: None,
                        target: None,
                        account_id: None,
                    },
                )
                .await
                .map_err(|e| match e {
                    RequestError::Rpc(rpc) => anyhow::Error::new(FatalAhpError(format!(
                        "AHP authenticate for '{}' rejected: {}",
                        token.resource, rpc.message
                    ))),
                    other => anyhow!("AHP authenticate failed: {other}"),
                })?;
        }

        if self.config.include_automations && init.automations.is_some() {
            match self.subscribe(AUTOMATIONS_URI).await {
                Ok(_) => {}
                Err(e) if is_gone(&e) => warn!("AHP automations catalogue unavailable: {e}"),
                Err(e) => return Err(anyhow!("AHP subscribe to '{AUTOMATIONS_URI}' failed: {e}")),
            }
        }

        let mut cursor: Option<String> = None;
        let mut seen_cursors = HashSet::new();
        loop {
            let page: ListSessionsResult = self
                .connection
                .request(
                    "listSessions",
                    ListSessionsParams {
                        channel: ROOT_RESOURCE_URI.to_string(),
                        meta: None,
                        limit: Some(i64::from(self.config.page_size)),
                        cursor: cursor.clone(),
                    },
                )
                .await
                .map_err(|e| anyhow!("AHP listSessions failed: {e}"))?;
            for summary in page.items {
                self.mirror.upsert_summary(summary);
            }
            match page.next_cursor {
                Some(next) if seen_cursors.insert(next.clone()) => cursor = Some(next),
                _ => break,
            }
        }

        let uris: Vec<String> = self.mirror.sessions().keys().cloned().collect();
        for uri in uris {
            self.reconcile_subscription(&uri).await?;
        }
        debug!(
            "AHP snapshot loaded: {} sessions, {} subscribed",
            self.mirror.sessions().len(),
            self.subscribed.len()
        );
        Ok(())
    }

    async fn subscribe(&mut self, uri: &str) -> std::result::Result<Vec<Scope>, RequestError> {
        let result: SubscribeResult = self
            .connection
            .request(
                "subscribe",
                SubscribeParams {
                    channel: uri.to_string(),
                    meta: None,
                    delivery: None,
                    view: None,
                    flow_control: None,
                },
            )
            .await?;
        self.subscribed.insert(uri.to_string());
        debug!("AHP subscribed to '{uri}'");
        match result.snapshot {
            Some(snapshot) => Ok(self.mirror.apply_snapshot(&snapshot)),
            None => {
                warn!("AHP subscribe to '{uri}' returned no snapshot");
                Ok(Vec::new())
            }
        }
    }

    fn unsubscribe(&mut self, uri: &str) {
        if self.subscribed.remove(uri) {
            if let Err(e) = self.connection.notify(
                "unsubscribe",
                UnsubscribeParams {
                    channel: uri.to_string(),
                },
            ) {
                debug!("AHP unsubscribe from '{uri}' failed: {e}");
            }
        }
    }

    /// Subscribe a session or chat channel, classifying failures: transport
    /// errors (closed, timeout, codec) are returned so the caller reconnects;
    /// a per-channel host error marks the channel unavailable for retry.
    async fn subscribe_channel(&mut self, uri: &str) -> Result<Subscribed> {
        if self
            .unavailable
            .get(uri)
            .is_some_and(|u| u.retry_at > Instant::now())
        {
            return Ok(Subscribed::Refused);
        }
        match self.subscribe(uri).await {
            Ok(scopes) => {
                if self.unavailable.remove(uri).is_some() {
                    info!("AHP channel '{uri}' is available again");
                }
                Ok(Subscribed::Ok(scopes))
            }
            Err(e) if is_gone(&e) => {
                self.unavailable.remove(uri);
                debug!("AHP channel '{uri}' is gone: {e}");
                Ok(Subscribed::Gone)
            }
            Err(RequestError::Rpc(e)) => {
                let backoff = match self.unavailable.get(uri) {
                    Some(u) => (u.backoff * 2).min(UNAVAILABLE_MAX_RETRY),
                    None => {
                        warn!(
                            "AHP host refused to open '{uri}' ({}: {}); continuing without it and retrying later",
                            e.code, e.message
                        );
                        UNAVAILABLE_INITIAL_RETRY
                    }
                };
                self.unavailable.insert(
                    uri.to_string(),
                    Unavailable {
                        retry_at: Instant::now() + backoff,
                        backoff,
                    },
                );
                Ok(Subscribed::Refused)
            }
            Err(e) => Err(anyhow!("AHP subscribe to '{uri}' failed: {e}")),
        }
    }

    /// When the next refused channel is due for a retry, if any.
    pub fn next_retry_at(&self) -> Option<Instant> {
        self.unavailable.values().map(|u| u.retry_at).min()
    }

    /// Retry every refused channel whose retry time has passed. Like
    /// [`AhpSession::apply`], this issues requests and is NOT
    /// cancellation-safe; an error means the caller must reconnect.
    pub async fn retry_unavailable(&mut self) -> Result<Vec<Scope>> {
        let now = Instant::now();
        let due: Vec<String> = self
            .unavailable
            .iter()
            .filter(|(_, u)| u.retry_at <= now)
            .map(|(uri, _)| uri.clone())
            .collect();
        let mut scopes = Vec::new();
        let mut sessions = HashSet::new();
        for uri in due {
            let session = if self.mirror.sessions().contains_key(&uri) {
                Some(uri.clone())
            } else {
                self.unavailable_chat_owner(&uri)
            };
            match session {
                Some(session) => {
                    sessions.insert(session);
                }
                // Neither a known session nor a chat any session still lists.
                None => {
                    self.unavailable.remove(&uri);
                }
            }
        }
        for session in sessions {
            scopes.extend(self.reconcile_subscription(&session).await?);
        }
        Ok(scopes)
    }

    /// The session that lists `chat`, for a refused chat channel.
    fn unavailable_chat_owner(&self, chat: &str) -> Option<String> {
        self.mirror
            .sessions()
            .keys()
            .find(|session| {
                self.mirror
                    .session_chat_uris(session)
                    .iter()
                    .any(|c| c == chat)
            })
            .cloned()
    }

    /// Subscribe to or unsubscribe from a session channel (and its chats) so
    /// the set of subscriptions tracks the filter. A channel that no longer
    /// exists is skipped (its removal notification follows), and one the
    /// host refuses is retried later; any other subscription failure is
    /// returned so the caller can reconnect and resynchronise. Returns the
    /// scopes whose projection may have changed.
    async fn reconcile_subscription(&mut self, uri: &str) -> Result<Vec<Scope>> {
        let want = self.config.subscribe_sessions && self.mirror.is_session_included(uri);
        let have = self.subscribed.contains(uri);
        let mut scopes = Vec::new();
        if want && !have {
            if let Subscribed::Ok(s) = self.subscribe_channel(uri).await? {
                scopes.extend(s);
            }
        } else if !want && have {
            self.unsubscribe(uri);
            scopes.extend(self.mirror.clear_session_state(uri));
        }
        if !want {
            self.unavailable.remove(uri);
        }
        scopes.extend(self.reconcile_chats(uri).await?);
        Ok(scopes)
    }

    /// Track the chats listed in a subscribed session's state: subscribe to
    /// new ones and drop the ones that went away.
    async fn reconcile_chats(&mut self, session: &str) -> Result<Vec<Scope>> {
        let wanted: Vec<String> = if self.config.subscribe_sessions
            && self.config.subscribe_chats
            && self.subscribed.contains(session)
            && self.mirror.is_session_included(session)
        {
            self.mirror.session_chat_uris(session)
        } else {
            Vec::new()
        };
        let mut scopes = Vec::new();
        let stale: Vec<String> = self
            .chat_owner
            .iter()
            .filter(|(chat, owner)| *owner == session && !wanted.contains(chat))
            .map(|(chat, _)| chat.clone())
            .collect();
        for chat in stale {
            self.chat_owner.remove(&chat);
            self.unavailable.remove(&chat);
            self.unsubscribe(&chat);
            scopes.extend(self.mirror.remove_chat(&chat));
        }
        for chat in wanted {
            if self.chat_owner.contains_key(&chat) {
                continue;
            }
            match self.subscribe_channel(&chat).await? {
                Subscribed::Ok(s) => {
                    self.chat_owner.insert(chat.clone(), session.to_string());
                    scopes.extend(s);
                }
                // Stays tracked so it is not retried until the session drops it.
                Subscribed::Gone => {
                    self.chat_owner.insert(chat.clone(), session.to_string());
                }
                // Untracked, so the next reconciliation retries it once due.
                Subscribed::Refused => {}
            }
        }
        Ok(scopes)
    }

    /// Unsubscribe from a removed session and every chat it owned.
    fn forget_session(&mut self, uri: &str) -> Vec<Scope> {
        self.unsubscribe(uri);
        let chats: Vec<String> = self
            .chat_owner
            .iter()
            .filter(|(_, owner)| *owner == uri)
            .map(|(chat, _)| chat.clone())
            .collect();
        for chat in chats {
            self.chat_owner.remove(&chat);
            self.unsubscribe(&chat);
        }
        let refused_chats = self.mirror.session_chat_uris(uri);
        self.unavailable
            .retain(|channel, _| channel != uri && !refused_chats.contains(channel));
        self.mirror.remove_session(uri)
    }
    /// The mirrored state.
    pub fn mirror(&self) -> &AhpMirror {
        &self.mirror
    }

    /// Channels currently subscribed (excluding the root channel).
    pub fn subscriptions(&self) -> &HashSet<String> {
        &self.subscribed
    }

    /// Wait for the next server event without applying it. Cancellation-safe:
    /// dropping the future never loses an event. Returns
    /// [`ServerEvent::Closed`] once the connection is gone.
    pub async fn next_event(&mut self) -> ServerEvent {
        self.events.recv().await
    }

    /// Apply an event from [`AhpSession::next_event`] to the mirror and
    /// return the scopes whose projection may have changed. This may issue
    /// requests (channel subscriptions) and is NOT cancellation-safe: run it
    /// to completion, or discard the session if it is cancelled. Returns an
    /// error when the connection is closed or a subscription fails; the
    /// caller must then reconnect and resynchronise.
    pub async fn apply(&mut self, event: ServerEvent) -> Result<Vec<Scope>> {
        let mut scopes = Vec::new();
        match event {
            ServerEvent::Action(envelope) => {
                let applied = self.mirror.apply_action(&envelope);
                if !applied.is_empty() && envelope.channel.starts_with("ahp-session:") {
                    scopes.extend(self.reconcile_subscription(&envelope.channel).await?);
                }
                scopes.extend(applied);
            }
            ServerEvent::SessionAdded(params) => {
                let scope = self.mirror.upsert_summary(params.summary);
                if let Scope::Session(uri) = &scope {
                    let uri = uri.clone();
                    scopes.extend(self.reconcile_subscription(&uri).await?);
                }
                scopes.push(scope);
            }
            ServerEvent::SessionRemoved(params) => {
                scopes.extend(self.forget_session(&params.session));
            }
            ServerEvent::SessionSummaryChanged(params) => {
                if let Some(scope) = self.mirror.merge_summary(&params.session, &params.changes) {
                    scopes.extend(self.reconcile_subscription(&params.session).await?);
                    scopes.push(scope);
                }
            }
            ServerEvent::AuthRequired(params) => {
                warn!(
                    "AHP host requires authentication on '{}'; configure resourceTokens",
                    params.channel
                );
            }
            ServerEvent::Closed(reason) => return Err(anyhow!("AHP connection lost: {reason}")),
        }
        Ok(scopes)
    }
    /// Liveness check using the protocol-level `ping`.
    pub async fn ping(&self) -> Result<()> {
        #[derive(Serialize)]
        struct PingParams {
            channel: &'static str,
        }
        self.connection
            .request::<_, serde_json::Value>(
                "ping",
                PingParams {
                    channel: ROOT_RESOURCE_URI,
                },
            )
            .await
            .map(|_| ())
            .map_err(|e| anyhow!("AHP ping failed: {e}"))
    }

    /// Close the connection gracefully.
    pub fn close(&self) {
        self.connection.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_rejects_bad_urls() {
        assert!(AhpClientConfig::new("ws://localhost:1").validate().is_ok());
        assert!(AhpClientConfig::new("wss://host/ahp").validate().is_ok());
        assert!(AhpClientConfig::new("").validate().is_err());
        assert!(AhpClientConfig::new("http://host").validate().is_err());
        let mut config = AhpClientConfig::new("ws://h");
        config.page_size = 0;
        assert!(config.validate().is_err());
    }

    #[test]
    fn offers_current_and_supported_versions() {
        let versions = protocol_versions();
        assert_eq!(versions[0], PROTOCOL_VERSION);
        for v in SUPPORTED_PROTOCOL_VERSIONS {
            assert!(versions.iter().any(|x| x == v));
        }
    }
}
