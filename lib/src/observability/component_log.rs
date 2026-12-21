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
//! `component_id` and `component_role` attributes:
//!
//! ```no_run
//! use tracing::Instrument;
//!
//! # async fn example(source_id: &str) {
//! let span = tracing::info_span!(
//!     "source",
//!     component_id = %source_id,
//!     component_role = "source"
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
//! # use drasi_lib::{status::LogSelector, DrasiLib};
//! # use futures::StreamExt;
//! # async fn example(core: &DrasiLib) -> anyhow::Result<()> {
//! let mut logs = Box::pin(core.logs(LogSelector::Component("my-source".into())).await?);
//! while let Some(log) = logs.next().await {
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

use crate::{ComponentId, ComponentRole};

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
    /// The component's role.
    pub role: ComponentRole,
    /// The component's ID within its DrasiLib instance
    pub component_id: ComponentId,
}

impl ComponentLogKey {
    /// Create a new composite key.
    pub fn new(
        instance_id: impl Into<String>,
        role: ComponentRole,
        component_id: ComponentId,
    ) -> Self {
        Self {
            instance_id: instance_id.into(),
            role,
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
            self.role.as_str(),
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

/// What a plugin's log record adds to a [`LogMessage`]: where in the graph
/// the plugin ran and the record's own target, attributes and trace context.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogMetadata {
    /// The graph the component belongs to.
    pub graph_id: String,
    /// The plugin's kind.
    pub plugin_kind: String,
    /// The component's generation.
    pub generation: u64,
    /// The record's target.
    pub target: String,
    /// The record's attributes.
    pub attributes: super::TelemetryAttributes,
    /// The record's trace context, if it has one.
    pub context: Option<super::TraceContext>,
}

/// A structured log message from a component.
///
/// Contains the log content along with metadata about when and where
/// the log was generated.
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
    /// The component's role.
    pub role: ComponentRole,
    /// What a plugin's log record adds; `None` for a message logged directly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<LogMetadata>,
}

impl LogMessage {
    /// Create a new log message with the current timestamp.
    pub fn new(
        level: LogLevel,
        message: impl Into<String>,
        component_id: ComponentId,
        role: ComponentRole,
    ) -> Self {
        Self::with_instance(level, message, "", component_id, role)
    }

    /// Create a new log message with instance ID.
    pub fn with_instance(
        level: LogLevel,
        message: impl Into<String>,
        instance_id: impl Into<String>,
        component_id: ComponentId,
        role: ComponentRole,
    ) -> Self {
        Self {
            timestamp: Utc::now(),
            level,
            message: message.into(),
            instance_id: instance_id.into(),
            component_id,
            role,
            metadata: None,
        }
    }

    /// Get the composite key for this log message.
    pub fn key(&self) -> ComponentLogKey {
        ComponentLogKey::new(
            self.instance_id.clone(),
            self.role,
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

    fn history(&self) -> Vec<LogMessage> {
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

    /// Non-blocking log.
    ///
    /// On a registry bound to a [`ComponentLogRuntime`](super::ComponentLogRuntime),
    /// the message goes to the runtime's capture queue without taking the
    /// lock: returns `true` if the runtime accepted it (also when its level
    /// policy discards it), `false` if the queue is full or closed or the
    /// runtime is gone. Otherwise it tries to acquire the write lock without
    /// waiting: returns `true` if the message was logged, `false` if the lock
    /// was held. Use this from synchronous contexts (e.g., FFI callbacks)
    /// where blocking on an async lock would stall the runtime scheduler.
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

    /// Conservative log-only forwarding limit for log records.
    pub fn log_level(&self) -> Option<log::LevelFilter> {
        self.capture.get().map(|capture| {
            capture
                .upgrade()
                .map_or(log::LevelFilter::Off, |capture| capture.max_level())
        })
    }

    /// Get the log history for a component using composite key.
    ///
    /// Returns an empty vector if the component has no logs.
    pub async fn get_history_by_key(&self, key: &ComponentLogKey) -> Vec<LogMessage> {
        let channels = self.channels.read().await;
        channels.get(key).map(|c| c.history()).unwrap_or_default()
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

        let history = channel.history();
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
mod tests;
