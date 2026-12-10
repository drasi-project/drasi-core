#![allow(unexpected_cfgs)]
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

//! Agent Host Protocol (AHP) source plugin for Drasi.
//!
//! Connects to an [AHP](https://github.com/microsoft/agent-host-protocol)
//! host over WebSocket and turns its full state — agents, sessions, chats and
//! sub-agents, turns, tool calls, token usage, pending messages, background
//! work, input requests, terminals, customizations, attached clients, and
//! automations — into a live Drasi graph, so continuous queries can react to
//! things like "a session is waiting for my input" or "an agent has been
//! silent mid-turn for two minutes".
//!
//! # Configuration
//!
//! The source is configured via [`AhpSourceConfig`]:
//!
//! - `url`: WebSocket URL of the AHP host (`ws://` or `wss://`)
//! - `bearerToken`: (Optional) sent as `Authorization: Bearer` on connect
//! - `clientId`: (Optional) `initialize` client ID, default `drasi-<source id>`
//! - `resourceTokens`: (Optional) tokens pushed with the AHP `authenticate` command
//! - `providers`: (Optional) only include sessions of these agent providers
//! - `includeArchived`: include archived sessions (default `true`)
//! - `subscribeSessions`: subscribe to session channels for chats and input
//!   requests (default `true`)
//! - `subscribeChats`: also subscribe to every chat channel for turns, tool
//!   calls, token usage, sub-agents, and pending messages (default `true`)
//! - `maxTurnsPerChat`: newest completed turns projected per chat (default 50)
//! - `activityResolutionMs`: throttle for `Chat.lastActivityAt` (default 10000)
//! - `includeAutomations`: mirror the automation catalogue (default `true`)
//! - timeouts, keepalive, and reconnect backoff settings
//!
//! # Data format
//!
//! The graph schema (labels, IDs, properties) is defined in
//! [`drasi_ahp_common::model`] and documented in the crate README:
//!
//! ```text
//! (:Session)-[:USES_AGENT]->(:Agent)
//! (:Session)-[:HAS_CHAT]->(:Chat)
//! (:Session)-[:NEEDS_INPUT]->(:InputRequest)-[:IN_CHAT]->(:Chat)
//! (:Session)-[:HAS_CUSTOMIZATION]->(:Customization)
//! (:Session)-[:HAS_CLIENT]->(:ActiveClient)
//! (:Session)-[:HAS_TERMINAL]->(:Terminal)
//! (:Chat)-[:HAS_TURN]->(:Turn)-[:CALLED_TOOL]->(:ToolCall)
//! (:Chat)-[:HAS_PENDING]->(:PendingMessage)
//! (:Chat)-[:HAS_BACKGROUND_WORK]->(:BackgroundWork)
//! (:Chat)-[:SUBAGENT_OF|FORKED_FROM|SIDE_CHAT_OF]->(:Chat)
//! (:Chat)-[:SPAWNED_BY]->(:ToolCall)
//! (:Automation)-[:HAS_RUN]->(:AutomationRun)-[:CREATED_SESSION]->(:Session)
//! ```
//!
//! # Example
//!
//! ```rust,no_run
//! use drasi_source_ahp::AhpSource;
//!
//! # fn main() -> anyhow::Result<()> {
//! let source = AhpSource::builder("agents")
//!     .with_url("ws://localhost:4321")
//!     .with_providers(vec!["copilot".to_string()])
//!     .build()?;
//! # Ok(())
//! # }
//! ```

pub mod config;
pub mod descriptor;
mod stream;

pub use config::AhpSourceConfig;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use drasi_ahp_common::client::redact_url;
use drasi_ahp_common::model::now_ms;
use drasi_ahp_common::{labels, relations, GraphProjection, ResourceToken};
use drasi_lib::bootstrap::{BootstrapContext, BootstrapResult};
use drasi_lib::channels::*;
use drasi_lib::schema::{NodeSchema, RelationSchema, SourceSchema};
use drasi_lib::sources::base::{SourceBase, SourceBaseParams};
use drasi_lib::Source;
use tracing::Instrument;

/// Drasi source that mirrors an AHP host into a graph.
///
/// The source keeps one WebSocket connection open, applies every AHP
/// `action` with the official reducers, and emits the resulting graph diff.
/// It is volatile (no replay): after a reconnect it re-reads full snapshots
/// and emits the difference against the last emitted graph.
pub struct AhpSource {
    /// Shared source plumbing (dispatch, status, lifecycle).
    base: SourceBase,
    /// Resolved configuration.
    config: AhpSourceConfig,
    /// Serialises lifecycle transitions. Holds the start generation, bumped by
    /// every `start()` and `stop()` so a startup that is superseded while
    /// waiting for its initial sync never publishes `Running`.
    lifecycle: tokio::sync::Mutex<u64>,
    /// Graph last emitted to subscribers; bootstrap snapshots are served from
    /// it under the same lock the streaming task holds while dispatching.
    projection: Arc<tokio::sync::Mutex<GraphProjection>>,
}

impl AhpSource {
    /// Start building an AHP source.
    pub fn builder(id: impl Into<String>) -> AhpSourceBuilder {
        AhpSourceBuilder::new(id)
    }

    /// Mutable access to the base, used by the plugin descriptor.
    pub fn base_mut(&mut self) -> &mut SourceBase {
        &mut self.base
    }

    /// The resolved configuration.
    pub fn config(&self) -> &AhpSourceConfig {
        &self.config
    }
}

#[async_trait]
impl Source for AhpSource {
    fn id(&self) -> &str {
        &self.base.id
    }

    fn type_name(&self) -> &str {
        "ahp"
    }

    fn properties(&self) -> HashMap<String, serde_json::Value> {
        self.base.properties_or_serialize(&self.config)
    }

    fn auto_start(&self) -> bool {
        self.base.get_auto_start()
    }

    fn supports_replay(&self) -> bool {
        false
    }

    fn describe_schema(&self) -> Option<SourceSchema> {
        let rel = |label: &str, from: &str, to: &str| RelationSchema {
            label: label.to_string(),
            from: Some(from.to_string()),
            to: Some(to.to_string()),
            properties: Vec::new(),
        };
        Some(SourceSchema {
            nodes: [
                labels::AGENT,
                labels::SESSION,
                labels::CHAT,
                labels::INPUT_REQUEST,
                labels::AUTOMATION,
                labels::AUTOMATION_RUN,
                labels::TURN,
                labels::TOOL_CALL,
                labels::PENDING_MESSAGE,
                labels::BACKGROUND_WORK,
                labels::TERMINAL,
                labels::CUSTOMIZATION,
                labels::ACTIVE_CLIENT,
            ]
            .into_iter()
            .map(NodeSchema::new)
            .collect(),
            relations: vec![
                rel(relations::USES_AGENT, labels::SESSION, labels::AGENT),
                rel(relations::HAS_CHAT, labels::SESSION, labels::CHAT),
                rel(
                    relations::NEEDS_INPUT,
                    labels::SESSION,
                    labels::INPUT_REQUEST,
                ),
                rel(relations::IN_CHAT, labels::INPUT_REQUEST, labels::CHAT),
                rel(
                    relations::HAS_RUN,
                    labels::AUTOMATION,
                    labels::AUTOMATION_RUN,
                ),
                rel(
                    relations::CREATED_SESSION,
                    labels::AUTOMATION_RUN,
                    labels::SESSION,
                ),
                rel(relations::HAS_TURN, labels::CHAT, labels::TURN),
                rel(relations::CALLED_TOOL, labels::TURN, labels::TOOL_CALL),
                rel(
                    relations::HAS_PENDING,
                    labels::CHAT,
                    labels::PENDING_MESSAGE,
                ),
                rel(
                    relations::HAS_BACKGROUND_WORK,
                    labels::CHAT,
                    labels::BACKGROUND_WORK,
                ),
                rel(relations::SPAWNED_BY, labels::CHAT, labels::TOOL_CALL),
                rel(relations::SUBAGENT_OF, labels::CHAT, labels::CHAT),
                rel(relations::FORKED_FROM, labels::CHAT, labels::CHAT),
                rel(relations::SIDE_CHAT_OF, labels::CHAT, labels::CHAT),
                rel(relations::HAS_TERMINAL, labels::SESSION, labels::TERMINAL),
                rel(
                    relations::HAS_CUSTOMIZATION,
                    labels::SESSION,
                    labels::CUSTOMIZATION,
                ),
                rel(
                    relations::HAS_CLIENT,
                    labels::SESSION,
                    labels::ACTIVE_CLIENT,
                ),
            ],
        })
    }

    async fn start(&self) -> Result<()> {
        self.config.validate()?;
        let source_id = self.base.id.clone();
        let (generation, mut ready_rx) = {
            let mut generation = self.lifecycle.lock().await;
            match self.base.get_status().await {
                ComponentStatus::Running => return Ok(()),
                // A previous start was cancelled while waiting for its initial
                // sync; release its task before starting again.
                ComponentStatus::Starting => self.base.stop_common().await?,
                _ => {}
            }
            *generation += 1;
            self.base
                .set_status(
                    ComponentStatus::Starting,
                    Some("Starting AHP source".to_string()),
                )
                .await;

            let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
            self.base.set_shutdown_tx(shutdown_tx).await;
            let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<Result<(), String>>();

            let client_config = self.config.client_config(&source_id);
            let timing = stream::StreamTiming {
                keepalive: (self.config.keepalive_interval_ms > 0)
                    .then(|| Duration::from_millis(self.config.keepalive_interval_ms)),
                reconnect_initial: Duration::from_millis(self.config.reconnect_initial_delay_ms),
                reconnect_max: Duration::from_millis(self.config.reconnect_max_delay_ms),
            };
            let instance_id = self
                .base
                .context()
                .await
                .map(|c| c.instance_id)
                .unwrap_or_default();
            let span = tracing::info_span!(
                "ahp_source_task",
                instance_id = %instance_id,
                component_id = %source_id,
                component_type = "source"
            );
            let task = tokio::spawn(
                stream::run(
                    self.base.clone_shared(),
                    source_id.clone(),
                    client_config,
                    timing,
                    shutdown_rx,
                    ready_tx,
                    self.projection.clone(),
                )
                .instrument(span),
            );
            self.base.set_task_handle(task).await;
            (*generation, ready_rx)
        };

        // Wait for the initial sync so queries started next get the existing
        // graph in their bootstrap and connection errors surface here. This is
        // not needed for correctness (see `subscribe`). The lifecycle lock is
        // not held here, so stop() can interrupt.
        let wait = Duration::from_millis(self.config.startup_sync_timeout_ms);
        let outcome = match tokio::time::timeout(wait, &mut ready_rx).await {
            Ok(result) => Ok(result),
            Err(elapsed) => {
                // Pick up a result that raced the timeout (e.g. a fatal error).
                ready_rx.close();
                ready_rx.try_recv().map(Ok).map_err(|_| elapsed)
            }
        };

        let current = self.lifecycle.lock().await;
        if *current != generation {
            log::info!("AHP source '{source_id}' was stopped during startup");
            return Ok(());
        }
        match outcome {
            Ok(Ok(Ok(()))) => {}
            Ok(Ok(Err(fatal))) => {
                return Err(anyhow::anyhow!(
                    "AHP source '{source_id}' failed to start: {fatal}"
                ));
            }
            Ok(Err(_)) => {
                self.base
                    .set_status(
                        ComponentStatus::Error,
                        Some("Streaming task exited during startup".to_string()),
                    )
                    .await;
                return Err(anyhow::anyhow!(
                    "AHP source '{source_id}' streaming task exited during startup"
                ));
            }
            Err(_) if wait.is_zero() => {}
            Err(_) => log::warn!(
                "AHP source '{source_id}' has not synchronised with {} after {wait:?}; \
                 continuing in the background (queries receive the initial data as inserts \
                 once it synchronises)",
                redact_url(&self.config.url)
            ),
        }
        self.base
            .set_status(
                ComponentStatus::Running,
                Some(format!(
                    "Streaming from AHP host {}",
                    redact_url(&self.config.url)
                )),
            )
            .await;
        Ok(())
    }

    async fn stop(&self) -> Result<()> {
        let mut generation = self.lifecycle.lock().await;
        // Invalidate any startup still waiting for its initial sync.
        *generation += 1;
        match self.base.get_status().await {
            ComponentStatus::Running | ComponentStatus::Error | ComponentStatus::Starting => {}
            _ => return Ok(()),
        }
        self.base
            .set_status(
                ComponentStatus::Stopping,
                Some("Stopping AHP source".to_string()),
            )
            .await;
        self.base.stop_common().await
    }

    async fn status(&self) -> ComponentStatus {
        self.base.get_status().await
    }

    /// Registers the query and, when it requests bootstrap, serves the
    /// snapshot from the source's own projection. Holding the projection lock
    /// across snapshot and receiver registration makes the hand-off exact:
    /// a change is either in the snapshot or delivered on the stream, never
    /// both and never neither. If the source has not synchronised yet the
    /// snapshot is empty and the initial sync arrives as stream inserts.
    async fn subscribe(
        &self,
        settings: drasi_lib::config::SourceSubscriptionSettings,
    ) -> Result<SubscriptionResponse> {
        // Keep sequences monotonic for a resuming query: its next event must be
        // above the checkpointed sequence it reports.
        if let Some(resume_sequence) = settings.resume_sequence {
            self.base.set_next_sequence(resume_sequence);
        }
        let bootstrap = settings.enable_bootstrap && settings.resume_from.is_none();
        let (receiver, snapshot) = {
            let projection = self.projection.lock().await;
            let snapshot = bootstrap.then(|| {
                let nodes: Vec<String> = settings.nodes.iter().cloned().collect();
                let relations: Vec<String> = settings.relations.iter().cloned().collect();
                let mut elements: Vec<_> = projection
                    .elements()
                    .filter(|e| e.matches_labels(&nodes, &relations))
                    .cloned()
                    .collect();
                // Nodes before relations so relation endpoints already exist.
                elements.sort_by_key(|e| e.is_relation());
                elements
            });
            let receiver = self.base.create_streaming_receiver().await?;
            (receiver, snapshot)
        };
        log::info!(
            "Query '{}' subscribed to AHP source '{}' (bootstrap: {})",
            settings.query_id,
            self.base.id,
            snapshot
                .as_ref()
                .map_or_else(|| "none".to_string(), |s| format!("{} elements", s.len()))
        );

        let (bootstrap_receiver, bootstrap_result_receiver) = match snapshot {
            Some(elements) => {
                let context =
                    BootstrapContext::new_minimal(self.base.id.clone(), self.base.id.clone());
                let (tx, rx) = tokio::sync::mpsc::channel(elements.len().max(1));
                let effective_from = now_ms();
                for element in &elements {
                    tx.try_send(BootstrapEvent {
                        source_id: self.base.id.clone(),
                        change: element.to_insert(&self.base.id, effective_from),
                        timestamp: chrono::Utc::now(),
                        sequence: context.next_sequence(),
                    })
                    .map_err(|e| anyhow::anyhow!("failed to queue AHP bootstrap event: {e}"))?;
                }
                let (result_tx, result_rx) = tokio::sync::oneshot::channel();
                let _ = result_tx.send(Ok(BootstrapResult {
                    event_count: elements.len(),
                    source_position: None,
                }));
                (Some(rx), Some(result_rx))
            }
            None => (None, None),
        };

        let position_handle = if settings.request_position_handle {
            Some(self.base.create_position_handle(&settings.query_id).await)
        } else {
            None
        };

        Ok(SubscriptionResponse {
            query_id: settings.query_id.clone(),
            source_id: self.base.id.clone(),
            receiver,
            bootstrap_receiver,
            position_handle,
            bootstrap_result_receiver,
        })
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    async fn deprovision(&self) -> Result<()> {
        self.base.deprovision_common().await
    }

    async fn initialize(&self, context: drasi_lib::context::SourceRuntimeContext) {
        self.base.initialize(context).await;
    }

    /// The AHP source serves bootstrap from its own synchronised state (see
    /// [`Source::subscribe`]); an external provider reads a separate snapshot
    /// that cannot be aligned with the stream, so it is ignored.
    async fn set_bootstrap_provider(
        &self,
        _provider: Box<dyn drasi_lib::bootstrap::BootstrapProvider + 'static>,
    ) {
        log::warn!(
            "AHP source '{}' serves bootstrap from its own synchronised state; \
             ignoring the configured bootstrap provider",
            self.base.id
        );
    }
}

/// Builder for [`AhpSource`].
pub struct AhpSourceBuilder {
    id: String,
    config: AhpSourceConfig,
    dispatch_mode: Option<DispatchMode>,
    dispatch_buffer_capacity: Option<usize>,
    auto_start: bool,
}

impl AhpSourceBuilder {
    /// Create a builder with default configuration.
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            config: AhpSourceConfig::default(),
            dispatch_mode: None,
            dispatch_buffer_capacity: None,
            auto_start: true,
        }
    }

    /// Replace the whole configuration.
    pub fn with_config(mut self, config: AhpSourceConfig) -> Self {
        self.config = config;
        self
    }

    /// AHP host WebSocket URL.
    pub fn with_url(mut self, url: impl Into<String>) -> Self {
        self.config.url = url.into();
        self
    }

    /// Bearer token for the WebSocket upgrade request.
    pub fn with_bearer_token(mut self, token: impl Into<String>) -> Self {
        self.config.bearer_token = Some(token.into());
        self
    }

    /// Connect over a local socket (Unix domain socket or Windows named pipe)
    /// instead of TCP; the URL still supplies the request path and query.
    pub fn with_socket_path(mut self, path: impl Into<String>) -> Self {
        self.config.socket_path = Some(path.into());
        self
    }

    /// Client ID sent in `initialize`.
    pub fn with_client_id(mut self, client_id: impl Into<String>) -> Self {
        self.config.client_id = Some(client_id.into());
        self
    }

    /// Add a token pushed with the AHP `authenticate` command.
    pub fn with_resource_token(
        mut self,
        resource: impl Into<String>,
        token: impl Into<String>,
    ) -> Self {
        self.config.resource_tokens.push(ResourceToken {
            resource: resource.into(),
            token: token.into(),
        });
        self
    }

    /// Restrict sessions to these agent providers.
    pub fn with_providers(mut self, providers: Vec<String>) -> Self {
        self.config.providers = providers;
        self
    }

    /// Include or exclude archived sessions.
    pub fn with_include_archived(mut self, include: bool) -> Self {
        self.config.include_archived = include;
        self
    }

    /// Subscribe to session channels for chats and input requests.
    pub fn with_subscribe_sessions(mut self, subscribe: bool) -> Self {
        self.config.subscribe_sessions = subscribe;
        self
    }

    /// Subscribe to every chat of each subscribed session (turns, tool calls,
    /// token usage, sub-agents, pending messages).
    pub fn with_subscribe_chats(mut self, subscribe: bool) -> Self {
        self.config.subscribe_chats = subscribe;
        self
    }

    /// Project only the newest `max` completed turns of each chat.
    pub fn with_max_turns_per_chat(mut self, max: usize) -> Self {
        self.config.max_turns_per_chat = max;
        self
    }

    /// Minimum interval between `Chat.lastActivityAt` advances.
    pub fn with_activity_resolution(mut self, resolution: Duration) -> Self {
        self.config.activity_resolution_ms =
            u64::try_from(resolution.as_millis()).unwrap_or(u64::MAX);
        self
    }

    /// Mirror the automation catalogue.
    pub fn with_include_automations(mut self, include: bool) -> Self {
        self.config.include_automations = include;
        self
    }

    /// Keepalive ping interval; `Duration::ZERO` disables it.
    pub fn with_keepalive_interval(mut self, interval: Duration) -> Self {
        self.config.keepalive_interval_ms = u64::try_from(interval.as_millis()).unwrap_or(u64::MAX);
        self
    }

    /// Reconnect backoff bounds.
    pub fn with_reconnect_delay(mut self, initial: Duration, max: Duration) -> Self {
        self.config.reconnect_initial_delay_ms =
            u64::try_from(initial.as_millis()).unwrap_or(u64::MAX);
        self.config.reconnect_max_delay_ms = u64::try_from(max.as_millis()).unwrap_or(u64::MAX);
        self
    }

    /// Maximum buffered AHP events before reconnecting to resynchronise.
    pub fn with_event_buffer_capacity(mut self, capacity: usize) -> Self {
        self.config.event_buffer_capacity = capacity;
        self
    }

    /// How long `start()` waits for the initial snapshot.
    pub fn with_startup_sync_timeout(mut self, timeout: Duration) -> Self {
        self.config.startup_sync_timeout_ms =
            u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
        self
    }

    /// Dispatch mode (Channel by default).
    pub fn with_dispatch_mode(mut self, mode: DispatchMode) -> Self {
        self.dispatch_mode = Some(mode);
        self
    }

    /// Dispatch buffer capacity.
    pub fn with_dispatch_buffer_capacity(mut self, capacity: usize) -> Self {
        self.dispatch_buffer_capacity = Some(capacity);
        self
    }

    /// Whether DrasiLib starts the source automatically.
    pub fn with_auto_start(mut self, auto_start: bool) -> Self {
        self.auto_start = auto_start;
        self
    }

    /// Validate and build the source.
    pub fn build(self) -> Result<AhpSource> {
        self.config.validate()?;
        let mut params = SourceBaseParams::new(&self.id).with_auto_start(self.auto_start);
        if let Some(mode) = self.dispatch_mode {
            params = params.with_dispatch_mode(mode);
        }
        if let Some(capacity) = self.dispatch_buffer_capacity {
            params = params.with_dispatch_buffer_capacity(capacity);
        }
        Ok(AhpSource {
            base: SourceBase::new(params)?,
            config: self.config,
            lifecycle: tokio::sync::Mutex::new(0),
            projection: Arc::new(tokio::sync::Mutex::new(GraphProjection::new())),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builder_applies_settings() {
        let source = AhpSource::builder("agents")
            .with_url("ws://example:1234")
            .with_bearer_token("secret")
            .with_providers(vec!["copilot".into()])
            .with_include_archived(false)
            .with_resource_token("https://api", "tok")
            .with_subscribe_chats(false)
            .with_max_turns_per_chat(3)
            .with_activity_resolution(Duration::from_secs(2))
            .build()
            .expect("valid");
        assert_eq!(source.id(), "agents");
        assert_eq!(source.type_name(), "ahp");
        assert!(!source.supports_replay());
        let props = source.properties();
        assert_eq!(props["url"], serde_json::json!("ws://example:1234"));
        // properties() is the persistence hook and must include secrets.
        assert_eq!(props["bearerToken"], serde_json::json!("secret"));
        assert_eq!(props["includeArchived"], serde_json::json!(false));
        assert_eq!(props["subscribeChats"], serde_json::json!(false));
        assert_eq!(props["maxTurnsPerChat"], serde_json::json!(3));
        assert_eq!(props["activityResolutionMs"], serde_json::json!(2000));
        assert_eq!(source.config().resource_tokens.len(), 1);
    }

    #[test]
    fn builder_rejects_invalid_url() {
        assert!(AhpSource::builder("x")
            .with_url("not a url")
            .build()
            .is_err());
    }

    #[test]
    fn schema_lists_labels() {
        let source = AhpSource::builder("a").build().expect("valid");
        let schema = source.describe_schema().expect("schema");
        assert_eq!(schema.nodes.len(), 13);
        assert_eq!(schema.relations.len(), 17);
    }
}

/// Dynamic plugin entry point.
#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(
    plugin_id = "ahp-source",
    core_version = env!("CARGO_PKG_VERSION"),
    lib_version = env!("CARGO_PKG_VERSION"),
    plugin_version = env!("CARGO_PKG_VERSION"),
    source_descriptors = [descriptor::AhpSourceDescriptor],
    reaction_descriptors = [],
    bootstrap_descriptors = [],
);
