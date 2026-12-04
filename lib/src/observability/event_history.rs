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

//! Component event history tracking with live streaming support.
//!
//! This module provides centralized storage for component lifecycle events,
//! allowing runtime observers to track and query the history of status changes for
//! sources, queries, and reactions. It also supports live streaming of events
//! via broadcast channels.

use std::collections::{HashMap, VecDeque};

use tokio::sync::broadcast;

use crate::component_events::{ComponentEvent, ComponentStatus};
use crate::ComponentId;

/// Default maximum number of events to retain per component.
pub const DEFAULT_MAX_EVENTS_PER_COMPONENT: usize = 100;

/// Default broadcast channel capacity for live event streaming.
pub const DEFAULT_EVENT_CHANNEL_CAPACITY: usize = 256;

/// Per-component event storage and broadcast channel.
struct ComponentEventChannel {
    /// Recent event history
    history: VecDeque<ComponentEvent>,
    /// Maximum history size
    max_history: usize,
    /// Broadcast sender for live streaming
    sender: broadcast::Sender<ComponentEvent>,
}

impl ComponentEventChannel {
    fn new(max_history: usize, channel_capacity: usize) -> Self {
        let (sender, _) = broadcast::channel(channel_capacity);
        Self {
            history: VecDeque::with_capacity(max_history),
            max_history,
            sender,
        }
    }

    fn record(&mut self, event: ComponentEvent) {
        // Add to history
        if self.history.len() >= self.max_history {
            self.history.pop_front();
        }
        self.history.push_back(event.clone());

        // Broadcast to live subscribers (ignore if no subscribers)
        let _ = self.sender.send(event);
    }

    fn history(&self) -> Vec<ComponentEvent> {
        self.history.iter().cloned().collect()
    }

    fn subscribe(&self) -> broadcast::Receiver<ComponentEvent> {
        self.sender.subscribe()
    }

    fn get_last_error(&self) -> Option<String> {
        self.history
            .iter()
            .rev()
            .find(|event| event.status == ComponentStatus::Error)
            .and_then(|event| event.message.clone())
    }
}

/// Stores component event history with a bounded size per component and live streaming support.
///
/// Events are stored in a FIFO manner - when the limit is reached for a component,
/// the oldest events are discarded to make room for new ones.
///
/// Subscribers can receive live events as they occur via broadcast channels.
pub struct ComponentEventHistory {
    /// Event channels per component ID
    channels: HashMap<ComponentId, ComponentEventChannel>,
    /// Maximum events to retain per component
    max_events_per_component: usize,
    /// Broadcast channel capacity
    channel_capacity: usize,
}

impl std::fmt::Debug for ComponentEventHistory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ComponentEventHistory")
            .field("max_events_per_component", &self.max_events_per_component)
            .field("channel_capacity", &self.channel_capacity)
            .field("component_count", &self.channels.len())
            .finish()
    }
}

impl Default for ComponentEventHistory {
    fn default() -> Self {
        Self::new()
    }
}

impl ComponentEventHistory {
    /// Create a new event history with default capacity (100 events per component).
    pub fn new() -> Self {
        Self {
            channels: HashMap::new(),
            max_events_per_component: DEFAULT_MAX_EVENTS_PER_COMPONENT,
            channel_capacity: DEFAULT_EVENT_CHANNEL_CAPACITY,
        }
    }

    /// Create a new event history with custom capacity per component.
    pub fn with_capacity(max_events_per_component: usize, channel_capacity: usize) -> Self {
        Self {
            channels: HashMap::new(),
            max_events_per_component,
            channel_capacity,
        }
    }

    /// Record a component event in the history and broadcast to subscribers.
    ///
    /// If the component has reached its maximum event count, the oldest
    /// event is removed before adding the new one.
    pub fn record_event(&mut self, event: ComponentEvent) {
        let component_id = event.component_id.clone();
        let channel = self.channels.entry(component_id).or_insert_with(|| {
            ComponentEventChannel::new(self.max_events_per_component, self.channel_capacity)
        });
        channel.record(event);
    }

    /// Get all events for a specific component.
    ///
    /// Returns events in chronological order (oldest first).
    pub fn get_events(&self, component_id: &ComponentId) -> Vec<ComponentEvent> {
        self.channels
            .get(component_id)
            .map(|channel| channel.history())
            .unwrap_or_default()
    }

    /// Subscribe to live events for a component.
    ///
    /// Returns the current history and a broadcast receiver for new events.
    /// Creates the component's channel if it doesn't exist.
    pub fn subscribe(
        &mut self,
        component_id: &ComponentId,
    ) -> (Vec<ComponentEvent>, broadcast::Receiver<ComponentEvent>) {
        let channel = self
            .channels
            .entry(component_id.clone())
            .or_insert_with(|| {
                ComponentEventChannel::new(self.max_events_per_component, self.channel_capacity)
            });

        let history = channel.history();
        let receiver = channel.subscribe();
        (history, receiver)
    }

    /// Get the most recent error message for a component.
    ///
    /// Searches backwards through the component's event history to find the
    /// most recent event with `ComponentStatus::Error` and returns its message.
    pub fn get_last_error(&self, component_id: &ComponentId) -> Option<String> {
        self.channels
            .get(component_id)
            .and_then(|channel| channel.get_last_error())
    }

    /// Get all events across all components.
    ///
    /// Returns events sorted by timestamp (oldest first).
    pub fn all_events(&self) -> Vec<ComponentEvent> {
        let mut all_events: Vec<ComponentEvent> = self
            .channels
            .values()
            .flat_map(|channel| channel.history())
            .collect();

        // Sort by timestamp
        all_events.sort_by_key(|a| a.timestamp);
        all_events
    }

    /// Remove all events for a specific component.
    ///
    /// This should be called when a component is deleted to clean up its history.
    pub fn remove_component(&mut self, component_id: &ComponentId) {
        self.channels.remove(component_id);
    }

    /// Get the number of events stored for a specific component.
    pub fn event_count(&self, component_id: &ComponentId) -> usize {
        self.channels
            .get(component_id)
            .map(|channel| channel.history.len())
            .unwrap_or(0)
    }

    /// Get the total number of events stored across all components.
    #[cfg(test)]
    pub(crate) fn total_event_count(&self) -> usize {
        self.channels
            .values()
            .map(|channel| channel.history.len())
            .sum()
    }
}

#[cfg(test)]
mod tests;
