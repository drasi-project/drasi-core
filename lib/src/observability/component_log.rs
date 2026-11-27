// Copyright 2025 The Drasi Authors.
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

//! Component logging infrastructure for live log streaming.
//!
//! This module provides the storage and broadcast infrastructure for component logs.
//! Logs are captured by the tracing layer (`ComponentLogLayer`) and routed to
//! per-component streams that can be subscribed to by clients.
//!
//! # Architecture
//!
//! - `ComponentLogRegistry`: Central registry that manages log channels and history
//! - `LogMessage`: Structured log message with timestamp, level, and metadata
//! - `LogLevel`: Log severity levels (Trace, Debug, Info, Warn, Error)
//!
//! # Usage
//!
//! Log capture is automatic when code runs within a tracing span that has
//! `component_id` and `component_type` attributes:
//!
//! ```no_run
//! use tracing::Instrument;
//!
//! # async fn example(source_id: &str) {
//! let span = tracing::info_span!(
//!     "source",
//!     component_id = %source_id,
//!     component_type = "source"
//! );
//!
//! async {
//!     // Both of these are captured:
//!     tracing::info!("Starting source");
//!     log::info!("Also captured via tracing-log bridge");
//! }.instrument(span).await;
//! # }
//! ```
//!
//! Subscribers can stream logs from a component:
//!
//! ```no_run
//! # use drasi_lib::DrasiLib;
//! # async fn example(core: &DrasiLib) -> anyhow::Result<()> {
//! let (history, mut receiver) = core.subscribe_source_logs_by_name(&drasi_lib::ComponentName::try_new("my-source")?).await?;
//! while let Ok(log) = receiver.recv().await {
//!     println!("[{}] {}: {}", log.level, log.component_id, log.message);
//! }
//! # Ok(())
//! # }
//! ```

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, RwLock};

use crate::component_events::ComponentType;
use crate::computation::v1::{ComponentRole, ComponentSemanticKind};
use crate::ComponentId;

/// Component categories in logs, including native processing roles.
///
/// Lifecycle events keep their separate [`ComponentType`] contract. The first
/// five variants retain the existing log categories' serialized identities.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename = "ComponentType")]
pub enum ComponentLogType {
    Source,
    Query,
    Reaction,
    BootstrapProvider,
    IdentityProvider,
    Transformer,
    Sink,
    Service,
}

impl ComponentLogType {
    /// Canonical spelling used by tracing spans and scoped log keys.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::Query => "query",
            Self::Reaction => "reaction",
            Self::BootstrapProvider => "bootstrap_provider",
            Self::IdentityProvider => "identity_provider",
            Self::Transformer => "transformer",
            Self::Sink => "sink",
            Self::Service => "service",
        }
    }

    /// Parse a span or log-key category; unknown categories are not component logs.
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "source" => Some(Self::Source),
            "query" => Some(Self::Query),
            "reaction" => Some(Self::Reaction),
            "bootstrap_provider" => Some(Self::BootstrapProvider),
            "identity_provider" => Some(Self::IdentityProvider),
            "transformer" => Some(Self::Transformer),
            "sink" => Some(Self::Sink),
            "service" => Some(Self::Service),
            _ => None,
        }
    }

    pub(crate) fn for_component(
        role: ComponentRole,
        semantic_kind: Option<ComponentSemanticKind>,
    ) -> Self {
        // Ordinary API adapters execute as services, and continuous queries as
        // transformers, but both keep their public category.
        match (role, semantic_kind) {
            (ComponentRole::Transformer, Some(ComponentSemanticKind::Query)) => Self::Query,
            (ComponentRole::Service, Some(ComponentSemanticKind::Source)) => Self::Source,
            (ComponentRole::Service, Some(ComponentSemanticKind::Query)) => Self::Query,
            (ComponentRole::Service, Some(ComponentSemanticKind::Reaction)) => Self::Reaction,
            _ => role.into(),
        }
    }

    pub(crate) fn legacy_category(&self) -> Self {
        match self {
            Self::Transformer | Self::Service => Self::Query,
            Self::Sink => Self::Reaction,
            _ => self.clone(),
        }
    }
}

impl From<ComponentType> for ComponentLogType {
    fn from(value: ComponentType) -> Self {
        match value {
            ComponentType::Source => Self::Source,
            ComponentType::Query => Self::Query,
            ComponentType::Reaction => Self::Reaction,
            ComponentType::BootstrapProvider => Self::BootstrapProvider,
            ComponentType::IdentityProvider => Self::IdentityProvider,
        }
    }
}

impl From<ComponentRole> for ComponentLogType {
    fn from(value: ComponentRole) -> Self {
        match value {
            ComponentRole::Source => Self::Source,
            ComponentRole::Transformer => Self::Transformer,
            ComponentRole::Sink => Self::Sink,
            ComponentRole::Service => Self::Service,
            ComponentRole::BootstrapProvider => Self::BootstrapProvider,
        }
    }
}

/// Default maximum number of log messages to retain per component.
pub const DEFAULT_MAX_LOGS_PER_COMPONENT: usize = 100;

/// Composite key for identifying a component's log channel.
///
/// This ensures logs from different DrasiLib instances with the same component ID
/// are kept separate.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ComponentLogKey {
    /// The DrasiLib instance scope, empty for an explicitly unscoped log.
    pub instance_id: String,
    /// The component's log category, including its native processing role.
    pub component_type: ComponentLogType,
    /// The component's ID within its DrasiLib instance
    pub component_id: ComponentId,
}

impl ComponentLogKey {
    /// Create a new composite key.
    pub fn new(
        instance_id: impl Into<String>,
        component_type: impl Into<ComponentLogType>,
        component_id: ComponentId,
    ) -> Self {
        Self {
            instance_id: instance_id.into(),
            component_type: component_type.into(),
            component_id,
        }
    }
}

impl std::fmt::Display for ComponentLogKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}:{}:{}",
            self.instance_id,
            self.component_type.as_str(),
            self.component_id
        )
    }
}

/// Default broadcast channel capacity for live log streaming.
pub const DEFAULT_LOG_CHANNEL_CAPACITY: usize = 256;

/// Log severity level.
///
/// Follows standard log level conventions, from most verbose (Trace) to
/// least verbose (Error).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum LogLevel {
    /// Very detailed tracing information
    Trace,
    /// Debugging information
    Debug,
    /// General informational messages
    Info,
    /// Warning messages
    Warn,
    /// Error messages
    Error,
}

impl std::fmt::Display for LogLevel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LogLevel::Trace => write!(f, "TRACE"),
            LogLevel::Debug => write!(f, "DEBUG"),
            LogLevel::Info => write!(f, "INFO"),
            LogLevel::Warn => write!(f, "WARN"),
            LogLevel::Error => write!(f, "ERROR"),
        }
    }
}

/// A structured log message from a component.
///
/// Contains the log content along with metadata about when and where
/// the log was generated.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogMetadata {
    pub graph_id: String,
    pub plugin_kind: String,
    pub generation: u64,
    pub target: String,
    pub attributes: super::TelemetryAttributes,
    pub context: Option<super::TraceContextV1>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogMessage {
    /// Timestamp when the log was emitted
    pub timestamp: DateTime<Utc>,
    /// Severity level of the log
    pub level: LogLevel,
    /// The log message content
    pub message: String,
    /// ID of the DrasiLib instance that owns the component
    pub instance_id: String,
    /// ID of the component that emitted the log
    pub component_id: ComponentId,
    /// The component's log category, including its native processing role.
    pub component_type: ComponentLogType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<LogMetadata>,
}

impl LogMessage {
    /// Create a new log message with the current timestamp.
    pub fn new(
        level: LogLevel,
        message: impl Into<String>,
        component_id: ComponentId,
        component_type: impl Into<ComponentLogType>,
    ) -> Self {
        Self::with_instance(level, message, "", component_id, component_type)
    }

    /// Create a new log message with instance ID.
    pub fn with_instance(
        level: LogLevel,
        message: impl Into<String>,
        instance_id: impl Into<String>,
        component_id: ComponentId,
        component_type: impl Into<ComponentLogType>,
    ) -> Self {
        Self {
            timestamp: Utc::now(),
            level,
            message: message.into(),
            instance_id: instance_id.into(),
            component_id,
            component_type: component_type.into(),
            metadata: None,
        }
    }

    /// Get the composite key for this log message.
    pub fn key(&self) -> ComponentLogKey {
        ComponentLogKey::new(
            self.instance_id.clone(),
            self.component_type.clone(),
            self.component_id.clone(),
        )
    }
}

/// Per-component log storage and broadcast channel.
struct ComponentLogChannel {
    /// Recent log history
    history: VecDeque<LogMessage>,
    /// Maximum history size
    max_history: usize,
    /// Broadcast sender for live streaming
    sender: broadcast::Sender<LogMessage>,
}

impl ComponentLogChannel {
    fn new(max_history: usize, channel_capacity: usize) -> Self {
        let (sender, _) = broadcast::channel(channel_capacity);
        Self {
            history: VecDeque::with_capacity(max_history),
            max_history,
            sender,
        }
    }

    fn log(&mut self, message: LogMessage) {
        // Add to history
        if self.history.len() >= self.max_history {
            self.history.pop_front();
        }
        self.history.push_back(message.clone());

        // Broadcast to live subscribers (ignore if no subscribers)
        let _ = self.sender.send(message);
    }

    fn get_history(&self) -> Vec<LogMessage> {
        self.history.iter().cloned().collect()
    }

    fn subscribe(&self) -> broadcast::Receiver<LogMessage> {
        self.sender.subscribe()
    }
}

/// Central registry for component log channels.
///
/// Manages per-component log storage and broadcast channels for live streaming.
/// This is shared by `DrasiLib` instances and their graph-backed inspection APIs.
pub struct ComponentLogRegistry {
    /// Log channels per component ID
    channels: RwLock<HashMap<ComponentLogKey, ComponentLogChannel>>,
    /// Maximum log history per component
    max_history: usize,
    /// Broadcast channel capacity
    channel_capacity: usize,
    capture: std::sync::OnceLock<std::sync::Weak<super::log_runtime::RuntimeInner>>,
}

/// One host-assigned destination and key, independent of plugin-supplied fields.
#[derive(Debug, Clone)]
pub struct ComponentLogBinding {
    pub registry: Arc<ComponentLogRegistry>,
    pub key: ComponentLogKey,
}

impl std::fmt::Debug for ComponentLogRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ComponentLogRegistry")
            .field("max_history", &self.max_history)
            .field("channel_capacity", &self.channel_capacity)
            .finish()
    }
}

impl Default for ComponentLogRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ComponentLogRegistry {
    /// Create a new registry with default settings.
    pub fn new() -> Self {
        Self {
            channels: RwLock::new(HashMap::new()),
            max_history: DEFAULT_MAX_LOGS_PER_COMPONENT,
            channel_capacity: DEFAULT_LOG_CHANNEL_CAPACITY,
            capture: std::sync::OnceLock::new(),
        }
    }

    /// Create a new registry with custom settings.
    pub fn with_capacity(max_history: usize, channel_capacity: usize) -> Self {
        Self {
            channels: RwLock::new(HashMap::new()),
            max_history,
            channel_capacity,
            capture: std::sync::OnceLock::new(),
        }
    }

    /// Log a message for a component.
    ///
    /// Creates the component's channel if it doesn't exist.
    /// Keeps instance scope, category and component identity as a structured key.
    pub async fn log(&self, message: LogMessage) {
        let key = message.key();
        let mut channels = self.channels.write().await;
        let channel = channels
            .entry(key)
            .or_insert_with(|| ComponentLogChannel::new(self.max_history, self.channel_capacity));
        channel.log(message);
    }

    /// Non-blocking log: tries to acquire the write lock without waiting.
    ///
    /// Returns `true` if the message was logged, `false` if the lock was held.
    /// Use this from synchronous contexts (e.g., FFI callbacks) where blocking
    /// on an async lock would stall the runtime scheduler.
    pub fn try_log(&self, message: LogMessage) -> bool {
        if let Some(capture) = self.capture.get() {
            return capture
                .upgrade()
                .is_some_and(|capture| capture.submit(message));
        }
        match self.channels.try_write() {
            Ok(mut channels) => {
                let key = message.key();
                let channel = channels.entry(key).or_insert_with(|| {
                    ComponentLogChannel::new(self.max_history, self.channel_capacity)
                });
                channel.log(message);
                true
            }

            Err(_) => false,
        }
    }

    pub(super) fn bind_capture(
        &self,
        capture: std::sync::Weak<super::log_runtime::RuntimeInner>,
    ) -> super::LoggingResult<()> {
        self.capture.set(capture).map_err(|_| {
            super::LoggingError::Configuration("log registry already has a capture owner".into())
        })
    }

    /// Conservative log-only forwarding limit for legacy callbacks.
    pub fn log_level(&self) -> Option<log::LevelFilter> {
        self.capture.get().map(|capture| {
            capture
                .upgrade()
                .map_or(log::LevelFilter::Off, |capture| capture.max_level())
        })
    }

    pub fn legacy_log_level(&self) -> super::LoggingResult<Option<log::LevelFilter>> {
        self.capture
            .get()
            .map(|capture| {
                capture
                    .upgrade()
                    .ok_or(super::LoggingError::Closed)?
                    .legacy_max_level()
            })
            .transpose()
    }

    pub fn try_log_with_target(
        &self,
        target: &str,
        message: LogMessage,
    ) -> super::LoggingResult<bool> {
        match self.capture.get() {
            Some(capture) => capture
                .upgrade()
                .ok_or(super::LoggingError::Closed)?
                .submit_target(target, message),
            None => Ok(self.try_log(message)),
        }
    }

    /// Get the log history for a component using composite key.
    ///
    /// Returns an empty vector if the component has no logs.
    pub async fn get_history_by_key(&self, key: &ComponentLogKey) -> Vec<LogMessage> {
        let channels = self.channels.read().await;
        channels
            .get(key)
            .map(|c| c.get_history())
            .unwrap_or_default()
    }

    /// Subscribe to live logs for a component using composite key.
    ///
    /// Returns the current history and a broadcast receiver for new logs.
    /// Creates the component's channel if it doesn't exist.
    pub async fn subscribe_by_key(
        &self,
        key: &ComponentLogKey,
    ) -> (Vec<LogMessage>, broadcast::Receiver<LogMessage>) {
        let mut channels = self.channels.write().await;
        let channel = channels
            .entry(key.clone())
            .or_insert_with(|| ComponentLogChannel::new(self.max_history, self.channel_capacity));

        let history = channel.get_history();
        let receiver = channel.subscribe();
        (history, receiver)
    }

    /// Remove a component's log channel using composite key.
    ///
    /// Called when a component is deleted to clean up resources.
    pub async fn remove_component_by_key(&self, key: &ComponentLogKey) -> super::LoggingResult<()> {
        if let Some(capture) = self.capture.get().and_then(std::sync::Weak::upgrade) {
            return super::ComponentLogRuntime::from_inner(capture)
                .remove_history(key)
                .await;
        }
        self.remove_stored(key).await;
        Ok(())
    }

    pub(super) async fn remove_stored(&self, key: &ComponentLogKey) {
        self.channels.write().await.remove(key);
    }

    /// Get the number of log messages stored for a component using composite key.
    pub async fn log_count_by_key(&self, key: &ComponentLogKey) -> usize {
        self.channels
            .read()
            .await
            .get(key)
            .map(|c| c.history.len())
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn drain_ownership(cancel_waiter: bool) {
        use crate::observability::{ComponentLogRuntime, LogPolicy};
        use std::time::Duration;

        let runtime =
            ComponentLogRuntime::with_capacity(LogPolicy::new("info").unwrap(), 1).unwrap();
        let registry = runtime.registry();
        let held = registry.channels.write().await;
        let _retained_layer = runtime.layer::<tracing_subscriber::Registry>();
        let mut accepted = 0;
        for index in 0..16 {
            accepted += usize::from(runtime.try_log(LogMessage::with_instance(
                LogLevel::Info,
                format!("message {index}"),
                "instance",
                crate::test_helpers::named_component_id("component"),
                ComponentLogType::Source,
            )));
        }
        assert!((1..=2).contains(&accepted));
        assert_eq!(runtime.losses().full, 16 - accepted as u64);
        if cancel_waiter {
            let shutdown = runtime.shutdown(Duration::from_secs(2));
            tokio::pin!(shutdown);
            assert!(futures::poll!(&mut shutdown).is_pending());
        } else {
            assert!(runtime.shutdown(Duration::from_millis(20)).await.is_err());
        }
        drop(held);
        runtime.shutdown(Duration::from_secs(2)).await.unwrap();
        let key = ComponentLogKey::new(
            "instance",
            ComponentLogType::Source,
            crate::test_helpers::named_component_id("component"),
        );
        assert_eq!(registry.log_count_by_key(&key).await, accepted);
        assert!(!runtime.try_log(LogMessage::with_instance(
            LogLevel::Info,
            "late",
            "instance",
            crate::test_helpers::named_component_id("component"),
            ComponentLogType::Source,
        )));
        assert_eq!(runtime.losses().closed, 1);
        runtime.shutdown(Duration::from_secs(2)).await.unwrap();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn timed_out_shutdown_retains_and_drains_capture() {
        drain_ownership(false).await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn cancelled_shutdown_retains_and_drains_capture() {
        drain_ownership(true).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn capture_drain_is_runtime_flavor_independent() {
        drain_ownership(false).await;
    }

    #[tokio::test]
    async fn removal_is_ordered_after_accepted_log_messages() {
        use crate::observability::{ComponentLogRuntime, LogPolicy};
        let runtime = ComponentLogRuntime::new(LogPolicy::new("info").unwrap()).unwrap();
        let registry = runtime.registry();
        let key = ComponentLogKey::new(
            "instance",
            ComponentLogType::Source,
            crate::test_helpers::named_component_id("component"),
        );
        for _ in 0..32 {
            assert!(runtime.try_log(LogMessage::with_instance(
                LogLevel::Info,
                "stopping",
                "instance",
                crate::test_helpers::named_component_id("component"),
                ComponentLogType::Source,
            )));
        }
        registry.remove_component_by_key(&key).await.unwrap();
        runtime.flush().await.unwrap();
        assert_eq!(registry.log_count_by_key(&key).await, 0);
        runtime
            .shutdown(std::time::Duration::from_secs(2))
            .await
            .unwrap();
        registry.remove_component_by_key(&key).await.unwrap();
    }

    use std::sync::Arc;
    fn make_key(
        instance: &str,
        component_type: ComponentType,
        component: drasi_core_types::ComponentId,
    ) -> ComponentLogKey {
        ComponentLogKey::new(instance, component_type, component)
    }

    #[tokio::test]
    async fn test_log_and_get_history() {
        let registry = ComponentLogRegistry::new();

        let msg1 = LogMessage::with_instance(
            LogLevel::Info,
            "First message",
            "instance1",
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
                .expect("fixture UUID"),
            ComponentType::Source,
        );
        let msg2 = LogMessage::with_instance(
            LogLevel::Error,
            "Second message",
            "instance1",
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
                .expect("fixture UUID"),
            ComponentType::Source,
        );

        registry.log(msg1).await;
        registry.log(msg2).await;

        let key = make_key(
            "instance1",
            ComponentType::Source,
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
                .expect("fixture UUID"),
        );
        let history = registry.get_history_by_key(&key).await;
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].message, "First message");
        assert_eq!(history[1].message, "Second message");
        assert_eq!(history[1].level, LogLevel::Error);
    }

    #[tokio::test]
    async fn test_max_history_limit() {
        let registry = ComponentLogRegistry::with_capacity(3, 10);

        for i in 0..5 {
            let msg = LogMessage::with_instance(
                LogLevel::Info,
                format!("Message {i}"),
                "instance1",
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
                    .expect("fixture UUID"),
                ComponentType::Source,
            );
            registry.log(msg).await;
        }

        let key = make_key(
            "instance1",
            ComponentType::Source,
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
                .expect("fixture UUID"),
        );
        let history = registry.get_history_by_key(&key).await;
        assert_eq!(history.len(), 3);
        // Should have messages 2, 3, 4 (oldest removed)
        assert_eq!(history[0].message, "Message 2");
        assert_eq!(history[2].message, "Message 4");
    }

    #[tokio::test]
    async fn test_subscribe_gets_history_and_live() {
        let registry = Arc::new(ComponentLogRegistry::new());

        // Log some history first
        let msg1 = LogMessage::with_instance(
            LogLevel::Info,
            "History 1",
            "instance1",
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
                .expect("fixture UUID"),
            ComponentType::Source,
        );
        registry.log(msg1).await;

        // Subscribe
        let key = make_key(
            "instance1",
            ComponentType::Source,
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
                .expect("fixture UUID"),
        );
        let (history, mut receiver) = registry.subscribe_by_key(&key).await;
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].message, "History 1");

        // Log a new message after subscribing
        let registry_clone = registry.clone();
        tokio::spawn(async move {
            tokio::task::yield_now().await;
            let msg2 = LogMessage::with_instance(
                LogLevel::Info,
                "Live message",
                "instance1",
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
                    .expect("fixture UUID"),
                ComponentType::Source,
            );
            registry_clone.log(msg2).await;
        });

        // Should receive the live message
        let live_msg = receiver.recv().await.unwrap();
        assert_eq!(live_msg.message, "Live message");
    }

    #[tokio::test]
    async fn test_remove_component() {
        let registry = ComponentLogRegistry::new();

        let msg = LogMessage::with_instance(
            LogLevel::Info,
            "Test",
            "instance1",
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
                .expect("fixture UUID"),
            ComponentType::Source,
        );
        registry.log(msg).await;

        let key = make_key(
            "instance1",
            ComponentType::Source,
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
                .expect("fixture UUID"),
        );
        assert_eq!(registry.log_count_by_key(&key).await, 1);

        registry.remove_component_by_key(&key).await.unwrap();

        assert_eq!(registry.log_count_by_key(&key).await, 0);
    }

    #[tokio::test]
    async fn test_multiple_components() {
        let registry = ComponentLogRegistry::new();

        let msg1 = LogMessage::with_instance(
            LogLevel::Info,
            "Source log",
            "instance1",
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
                .expect("fixture UUID"),
            ComponentType::Source,
        );
        let msg2 = LogMessage::with_instance(
            LogLevel::Info,
            "Query log",
            "instance1",
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000052")
                .expect("fixture UUID"),
            ComponentType::Query,
        );

        registry.log(msg1).await;
        registry.log(msg2).await;

        let source_key = make_key(
            "instance1",
            ComponentType::Source,
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
                .expect("fixture UUID"),
        );
        let query_key = make_key(
            "instance1",
            ComponentType::Query,
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000052")
                .expect("fixture UUID"),
        );

        let source_history = registry.get_history_by_key(&source_key).await;
        let query_history = registry.get_history_by_key(&query_key).await;

        assert_eq!(source_history.len(), 1);
        assert_eq!(query_history.len(), 1);
        assert_eq!(source_history[0].component_type, ComponentLogType::Source);
        assert_eq!(query_history[0].component_type, ComponentLogType::Query);
    }

    #[tokio::test]
    async fn test_instance_isolation() {
        // Test that different instances with the same component ID are isolated
        let registry = ComponentLogRegistry::new();

        // Same component ID, different instances
        let msg1 = LogMessage::with_instance(
            LogLevel::Info,
            "Instance 1 log",
            "instance1",
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000030")
                .expect("fixture UUID"),
            ComponentType::Source,
        );
        let msg2 = LogMessage::with_instance(
            LogLevel::Info,
            "Instance 2 log",
            "instance2",
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000030")
                .expect("fixture UUID"),
            ComponentType::Source,
        );

        registry.log(msg1).await;
        registry.log(msg2).await;

        let key1 = make_key(
            "instance1",
            ComponentType::Source,
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000030")
                .expect("fixture UUID"),
        );
        let key2 = make_key(
            "instance2",
            ComponentType::Source,
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000030")
                .expect("fixture UUID"),
        );

        let history1 = registry.get_history_by_key(&key1).await;
        let history2 = registry.get_history_by_key(&key2).await;

        // Each instance should only see its own logs
        assert_eq!(history1.len(), 1);
        assert_eq!(history2.len(), 1);
        assert_eq!(history1[0].message, "Instance 1 log");
        assert_eq!(history2[0].message, "Instance 2 log");
    }

    #[test]
    fn test_component_log_key() {
        let key = ComponentLogKey::new(
            "my-instance",
            ComponentType::Source,
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000030")
                .expect("fixture UUID"),
        );
        assert_eq!(
            key.to_string(),
            "my-instance:source:00000000-0000-0000-0000-000000000030"
        );
        assert_eq!(key.instance_id, "my-instance");
        assert_eq!(key.component_type, ComponentLogType::Source);
        assert_eq!(
            key.component_id,
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000030")
                .expect("fixture UUID")
        );
    }

    #[test]
    fn all_log_categories_render_through_scoped_keys() {
        for category in [
            ComponentLogType::Source,
            ComponentLogType::Query,
            ComponentLogType::Reaction,
            ComponentLogType::BootstrapProvider,
            ComponentLogType::IdentityProvider,
            ComponentLogType::Transformer,
            ComponentLogType::Sink,
            ComponentLogType::Service,
        ] {
            let key = ComponentLogKey::new(
                "instance",
                category.clone(),
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000033")
                    .expect("fixture UUID"),
            );
            assert_eq!(
                key.to_string(),
                format!(
                    "instance:{}:00000000-0000-0000-0000-000000000033",
                    category.as_str()
                )
            );
            assert_eq!(
                ComponentLogType::parse(&category.as_str().to_ascii_uppercase()),
                Some(category)
            );
        }
    }

    #[test]
    fn native_roles_and_ordinary_service_adapters_have_distinct_log_categories() {
        for role in [
            ComponentRole::Source,
            ComponentRole::Transformer,
            ComponentRole::Sink,
            ComponentRole::Service,
        ] {
            assert_eq!(
                ComponentLogType::for_component(role, None),
                ComponentLogType::from(role)
            );
        }
        for (kind, expected) in [
            (ComponentSemanticKind::Source, ComponentLogType::Source),
            (ComponentSemanticKind::Query, ComponentLogType::Query),
            (ComponentSemanticKind::Reaction, ComponentLogType::Reaction),
        ] {
            assert_eq!(
                ComponentLogType::for_component(ComponentRole::Service, Some(kind)),
                expected
            );
        }
        assert_eq!(
            ComponentLogType::for_component(
                ComponentRole::Sink,
                Some(ComponentSemanticKind::Reaction)
            ),
            ComponentLogType::Sink
        );
        assert_eq!(
            ComponentLogType::for_component(
                ComponentRole::Transformer,
                Some(ComponentSemanticKind::Query)
            ),
            ComponentLogType::Query
        );
        assert_eq!(
            ComponentLogType::for_component(
                ComponentRole::Transformer,
                Some(ComponentSemanticKind::Transformer)
            ),
            ComponentLogType::Transformer
        );
    }

    #[test]
    fn legacy_log_serialization_is_unchanged() {
        #[derive(Serialize, Deserialize)]
        #[serde(rename = "LogMessage")]
        struct LegacyLogMessage {
            timestamp: DateTime<Utc>,
            level: LogLevel,
            message: String,
            instance_id: String,
            component_id: String,
            component_type: ComponentType,
        }

        for category in [
            ComponentType::Source,
            ComponentType::Query,
            ComponentType::Reaction,
            ComponentType::BootstrapProvider,
            ComponentType::IdentityProvider,
        ] {
            let message = LogMessage::with_instance(
                LogLevel::Info,
                "retained message",
                "instance",
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000033")
                    .expect("fixture UUID"),
                category.clone(),
            );
            let legacy = LegacyLogMessage {
                timestamp: message.timestamp,
                level: message.level,
                message: message.message.clone(),
                instance_id: message.instance_id.clone(),
                component_id: message.component_id.to_string(),
                component_type: category,
            };
            assert_eq!(
                serde_json::to_vec(&message).unwrap(),
                serde_json::to_vec(&legacy).unwrap()
            );
            assert_eq!(
                rmp_serde::to_vec(&message).unwrap(),
                rmp_serde::to_vec(&legacy).unwrap()
            );
            assert_eq!(
                rmp_serde::to_vec_named(&message).unwrap(),
                rmp_serde::to_vec_named(&legacy).unwrap()
            );
            assert_eq!(
                bincode::serialize(&message).unwrap(),
                bincode::serialize(&legacy).unwrap()
            );
            let decoded: LegacyLogMessage =
                rmp_serde::from_slice(&rmp_serde::to_vec_named(&message).unwrap()).unwrap();
            assert_eq!(decoded.component_type, legacy.component_type);
            let decoded: LogMessage =
                rmp_serde::from_slice(&rmp_serde::to_vec(&legacy).unwrap()).unwrap();
            assert_eq!(decoded.component_type, message.component_type);
        }
    }

    #[tokio::test]
    async fn native_roles_keep_separate_history_live_streams_and_cleanup() {
        let registry = ComponentLogRegistry::new();
        let categories = [
            ComponentLogType::for_component(ComponentRole::Source, None),
            ComponentLogType::for_component(ComponentRole::Transformer, None),
            ComponentLogType::for_component(
                ComponentRole::Transformer,
                Some(ComponentSemanticKind::Query),
            ),
            ComponentLogType::for_component(ComponentRole::Sink, None),
            ComponentLogType::for_component(ComponentRole::Service, None),
        ];
        for category in categories.clone() {
            let key = ComponentLogKey::new(
                "instance",
                category.clone(),
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000284")
                    .expect("fixture UUID"),
            );
            let (history, mut live) = registry.subscribe_by_key(&key).await;
            assert!(history.is_empty());
            assert!(registry.try_log(LogMessage::with_instance(
                LogLevel::Info,
                key.component_type.as_str(),
                "instance",
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000284")
                    .expect("fixture UUID"),
                category.clone(),
            )));
            let message = live.try_recv().unwrap();
            assert_eq!(message.component_type, category);
            assert_eq!(registry.get_history_by_key(&key).await.len(), 1);
        }
        let transformer = ComponentLogKey::new(
            "instance",
            ComponentRole::Transformer,
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000284")
                .expect("fixture UUID"),
        );
        registry
            .remove_component_by_key(&transformer)
            .await
            .unwrap();
        assert_eq!(registry.log_count_by_key(&transformer).await, 0);
        for category in categories
            .into_iter()
            .filter(|category| *category != ComponentLogType::Transformer)
        {
            let key = ComponentLogKey::new(
                "instance",
                category,
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000284")
                    .expect("fixture UUID"),
            );
            assert_eq!(registry.log_count_by_key(&key).await, 1);
        }
    }

    #[test]
    fn test_log_level_ordering() {
        assert!(LogLevel::Trace < LogLevel::Debug);
        assert!(LogLevel::Debug < LogLevel::Info);
        assert!(LogLevel::Info < LogLevel::Warn);
        assert!(LogLevel::Warn < LogLevel::Error);
    }

    #[test]
    fn test_log_level_display() {
        assert_eq!(format!("{}", LogLevel::Trace), "TRACE");
        assert_eq!(format!("{}", LogLevel::Debug), "DEBUG");
        assert_eq!(format!("{}", LogLevel::Info), "INFO");
        assert_eq!(format!("{}", LogLevel::Warn), "WARN");
        assert_eq!(format!("{}", LogLevel::Error), "ERROR");
    }
}
